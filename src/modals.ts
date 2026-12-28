import { api, errMessage, pickLocalFiles, pickLocalFolder, saveArchivePath } from "./api";
import { closeOpenFluentSelect, enhanceSelectsIn } from "./select";
import { appLogo, icon } from "./icons";
import { escapeHtml } from "./format";
import type {
  AppSettings,
  AssociationStatus,
  CompressRequest,
  ContextMenuOptions,
  ContextMenuStatus,
  FormatInfo,
} from "./types";

// ---------------- Modal stack & base helpers ----------------

interface ModalEntry {
  backdrop: HTMLDivElement;
  close: (val?: unknown) => void;
  busy: boolean;
  addSources?: (paths: string[]) => void;
}

const modalStack: ModalEntry[] = [];

export function hasOpenModals(): boolean {
  return modalStack.length > 0;
}

export function addDroppedSources(paths: string[]): boolean {
  const top = modalStack.at(-1);
  if (!top?.addSources || top.busy) return false;
  top.addSources(paths);
  return true;
}

document.addEventListener("keydown", (e) => {
  if (e.key !== "Escape") return;
  if (closeOpenFluentSelect()) {
    e.preventDefault();
    e.stopPropagation();
    return;
  }
  if (modalStack.length === 0) return;
  const top = modalStack[modalStack.length - 1];
  if (!top.busy) {
    e.preventDefault();
    e.stopPropagation();
    top.close(null);
  }
}, true);

export function genTaskId(prefix = "task"): string {
  return `${prefix}-${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
}

export function openModal(opts: {
  title: string;
  bodyHtml: string;
  width?: number;
  modalClass?: string;
  okText?: string;
  cancelText?: string;
  hideFooter?: boolean;
  danger?: boolean;
  onMount?: (root: HTMLElement, close: (val?: unknown) => void, entry: ModalEntry) => void;
  onOk?: (
    root: HTMLElement,
    close: (val?: unknown) => void,
    entry: ModalEntry,
    okBtn: HTMLButtonElement,
  ) => unknown | Promise<unknown>;
}): Promise<unknown> {
  return new Promise((resolve) => {
    const backdrop = document.createElement("div");
    backdrop.className = "modal-backdrop";
    const z = 1000 + modalStack.length * 20;
    backdrop.style.zIndex = String(z);

    const widthStyle = opts.width ? `style="width:${opts.width}px;max-width:94vw"` : 'style="max-width:94vw"';
    backdrop.innerHTML = `
      <div class="modal ${escapeHtml(opts.modalClass || "")}" ${widthStyle} role="dialog" aria-modal="true">
        <div class="modal-head">
          <div class="modal-title">${escapeHtml(opts.title)}</div>
          <button class="tb-btn modal-x" title="关闭">${icon("x", 18)}</button>
        </div>
        <div class="modal-body">${opts.bodyHtml}</div>
        ${
          opts.hideFooter
            ? ""
            : `<div class="modal-foot">
                <button class="btn modal-cancel">${escapeHtml(opts.cancelText || "取消")}</button>
                <button class="btn ${opts.danger ? "danger" : "primary"} modal-ok">${escapeHtml(opts.okText || "确定")}</button>
              </div>`
        }
      </div>
    `;
    document.getElementById("modal-root")!.appendChild(backdrop);

    let resolved = false;
    const entry: ModalEntry = {
      backdrop,
      busy: false,
      close(val?: unknown) {
        if (resolved) return;
        closeOpenFluentSelect();
        resolved = true;
        const idx = modalStack.indexOf(entry);
        if (idx >= 0) modalStack.splice(idx, 1);
        backdrop.remove();
        resolve(val ?? null);
      },
    };
    modalStack.push(entry);

    const modalEl = backdrop.querySelector(".modal") as HTMLElement;
    const okBtn = modalEl.querySelector(".modal-ok") as HTMLButtonElement | null;
    const cancelBtn = modalEl.querySelector(".modal-cancel") as HTMLButtonElement | null;
    const xBtn = modalEl.querySelector(".modal-x") as HTMLButtonElement;

    xBtn.addEventListener("click", () => {
      if (!entry.busy) entry.close(null);
    });
    if (cancelBtn) {
      cancelBtn.addEventListener("click", () => {
        if (!entry.busy) entry.close(null);
      });
    }
    if (okBtn) {
      okBtn.addEventListener("click", async () => {
        if (entry.busy) return;
        if (!opts.onOk) {
          entry.close(true);
          return;
        }
        entry.busy = true;
        okBtn.disabled = true;
        try {
          const r = await opts.onOk(modalEl, entry.close.bind(entry), entry, okBtn);
          if (r !== false) entry.close(r === undefined ? true : r);
        } catch (err) {
          showInlineError(modalEl, errMessage(err));
        } finally {
          entry.busy = false;
          okBtn.disabled = false;
        }
      });
    }

    opts.onMount?.(modalEl, entry.close.bind(entry), entry);
    enhanceSelectsIn(modalEl);

    // Autofocus first input
    setTimeout(() => {
      const inp = modalEl.querySelector<HTMLElement>(
        "input:not([type=checkbox]):not([type=range]), select, textarea",
      );
      inp?.focus();
      if (inp instanceof HTMLInputElement && inp.type === "text") inp.select();
    }, 30);
  });
}

function showInlineError(root: HTMLElement, msg: string) {
  let box = root.querySelector(".inline-error-box") as HTMLDivElement | null;
  if (!box) {
    box = document.createElement("div");
    box.className = "inline-error-box";
    box.style.cssText =
      "margin:0 0 10px 0;padding:8px 12px;border-radius:6px;background:#fdecea;color:#b42318;font-size:12px;border:1px solid #f6cdc9;";
    const foot = root.querySelector(".modal-foot");
    if (foot) foot.parentElement!.insertBefore(box, foot);
    else root.appendChild(box);
  }
  box.textContent = msg;
  box.scrollIntoView({ block: "nearest" });
}

export function promptText(opts: {
  title: string;
  label: string;
  value?: string;
  placeholder?: string;
  okText?: string;
  hint?: string;
}): Promise<string | null> {
  return openModal({
    title: opts.title,
    width: 440,
    okText: opts.okText || "确定",
    bodyHtml: `
      <div class="field">
        <label class="field-label">${escapeHtml(opts.label)}</label>
        <input class="input prompt-input" type="text" value="${escapeHtml(opts.value || "")}" placeholder="${escapeHtml(opts.placeholder || "")}" spellcheck="false" />
        ${opts.hint ? `<div class="field-hint">${escapeHtml(opts.hint)}</div>` : ""}
      </div>
    `,
    onMount(root, close) {
      const inp = root.querySelector(".prompt-input") as HTMLInputElement;
      inp.addEventListener("keydown", (e) => {
        if (e.key === "Enter") {
          e.preventDefault();
          (root.querySelector(".modal-ok") as HTMLButtonElement).click();
        }
      });
      root.querySelector(".modal-cancel")?.addEventListener("click", () => close(null));
    },
    onOk(root) {
      const inp = root.querySelector(".prompt-input") as HTMLInputElement;
      return inp.value.trim();
    },
  }).then((v) => (typeof v === "string" && v.length > 0 ? v : null));
}

export function confirmAction(
  title: string,
  messageHtml: string,
  okText = "确定",
  danger = false,
): Promise<boolean> {
  return openModal({
    title,
    width: 420,
    okText,
    danger,
    bodyHtml: `<div style="font-size:13px;line-height:1.65;color:#353331">${messageHtml}</div>`,
  }).then((v) => v === true);
}

export function askPassword(archiveName: string, errorHint = ""): Promise<string | null> {
  return openModal({
    title: "输入压缩包密码",
    width: 420,
    okText: "解锁",
    cancelText: "取消",
    bodyHtml: `
      <div style="display:flex;align-items:center;gap:12px;margin-bottom:14px">
        <div style="width:44px;height:44px;border-radius:10px;background:#f6ebe5;display:flex;align-items:center;justify-content:center;color:#b55d44;flex-shrink:0">${icon("lock", 24)}</div>
        <div style="min-width:0">
          <div style="font-weight:600;font-size:13.5px;word-break:break-all">${escapeHtml(archiveName)}</div>
          <div style="font-size:11.5px;color:#76736f;margin-top:2px">该归档已加密，密码仅保留在当前内存会话中，不会写入磁盘</div>
        </div>
      </div>
      ${
        errorHint
          ? `<div style="color:#c42b1c;background:#fdecea;border-radius:6px;padding:8px 11px;font-size:12px;margin-bottom:12px">${escapeHtml(errorHint)}</div>`
          : ""
      }
      <div class="field">
        <label class="field-label">密码</label>
        <div class="input-group">
          <input class="input pwd-input" type="password" placeholder="输入密码后按 Enter" autocomplete="off" />
          <button class="btn pwd-eye" type="button" title="显示 / 隐藏密码">${icon("eye", 16)}</button>
        </div>
      </div>
    `,
    onMount(root, close) {
      const inp = root.querySelector(".pwd-input") as HTMLInputElement;
      root.querySelector(".pwd-eye")?.addEventListener("click", () => {
        inp.type = inp.type === "password" ? "text" : "password";
        inp.focus();
      });
      inp.addEventListener("keydown", (e) => {
        if (e.key === "Enter") {
          e.preventDefault();
          (root.querySelector(".modal-ok") as HTMLButtonElement).click();
        }
      });
      root.querySelector(".modal-cancel")?.addEventListener("click", () => close(null));
      setTimeout(() => inp.focus(), 40);
    },
    onOk(root) {
      const inp = root.querySelector(".pwd-input") as HTMLInputElement;
      if (!inp.value) {
        return false;
      }
      return inp.value;
    },
  }).then((v) => (typeof v === "string" ? v : null));
}

// ---------------- Settings modal ----------------

export function showSettingsModal(ctx: {
  settings: AppSettings;
  formats: FormatInfo[];
  initialTab?: string;
  onSave: (s: AppSettings) => Promise<void>;
  onClearRecent: () => Promise<void>;
  onOpenAbout?: () => void;
}): Promise<unknown> {
  const draft: AppSettings = JSON.parse(JSON.stringify(ctx.settings));
  let activeTab = ctx.initialTab || "general";
  let assocRows: AssociationStatus[] | null = null;
  let checkedExts = new Set<string>(draft.associatedExtensions || []);
  let assocMsg = "";
  let assocFilter = "";
  let assocBusy = false;
  let ctxDraft: ContextMenuOptions = { ...(draft.ctxMenu || defaultContextMenuOptions()) };
  draft.ctxMenu = { ...ctxDraft };
  let ctxStatus: ContextMenuStatus | null = null;
  let ctxStatusLoaded = false;
  let ctxMsg = "";
  let ctxMsgErr = false;
  let ctxBusy = false;
  let ctxMenuDirty = false;

  const tabs = [
    { id: "general", label: "常规", ic: "settings" },
    { id: "extract", label: "解压设置", ic: "extract" },
    { id: "compress", label: "压缩设置", ic: "package" },
    { id: "assoc", label: "文件关联", ic: "bookmark" },
    { id: "ctxmenu", label: "右键菜单", ic: "viewList" },
    { id: "about", label: "关于 Pakpak", ic: "info" },
  ];

  const bodyHtml = `
    <div class="settings-layout">
      <div class="settings-nav">
        <div class="settings-nav-title">${appLogo(26)}<span>Pakpak 设置</span></div>
        ${tabs
          .map(
            (t) =>
              `<button class="settings-nav-btn ${t.id === activeTab ? "active" : ""}" data-tab="${t.id}">${icon(t.ic, 17)}<span>${t.label}</span></button>`,
          )
          .join("")}
      </div>
      <div class="settings-content" id="settings-tab-body"></div>
    </div>
  `;

  return openModal({
    title: "设置",
    bodyHtml,
    modalClass: "settings-modal",
    okText: "保存",
    cancelText: "关闭",
    onMount(root) {
      const body = root.querySelector("#settings-tab-body") as HTMLDivElement;
      const navBtns = root.querySelectorAll<HTMLButtonElement>(".settings-nav-btn");

      const renderTab = () => {
        closeOpenFluentSelect();
        body.style.cssText = "";
        navBtns.forEach((b) => b.classList.toggle("active", b.dataset.tab === activeTab));
        if (activeTab === "general") {
          body.innerHTML = `
            <h3>常规</h3>
            <div class="card-box">
              ${switchHtml("sw-hidden", "显示隐藏文件 / 隐藏项目", "显示名称以点开头或带有 Windows 隐藏属性的文件与归档条目", draft.showHidden)}
              <div class="switch-row">
                <div>
                  <div class="switch-title">双击归档内文件的行为</div>
                  <div class="switch-desc">文件夹和嵌套压缩包始终直接浏览进入，不受此选项影响</div>
                </div>
                <select class="input" style="width:230px" id="set-dblclick">
                  <option value="open">用系统默认程序打开（解压到临时目录）</option>
                  <option value="preview">优先在右侧详细信息窗格预览</option>
                </select>
              </div>
            </div>
            <div class="card-box">
              <div class="switch-row">
                <div>
                  <div class="switch-title">最近打开的压缩包记录</div>
                  <div class="switch-desc">当前记录 ${draft.recentArchives.length} 条，仅保存在本地配置目录</div>
                </div>
                <button class="btn sm" id="btn-clear-recent-in-set">清空记录</button>
              </div>
            </div>
          `;
          bindSwitch(body, "sw-hidden", draft.showHidden, (v) => (draft.showHidden = v));
          const sel = body.querySelector("#set-dblclick") as HTMLSelectElement;
          sel.value = draft.doubleClickAction;
          sel.addEventListener("change", () => (draft.doubleClickAction = sel.value));
          body.querySelector("#btn-clear-recent-in-set")?.addEventListener("click", async () => {
            await ctx.onClearRecent();
            draft.recentArchives = [];
            renderTab();
          });
        } else if (activeTab === "extract") {
          body.innerHTML = `
            <h3>解压设置</h3>
            <div class="field">
              <label class="field-label">默认解压目标位置</label>
              <select class="input" id="set-extract-mode">
                <option value="archive_parent">压缩包所在目录</option>
                <option value="custom">固定目录（在下方指定）</option>
                <option value="ask">每次弹出窗口询问目标位置</option>
              </select>
            </div>
            <div class="field" id="custom-dir-field">
              <label class="field-label">自定义解压目录</label>
              <div class="input-group">
                <input class="input" id="set-custom-dir" type="text" value="${escapeHtml(draft.customExtractDir)}" placeholder="例如 D:\\Unpacked" spellcheck="false" />
                <button class="btn" id="btn-pick-custom-dir">浏览…</button>
              </div>
            </div>
            <div class="card-box">
              <div class="switch-row">
                <div>
                  <div class="switch-title">文件夹组织方式</div>
                  <div class="switch-desc">智能模式：压缩包内只有一个顶层项目时直接释放到目标目录，否则自动套一层同名文件夹</div>
                </div>
                <select class="input" style="width:210px" id="set-folder-mode">
                  <option value="smart">智能解压</option>
                  <option value="separate">总是新建同名文件夹</option>
                  <option value="direct">直接释放，不套文件夹</option>
                </select>
              </div>
              <div class="switch-row">
                <div>
                  <div class="switch-title">同名文件覆盖策略</div>
                  <div class="switch-desc">目标目录已存在同名文件时的默认处理方式</div>
                </div>
                <select class="input" style="width:210px" id="set-overwrite-mode">
                  <option value="rename">自动重命名 (1)</option>
                  <option value="overwrite">直接覆盖</option>
                  <option value="skip">跳过</option>
                </select>
              </div>
            </div>
            <div class="field">
              <label class="field-label">ZIP 文件名编码（解决中文乱码）</label>
              <select class="input" id="set-zip-encoding">
                <option value="auto">自动（UTF-8 优先，非 UTF-8 尝试 GBK 再回退 CP437）</option>
                <option value="gbk">简体中文 GBK（Windows 中文 ZIP 常用）</option>
                <option value="utf8">UTF-8</option>
                <option value="big5">繁体中文 Big5</option>
                <option value="shift_jis">日文 Shift-JIS</option>
                <option value="euc_kr">韩文 EUC-KR</option>
                <option value="cp437">DOS 原始 CP437</option>
              </select>
              <div class="field-hint">更改编码后，已打开的 ZIP 标签页请关闭并重新打开以使文件名重新解码。</div>
            </div>
          `;
          const modeSel = body.querySelector("#set-extract-mode") as HTMLSelectElement;
          modeSel.value = draft.extractDirMode;
          const syncCustomVis = () => {
            body.querySelector("#custom-dir-field")?.classList.toggle("hidden", modeSel.value !== "custom");
          };
          syncCustomVis();
          modeSel.addEventListener("change", () => {
            draft.extractDirMode = modeSel.value;
            syncCustomVis();
          });
          const cdir = body.querySelector("#set-custom-dir") as HTMLInputElement;
          cdir.addEventListener("input", () => (draft.customExtractDir = cdir.value));
          body.querySelector("#btn-pick-custom-dir")?.addEventListener("click", async () => {
            const d = await pickLocalFolder("选择默认解压目录");
            if (d) {
              cdir.value = d;
              draft.customExtractDir = d;
            }
          });
          const fm = body.querySelector("#set-folder-mode") as HTMLSelectElement;
          fm.value = draft.folderMode;
          fm.addEventListener("change", () => (draft.folderMode = fm.value));
          const om = body.querySelector("#set-overwrite-mode") as HTMLSelectElement;
          om.value = draft.overwriteMode;
          om.addEventListener("change", () => (draft.overwriteMode = om.value));
          const ze = body.querySelector("#set-zip-encoding") as HTMLSelectElement;
          ze.value = draft.zipEncoding;
          ze.addEventListener("change", () => (draft.zipEncoding = ze.value));
        } else if (activeTab === "compress") {
          const createFormats = ctx.formats.filter((f) => f.canCreate);
          const extraRar4 = `<option value="rar4">RAR4 / RAR2.9 兼容格式 (.rar)</option>`;
          body.innerHTML = `
            <h3>压缩设置</h3>
            <div class="field">
              <label class="field-label">默认压缩格式</label>
              <select class="input" id="set-def-format">
                ${createFormats.map((f) => `<option value="${escapeHtml(f.id)}">${escapeHtml(f.name)}（${escapeHtml(f.exts[0] || "")}）</option>`).join("")}
                ${extraRar4}
              </select>
            </div>
            <div class="card-box">
              <div class="field">
                <label class="field-label">默认压缩级别：<b id="lvl-label">${draft.compressLevel}</b> <span class="field-hint" style="display:inline;margin-left:8px" id="lvl-desc"></span></label>
                <input type="range" id="set-level" min="0" max="9" step="1" value="${draft.compressLevel}" />
                <div style="display:flex;justify-content:space-between;font-size:11px;color:#888" class="mt4"><span>0 仅存储</span><span>5 均衡</span><span>9 最高压缩率</span></div>
              </div>
              ${switchHtml("sw-solid", "固实压缩（适用于 RAR）", "连续压缩多个文件以提高压缩率，解压单个文件时可能需要读取前序数据", draft.solidArchive)}
              ${switchHtml("sw-hdr", "加密压缩包文件头（7z / RAR）", "开启后不知道密码无法看到压缩包内的文件列表", draft.encryptHeaders)}
            </div>
            <div class="field">
              <label class="field-label">默认分卷大小（MB，0 表示不分卷）</label>
              <input class="input" id="set-vol-size" type="number" min="0" max="1048576" value="${draft.volumeSizeMb}" />
              <div class="field-hint">7z 分卷生成 <code>name.7z.001</code>、<code>.002</code>…；RAR 分卷生成 <code>name.part1.rar</code>…</div>
            </div>
          `;
          const fsSel = body.querySelector("#set-def-format") as HTMLSelectElement;
          fsSel.value = draft.defaultCompressFormat;
          fsSel.addEventListener("change", () => (draft.defaultCompressFormat = fsSel.value));
          const lvl = body.querySelector("#set-level") as HTMLInputElement;
          const updateLvl = () => {
            const v = Number(lvl.value);
            draft.compressLevel = v;
            body.querySelector("#lvl-label")!.textContent = String(v);
            body.querySelector("#lvl-desc")!.textContent =
              v === 0 ? "最快，不压缩" : v <= 3 ? "快速压缩" : v <= 6 ? "速度与体积均衡" : "高压缩率";
          };
          updateLvl();
          lvl.addEventListener("input", updateLvl);
          bindSwitch(body, "sw-solid", draft.solidArchive, (v) => (draft.solidArchive = v));
          bindSwitch(body, "sw-hdr", draft.encryptHeaders, (v) => (draft.encryptHeaders = v));
          const vs = body.querySelector("#set-vol-size") as HTMLInputElement;
          vs.addEventListener("change", () => {
            draft.volumeSizeMb = Math.trunc(Math.min(1048576, Math.max(0, Number(vs.value) || 0)));
            vs.value = String(draft.volumeSizeMb);
          });
        } else if (activeTab === "assoc") {
          renderAssocTab(body);
          void loadAssociations();
        } else if (activeTab === "ctxmenu") {
          renderCtxMenuTab(body);
          if (!ctxStatusLoaded) {
            ctxStatusLoaded = true;
            void (async () => {
              try {
                ctxStatus = await api.getContextMenuStatus();
              } catch (e) {
                ctxMsg = "读取右键菜单注册状态失败：" + errMessage(e);
                ctxMsgErr = true;
              }
              if (activeTab === "ctxmenu") renderCtxMenuTab(body);
            })();
          }
        } else if (activeTab === "about") {
          renderAboutTab(body);
        }
        enhanceSelectsIn(body);
      };

      const loadAssociations = async () => {
        try {
          assocRows = await api.getAssociations();
          if (!draft.associatedExtensions || draft.associatedExtensions.length === 0) {
            checkedExts = new Set(assocRows.filter((r) => r.associated || r.recommended).map((r) => r.ext));
          }
        } catch (e) {
          assocMsg = "读取关联状态失败：" + errMessage(e);
        }
        if (activeTab === "assoc") renderAssocTab(body);
      };

      const renderAssocTab = (target: HTMLElement) => {
        if (!assocRows) {
          target.innerHTML = `<h3>设为默认压缩工具与后缀名关联</h3><div class="card-box">正在读取 Windows 文件关联状态…</div>`;
          return;
        }
        const defaultCount = assocRows.filter((r) => r.isDefault).length;
        const openWithCount = assocRows.filter((r) => r.associated && !r.isDefault).length;
        const groups: string[] = [];
        for (const r of assocRows) if (!groups.includes(r.group)) groups.push(r.group);

        target.innerHTML = `
          <div class="assoc-head-row">
            <h3>设为默认压缩工具与后缀名关联</h3>
            <span class="assoc-head-stats">默认 <b>${defaultCount}</b> / ${assocRows.length} 项 · 仅打开方式 ${openWithCount} 项</span>
          </div>
          <div class="card-box assoc-top-card">
            <div class="assoc-action-line">
              <button class="btn primary" id="btn-set-default-tool" title="先把无哈希保护的后缀直接设为 Pakpak 默认；未生效的后缀可用右侧「系统弹窗确认默认」">设为默认压缩工具</button>
              <button class="btn sm" id="btn-set-checked-default" title="把下方勾选的后缀名默认打开方式设为 Pakpak">按勾选设为默认</button>
              <button class="btn sm" id="btn-openas-default-exts" title="对未生效的后缀逐个弹出 Windows 原生确认窗口，勾选「始终使用」后选 Pakpak，由系统写入哈希确保生效">系统弹窗确认默认</button>
              <button class="btn sm" id="btn-open-win-settings" title="打开 Windows 设置 → 默认应用（可点「按文件类型指定默认应用」手动改）">系统设置</button>
            </div>
            ${assocMsg ? `<div class="assoc-msg ${assocMsg.startsWith("部分完成") || assocMsg.startsWith("正在处理") ? "warn" : assocMsg.includes("失败") || assocMsg.includes("错误") ? "err" : "ok"}">${escapeHtml(assocMsg)}</div>` : ""}
            <div class="assoc-sub-line">
              <span class="assoc-sub-label" title="勾选下方后缀名后点击右侧按钮，Pakpak 会出现在右键「打开方式」列表中，不改变系统默认软件">关联后缀名（仅加右键“打开方式”，不改默认）</span>
              <div class="assoc-sub-btns">
                <button class="btn sm primary" id="btn-assoc-checked-exts">关联选中后缀名</button>
                <button class="btn sm" id="btn-unassoc-unchecked" title="移除未勾选后缀名的 Pakpak 默认映射与打开方式候选">移除未勾选关联</button>
              </div>
            </div>
          </div>
          <div class="assoc-tip-line" title="「默认」同时核对注册表默认记录与系统实际解析器（双击真的会用 Pakpak 打开才算）；Windows 10/11 的哈希保护会忽略直接写注册表的受保护后缀默认（如 WinRAR 的 .zip/.7z/.rar），这些后缀请点击「系统弹窗确认默认」在 Windows 原生窗口勾选「始终使用此应用」后选 Pakpak，由系统自己写入合法哈希。">「默认」按双击真实生效统计；受保护后缀请用「系统弹窗确认默认」写入系统哈希。</div>

          <div class="preset-bar assoc-preset-bar">
            <button class="preset-chip" data-preset="recommended">推荐格式</button>
            <button class="preset-chip" data-preset="core">常用格式</button>
            <button class="preset-chip" data-preset="all">全选</button>
            <button class="preset-chip" data-preset="none">全不选</button>
            <button class="preset-chip" data-preset="defaults">当前默认项</button>
            <span class="assoc-checked-inline">已勾选 <b id="checked-ext-count">${checkedExts.size}</b></span>
            <input class="input" id="assoc-filter-input" type="text" placeholder="筛选后缀名…" value="${escapeHtml(assocFilter)}" style="width:118px;height:24px;font-size:11.5px;margin-left:auto;padding:0 8px" />
            <button class="preset-chip" id="btn-refresh-assoc" title="刷新关联状态">刷新</button>
          </div>

          <div class="assoc-list" id="assoc-list-box">
            ${groups
              .map((g) => {
                const rows = assocRows!.filter((r) => r.group === g);
                return `<div class="assoc-group-head" data-group="${escapeHtml(g)}">
                    <span>${escapeHtml(g)}（${rows.length}）</span>
                    <button data-group-toggle="${escapeHtml(g)}">本组全选 / 清空</button>
                  </div>` + rows.map((r) => assocRowHtml(r, checkedExts.has(r.ext))).join("");
              })
              .join("")}
          </div>
        `;

        const applyFilter = () => {
          const q = assocFilter.trim().toLowerCase();
          const listBox = target.querySelector("#assoc-list-box");
          if (!listBox) return;
          listBox.querySelectorAll<HTMLElement>(".assoc-row").forEach((rowEl) => {
            const txt = (rowEl.dataset.filterText || "").toLowerCase();
            rowEl.classList.toggle("hidden", !!q && !txt.includes(q));
          });
          listBox.querySelectorAll<HTMLElement>(".assoc-group-head").forEach((head) => {
            // Hide group header if every following sibling row until next group-head is hidden
            let sib = head.nextElementSibling as HTMLElement | null;
            let anyVisible = false;
            while (sib && !sib.classList.contains("assoc-group-head")) {
              if (sib.classList.contains("assoc-row") && !sib.classList.contains("hidden")) {
                anyVisible = true;
                break;
              }
              sib = sib.nextElementSibling as HTMLElement | null;
            }
            head.classList.toggle("hidden", !anyVisible);
          });
        };

        const runOpenAsConfirm = async (pendingExts: string[]) => {
          if (pendingExts.length === 0 || assocBusy) return;
          assocBusy = true;
          let okCount = 0;
          let lastErr = "";
          try {
            for (let i = 0; i < pendingExts.length; i++) {
              const ext = pendingExts[i];
              assocMsg = `正在处理 ${ext}（第 ${i + 1}/${pendingExts.length} 项）：已弹出 Windows「打开方式」窗口，请选择 Pakpak 并勾选「始终使用此应用打开」后点「确定」（点取消会跳到下一项）。`;
              renderAssocTab(target);
              try {
                assocRows = await api.confirmDefaultViaOpenAs([ext]);
              } catch (err) {
                lastErr = `${ext}: ${errMessage(err)}`;
              }
              const rNow = assocRows!.find((r) => r.ext === ext);
              if (rNow?.isDefault) okCount++;
            }
            const stillLeft = pendingExts.filter((ext) => !assocRows!.find((r) => r.ext === ext)?.isDefault);
            if (stillLeft.length === 0) {
              assocMsg = lastErr
                ? `部分完成：${okCount} 项已设为 Pakpak 默认；另有个别调用报错：${lastErr}`
                : `完成：${okCount} 个后缀名现已由 Pakpak 默认打开（系统哈希已生效）。`;
            } else {
              assocMsg = `部分完成：${okCount} 项已由 Pakpak 默认打开；其余 ${stillLeft.length} 项（${stillLeft.slice(0, 6).join(" ")}）未切换，可点「系统弹窗确认默认」重试或在「系统设置」中指定。`;
            }
          } catch (e) {
            assocMsg = "系统弹窗确认默认失败：" + errMessage(e);
          } finally {
            assocBusy = false;
          }
          renderAssocTab(target);
        };

        target.querySelectorAll<HTMLInputElement>(".assoc-check").forEach((cb) => {
          cb.addEventListener("change", (e) => {
            e.stopPropagation();
            const ext = cb.dataset.ext!;
            if (cb.checked) checkedExts.add(ext);
            else checkedExts.delete(ext);
            draft.associatedExtensions = Array.from(checkedExts);
            const cnt = target.querySelector("#checked-ext-count");
            if (cnt) cnt.textContent = String(checkedExts.size);
          });
        });
        target.querySelectorAll<HTMLElement>(".assoc-row").forEach((rowEl) => {
          rowEl.addEventListener("click", (e) => {
            if ((e.target as HTMLElement).closest("button")) return;
            if ((e.target as HTMLElement).classList.contains("assoc-check")) return;
            const cb = rowEl.querySelector<HTMLInputElement>(".assoc-check")!;
            cb.checked = !cb.checked;
            const ext = cb.dataset.ext!;
            if (cb.checked) checkedExts.add(ext);
            else checkedExts.delete(ext);
            draft.associatedExtensions = Array.from(checkedExts);
            const cnt = target.querySelector("#checked-ext-count");
            if (cnt) cnt.textContent = String(checkedExts.size);
          });
        });

        target.querySelectorAll<HTMLButtonElement>("[data-one-default]").forEach((btn) => {
          btn.addEventListener("click", async (e) => {
            e.stopPropagation();
            if (assocBusy) return;
            const ext = btn.dataset.oneDefault!;
            assocBusy = true;
            btn.disabled = true;
            btn.textContent = "设置中…";
            try {
              assocRows = await api.setDefaultOpenWith([ext]);
              if (!checkedExts.has(ext)) {
                checkedExts.add(ext);
                draft.associatedExtensions = Array.from(checkedExts);
              }
              const rowSt = assocRows.find((r) => r.ext === ext);
              if (rowSt?.isDefault) {
                assocMsg = `已将 ${ext} 的默认打开方式设为 Pakpak（已生效）。`;
              } else {
                // Protected by Windows hash policy -> open native confirmation for this single extension
                assocMsg = `${ext} 直接写入被系统保护忽略，正在打开 Windows 原生确认窗口…`;
                renderAssocTab(target);
                assocRows = await api.confirmDefaultViaOpenAs([ext]);
                const after = assocRows.find((r) => r.ext === ext);
                assocMsg = after?.isDefault
                  ? `已将 ${ext} 的默认打开方式设为 Pakpak（已通过系统确认生效）。`
                  : `已关闭系统确认窗口；${ext} 当前仍由「${after?.currentHandler || "未指定"}」打开，可再次点击「设为默认」重试或点「系统设置」。`;
              }
            } catch (err) {
              assocMsg = "设置失败：" + errMessage(err);
            } finally {
              assocBusy = false;
            }
            renderAssocTab(target);
          });
        });

        target.querySelectorAll<HTMLButtonElement>("[data-group-toggle]").forEach((btn) => {
          btn.addEventListener("click", () => {
            const g = btn.dataset.groupToggle!;
            const rows = assocRows!.filter((r) => r.group === g);
            const allOn = rows.every((r) => checkedExts.has(r.ext));
            for (const r of rows) {
              if (allOn) checkedExts.delete(r.ext);
              else checkedExts.add(r.ext);
            }
            draft.associatedExtensions = Array.from(checkedExts);
            renderAssocTab(target);
          });
        });
        target.querySelectorAll<HTMLButtonElement>("[data-preset]").forEach((btn) => {
          btn.addEventListener("click", () => {
            const p = btn.dataset.preset;
            if (p === "recommended") checkedExts = new Set(assocRows!.filter((r) => r.recommended).map((r) => r.ext));
            else if (p === "core")
              checkedExts = new Set(
                assocRows!.filter((r) => [".zip", ".7z", ".rar", ".tar", ".gz", ".bz2", ".xz", ".zst", ".iso", ".cab", ".lzh"].includes(r.ext)).map((r) => r.ext),
              );
            else if (p === "all") checkedExts = new Set(assocRows!.map((r) => r.ext));
            else if (p === "none") checkedExts = new Set();
            else if (p === "defaults") checkedExts = new Set(assocRows!.filter((r) => r.isDefault).map((r) => r.ext));
            draft.associatedExtensions = Array.from(checkedExts);
            renderAssocTab(target);
          });
        });

        const filterInp = target.querySelector("#assoc-filter-input") as HTMLInputElement;
        filterInp.addEventListener("input", () => {
          assocFilter = filterInp.value;
          applyFilter();
        });
        if (assocFilter) applyFilter();

        target.querySelector("#btn-refresh-assoc")?.addEventListener("click", async () => {
          assocMsg = "";
          await loadAssociations();
        });
        target.querySelector("#btn-open-win-settings")?.addEventListener("click", async () => {
          try {
            await api.openWindowsDefaultApps();
          } catch (e) {
            assocMsg = "打开系统设置失败：" + errMessage(e);
            renderAssocTab(target);
          }
        });

        target.querySelector("#btn-openas-default-exts")?.addEventListener("click", async () => {
          if (assocBusy) return;
          const baseList = checkedExts.size > 0 ? Array.from(checkedExts) : assocRows!.filter((r) => r.recommended).map((r) => r.ext);
          const pending = assocRows!.filter((r) => baseList.includes(r.ext) && !r.isDefault).map((r) => r.ext);
          if (pending.length === 0) {
            assocMsg = "所选后缀名已经全部默认由 Pakpak 打开，无需再确认。";
            renderAssocTab(target);
            return;
          }
          await runOpenAsConfirm(pending);
        });

        target.querySelector("#btn-set-default-tool")?.addEventListener("click", async () => {
          if (assocBusy) return;
          assocBusy = true;
          assocMsg = "正在将 Pakpak 设为默认压缩工具（推荐格式）…";
          renderAssocTab(target);
          try {
            const recommendedExts = assocRows!.filter((r) => r.recommended).map((r) => r.ext);
            assocRows = await api.setDefaultOpenWith(recommendedExts);
            checkedExts = new Set(recommendedExts);
            draft.associatedExtensions = Array.from(checkedExts);
            const nowDef = assocRows.filter((r) => recommendedExts.includes(r.ext) && r.isDefault).length;
            const leftExts = assocRows.filter((r) => recommendedExts.includes(r.ext) && !r.isDefault).map((r) => r.ext);
            if (leftExts.length === 0) {
              assocMsg = `已将全部 ${nowDef} 种推荐压缩格式设为 Pakpak 默认并已生效。`;
            } else {
              assocMsg = `部分完成：已直接生效 ${nowDef}/${recommendedExts.length} 项。其余 ${leftExts.length} 项（${leftExts.slice(0, 6).join(" ")}${leftExts.length > 6 ? " 等" : ""}）被系统保护忽略写入，当前仍由原软件打开——点击上方「系统弹窗确认默认」逐个勾选确认即可 100% 生效。`;
            }
          } catch (e) {
            assocMsg = "设为默认压缩工具失败：" + errMessage(e);
          } finally {
            assocBusy = false;
          }
          renderAssocTab(target);
        });

        target.querySelector("#btn-set-checked-default")?.addEventListener("click", async () => {
          if (assocBusy) return;
          if (checkedExts.size === 0) {
            assocMsg = "请先勾选后缀名，或直接点击「设为默认压缩工具」一键设置推荐格式。";
            renderAssocTab(target);
            return;
          }
          assocBusy = true;
          try {
            const exts = Array.from(checkedExts);
            assocRows = await api.setDefaultOpenWith(exts);
            const nowDef = assocRows.filter((r) => exts.includes(r.ext) && r.isDefault).length;
            const leftExts = assocRows.filter((r) => exts.includes(r.ext) && !r.isDefault).map((r) => r.ext);
            assocMsg = leftExts.length === 0
              ? `已为 ${nowDef} 个勾选后缀名设为 Pakpak 默认并生效。`
              : `部分完成：直接生效 ${nowDef}/${exts.length} 项；其余 ${leftExts.length} 项（${leftExts.slice(0, 6).join(" ")}）被系统哈希保护忽略，请点击「系统弹窗确认默认」完成设置。`;
            draft.associatedExtensions = exts;
          } catch (e) {
            assocMsg = "设置默认失败：" + errMessage(e);
          } finally {
            assocBusy = false;
          }
          renderAssocTab(target);
        });

        target.querySelector("#btn-assoc-checked-exts")?.addEventListener("click", async () => {
          if (assocBusy) return;
          if (checkedExts.size === 0) {
            assocMsg = "请先勾选要关联的后缀名。";
            renderAssocTab(target);
            return;
          }
          assocBusy = true;
          try {
            const exts = Array.from(checkedExts);
            assocRows = await api.setOpenWithAssociation(exts, true);
            draft.associatedExtensions = exts;
            assocMsg = `已为 ${exts.length} 个后缀名建立 Pakpak 打开方式关联（可在这些文件的右键 →「打开方式」中找到 Pakpak，默认软件未改变）。`;
          } catch (e) {
            assocMsg = "关联后缀名失败：" + errMessage(e);
          } finally {
            assocBusy = false;
          }
          renderAssocTab(target);
        });

        target.querySelector("#btn-unassoc-unchecked")?.addEventListener("click", async () => {
          if (assocBusy) return;
          assocBusy = true;
          try {
            const toRemove = assocRows!.filter((r) => r.associated && !checkedExts.has(r.ext)).map((r) => r.ext);
            if (toRemove.length > 0) {
              await api.removeAssociations(toRemove);
              assocRows = await api.setOpenWithAssociation(toRemove, false);
            } else {
              assocRows = await api.getAssociations();
            }
            draft.associatedExtensions = Array.from(checkedExts);
            assocMsg = `已移除 ${toRemove.length} 个未勾选后缀名的 Pakpak 后缀关联与默认映射。`;
          } catch (e) {
            assocMsg = "移除关联失败：" + errMessage(e);
          } finally {
            assocBusy = false;
          }
          renderAssocTab(target);
        });
      };

      const ctxHintEl = (t: HTMLElement): HTMLElement | null =>
        t.querySelector("#ctx-apply-hint");

      const ctxDirtySync = () => {
        ctxMenuDirty = false;
        draft.ctxMenu = { ...ctxDraft };
      };

      const markCtxDirty = () => {
        ctxMenuDirty = true;
        draft.ctxMenu = { ...ctxDraft };
        const h = ctxHintEl(body);
        if (h) {
          h.textContent = "有未应用的更改（点击「应用右键菜单设置」或「保存」生效）";
          h.className = "ctx-hint-dirty";
        }
      };

      const renderCtxMenuTab = (target: HTMLElement) => {
        const prevScroll = target.querySelector(".ctx-scroll-area")?.scrollTop ?? 0;
        const subDisabled = !ctxDraft.archiveMenu;
        target.style.cssText = "overflow:hidden;display:flex;flex-direction:column;padding-bottom:0";
        const statusPill = ctxStatus
          ? ctxStatus.enabled
            ? `<span class="ctx-badge on">系统状态：已注册</span>`
            : `<span class="ctx-badge off">系统状态：未注册</span>`
          : `<span class="ctx-badge off">正在读取系统状态…</span>`;
        const liveLine = ctxStatus
          ? `<span class="nw">当前注册实况：子菜单挂载 <b>${ctxStatus.archiveExtRegistered}</b>/${ctxStatus.archiveExtTotal} 种后缀</span>` +
            ` · <span class="nw">子命令[打开:${ctxStatus.openItem ? "有" : "无"} / 当前目录:${ctxStatus.extractHere ? "有" : "无"} / 同名目录:${ctxStatus.extractTo ? "有" : "无"}]</span>` +
            ` · <span class="nw">添加压缩:${ctxStatus.compressItem ? "有" : "无"}</span> · <span class="nw">空白新建:${ctxStatus.backgroundItem ? "有" : "无"}</span>`
          : "正在查询 HKCU 注册表中的 Pakpak 右键菜单键…";

        target.innerHTML = `
          <div class="ctx-head-row">
            <h3>Windows 资源管理器右键菜单</h3>
            ${statusPill}
          </div>

          <div class="card-box ctx-card">
            ${switchHtml("sw-ctx-enabled", "注册 Pakpak 右键菜单", "写入当前用户注册表 HKCU，免管理员，不向资源管理器注入任何外部 DLL", ctxDraft.enabled)}
            <div class="ctx-live-line">${liveLine}</div>
          </div>

          <div class="ctx-scroll-area" style="flex:1;min-height:0;overflow-y:auto;padding-right:3px">
            <div class="card-box ctx-card">
              ${switchHtml("sw-ctx-archive", "压缩包右键显示「Pakpak」子菜单组", "写在 SystemFileAssociations 下，不改 WinRAR 等默认软件", ctxDraft.archiveMenu)}
              <div class="ctx-sub-checks ${subDisabled ? "disabled" : ""}">
                <label class="ctx-sub-check">
                  <input type="checkbox" class="ctx-cb" data-field="openItem" ${ctxDraft.openItem ? "checked" : ""} ${subDisabled ? "disabled" : ""} />
                  <span>用 Pakpak 打开</span>
                  <span class="ctx-sub-hint">在新标签页浏览压缩包内容</span>
                </label>
                <label class="ctx-sub-check">
                  <input type="checkbox" class="ctx-cb" data-field="extractHere" ${ctxDraft.extractHere ? "checked" : ""} ${subDisabled ? "disabled" : ""} />
                  <span>解压到当前文件夹</span>
                  <span class="ctx-sub-hint">直接解压，带进度卡片与密码提示</span>
                </label>
                <label class="ctx-sub-check">
                  <input type="checkbox" class="ctx-cb" data-field="extractTo" ${ctxDraft.extractTo ? "checked" : ""} ${subDisabled ? "disabled" : ""} />
                  <span>解压到同名文件夹</span>
                  <span class="ctx-sub-hint">如 report.tar.gz → report\\</span>
                </label>
              </div>
            </div>

            <div class="card-box ctx-card">
              ${switchHtml("sw-ctx-compress", "「添加到 Pakpak 压缩包…」", "任意文件/文件夹右键；多选自动合并为一个打包窗口", ctxDraft.compressItem)}
              ${switchHtml("sw-ctx-bg", "「在此处新建 Pakpak 压缩包…」", "文件夹 / 桌面空白处右键，把当前文件夹内容带入打包窗口", ctxDraft.backgroundItem)}
            </div>

            <div class="card-box warn" style="font-size:11.4px;line-height:1.58;padding:9px 12px;color:#6e543d">
              <div style="font-weight:600;margin-bottom:2px;color:#5c4632">在右键菜单的哪里找到 Pakpak？</div>
              <div>• <b>Windows 10</b>：直接显示在右键菜单及「Pakpak」子菜单中。</div>
              <div>• <b>Windows 11</b>：位于 <b>右键 →「显示更多选项」</b> 或按 <b>Shift + F10</b> 打开的完整菜单中。</div>
              <div style="margin-top:4px;color:#8a7358">说明：Win11 第一级现代菜单强制要求微软签名的包身份（MSIX/Sparse Package）+ COM DLL。为坚持无 DLL 注入、免管理员、不安装自签名证书，Pakpak 采用纯注册表静态动词（直接调用 Pakpak.exe）。卸载安装包时会自动清除全部右键菜单与 Pakpak 文件关联项。</div>
            </div>
          </div>

          ${ctxMsg ? `<div class="assoc-msg ${ctxMsgErr ? "err" : "ok"}" style="margin-top:6px;flex-shrink:0">${escapeHtml(ctxMsg)}</div>` : ""}
          <div class="ctx-action-bar">
            <button class="btn primary" id="btn-apply-ctxmenu" ${ctxBusy ? "disabled" : ""}>${ctxBusy ? "正在应用…" : "应用右键菜单设置"}</button>
            <button class="btn" id="btn-unregister-ctxmenu" ${ctxBusy ? "disabled" : ""}>注销全部右键菜单</button>
            <span id="ctx-apply-hint" class="${ctxMenuDirty ? "ctx-hint-dirty" : "ctx-hint-idle"}">${ctxMenuDirty ? "有未应用的更改（点击「应用右键菜单设置」或「保存」生效）" : "应用后立即生效，无需重启资源管理器"}</span>
          </div>
        `;

        const scrollEl = target.querySelector(".ctx-scroll-area");
        if (scrollEl) scrollEl.scrollTop = prevScroll;

        bindSwitch(target, "sw-ctx-enabled", ctxDraft.enabled, (v) => {
          ctxDraft.enabled = v;
          draft.ctxMenu = { ...ctxDraft };
          markCtxDirty();
          renderCtxMenuTab(target);
        });
        bindSwitch(target, "sw-ctx-archive", ctxDraft.archiveMenu, (v) => {
          ctxDraft.archiveMenu = v;
          draft.ctxMenu = { ...ctxDraft };
          markCtxDirty();
          renderCtxMenuTab(target);
        });
        bindSwitch(target, "sw-ctx-compress", ctxDraft.compressItem, (v) => {
          ctxDraft.compressItem = v;
          draft.ctxMenu = { ...ctxDraft };
          markCtxDirty();
        });
        bindSwitch(target, "sw-ctx-bg", ctxDraft.backgroundItem, (v) => {
          ctxDraft.backgroundItem = v;
          draft.ctxMenu = { ...ctxDraft };
          markCtxDirty();
        });

        target.querySelectorAll<HTMLInputElement>(".ctx-cb").forEach((cb) => {
          cb.addEventListener("change", () => {
            const field = cb.dataset.field as "openItem" | "extractHere" | "extractTo";
            ctxDraft[field] = cb.checked;
            markCtxDirty();
          });
        });

        target.querySelector("#btn-apply-ctxmenu")?.addEventListener("click", async () => {
          if (ctxBusy) return;
          if (ctxDraft.enabled) {
            const hasArchiveSub = ctxDraft.archiveMenu && (ctxDraft.openItem || ctxDraft.extractHere || ctxDraft.extractTo);
            const hasAny = hasArchiveSub || ctxDraft.compressItem || ctxDraft.backgroundItem;
            if (!hasAny) {
              ctxMsg = "请至少开启一种右键菜单项（压缩包「Pakpak」子菜单并勾选至少一条子命令，或勾选「添加到 Pakpak 压缩包…」）。";
              ctxMsgErr = true;
              renderCtxMenuTab(target);
              return;
            }
          }
          ctxBusy = true;
          ctxMsg = "";
          renderCtxMenuTab(target);
          try {
            ctxStatus = await api.applyContextMenu(ctxDraft);
            ctxDirtySync();
            ctxMsg = ctxStatus.enabled
              ? `右键菜单设置已应用到系统：压缩包子菜单覆盖 ${ctxStatus.archiveExtRegistered} 种后缀。去资源管理器右键试试（Win11 点「显示更多选项」或 Shift+F10）。`
              : "已注销 Pakpak 右键菜单（文件关联设置不受影响）。";
            ctxMsgErr = false;
          } catch (e) {
            ctxMsg = "应用右键菜单失败：" + errMessage(e);
            ctxMsgErr = true;
          } finally {
            ctxBusy = false;
          }
          renderCtxMenuTab(target);
        });

        target.querySelector("#btn-unregister-ctxmenu")?.addEventListener("click", async () => {
          if (ctxBusy) return;
          ctxBusy = true;
          renderCtxMenuTab(target);
          try {
            ctxDraft.enabled = false;
            ctxStatus = await api.applyContextMenu(ctxDraft);
            ctxDirtySync();
            ctxMsg = "已注销 Pakpak 全部右键菜单项（文件关联与默认打开方式未改动）。";
            ctxMsgErr = false;
          } catch (e) {
            ctxMsg = "注销右键菜单失败：" + errMessage(e);
            ctxMsgErr = true;
          } finally {
            ctxBusy = false;
          }
          renderCtxMenuTab(target);
        });
      };

      navBtns.forEach((b) => {
        b.addEventListener("click", () => {
          activeTab = b.dataset.tab!;
          renderTab();
        });
      });
      renderTab();
    },
    async onOk() {
      if (ctxMenuDirty) {
        await api.applyContextMenu(draft.ctxMenu || ctxDraft);
        ctxMenuDirty = false;
      }
      await ctx.onSave(draft);
      return true;
    },
  });
}

function defaultContextMenuOptions(): ContextMenuOptions {
  return {
    enabled: false,
    archiveMenu: true,
    openItem: true,
    extractHere: true,
    extractTo: true,
    compressItem: true,
    backgroundItem: false,
  };
}

function switchHtml(id: string, title: string, desc: string, on: boolean): string {
  return `<div class="switch-row">
    <div>
      <div class="switch-title">${escapeHtml(title)}</div>
      <div class="switch-desc">${escapeHtml(desc)}</div>
    </div>
    <div class="toggle ${on ? "on" : ""}" id="${id}" role="switch" aria-checked="${on}"></div>
  </div>`;
}

function bindSwitch(root: HTMLElement, id: string, initial: boolean, set: (v: boolean) => void) {
  const el = root.querySelector("#" + id) as HTMLElement | null;
  if (!el) return;
  let state = initial;
  el.addEventListener("click", () => {
    state = !state;
    el.classList.toggle("on", state);
    el.setAttribute("aria-checked", String(state));
    set(state);
  });
}

function assocRowHtml(r: AssociationStatus, checked: boolean): string {
  const ftxt = `${r.ext} ${r.label} ${r.currentHandler}`.replace(/"/g, "&quot;");
  const curHtml = r.isDefault
    ? `<span class="assoc-cur is-pakpak" title="当前默认打开方式：Pakpak">默认：Pakpak ✓</span>`
    : r.currentHandler
      ? `<span class="assoc-cur" title="当前默认处理程序：${escapeHtml(r.currentHandler)}">当前：${escapeHtml(r.currentHandler)}</span>`
      : r.associated
        ? `<span class="assoc-cur is-ow" title="系统未指定默认程序；Pakpak 已加入右键「打开方式」候选，当前未设为默认">已在“打开方式”中</span>`
        : `<span class="assoc-cur" title="未关联">未关联</span>`;
  return `<div class="assoc-row" data-filter-text="${escapeHtml(ftxt)}" data-ext="${escapeHtml(r.ext)}" style="cursor:pointer">
    <input type="checkbox" class="assoc-check" data-ext="${escapeHtml(r.ext)}" ${checked ? "checked" : ""} />
    <span class="ext-badge">${escapeHtml(r.ext)}</span>
    <span class="assoc-label" title="${escapeHtml(r.label)}">${escapeHtml(r.label)}</span>
    ${curHtml}
    <button type="button" class="btn xs assoc-one-btn" data-one-default="${escapeHtml(r.ext)}" ${r.isDefault ? "disabled" : ""} title="${r.isDefault ? `${escapeHtml(r.ext)} 默认已由 Pakpak 打开` : `将 ${escapeHtml(r.ext)} 的默认打开方式设为 Pakpak`}">${r.isDefault ? "已默认 ✓" : "设为默认"}</button>
  </div>`;
}

function renderAboutTab(target: HTMLElement) {
  target.innerHTML = `
    <h3>关于 Pakpak</h3>
    <div class="card-box" style="display:flex;gap:16px;align-items:center;padding:18px">
      ${appLogo(56)}
      <div>
        <div style="font-size:20px;font-weight:700;letter-spacing:0.3px">Pakpak</div>
        <div style="font-size:12.5px;color:#666;margin-top:3px">版本 1.0.0 · Rust + Tauri 2 桌面解压与压缩工具</div>
        <div class="tag-list" style="margin-top:8px">
          <span class="mini-tag">纯 Rust 进程内算法</span>
          <span class="mini-tag">无外部解压程序</span>
          <span class="mini-tag">无捆绑 DLL</span>
          <span class="mini-tag">MITNC-1.1</span>
        </div>
      </div>
    </div>
    <div class="card-box" style="font-size:12.3px;line-height:1.7;color:#45423f">
      <b>算法架构（全部编译进 Pakpak.exe 单进程内运行）</b><br/>
      • <b>纯 Rust 编解码库</b>：ZIP（<code>zip</code> + <code>zlib-rs</code> / <code>lzma-rust2</code> / <code>libbz2-rs-sys</code> / AES）、7z（<code>sevenz-rust2</code>）、RAR（<code>rars</code>，含 RAR1.3–RAR7 解码与 RAR 写入）、CAB（<code>cab</code> MSZIP/LZX）、LHA（<code>delharc</code>）、Zstandard（<code>ruzstd</code>）、Brotli / LZ4。<br/>
      • <b>本工程自研算法模块</b>：TAR（ustar / GNU 长名 / PAX / base-256）、ISO 9660（Joliet UCS-2 中文名 / Rock Ridge NM / 2352 原始扇区 / 多 extent）、AR 与 DEB、RPM（头解析 + CPIO 负载）、CPIO（newc / crc / odc 读写）、XAR（XML TOC + 堆块解码）、经典 Unix <code>.Z</code> LZW 压缩与解压（已用 GNU <code>gzip -dc</code> 交叉验证）。<br/>
      • <b>安全设计</b>：Zip Slip 路径穿越防护、Windows 保留名与 ADS 清洗、解压前磁盘剩余空间检查、RAR 解压先写私有暂存文件、CRC 校验通过后再发布到目标路径。
    </div>
    <div class="card-box">
      <div style="font-weight:600;margin-bottom:8px;font-size:13px">支持格式一览</div>
      <div id="about-formats" style="max-height:200px;overflow-y:auto;font-size:12px"></div>
    </div>
    <div style="display:flex;gap:10px;flex-wrap:wrap">
      <button class="btn sm" id="btn-open-repo">${icon("external", 14)} GitHub 仓库</button>
      <button class="btn sm" id="btn-open-mitnc">${icon("external", 14)} MITNC 许可证原文</button>
    </div>
  `;

  api.getFormats().then((formats) => {
    const box = target.querySelector("#about-formats");
    if (!box) return;
    box.innerHTML = `<table class="meta-table"><thead><tr style="text-align:left;color:#888"><td style="width:110px;color:#888">格式</td><td style="color:#888">扩展名</td><td style="width:52px;color:#888">解压</td><td style="width:52px;color:#888">创建</td></tr></thead><tbody>` +
      formats
        .map(
          (f) =>
            `<tr><td style="width:110px;font-weight:500">${escapeHtml(f.name)}</td><td style="width:auto">${escapeHtml(f.exts.map((e) => "." + e).join(" "))}</td><td style="width:52px;color:#2e9e5b">${f.canExtract ? "✓" : "—"}</td><td style="width:52px;color:${f.canCreate ? "#2e9e5b" : "#aaa"}">${f.canCreate ? "✓" : "—"}</td></tr>`,
        )
        .join("") +
      `<tr><td style="width:110px;font-weight:500">RAR 2.9 / RAR4</td><td style="width:auto">.rar（兼容旧版 WinRAR 格式压缩）</td><td style="width:52px;color:#2e9e5b">✓</td><td style="width:52px;color:#2e9e5b">✓</td></tr>` +
      `</tbody></table>`;
  });

  target.querySelector("#btn-open-repo")?.addEventListener("click", () => {
    api.openSystem("https://github.com/TaoLe-si/Pakpak");
  });
  target.querySelector("#btn-open-mitnc")?.addEventListener("click", () => {
    api.openSystem("https://github.com/the-shop/mitnc");
  });
}

// ---------------- Extract modal ----------------

export interface ExtractModalResult {
  destDir: string;
  folderMode: string | null;
  overwriteMode: string | null;
  password: string | null;
  openAfter: boolean;
}

export function showExtractModal(opts: {
  archiveLabel: string;
  defaultDest: string;
  settings: AppSettings;
  summaryText: string;
  encrypted: boolean;
}): Promise<ExtractModalResult | null> {
  const fm = opts.settings.folderMode;
  const om = opts.settings.overwriteMode;
  const needPwd = opts.encrypted;

  return openModal({
    title: "解压",
    width: 520,
    okText: "开始解压",
    bodyHtml: `
      <div class="summary-line" style="color:#4e4c49;font-weight:500">${escapeHtml(opts.summaryText)}</div>
      <div class="field">
        <label class="field-label">目标路径</label>
        <div class="input-group">
          <input class="input" id="ex-dest" type="text" value="${escapeHtml(opts.defaultDest)}" spellcheck="false" />
          <button class="btn" id="btn-ex-browse">浏览…</button>
        </div>
      </div>
      <div class="form-grid-2">
        <div class="field">
          <label class="field-label">文件夹选项</label>
          <select class="input" id="ex-folder-mode">
            <option value="settings">跟随设置（当前：${fm === "smart" ? "智能解压" : fm === "separate" ? "同名文件夹" : "直接释放"}）</option>
            <option value="smart">智能解压</option>
            <option value="separate">解压到同名文件夹</option>
            <option value="direct">直接释放到目标目录</option>
          </select>
        </div>
        <div class="field">
          <label class="field-label">覆盖方式</label>
          <select class="input" id="ex-overwrite">
            <option value="settings">跟随设置（当前：${om === "overwrite" ? "覆盖" : om === "skip" ? "跳过" : "自动重命名"}）</option>
            <option value="rename">自动重命名</option>
            <option value="overwrite">覆盖已有文件</option>
            <option value="skip">跳过已有文件</option>
          </select>
        </div>
      </div>
      <div class="field">
        <label class="field-label">密码 ${needPwd ? '<span style="color:#b55d44;font-size:11.5px">（此压缩包已加密）</span>' : '<span style="color:#888;font-size:11.5px">（可选）</span>'}</label>
        <div class="input-group">
          <input class="input" id="ex-pwd" type="password" placeholder="${needPwd ? "输入压缩包密码" : "未加密可留空"}" autocomplete="off" />
          <button class="btn pwd-toggle" type="button">显示</button>
        </div>
      </div>
      <div style="display:flex;align-items:center;gap:8px;margin-top:4px">
        <input type="checkbox" id="ex-open-after" style="accent-color:#b55d44" />
        <label for="ex-open-after" style="font-size:12.5px;cursor:pointer">解压完成后打开目标文件夹</label>
      </div>
    `,
    onMount(root) {
      root.querySelector("#btn-ex-browse")?.addEventListener("click", async () => {
        const cur = (root.querySelector("#ex-dest") as HTMLInputElement).value;
        const dir = await pickLocalFolder("选择解压目标位置");
        if (dir) (root.querySelector("#ex-dest") as HTMLInputElement).value = dir;
        void cur;
      });
      const pInp = root.querySelector("#ex-pwd") as HTMLInputElement;
      root.querySelector(".pwd-toggle")?.addEventListener("click", (e) => {
        pInp.type = pInp.type === "password" ? "text" : "password";
        (e.currentTarget as HTMLButtonElement).textContent = pInp.type === "password" ? "显示" : "隐藏";
      });
      if (needPwd) setTimeout(() => pInp.focus(), 50);
    },
    onOk(root) {
      const destDir = (root.querySelector("#ex-dest") as HTMLInputElement).value.trim();
      if (!destDir) return false;
      const fmSel = (root.querySelector("#ex-folder-mode") as HTMLSelectElement).value;
      const omSel = (root.querySelector("#ex-overwrite") as HTMLSelectElement).value;
      const pwd = (root.querySelector("#ex-pwd") as HTMLInputElement).value;
      const openAfter = (root.querySelector("#ex-open-after") as HTMLInputElement).checked;
      const out: ExtractModalResult = {
        destDir,
        folderMode: fmSel === "settings" ? null : fmSel,
        overwriteMode: omSel === "settings" ? null : omSel,
        password: pwd || null,
        openAfter,
      };
      return out;
    },
  }).then((v) => (v && typeof v === "object" && "destDir" in (v as object) ? (v as ExtractModalResult) : null));
}

// ---------------- Compress modal ----------------

interface CreateFmtSpec {
  id: string;
  label: string;
  ext: string;
  group: "常用归档" | "TAR / 容器归档" | "单文件压缩流（一次压一个文件）";
  pwd: boolean;
  hdr?: boolean;
  solid?: boolean;
  vol?: boolean;
  singleStream?: boolean;
}

const CREATE_FMTS: CreateFmtSpec[] = [
  { id: "7z", label: "7Z 压缩包（LZMA2，高压缩率）", ext: "7z", group: "常用归档", pwd: true, hdr: true, vol: true },
  { id: "zip", label: "ZIP 压缩包（兼容性好，AES-256 加密）", ext: "zip", group: "常用归档", pwd: true },
  { id: "rar", label: "RAR 5 压缩包（纯 Rust RAR 编码）", ext: "rar", group: "常用归档", pwd: true, hdr: true, solid: true, vol: true },
  { id: "rar4", label: "RAR 2.9 / RAR4 兼容压缩包", ext: "rar", group: "常用归档", pwd: true, hdr: true, solid: true, vol: true },
  { id: "tar", label: "TAR 未压缩归档 (.tar)", ext: "tar", group: "TAR / 容器归档", pwd: false },
  { id: "tar.gz", label: "TAR.GZ (.tar.gz / .tgz)", ext: "tar.gz", group: "TAR / 容器归档", pwd: false },
  { id: "tar.bz2", label: "TAR.BZ2 (.tar.bz2)", ext: "tar.bz2", group: "TAR / 容器归档", pwd: false },
  { id: "tar.xz", label: "TAR.XZ (.tar.xz)", ext: "tar.xz", group: "TAR / 容器归档", pwd: false },
  { id: "tar.zst", label: "TAR.ZST (.tar.zst)", ext: "tar.zst", group: "TAR / 容器归档", pwd: false },
  { id: "tar.lzma", label: "TAR.LZMA (.tar.lzma)", ext: "tar.lzma", group: "TAR / 容器归档", pwd: false },
  { id: "tar.lz", label: "TAR.LZ / Lzip (.tar.lz)", ext: "tar.lz", group: "TAR / 容器归档", pwd: false },
  { id: "tar.z", label: "TAR.Z / Unix compress (.tar.z)", ext: "tar.z", group: "TAR / 容器归档", pwd: false },
  { id: "tar.lz4", label: "TAR.LZ4 (.tar.lz4)", ext: "tar.lz4", group: "TAR / 容器归档", pwd: false },
  { id: "tar.br", label: "TAR.BR / Brotli (.tar.br)", ext: "tar.br", group: "TAR / 容器归档", pwd: false },
  { id: "cab", label: "CAB Cabinet（MSZIP）", ext: "cab", group: "TAR / 容器归档", pwd: false },
  { id: "cpio", label: "CPIO 归档 (.cpio)", ext: "cpio", group: "TAR / 容器归档", pwd: false },
  { id: "cpio.gz", label: "CPIO.GZ (.cpio.gz)", ext: "cpio.gz", group: "TAR / 容器归档", pwd: false },
  { id: "cpio.xz", label: "CPIO.XZ (.cpio.xz)", ext: "cpio.xz", group: "TAR / 容器归档", pwd: false },
  { id: "gz", label: "GZIP 单文件 (.gz)", ext: "gz", group: "单文件压缩流（一次压一个文件）", pwd: false, singleStream: true },
  { id: "bz2", label: "BZIP2 单文件 (.bz2)", ext: "bz2", group: "单文件压缩流（一次压一个文件）", pwd: false, singleStream: true },
  { id: "xz", label: "XZ / LZMA2 单文件 (.xz)", ext: "xz", group: "单文件压缩流（一次压一个文件）", pwd: false, singleStream: true },
  { id: "zst", label: "Zstandard 单文件 (.zst)", ext: "zst", group: "单文件压缩流（一次压一个文件）", pwd: false, singleStream: true },
  { id: "lzma", label: "LZMA-Alone 单文件 (.lzma)", ext: "lzma", group: "单文件压缩流（一次压一个文件）", pwd: false, singleStream: true },
  { id: "lz", label: "Lzip 单文件 (.lz)", ext: "lz", group: "单文件压缩流（一次压一个文件）", pwd: false, singleStream: true },
  { id: "lz4", label: "LZ4 单文件 (.lz4)", ext: "lz4", group: "单文件压缩流（一次压一个文件）", pwd: false, singleStream: true },
  { id: "br", label: "Brotli 单文件 (.br)", ext: "br", group: "单文件压缩流（一次压一个文件）", pwd: false, singleStream: true },
  { id: "z", label: "Unix compress 自研 LZW (.Z)", ext: "Z", group: "单文件压缩流（一次压一个文件）", pwd: false, singleStream: true },
];

export function replaceArchiveExtension(currentPath: string, newExt: string): string {
  const allExts = CREATE_FMTS.map((f) => f.ext).sort((a, b) => b.length - a.length);
  const m = currentPath.match(/[\\/][^\\/]+$/);
  const dirPart = m ? currentPath.slice(0, currentPath.length - m[0].length) : "";
  const fname = m ? m[0].slice(1) : currentPath || "新建压缩包";
  const lower = fname.toLowerCase();
  let stem = fname;
  for (const e of allExts) {
    if (lower.endsWith("." + e.toLowerCase())) {
      stem = fname.slice(0, fname.length - e.length - 1);
      break;
    }
  }
  if (lower.endsWith(".part1")) stem = stem.slice(0, -6);
  return (dirPart ? dirPart + "\\" : "") + stem + "." + newExt;
}

export function defaultCompressOutputPath(defaultDir: string, sources: string[], fmtSpec: CreateFmtSpec): string {
  let base = "Pakpak归档";
  if (sources.length === 1) {
    const p = sources[0].replace(/[\\/]+$/, "");
    const b = p.split(/[\\/]/).pop() || base;
    base = b.replace(/\.(tar\.gz|tar\.bz2|tar\.xz|tar\.zst|zip|7z|rar|tar|gz|bz2|xz|zst)$/i, "") || base;
  }
  const sep = defaultDir.includes("/") ? "/" : "\\";
  const cleanDir = defaultDir.replace(/[\\/]+$/, "");
  let output = `${cleanDir}${sep}${base}.${fmtSpec.ext}`;
  for (let i = 1; isSourcePath(output, sources); i++) {
    output = `${cleanDir}${sep}${base} (${i}).${fmtSpec.ext}`;
  }
  return output;
}

function isSourcePath(dest: string, sources: string[]): boolean {
  const key = (p: string) => p.replace(/\\/g, "/").replace(/\/+$/, "").toLowerCase();
  const target = key(dest);
  return sources.some((path) => key(path) === target);
}

export function showCompressModal(opts: {
  initialSources: string[];
  defaultDir: string;
  defaultFormat: string;
  settings: AppSettings;
}): Promise<CompressRequest | null> {
  let sources = Array.from(new Set(opts.initialSources));
  let currentFmtId = opts.defaultFormat || "7z";
  if (!CREATE_FMTS.some((f) => f.id === currentFmtId)) currentFmtId = "7z";
  let destPath = defaultCompressOutputPath(
    opts.defaultDir,
    sources,
    CREATE_FMTS.find((f) => f.id === currentFmtId)!,
  );

  const groups = Array.from(new Set(CREATE_FMTS.map((f) => f.group)));
  const formatOptionsHtml = groups
    .map(
      (g) =>
        `<optgroup label="${escapeHtml(g)}">` +
        CREATE_FMTS.filter((f) => f.group === g)
          .map((f) => `<option value="${f.id}">${escapeHtml(f.label)}</option>`)
          .join("") +
        `</optgroup>`,
    )
    .join("");

  return openModal({
    title: "新建压缩包",
    width: 580,
    okText: "开始压缩",
    bodyHtml: `
      <div class="field">
        <label class="field-label">压缩内容 <span class="field-hint" style="display:inline;margin-left:6px" id="cmp-src-count"></span></label>
        <div class="sources-list" id="cmp-sources-list"></div>
        <div style="display:flex;gap:8px">
          <button class="btn sm" id="cmp-add-files">${icon("plus", 13)} 添加文件</button>
          <button class="btn sm" id="cmp-add-folder">${icon("folderPlus", 13)} 添加文件夹</button>
          <span class="flex-spacer"></span>
          <button class="btn sm" id="cmp-clear-sources">清空列表</button>
        </div>
      </div>
      <div class="field">
        <label class="field-label">压缩格式</label>
        <select class="input" id="cmp-format">${formatOptionsHtml}</select>
      </div>
      <div class="field">
        <label class="field-label">保存到</label>
        <div class="input-group">
          <input class="input" id="cmp-dest" type="text" value="${escapeHtml(destPath)}" spellcheck="false" />
          <button class="btn" id="cmp-browse-save">另存为…</button>
        </div>
      </div>
      <div class="card-box" style="padding:10px 14px">
        <div class="field" id="cmp-level-field" style="margin-bottom:8px">
          <label class="field-label">压缩级别：<b id="cmp-level-val">5</b> <span id="cmp-level-hint" class="field-hint" style="display:inline;margin-left:8px"></span></label>
          <input type="range" id="cmp-level" min="0" max="9" step="1" value="${opts.settings.compressLevel}" />
        </div>
        <div class="form-grid-2" style="margin-top:6px">
          <div class="field" id="cmp-pwd-field">
            <label class="field-label">密码（可选，支持 AES / 原生加密）</label>
            <input class="input" id="cmp-pwd" type="password" placeholder="留空则不加密" autocomplete="off" />
          </div>
          <div class="field" id="cmp-pwd2-field">
            <label class="field-label">确认密码</label>
            <input class="input" id="cmp-pwd2" type="password" placeholder="再次输入密码" autocomplete="off" />
          </div>
        </div>
        <div id="cmp-pwd-err" style="color:#c42b1c;font-size:11.5px;margin-bottom:6px" class="hidden">两次输入的密码不一致</div>
        <div style="display:flex;flex-wrap:wrap;gap:14px;align-items:center;margin-top:4px;font-size:12px">
          <label style="display:flex;align-items:center;gap:6px;cursor:pointer" id="lbl-cmp-hdr"><input type="checkbox" id="cmp-hdr" ${opts.settings.encryptHeaders ? "checked" : ""} style="accent-color:#b55d44" /> 加密文件头</label>
          <label style="display:flex;align-items:center;gap:6px;cursor:pointer" id="lbl-cmp-solid"><input type="checkbox" id="cmp-solid" ${opts.settings.solidArchive ? "checked" : ""} style="accent-color:#b55d44" /> 固实压缩</label>
          <label style="display:flex;align-items:center;gap:6px" id="lbl-cmp-vol">分卷 MB <input class="input" id="cmp-vol" type="number" min="0" max="1048576" step="1" value="${opts.settings.volumeSizeMb}" style="width:86px;height:26px;display:inline-block" /></label>
        </div>
        <div id="cmp-path-err" class="field-hint hidden" style="color:#c42b1c">输出文件也是压缩来源，请更换保存路径。</div>
        <div id="cmp-vol-err" class="field-hint hidden" style="color:#c42b1c">分卷大小应为 0 至 1048576 的整数，0 表示不分卷。</div>
        <div id="cmp-single-hint" class="field-hint hidden" style="color:#b55d44">单文件压缩格式一次只能压缩一个普通文件（请保留 1 个文件来源）。</div>
      </div>
    `,
    onMount(root, _close, entry) {
      const listEl = root.querySelector("#cmp-sources-list") as HTMLDivElement;
      const fmtSel = root.querySelector("#cmp-format") as HTMLSelectElement;
      const destInp = root.querySelector("#cmp-dest") as HTMLInputElement;
      const okBtn = root.querySelector(".modal-ok") as HTMLButtonElement;
      const pwdInp = root.querySelector("#cmp-pwd") as HTMLInputElement;
      const pwd2Inp = root.querySelector("#cmp-pwd2") as HTMLInputElement;
      const volInp = root.querySelector("#cmp-vol") as HTMLInputElement;
      const hdrCb = root.querySelector("#cmp-hdr") as HTMLInputElement;
      const solidCb = root.querySelector("#cmp-solid") as HTMLInputElement;
      const lvlInp = root.querySelector("#cmp-level") as HTMLInputElement;

      fmtSel.value = currentFmtId;
      destInp.dataset.userEdited = "0";
      destInp.addEventListener("input", () => (destInp.dataset.userEdited = "1"));

      const spec = () => CREATE_FMTS.find((f) => f.id === fmtSel.value)!;

      const refreshUi = () => {
        const s = spec();
        const pwdSupported = s.pwd;
        pwdInp.disabled = !pwdSupported;
        pwd2Inp.disabled = !pwdSupported;
        (root.querySelector("#cmp-pwd-field") as HTMLElement).style.opacity = pwdSupported ? "1" : "0.45";
        (root.querySelector("#cmp-pwd2-field") as HTMLElement).style.opacity = pwdSupported ? "1" : "0.45";
        hdrCb.disabled = !s.hdr || !pwdInp.value;
        (root.querySelector("#lbl-cmp-hdr") as HTMLElement).style.opacity = hdrCb.disabled ? "0.4" : "1";
        solidCb.disabled = !s.solid;
        (root.querySelector("#lbl-cmp-solid") as HTMLElement).style.opacity = s.solid ? "1" : "0.4";
        volInp.disabled = !s.vol;
        (root.querySelector("#lbl-cmp-vol") as HTMLElement).style.opacity = s.vol ? "1" : "0.4";

        const lv = Number(lvlInp.value);
        (root.querySelector("#cmp-level-val") as HTMLElement).textContent = String(lv);
        (root.querySelector("#cmp-level-hint") as HTMLElement).textContent =
          lv === 0 ? "仅存储（最快）" : lv <= 3 ? "较快" : lv <= 6 ? "均衡" : "最高压缩率";

        listEl.innerHTML =
          sources.length === 0
            ? `<div style="padding:14px;text-align:center;color:#888;font-size:12px">尚未添加文件或文件夹，点击下方按钮添加，或直接拖拽文件到此窗口</div>`
            : sources
                .map(
                  (p, idx) =>
                    `<div class="source-row"><span class="source-path" title="${escapeHtml(p)}">${escapeHtml(p)}</span><button class="source-rm" data-rm="${idx}" title="移除">×</button></div>`,
                )
                .join("");
        (root.querySelector("#cmp-src-count") as HTMLElement).textContent = `（${sources.length} 项）`;
        listEl.querySelectorAll<HTMLButtonElement>("[data-rm]").forEach((b) => {
          b.addEventListener("click", () => {
            sources.splice(Number(b.dataset.rm), 1);
            refreshUi();
          });
        });

        const mismatch = pwdInp.value !== pwd2Inp.value;
        root.querySelector("#cmp-pwd-err")!.classList.toggle("hidden", !mismatch);
        const singleBad = !!s.singleStream && (sources.length !== 1 || sources[0]?.endsWith("\\"));
        root.querySelector("#cmp-single-hint")!.classList.toggle("hidden", !singleBad);
        const dest = destInp.value.trim();
        const pathBad = isSourcePath(dest.toLowerCase().endsWith("." + s.ext.toLowerCase())
          ? dest : replaceArchiveExtension(dest, s.ext), sources);
        const volBad = !volInp.validity.valid;
        root.querySelector("#cmp-path-err")!.classList.toggle("hidden", !pathBad);
        root.querySelector("#cmp-vol-err")!.classList.toggle("hidden", !volBad);
        okBtn.disabled = entry.busy || sources.length === 0 || mismatch || singleBad || !dest || pathBad || volBad;
      };

      volInp.addEventListener("input", refreshUi);
      lvlInp.addEventListener("input", refreshUi);
      pwdInp.addEventListener("input", refreshUi);
      pwd2Inp.addEventListener("input", refreshUi);
      destInp.addEventListener("input", refreshUi);

      fmtSel.addEventListener("change", () => {
        fmtSel.blur();
        const s = spec();
        destInp.value = destInp.dataset.userEdited === "1"
          ? replaceArchiveExtension(destInp.value, s.ext)
          : defaultCompressOutputPath(opts.defaultDir, sources, s);
        if (!s.pwd) {
          pwdInp.value = "";
          pwd2Inp.value = "";
        }
        refreshUi();
      });

      entry.addSources = (paths) => {
        for (const path of paths) if (!isSourcePath(path, sources)) sources.push(path);
        if (destInp.dataset.userEdited !== "1") {
          destInp.value = defaultCompressOutputPath(opts.defaultDir, sources, spec());
        }
        refreshUi();
      };
      root.querySelector("#cmp-add-files")?.addEventListener("click", async () => {
        entry.addSources?.(await pickLocalFiles());
      });
      root.querySelector("#cmp-add-folder")?.addEventListener("click", async () => {
        const d = await pickLocalFolder("选择要加入压缩包的文件夹");
        if (d) entry.addSources?.([d]);
      });
      root.querySelector("#cmp-clear-sources")?.addEventListener("click", () => {
        sources = [];
        refreshUi();
      });
      root.querySelector("#cmp-browse-save")?.addEventListener("click", async () => {
        const saved = await saveArchivePath(destInp.value);
        if (saved) {
          destInp.value = saved;
          destInp.dataset.userEdited = "1";
          refreshUi();
        }
      });

      refreshUi();
      destInp.addEventListener("change", refreshUi);
    },
    async onOk(root) {
      const fmtSel = root.querySelector("#cmp-format") as HTMLSelectElement;
      const spec = CREATE_FMTS.find((f) => f.id === fmtSel.value)!;
      let dest = (root.querySelector("#cmp-dest") as HTMLInputElement).value.trim();
      const lowerDest = dest.toLowerCase();
      if (!lowerDest.endsWith("." + spec.ext.toLowerCase())) {
        dest = replaceArchiveExtension(dest, spec.ext);
      }
      const pwd = spec.pwd ? (root.querySelector("#cmp-pwd") as HTMLInputElement).value : "";
      const lvl = Number((root.querySelector("#cmp-level") as HTMLInputElement).value);
      const hdr = !!pwd && !!spec.hdr && (root.querySelector("#cmp-hdr") as HTMLInputElement).checked;
      const solid = spec.solid ? (root.querySelector("#cmp-solid") as HTMLInputElement).checked : true;
      const vol = spec.vol ? Math.max(0, Number((root.querySelector("#cmp-vol") as HTMLInputElement).value) || 0) : 0;

      const req: CompressRequest = {
        sources: [...sources],
        confirmedOutputs: [],
        destPath: dest,
        format: spec.id,
        password: pwd,
        level: lvl,
        encryptHeaders: hdr,
        solid,
        volumeSizeMb: vol,
        taskId: genTaskId("compress"),
      };
      const existing = await api.compressionConflicts(req);
      if (existing.length) {
        const names = existing.slice(0, 4).map((file) => escapeHtml(file.path)).join("<br>");
        const more = existing.length > 4 ? `<br>另有 ${existing.length - 4} 个分卷` : "";
        const ok = await confirmAction(
          "覆盖已有压缩包？",
          `已有 ${existing.length} 个同名文件。确认覆盖后，原有内容将被替换。<div style="margin-top:8px;overflow-wrap:anywhere">${names}${more}</div>`,
          "确认覆盖",
          true,
        );
        if (!ok) return false;
        req.confirmedOutputs = existing;
      }
      return req;
    },
  }).then((v) => (v && typeof v === "object" && "destPath" in (v as object) ? (v as CompressRequest) : null));
}

// ---------------- Properties modal ----------------

export function showPropertiesModal(opts: {
  title: string;
  rows: [string, string][];
  tags?: string[];
}): Promise<unknown> {
  const tagsHtml = opts.tags?.length
    ? `<div class="tag-list" style="margin-bottom:10px">${opts.tags.map((t) => `<span class="mini-tag">${escapeHtml(t)}</span>`).join("")}</div>`
    : "";
  return openModal({
    title: opts.title,
    width: 500,
    okText: "关闭",
    cancelText: "取消",
    bodyHtml: `
      ${tagsHtml}
      <table class="meta-table">
        <tbody>
          ${opts.rows
            .map(([k, v]) => `<tr><td>${escapeHtml(k)}</td><td>${escapeHtml(v || "—")}</td></tr>`)
            .join("")}
        </tbody>
      </table>
    `,
    onMount(root, close) {
      // Hide redundant cancel button in properties modal, keep close
      (root.querySelector(".modal-cancel") as HTMLElement | null)?.classList.add("hidden");
      void close;
    },
  });
}
