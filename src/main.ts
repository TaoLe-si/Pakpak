import "./style.css";
import { openFluentSelectById } from "./select";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { api, errCode, errMessage, pickArchivesToOpen, pickLocalFiles } from "./api";
import {
  appLogo,
  driveIcon,
  fileIconFor,
  folderIcon,
  icon,
} from "./icons";
import {
  archiveTypeLabel,
  baseName,
  escapeHtml,
  fileTypeLabel,
  formatBytes,
  formatDateShort,
  formatSpeed,
  parentLocalPath,
} from "./format";
import {
  askPassword,
  confirmAction,
  defaultCompressOutputPath,
  genTaskId,
  hasOpenModals,
  promptText,
  showCompressModal,
  showExtractModal,
  showPropertiesModal,
  showSettingsModal,
} from "./modals";
import type {
  AppSettings,
  ArchiveInfo,
  ArchiveSessionView,
  CompressRequest,
  DriveInfo,
  EntryInfo,
  ExtractRequest,
  FormatInfo,
  LocalEntry,
  PendingAction,
  PreviewResult,
  TaskProgress,
} from "./types";

// ---------------- Global UI State ----------------

type TabKind = "home" | "local" | "archive";

interface TabState {
  id: string;
  kind: TabKind;
  title: string;
  localPath: string;
  localParent: string | null;
  totalCount: number;
  hiddenCount: number;
  archivePath: string;
  sessionId: string;
  password: string;
  archiveInfo: ArchiveInfo | null;
  entries: EntryInfo[];
  innerPrefix: string;
  localEntries: LocalEntry[];
  history: string[];
  historyIndex: number;
  selected: Set<string>;
  anchorKey: string | null;
  search: string;
  sortField: "name" | "modified" | "type" | "size";
  sortAsc: boolean;
  loading: boolean;
}

interface RowItem {
  key: string;
  name: string;
  isDir: boolean;
  size: number;
  packedSize: number;
  modified: string;
  modifiedTs: number;
  created: string;
  createdTs: number;
  typeLabel: string;
  iconHtml: string;
  isArchive: boolean;
  encrypted: boolean;
  isHidden: boolean;
  method: string;
  crc32: string;
  entry?: EntryInfo;
  local?: LocalEntry;
}

interface TaskUiState {
  id: string;
  title: string;
  phase: string;
  last: TaskProgress | null;
  startedAt: number;
  dismissed: boolean;
  hideTimer?: number;
}

const state = {
  tabs: [] as TabState[],
  activeTabId: "",
  settings: null as AppSettings | null,
  formats: [] as FormatInfo[],
  drives: [] as DriveInfo[],
  quickFolders: [] as DriveInfo[],
  userName: "用户",
  userProfile: "",
  compact: false,
  detailsPane: false,
  fileClipboard: { paths: [] as string[], cut: false },
  taskUi: new Map<string, TaskUiState>(),
  recentLimit: 8,
};

let loadingCounter = 0;
let previewRequestSeq = 0;
let currentDisplayRows: RowItem[] = [];
let rowIndexByKey = new Map<string, number>();

function el<T extends HTMLElement = HTMLElement>(id: string): T {
  return document.getElementById(id) as T;
}

function activeTab(): TabState {
  let t = state.tabs.find((x) => x.id === state.activeTabId);
  if (!t) {
    t = state.tabs[0];
  }
  return t;
}

function isArchiveExtName(name: string): boolean {
  const l = name.toLowerCase();
  if (l.endsWith(".exe")) return false;
  return /\.(zip|zipx|7z|rar|r00|tar|ova|tgz|tbz|tbz2|txz|tzst|tlz|tlzma|taz|gz|bz2|xz|zst|lzma|lz|lz4|br|z|cab|iso|lzh|lha|cpio|deb|rpm|xar|001|img|pkg|jar|apk|epub|xpi)$/.test(l) || l.endsWith(".tar.gz") || l.endsWith(".tar.bz2") || l.endsWith(".tar.xz") || l.endsWith(".tar.zst") || l.endsWith(".cpio.gz");
}

function archiveDisplayStem(fileName: string): string {
  const l = fileName.toLowerCase();
  for (const suf of [".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst", ".tar.lzma", ".tar.lz", ".7z.001", ".cpio.gz"]) {
    if (l.endsWith(suf)) return fileName.slice(0, -suf.length);
  }
  for (const suf of [".tgz", ".tbz2", ".zip", ".7z", ".rar", ".tar", ".gz", ".bz2", ".xz", ".zst", ".lzma", ".cab", ".iso", ".lzh", ".lha", ".cpio", ".deb", ".rpm", ".xar"]) {
    if (l.endsWith(suf)) return fileName.slice(0, -suf.length);
  }
  return fileName;
}

// ---------------- Toast & loading bar ----------------

export function toast(
  message: string,
  kind: "info" | "success" | "error" = "info",
  action?: { label: string; onClick: () => void },
  durationMs?: number,
): void {
  const root = el("toast-root");
  while (root.children.length >= 5) root.firstElementChild?.remove();
  const item = document.createElement("div");
  item.className = `toast ${kind}`;
  const ic = kind === "success" ? icon("checkCircle", 17) : kind === "error" ? icon("alert", 17) : icon("info", 17);
  item.innerHTML = `
    <span style="color:${kind === "success" ? "#2e9e5b" : kind === "error" ? "#c42b1c" : "#b55d44"};display:inline-flex">${ic}</span>
    <span style="flex:1;line-height:1.45;word-break:break-word">${escapeHtml(message)}</span>
    ${action ? `<button class="toast-action">${escapeHtml(action.label)}</button>` : ""}
    <button class="tb-btn tiny toast-x" title="关闭">${icon("x", 13)}</button>
  `;
  root.appendChild(item);
  const remove = () => item.remove();
  item.querySelector(".toast-x")?.addEventListener("click", remove);
  item.querySelector(".toast-action")?.addEventListener("click", () => {
    action?.onClick();
    remove();
  });
  const ms = durationMs ?? (kind === "error" ? 8000 : 4500);
  if (ms > 0) window.setTimeout(remove, ms);
}

function loadingStart(): void {
  loadingCounter++;
  el("top-loading-bar").classList.remove("hidden");
}

function loadingDone(): void {
  loadingCounter = Math.max(0, loadingCounter - 1);
  if (loadingCounter === 0) el("top-loading-bar").classList.add("hidden");
}

// ---------------- Tab & Navigation Core ----------------

function newTabId(): string {
  return "tab-" + Math.random().toString(36).slice(2, 9) + "-" + Date.now().toString(36);
}

function locOfTab(t: TabState): string {
  if (t.kind === "home") return "home";
  if (t.kind === "local") return "local:" + t.localPath;
  return `arc:${t.archivePath}|${t.innerPrefix}`;
}

function locLabel(loc: string): string {
  if (loc === "home") return "主页";
  if (loc.startsWith("local:")) return loc.slice(6);
  if (loc.startsWith("arc:")) {
    const rest = loc.slice(4);
    const [p, inner] = rest.split("|");
    return inner ? `${baseName(p)} → ${inner}` : p;
  }
  return loc;
}

function pushHistory(t: TabState): void {
  const loc = locOfTab(t);
  if (t.history[t.historyIndex] === loc) return;
  t.history = t.history.slice(0, t.historyIndex + 1);
  t.history.push(loc);
  if (t.history.length > 60) t.history.shift();
  t.historyIndex = t.history.length - 1;
}

function createHomeTab(): TabState {
  const t: TabState = {
    id: newTabId(),
    kind: "home",
    title: "主页",
    localPath: "",
    localParent: null,
    totalCount: 0,
    hiddenCount: 0,
    archivePath: "",
    sessionId: "",
    password: "",
    archiveInfo: null,
    entries: [],
    innerPrefix: "",
    localEntries: [],
    history: ["home"],
    historyIndex: 0,
    selected: new Set(),
    anchorKey: null,
    search: "",
    sortField: "name",
    sortAsc: true,
    loading: false,
  };
  return t;
}

async function applyLocation(t: TabState, loc: string): Promise<void> {
  if (loc === "home") {
    t.kind = "home";
    t.title = "主页";
    t.search = "";
    t.selected.clear();
    syncSearchBox();
    renderAll();
    return;
  }
  if (loc.startsWith("local:")) {
    await loadLocalIntoTab(t, loc.slice(6), false);
    return;
  }
  if (loc.startsWith("arc:")) {
    const rest = loc.slice(4);
    const sep = rest.lastIndexOf("|");
    const arcPath = sep >= 0 ? rest.slice(0, sep) : rest;
    const inner = sep >= 0 ? rest.slice(sep + 1) : "";
    // If same session still open, switch prefix locally
    if (t.kind === "archive" && t.archivePath.toLowerCase() === arcPath.toLowerCase() && t.sessionId) {
      t.innerPrefix = inner;
      t.selected.clear();
      t.search = "";
      syncSearchBox();
      renderAll();
      return;
    }
    await openArchiveFlow(arcPath, { targetTab: t, innerPrefix: inner });
  }
}

async function goBack(): Promise<void> {
  const t = activeTab();
  if (t.historyIndex > 0) {
    t.historyIndex--;
    await applyLocation(t, t.history[t.historyIndex]);
  }
}

async function goForward(): Promise<void> {
  const t = activeTab();
  if (t.historyIndex < t.history.length - 1) {
    t.historyIndex++;
    await applyLocation(t, t.history[t.historyIndex]);
  }
}

async function goUp(): Promise<void> {
  const t = activeTab();
  if (t.kind === "home") return;
  if (t.kind === "archive") {
    if (t.innerPrefix) {
      const parts = t.innerPrefix.split("/");
      parts.pop();
      t.innerPrefix = parts.join("/");
      t.selected.clear();
      t.search = "";
      pushHistory(t);
      syncSearchBox();
      renderAll();
    } else {
      const parent = parentLocalPath(t.archivePath);
      if (parent) await loadLocalIntoTab(t, parent, true);
    }
    return;
  }
  const p = t.localParent || parentLocalPath(t.localPath);
  if (p) await loadLocalIntoTab(t, p, true);
}

async function loadLocalIntoTab(t: TabState, path: string, push = true): Promise<void> {
  t.loading = true;
  loadingStart();
  try {
    const listing = await api.listDirectory(path);
    t.kind = "local";
    t.localPath = listing.path;
    t.localParent = listing.parent;
    t.localEntries = listing.entries;
    t.totalCount = listing.totalCount;
    t.hiddenCount = listing.hiddenCount;
    t.archiveInfo = null;
    t.entries = [];
    t.innerPrefix = "";
    t.selected.clear();
    t.anchorKey = null;
    t.search = "";
    // Determine title: drive root like E:\ stays E:\, otherwise folder name
    if (/^[A-Za-z]:[\\/]?$/.test(listing.path)) {
      t.title = listing.path.endsWith("\\") ? listing.path : listing.path + "\\";
    } else {
      t.title = baseName(listing.path) || listing.path;
    }
    if (push) pushHistory(t);
    syncSearchBox();
    renderAll();
  } catch (e) {
    toast(errMessage(e), "error");
  } finally {
    t.loading = false;
    loadingDone();
  }
}

function navigateLocalInActive(path: string, newTab = false): void {
  if (newTab) {
    const t = createHomeTab();
    state.tabs.push(t);
    state.activeTabId = t.id;
    void loadLocalIntoTab(t, path, true);
  } else {
    const t = activeTab();
    void loadLocalIntoTab(t, path, true);
  }
}

async function openArchiveFlow(
  path: string,
  opts?: {
    targetTab?: TabState | null;
    forceNewTab?: boolean;
    reuseHome?: boolean;
    password?: string | null;
    innerPrefix?: string;
    selectInTab?: boolean;
  },
): Promise<boolean> {
  if (opts?.selectInTab !== false && !opts?.targetTab) {
    // Reuse existing open tab of same archive if not explicitly forced new
    const existing = state.tabs.find(
      (t) => t.kind === "archive" && t.archivePath.toLowerCase() === path.toLowerCase() && !opts?.forceNewTab,
    );
    if (existing && !opts?.targetTab) {
      state.activeTabId = existing.id;
      if (opts?.innerPrefix !== undefined) {
        existing.innerPrefix = opts.innerPrefix;
        existing.selected.clear();
      }
      renderAll();
      return true;
    }
  }

  let t: TabState;
  if (opts?.targetTab) {
    t = opts.targetTab;
  } else if (opts?.reuseHome) {
    const cur = activeTab();
    if (cur && cur.kind === "home") t = cur;
    else {
      t = createHomeTab();
      state.tabs.push(t);
    }
  } else if (opts?.forceNewTab === false) {
    t = activeTab();
  } else {
    t = createHomeTab();
    state.tabs.push(t);
  }

  state.activeTabId = t.id;
  t.loading = true;
  renderTabs();
  loadingStart();

  let pwd: string | null = opts?.password ?? null;
  let hint = "";
  let succeeded = false;

  try {
    while (true) {
      try {
        const view = await api.openArchive(path, pwd);
        t.kind = "archive";
        t.archivePath = view.info.path;
        t.sessionId = view.sessionId;
        t.password = pwd || "";
        t.archiveInfo = view.info;
        t.entries = view.entries;
        t.innerPrefix = opts?.innerPrefix ?? "";
        t.selected.clear();
        t.anchorKey = null;
        t.search = "";
        t.title = archiveDisplayStem(view.info.fileName) || view.info.fileName;
        pushHistory(t);
        succeeded = true;
        break;
      } catch (e) {
        const code = errCode(e);
        const msg = errMessage(e);
        const isPwd =
          code === "PASSWORD_REQUIRED" ||
          code === "BAD_PASSWORD" ||
          code === "BAD_PASSWORD_OR_CORRUPT" ||
          code === "CHECKSUM_MISMATCH" ||
          msg.includes("密码") ||
          msg.toLowerCase().includes("password");
        if (!isPwd) {
          toast(msg, "error");
          // Clean up newly created empty archive tab on failure
          if (t.kind !== "archive" && t.history.length <= 1) {
            closeTabById(t.id, true);
          }
          break;
        }
        const errHint =
          pwd !== null && pwd !== ""
            ? hint || "密码错误，请重新输入"
            : "此压缩包受密码保护";
        hint = errHint;
        const entered = await askPassword(baseName(path), pwd !== null ? hint : "");
        if (entered === null) {
          if (t.kind !== "archive" && t.history.length <= 1) {
            closeTabById(t.id, true);
          }
          break;
        }
        pwd = entered;
        hint = "密码错误，请重新输入";
      }
    }
  } finally {
    t.loading = false;
    loadingDone();
    syncSearchBox();
    renderAll();
  }
  return succeeded;
}

function closeTabById(id: string, silent = false): void {
  const idx = state.tabs.findIndex((t) => t.id === id);
  if (idx < 0) return;
  state.tabs.splice(idx, 1);
  if (state.tabs.length === 0) {
    const nt = createHomeTab();
    state.tabs.push(nt);
  }
  void silent;
  if (!state.tabs.some((t) => t.id === state.activeTabId)) {
    const next = state.tabs[Math.min(idx, state.tabs.length - 1)];
    if (next) state.activeTabId = next.id;
  }
  renderAll();
}

// ---------------- Rendering ----------------

function initStaticIcons(): void {
  el("title-logo").innerHTML = appLogo(24);
  el("btn-nav-back").innerHTML = icon("back", 17);
  el("btn-nav-fwd").innerHTML = icon("forward", 17);
  el("btn-title-up").innerHTML = icon("up", 16);
  el("btn-title-refresh").innerHTML = icon("refresh", 16);
  el("btn-edit-path").innerHTML = icon("edit", 16);
  el("search-ic").innerHTML = icon("search", 14);
  el("btn-search-clear").innerHTML = icon("x", 13);
  el("btn-history-btn").innerHTML = icon("history", 16);
  el("win-min").innerHTML = icon("minus", 16);
  el("win-max").innerHTML = icon("maximize", 14);
  el("win-close").innerHTML = icon("x", 16);
  el("btn-new-tab").innerHTML = icon("plus", 16);
  el("btn-pane-top").innerHTML = icon("panelRight", 16);

  el("side-home").innerHTML = `${icon("home", 17)}<span>主页</span>`;
  el("side-fav-title").innerHTML = `${icon("bookmark", 15)}<span>收藏夹</span>`;
  el("side-pc-title").innerHTML = `${icon("monitor", 15)}<span>此电脑</span>`;
  el("side-network").innerHTML = `${icon("globe", 17)}<span>网络</span>`;
  el("btn-about-dl").innerHTML = icon("download", 15);
  el("btn-settings-side").innerHTML = icon("settings", 17);
  el("btn-plus-side").innerHTML = icon("plus", 16);
  el("btn-pkg-side").innerHTML = icon("package", 16);
  el("btn-trash-side").innerHTML = icon("trash", 16);

  el("btn-up").innerHTML = icon("up", 16);
  el("addr-chev").innerHTML = icon("chevronRight", 14);
  el("btn-addr-drop").innerHTML = icon("chevronDown", 14);
  el("addr-open-archive").innerHTML = icon("openFolder", 17);
  el("addr-new-archive").innerHTML = icon("newArchive", 17);
  el("addr-settings").innerHTML = icon("sliders", 17);

  el("tool-new-folder").innerHTML = icon("folderPlus", 17);
  el("tool-cut").innerHTML = icon("cut", 17);
  el("tool-copy-file").innerHTML = icon("copy", 17);
  el("tool-paste").innerHTML = icon("clipboard", 17);
  el("tool-rename").innerHTML = icon("edit", 17);
  el("tool-delete").innerHTML = icon("trash", 17);
  el("tool-extract").innerHTML = icon("extract", 17);
  el("tool-extract-here").innerHTML = icon("extractHere", 17);
  el("tool-add-archive").innerHTML = icon("addBox", 17);
  el("tool-test").innerHTML = icon("shieldCheck", 17);
  el("tool-lock").innerHTML = icon("lock", 17);
  el("tool-sort").innerHTML = icon("sort", 17);
  el("tool-view").innerHTML = icon("viewList", 17);
  el("tool-more").innerHTML = icon("more", 18);
  el("tool-details-pane").innerHTML = icon("panelRight", 17);

  el("status-bm").innerHTML = icon("bookmark", 15);
  el("drop-ic").innerHTML = icon("package", 56);
}

function renderTabs(): void {
  const strip = el("tabs-strip");
  strip.innerHTML = state.tabs
    .map((t) => {
      const active = t.id === state.activeTabId;
      let icHtml = icon("home", 15);
      if (t.kind === "local") icHtml = t.localPath.length <= 4 ? driveIcon(16) : folderIcon(16);
      else if (t.kind === "archive") icHtml = fileIconFor("zip", false, true, 16);
      return `<div class="tab ${active ? "active" : ""}" data-tab-id="${t.id}" title="${escapeHtml(t.kind === "local" ? t.localPath : t.kind === "archive" ? t.archivePath : "主页")}">
        ${icHtml}
        <span class="tab-title">${escapeHtml(t.title)}</span>
        <span class="tab-close" data-close-tab="${t.id}" title="关闭标签页">${icon("x", 12)}</span>
      </div>`;
    })
    .join("");
}

function renderQuickCards(): void {
  const defs = [
    { key: "桌面", ic: '<svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#3b82d6" stroke-width="1.6"><rect x="3" y="4" width="18" height="12" rx="1.5" fill="#e3effe"/><path d="M8 20h8M12 16v4"/></svg>' },
    { key: "下载", ic: '<svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#2f9e5b" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M12 4v12m-5-5 5 5 5-5"/><path d="M5 20h14"/></svg>' },
    { key: "文档", ic: '<svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#3b82d6" stroke-width="1.5"><path d="M6 3h8l4 4v14H6z" fill="#e3effe"/><path d="M14 3v4h4M9 12h6M9 15h6"/></svg>' },
    { key: "图片", ic: '<svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#9b59b6" stroke-width="1.5"><rect x="3" y="4" width="18" height="16" rx="2" fill="#f3e8fb"/><circle cx="8.5" cy="9" r="1.5" fill="#9b59b6"/><path d="m21 15-5-5L5 20"/></svg>' },
  ];
  el("quick-grid").innerHTML = defs
    .map((d) => {
      const found = state.quickFolders.find((q) => q.label === d.key);
      return `<button class="quick-card" data-quick="${escapeHtml(d.key)}" data-path="${escapeHtml(found?.path || "")}" title="${escapeHtml(found?.path || d.key)}">
        ${d.ic}<span>${d.key}</span>
      </button>`;
    })
    .join("");
}

function driveLabel(d: DriveInfo): string {
  if (d.driveType === "cdrom") return d.label ? `${d.label} (${d.path.slice(0, 2)})` : `DVD 驱动器 (${d.path.slice(0, 2)})`;
  if (d.label) return `${d.label} (${d.path.slice(0, 2)})`;
  if (d.path.toUpperCase() === "C:\\") return `系统 (${d.path.slice(0, 2)})`;
  return `本地磁盘 (${d.path.slice(0, 2)})`;
}

function isPathInsideDrive(localPath: string, driveRoot: string): boolean {
  const lp = localPath.replace(/\//g, "\\").toLowerCase();
  const dr = driveRoot.replace(/\//g, "\\").toLowerCase();
  return lp.startsWith(dr.endsWith("\\") ? dr : dr + "\\") || lp === dr.replace(/\\$/, "");
}

function renderSidebar(): void {
  const t = activeTab();
  el("side-home").classList.toggle("selected", t.kind === "home");

  const userHtml = `<button class="side-item" data-open-local="${escapeHtml(state.userProfile)}" title="${escapeHtml(state.userProfile)}">
      ${icon("chevronRight", 13)}
      <span style="color:#7a55c7;display:inline-flex">${icon("user", 16)}</span>
      <span class="grow">${escapeHtml(state.userName)}</span>
    </button>`;

  const drivesHtml = state.drives
    .map((d) => {
      const sel = t.kind === "local" && isPathInsideDrive(t.localPath, d.path);
      const usedPct = d.totalBytes > 0 ? Math.min(100, Math.max(0, ((d.totalBytes - d.freeBytes) / d.totalBytes) * 100)) : 0;
      const freeTxt = d.totalBytes > 0 ? formatBytes(d.freeBytes).replace(".0 ", " ") : "";
      return `<div class="side-item drive-item ${sel ? "selected" : ""}" data-open-local="${escapeHtml(d.path)}" title="${escapeHtml(d.path)}（可用 ${formatBytes(d.freeBytes)} / 共 ${formatBytes(d.totalBytes)}）">
        <div class="drive-line">
          ${icon("chevronRight", 12)}
          ${driveIcon(18)}
          <span class="drive-name">${escapeHtml(driveLabel(d))}</span>
          <span class="drive-free">${escapeHtml(freeTxt)}</span>
        </div>
        ${d.totalBytes > 0 ? `<div class="capacity-bar"><div style="width:${usedPct.toFixed(1)}%"></div></div>` : ""}
      </div>`;
    })
    .join("");

  const allPcHtml = `<button class="side-item" id="side-all-drives-btn" title="查看全部驱动器">
      ${icon("monitor", 16)}<span class="grow">此电脑全部驱动器</span>
    </button>`;

  el("side-locations").innerHTML = userHtml + drivesHtml + allPcHtml;

  const s = state.settings;
  const recent = (s?.recentArchives || []).slice(0, state.recentLimit);
  el("side-recent").innerHTML =
    recent.length === 0
      ? `<div style="padding:4px 10px;font-size:11.5px;color:#8a8783">暂无记录</div>`
      : recent
          .map(
            (p) =>
              `<button class="side-item recent-item" data-recent-path="${escapeHtml(p)}" title="${escapeHtml(p)}">
                ${fileIconFor(p.split(".").pop() || "zip", false, true, 16)}
                <span class="grow">${escapeHtml(baseName(p))}</span>
              </button>`,
          )
          .join("");

  (el("side-locations").querySelector("#side-all-drives-btn") as HTMLElement | null)?.addEventListener("click", () => {
    const th = activeTab();
    th.kind = "home";
    th.title = "主页";
    pushHistory(th);
    renderAll();
  });
}

function renderBreadcrumb(): void {
  const t = activeTab();
  const bc = el("breadcrumb");
  let html = "";

  const sep = `<span class="crumb-sep">${icon("chevronRight", 12)}</span>`;

  if (t.kind === "home") {
    html = `<span class="crumb" data-crumb-home="1">${icon("home", 14)}<span style="margin-left:4px">主页</span></span>`;
  } else if (t.kind === "local") {
    html += `<span class="crumb" data-crumb-home="1" title="主页 / 此电脑">此电脑</span>${sep}`;
    const norm = t.localPath.replace(/\//g, "\\");
    const rootM = norm.match(/^[A-Za-z]:\\/);
    if (rootM) {
      const rootPath = rootM[0];
      html += `<span class="crumb" data-local-target="${escapeHtml(rootPath)}" title="${escapeHtml(rootPath)}">${escapeHtml(rootPath.slice(0, 2))}</span>`;
      const rest = norm.slice(3).split("\\").filter(Boolean);
      let acc = rootPath;
      for (const part of rest) {
        acc = acc.endsWith("\\") ? acc + part : acc + "\\" + part;
        html += `${sep}<span class="crumb" data-local-target="${escapeHtml(acc)}" title="${escapeHtml(acc)}">${escapeHtml(part)}</span>`;
      }
    } else {
      html += `<span class="crumb" data-local-target="${escapeHtml(t.localPath)}">${escapeHtml(t.localPath)}</span>`;
    }
  } else {
    const name = t.archiveInfo?.fileName || baseName(t.archivePath);
    html += `<span class="crumb" data-arc-root="1" title="${escapeHtml(t.archivePath)}">${fileIconFor(name.split(".").pop() || "zip", false, true, 15)}<span style="margin-left:4px">${escapeHtml(name)}</span></span>`;
    if (t.innerPrefix) {
      const parts = t.innerPrefix.split("/");
      let acc = "";
      for (const p of parts) {
        acc = acc ? acc + "/" + p : p;
        html += `${sep}<span class="crumb" data-arc-prefix="${escapeHtml(acc)}">${escapeHtml(p)}</span>`;
      }
    }
  }
  bc.innerHTML = html;
}

function buildDisplayRows(): { rows: RowItem[]; totalInScope: number; hiddenInScope: number } {
  const t = activeTab();
  const showHidden = state.settings?.showHidden ?? false;
  const q = t.search.trim().toLowerCase();

  let rows: RowItem[] = [];
  let totalInScope = 0;
  let hiddenInScope = 0;

  if (t.kind === "archive") {
    for (const e of t.entries) {
      let rel = "";
      if (q) {
        // Recursive search within current inner folder
        if (t.innerPrefix && !(e.path.startsWith(t.innerPrefix + "/"))) continue;
        rel = t.innerPrefix ? e.path.slice(t.innerPrefix.length + 1) : e.path;
      } else {
        if (t.innerPrefix) {
          if (!e.path.startsWith(t.innerPrefix + "/")) continue;
          rel = e.path.slice(t.innerPrefix.length + 1);
        } else {
          rel = e.path;
        }
        if (rel.includes("/")) continue; // only direct children
      }
      if (!rel) continue;
      totalInScope++;
      if (e.isHidden) hiddenInScope++;
      if (!showHidden && e.isHidden) continue;

      const labelForType = archiveTypeLabel(e);
      rows.push({
        key: e.path,
        name: q ? rel : e.name || rel.split("/").pop() || rel,
        isDir: e.isDir,
        size: e.size,
        packedSize: e.packedSize,
        modified: e.modified,
        modifiedTs: e.modifiedTs,
        created: "",
        createdTs: 0,
        typeLabel: labelForType,
        iconHtml: fileIconFor(e.name.split(".").pop() || "", e.isDir, !e.isDir && isArchiveExtName(e.name), 20),
        isArchive: !e.isDir && isArchiveExtName(e.name),
        encrypted: e.encrypted,
        isHidden: e.isHidden,
        method: e.method,
        crc32: e.crc32,
        entry: e,
      });
    }
  } else if (t.kind === "local") {
    for (const l of t.localEntries) {
      totalInScope++;
      if (l.isHidden) hiddenInScope++;
      if (!showHidden && l.isHidden) continue;
      if (q && !l.name.toLowerCase().includes(q)) continue;
      rows.push({
        key: l.path,
        name: l.name,
        isDir: l.isDir,
        size: l.size,
        packedSize: l.size,
        modified: l.modified,
        modifiedTs: l.modifiedTs,
        created: l.created,
        createdTs: l.createdTs,
        typeLabel: fileTypeLabel(l.name, l.extension, l.isDir, l.isArchive),
        iconHtml: fileIconFor(l.extension, l.isDir, l.isArchive, 20),
        isArchive: l.isArchive,
        encrypted: false,
        isHidden: l.isHidden,
        method: "",
        crc32: "",
        local: l,
      });
    }
    totalInScope = t.totalCount || totalInScope;
    hiddenInScope = t.hiddenCount || hiddenInScope;
    // Re-filter local rows by query (after counts set)
    if (q) {
      // Already filtered in loop
    }
  }

  // Filtered count differs when search or hidden filtering applied
  const mult = t.sortAsc ? 1 : -1;
  rows.sort((a, b) => {
    if (a.isDir !== b.isDir) return a.isDir ? -1 : 1;
    let cmp = 0;
    switch (t.sortField) {
      case "size":
        cmp = a.size - b.size || a.name.localeCompare(b.name, "zh-CN", { numeric: true });
        break;
      case "modified":
        cmp = (a.modifiedTs || 0) - (b.modifiedTs || 0) || a.name.localeCompare(b.name, "zh-CN", { numeric: true });
        break;
      case "type":
        cmp = a.typeLabel.localeCompare(b.typeLabel, "zh-CN") || a.name.localeCompare(b.name, "zh-CN", { numeric: true });
        break;
      default:
        cmp = a.name.localeCompare(b.name, "zh-CN", { numeric: true, sensitivity: "base" });
    }
    return cmp * mult;
  });

  return { rows, totalInScope, hiddenInScope };
}

function renderColumnHeaders(): void {
  const t = activeTab();
  const headers = el("column-headers");
  headers.classList.toggle("compact-cols", state.compact);
  headers.querySelectorAll<HTMLElement>(".col-h[data-sort]").forEach((h) => {
    const field = h.dataset.sort as TabState["sortField"];
    const active = t.sortField === field;
    h.classList.toggle("sorted", active);
    const baseLabels: Record<string, string> = {
      name: "名称",
      modified: "修改日期",
      type: "类型",
      size: "大小",
    };
    const caret = active ? (t.sortAsc ? "↑" : "↓") : field === "size" ? "⌄" : "";
    h.innerHTML = `${escapeHtml(baseLabels[field] || "")} ${caret ? `<span class="sort-caret">${caret}</span>` : ""}`;
  });
}

function renderRowsWindow(resetScroll = false): void {
  const t = activeTab();
  const isHome = t.kind === "home";
  el("column-headers").classList.toggle("hidden", isHome);
  el("list-viewport").classList.toggle("hidden", isHome);
  el("home-view").classList.toggle("hidden", !isHome);

  if (isHome) {
    renderHomeView();
    renderStatusBar(0, 0, 0);
    renderDetailsPane();
    return;
  }

  renderColumnHeaders();
  const { rows, totalInScope, hiddenInScope } = buildDisplayRows();
  currentDisplayRows = rows;
  rowIndexByKey = new Map(rows.map((r, i) => [r.key, i]));

  const viewport = el("list-viewport");
  if (resetScroll) viewport.scrollTop = 0;
  const rowH = state.compact ? 30 : 38;
  el("app-window").style.setProperty("--row-h", rowH + "px");
  const spacer = el("list-spacer");
  spacer.style.height = rows.length * rowH + "px";
  spacer.style.minWidth = state.compact ? "660px" : "720px";

  renderVisibleSlice();

  const empty = el("empty-state");
  if (rows.length === 0) {
    empty.classList.remove("hidden");
    empty.innerHTML = `
      <div style="opacity:.65">${folderIcon(44)}</div>
      <h3>${t.search ? "没有匹配的项目" : t.kind === "archive" ? "此归档目录为空" : "此文件夹为空"}</h3>
      <div style="font-size:12px">${t.kind === "archive" ? "可点击「解压」将内容释放到本地目录" : "可通过地址栏输入路径或左侧快速入口浏览"}</div>
    `;
  } else {
    empty.classList.add("hidden");
  }

  // Status count
  el("status-count").textContent = `${t.search ? rows.length : totalInScope} 个项目 · ${hiddenInScope} 个隐藏项`;
  renderStatusBar(totalInScope, hiddenInScope, rows.length);
  renderDetailsPane();
  renderToolbarState();
}

function renderVisibleSlice(): void {
  const t = activeTab();
  if (t.kind === "home") return;
  const viewport = el("list-viewport");
  const rowH = state.compact ? 30 : 38;
  const total = currentDisplayRows.length;
  const start = Math.max(0, Math.floor(viewport.scrollTop / rowH) - 12);
  const end = Math.min(total, Math.ceil((viewport.scrollTop + viewport.clientHeight) / rowH) + 12);

  let html = "";
  for (let i = start; i < end; i++) {
    const r = currentDisplayRows[i];
    const sel = t.selected.has(r.key);
    const lockBadge = r.encrypted
      ? `<span class="enc-badge" title="加密项目">${icon("lock", 12)}</span>`
      : "";
    const statusIc = r.encrypted
      ? `<span class="enc-badge">${icon("lock", 13)}</span>`
      : `<span class="green-check" title="正常">${icon("checkCircle", 14)}</span>`;
    html += `<div class="file-row ${sel ? "selected" : ""}" data-key="${escapeHtml(r.key)}" style="top:${i * rowH}px" title="${escapeHtml(r.name)}">
      <div class="cell-name">${r.iconHtml}<span class="cell-name-text">${escapeHtml(r.name)}</span>${lockBadge}</div>
      <div class="cell-status">${statusIc}</div>
      <div class="cell-mod">${escapeHtml(formatDateShort(r.modified, r.modifiedTs))}</div>
      <div class="cell-type">${escapeHtml(r.typeLabel)}</div>
      <div class="cell-size">${r.isDir ? "" : escapeHtml(formatBytes(r.size))}</div>
    </div>`;
  }
  el("list-rows").innerHTML = html;
}

function refreshSelectionClasses(): void {
  const t = activeTab();
  el("list-rows").querySelectorAll<HTMLElement>(".file-row").forEach((rowEl) => {
    rowEl.classList.toggle("selected", t.selected.has(rowEl.dataset.key || ""));
  });
  renderStatusBarSelectionOnly();
  renderDetailsPane();
  renderToolbarState();
}

function renderStatusBar(totalInScope = 0, hiddenInScope = 0, filteredCount = 0): void {
  if (activeTab().kind !== "home") {
    el("status-count").textContent = `${activeTab().search ? filteredCount : totalInScope} 个项目 · ${hiddenInScope} 个隐藏项`;
  } else {
    el("status-count").textContent = `${state.drives.length} 个驱动器 · ${(state.settings?.recentArchives || []).length} 个最近记录`;
  }
  renderStatusBarSelectionOnly();
  const enc = state.settings?.zipEncoding || "auto";
  const encLabels: Record<string, string> = {
    auto: "编码：自动",
    gbk: "编码：GBK",
    utf8: "编码：UTF-8",
    big5: "编码：Big5",
    shift_jis: "编码：Shift-JIS",
    euc_kr: "编码：EUC-KR",
    cp437: "编码：CP437",
  };
  const encEl = el("status-encoding");
  encEl.textContent = activeTab().kind === "archive" ? `${encLabels[enc] || enc}（点击切换）` : "";
  encEl.style.cursor = activeTab().kind === "archive" ? "pointer" : "default";
}

function renderStatusBarSelectionOnly(): void {
  const t = activeTab();
  const sel = t.selected;
  const countEl = el("status-selection");
  const divEl = el("status-divider");
  if (sel.size === 0 || t.kind === "home") {
    countEl.textContent = "";
    divEl.classList.add("hidden");
    return;
  }
  divEl.classList.remove("hidden");
  const selRows = currentDisplayRows.filter((r) => sel.has(r.key));
  const sumSize = selRows.reduce((acc, r) => acc + (r.isDir ? 0 : r.size), 0);
  let text = `已选择 ${sel.size} 个 · ${formatBytes(sumSize)}`;
  if (sel.size === 1 && selRows.length === 1) {
    const r = selRows[0];
    if (r.modified) text += ` · 修改于 ${formatDateShort(r.modified, r.modifiedTs)}`;
    if (r.created) text += ` · 创建于 ${formatDateShort(r.created, r.createdTs)}`;
  }
  countEl.textContent = text;
}

function renderHomeView(): void {
  const hv = el("home-view");
  const s = state.settings;
  const recent = (s?.recentArchives || []).slice(0, 8);

  const quickEntries = [
    ...state.quickFolders.map((q) => ({ label: q.label, path: q.path, sub: q.path, ic: folderIcon(24) })),
    ...state.drives.slice(0, 4).map((d) => ({
      label: driveLabel(d),
      path: d.path,
      sub: d.totalBytes > 0 ? `可用 ${formatBytes(d.freeBytes)}` : "驱动器",
      ic: driveIcon(24),
    })),
  ];

  const fmtGroups = new Map<string, FormatInfo[]>();
  for (const f of state.formats) {
    if (!fmtGroups.has(f.group)) fmtGroups.set(f.group, []);
    fmtGroups.get(f.group)!.push(f);
  }

  hv.innerHTML = `
    <div class="home-hero">
      <div style="flex-shrink:0">${appLogo(68)}</div>
      <div class="home-hero-text">
        <h1>Pakpak</h1>
        <p>纯 Rust 算法实现的本地解压与压缩工具 · 所有解码器编译在同一进程内运行</p>
        <div class="hero-actions">
          <button class="btn primary" data-home-act="open">打开压缩包</button>
          <button class="btn" data-home-act="compress">新建压缩包</button>
          <button class="btn" data-home-act="default-open">设为默认压缩工具</button>
          <button class="btn" data-home-act="assoc">后缀名关联设置</button>
          <button class="btn ghost" data-home-act="settings">设置</button>
        </div>
      </div>
    </div>

    <div class="home-section-h">常用位置 <span class="sub">点击直接浏览，或拖拽压缩包到窗口打开</span></div>
    <div class="home-quick-grid">
      ${quickEntries
        .map(
          (q) =>
            `<button class="home-q-card" data-home-open-local="${escapeHtml(q.path)}" title="${escapeHtml(q.path)}">
              ${q.ic}
              <div style="min-width:0"><div class="q-title">${escapeHtml(q.label)}</div><div class="q-sub">${escapeHtml(q.sub)}</div></div>
            </button>`,
        )
        .join("")}
    </div>

    <div class="home-section-h">最近打开的压缩包
      ${recent.length ? `<span class="sub"><button class="mini-link" data-home-act="clear-recent">清空记录</button></span>` : ""}
    </div>
    <div class="recent-table-wrap">
      <div class="recent-row-h"><span>名称</span><span>格式提示</span><span>操作</span></div>
      ${
        recent.length === 0
          ? `<div style="padding:18px;text-align:center;color:#888;font-size:12px">还没有最近打开记录，点击上方「打开压缩包」试试，或在本地文件夹中双击 .zip / .rar / .7z</div>`
          : recent
              .map((p) => {
                const ext = p.split(".").pop()?.toUpperCase() || "ARCHIVE";
                return `<div class="recent-row" data-home-open-archive="${escapeHtml(p)}">
                  <div style="min-width:0">
                    <div style="display:flex;align-items:center;gap:8px;font-weight:500;color:#222">${fileIconFor(ext, false, true, 18)}<span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${escapeHtml(baseName(p))}</span></div>
                    <div class="recent-path-sub">${escapeHtml(p)}</div>
                  </div>
                  <span style="color:#666">${escapeHtml(ext)} 归档</span>
                  <span style="color:#b55d44;font-size:12px;font-weight:500">打开 ›</span>
                </div>`;
              })
              .join("")
      }
    </div>

    <div class="home-section-h">内置格式支持 <span class="sub">解压与创建能力均来自进程内 Rust 算法</span></div>
    ${Array.from(fmtGroups.entries())
      .map(
        ([g, list]) =>
          `<div style="font-size:12px;color:#666;margin:10px 0 6px 0;font-weight:500">${escapeHtml(g)}</div>
           <div class="format-chips">${list
             .map(
               (f) =>
                 `<span class="fmt-chip" title="${escapeHtml(f.description)}"><b>${escapeHtml(f.name)}</b> ${escapeHtml(f.exts.slice(0, 3).map((e) => "." + e).join(" "))}${f.canCreate ? " · 可创建" : ""}</span>`,
             )
             .join("")}</div>`,
      )
      .join("")}
  `;
}

function renderDetailsPane(): void {
  const pane = el("details-pane");
  pane.classList.toggle("hidden", !state.detailsPane);
  el("tool-details-pane").classList.toggle("active-btn", state.detailsPane);
  el("btn-pane-top").classList.toggle("active-btn", state.detailsPane);
  if (!state.detailsPane) return;

  const t = activeTab();
  const bodyHtmlPlaceholder = `<div class="details-head"><span>详细信息</span><button class="tb-btn tiny" id="details-close-btn">${icon("x", 14)}</button></div>`;

  const selRows = currentDisplayRows.filter((r) => t.selected.has(r.key));
  let content = "";

  if (t.kind === "archive" && t.archiveInfo) {
    const a = t.archiveInfo;
    if (selRows.length === 1 && !selRows[0].isDir) {
      const r = selRows[0];
      const e = r.entry!;
      content = `
        <div class="details-body">
          <div class="details-hero-icon">${fileIconFor(r.name.split(".").pop() || "", false, r.isArchive, 48)}</div>
          <div class="details-title">${escapeHtml(r.name)}</div>
          <div class="preview-box" id="preview-box"><div style="padding:12px;font-size:12px;color:#888">正在读取预览…</div></div>
          <table class="meta-table">
            <tr><td>类型</td><td>${escapeHtml(r.typeLabel)}</td></tr>
            <tr><td>大小</td><td>${escapeHtml(formatBytes(e.size))}</td></tr>
            <tr><td>压缩后</td><td>${e.packedSize ? escapeHtml(formatBytes(e.packedSize)) : "—"}</td></tr>
            <tr><td>压缩算法</td><td>${escapeHtml(e.method || "—")}</td></tr>
            <tr><td>修改时间</td><td>${escapeHtml(formatDateShort(e.modified, e.modifiedTs) || "—")}</td></tr>
            <tr><td>加密</td><td>${e.encrypted ? "是（已加密）" : "否"}</td></tr>
            ${e.crc32 ? `<tr><td>CRC32</td><td><code>${escapeHtml(e.crc32)}</code></td></tr>` : ""}
            <tr><td>包内路径</td><td>${escapeHtml(e.path)}</td></tr>
          </table>
          <div style="display:flex;gap:6px;margin-top:10px;flex-wrap:wrap">
            <button class="btn sm primary" id="pv-open-sys">用默认程序打开</button>
            <button class="btn sm" id="pv-extract-one">解压此文件…</button>
          </div>
        </div>
      `;
      pane.innerHTML = bodyHtmlPlaceholder + content;
      bindDetailsCommon(pane);
      pane.querySelector("#pv-open-sys")?.addEventListener("click", () => void openArchiveEntryWithSystem(e.path));
      pane.querySelector("#pv-extract-one")?.addEventListener("click", () => void openExtractDialogFlow([e.path]));
      void loadPreviewIntoBox(t.sessionId, e.path, t.password || null);
      return;
    }

    content = `
      <div class="details-body">
        <div class="details-hero-icon">${fileIconFor(a.fileName.split(".").pop() || "zip", false, true, 52)}</div>
        <div class="details-title">${escapeHtml(a.fileName)}</div>
        <div class="tag-list">
          <span class="mini-tag">${escapeHtml(a.format)}</span>
          ${a.encrypted ? '<span class="mini-tag">已加密</span>' : ""}
          ${a.solid ? '<span class="mini-tag">固实压缩</span>' : ""}
          ${a.multiVolume ? '<span class="mini-tag">分卷压缩</span>' : ""}
        </div>
        <div style="font-size:11.5px;color:#76736f;margin:4px 0">${selRows.length > 1 ? `已选中 ${selRows.length} 个条目` : "压缩包概要信息"}</div>
        <div style="font-size:11.5px;color:#555;margin:8px 0 2px 0">压缩包大小 / 原始大小比例（${a.ratio.toFixed(1)}%）</div>
        <div class="ratio-track"><div style="width:${Math.min(100, Math.max(0, a.ratio)).toFixed(1)}%"></div></div>
        <table class="meta-table">
          <tr><td>包大小</td><td>${escapeHtml(formatBytes(a.fileSize))}</td></tr>
          <tr><td>原始总大小</td><td>${escapeHtml(formatBytes(a.totalSize))}</td></tr>
          <tr><td>压缩后合计</td><td>${a.packedTotal ? escapeHtml(formatBytes(a.packedTotal)) : "—"}</td></tr>
          <tr><td>算法引擎</td><td>${escapeHtml(a.engineNote)}</td></tr>
          ${a.comment ? `<tr><td>备注</td><td>${escapeHtml(a.comment)}</td></tr>` : ""}
          <tr><td>完整路径</td><td>${escapeHtml(a.path)}</td></tr>
        </table>
        <div style="display:flex;gap:6px;margin-top:12px;flex-wrap:wrap">
          <button class="btn sm primary" id="pv-extract-all">全部解压</button>
          <button class="btn sm" id="pv-reveal-arc">在资源管理器中显示</button>
        </div>
      </div>
    `;
    pane.innerHTML = bodyHtmlPlaceholder + content;
    bindDetailsCommon(pane);
    pane.querySelector("#pv-extract-all")?.addEventListener("click", () => void openExtractDialogFlow());
    pane.querySelector("#pv-reveal-arc")?.addEventListener("click", () => api.revealPath(a.path));
    return;
  }

  if (t.kind === "local") {
    if (selRows.length === 1) {
      const r = selRows[0];
      content = `
        <div class="details-body">
          <div class="details-hero-icon">${r.iconHtml.replace('width="20" height="20"', 'width="48" height="48"')}</div>
          <div class="details-title">${escapeHtml(r.name)}</div>
          <table class="meta-table">
            <tr><td>类型</td><td>${escapeHtml(r.typeLabel)}</td></tr>
            ${!r.isDir ? `<tr><td>大小</td><td>${escapeHtml(formatBytes(r.size))}</td></tr>` : ""}
            <tr><td>修改时间</td><td>${escapeHtml(formatDateShort(r.modified, r.modifiedTs))}</td></tr>
            <tr><td>创建时间</td><td>${escapeHtml(formatDateShort(r.created, r.createdTs))}</td></tr>
            <tr><td>位置</td><td>${escapeHtml(r.key)}</td></tr>
          </table>
          <div style="display:flex;gap:6px;margin-top:12px;flex-wrap:wrap">
            <button class="btn sm primary" id="pv-open-local">打开</button>
            <button class="btn sm" id="pv-reveal-local">在资源管理器中显示</button>
          </div>
        </div>
      `;
      pane.innerHTML = bodyHtmlPlaceholder + content;
      bindDetailsCommon(pane);
      pane.querySelector("#pv-open-local")?.addEventListener("click", () => void activateRow(r));
      pane.querySelector("#pv-reveal-local")?.addEventListener("click", () => api.revealPath(r.key));
      return;
    }
  }

  content = `<div class="details-body"><div style="padding:20px 0;text-align:center;color:#888;font-size:12px">选择一个文件查看详细信息与预览</div></div>`;
  pane.innerHTML = bodyHtmlPlaceholder + content;
  bindDetailsCommon(pane);
}

function bindDetailsCommon(pane: HTMLElement): void {
  pane.querySelector("#details-close-btn")?.addEventListener("click", () => {
    state.detailsPane = false;
    renderDetailsPane();
  });
}

async function loadPreviewIntoBox(sessionId: string, path: string, password: string | null): Promise<void> {
  const seq = ++previewRequestSeq;
  const box = document.getElementById("preview-box");
  if (!box) return;
  try {
    const pv: PreviewResult = await api.previewEntry(sessionId, path, password);
    if (seq !== previewRequestSeq) return;
    const boxNow = document.getElementById("preview-box");
    if (!boxNow) return;
    if (pv.kind === "image") {
      boxNow.innerHTML = `<img src="data:${escapeHtml(pv.mime)};base64,${pv.content}" alt="预览" />`;
    } else if (pv.kind === "text") {
      boxNow.innerHTML = `<pre>${escapeHtml(pv.content)}${pv.truncated ? "\n\n…（预览已截断）" : ""}</pre>`;
    } else {
      boxNow.innerHTML = `<pre>${escapeHtml(pv.content)}</pre>`;
    }
  } catch (e) {
    if (seq !== previewRequestSeq) return;
    const boxNow = document.getElementById("preview-box");
    if (boxNow) boxNow.innerHTML = `<pre style="color:#b55d44">${escapeHtml(errMessage(e))}</pre>`;
  }
}

function renderToolbarState(): void {
  const t = activeTab();
  const selCount = t.selected.size;
  const isHome = t.kind === "home";
  const isLocal = t.kind === "local";
  const isArc = t.kind === "archive";

  el("btn-nav-back").toggleAttribute("disabled", t.historyIndex <= 0);
  el("btn-nav-fwd").toggleAttribute("disabled", t.historyIndex >= t.history.length - 1);
  el("btn-title-up").toggleAttribute("disabled", isHome);

  (el("tool-new-folder") as HTMLButtonElement).disabled = !isLocal;
  (el("tool-cut") as HTMLButtonElement).disabled = !isLocal || selCount === 0;
  (el("tool-copy-file") as HTMLButtonElement).disabled = !isLocal || selCount === 0;
  (el("tool-paste") as HTMLButtonElement).disabled = !isLocal || state.fileClipboard.paths.length === 0;
  (el("tool-rename") as HTMLButtonElement).disabled = !isLocal || selCount !== 1;
  (el("tool-delete") as HTMLButtonElement).disabled =
    (!isLocal && !isArc) || selCount === 0 || (isArc && t.archiveInfo?.kind !== "zip");

  el("tool-extract").classList.toggle("accent-tool", !isHome);
  (el("tool-extract") as HTMLButtonElement).disabled = !(isArc || (isLocal && hasSelectedLocalArchives(t)));
  (el("tool-extract-here") as HTMLButtonElement).disabled = !(isArc || (isLocal && hasSelectedLocalArchives(t)));
  (el("tool-add-archive") as HTMLButtonElement).disabled = isHome;
  (el("tool-test") as HTMLButtonElement).disabled = !isArc;
  (el("tool-lock") as HTMLButtonElement).disabled = !isArc;
}

function hasSelectedLocalArchives(t: TabState): boolean {
  return t.localEntries.some((l) => t.selected.has(l.path) && l.isArchive);
}

function renderAll(): void {
  renderTabs();
  renderSidebar();
  renderBreadcrumb();
  renderQuickCards();
  renderRowsWindow(true);
  updateWindowTitle();
}

function updateWindowTitle(): void {
  const t = activeTab();
  document.title = t.kind === "home" ? "Pakpak" : `${t.title} - Pakpak`;
}

function syncSearchBox(): void {
  const t = activeTab();
  const inp = el<HTMLInputElement>("search-input");
  if (document.activeElement !== inp) inp.value = t.search;
  el("btn-search-clear").classList.toggle("hidden", !inp.value);
  const label = t.kind === "local" ? baseName(t.localPath) || t.localPath : t.kind === "archive" ? (t.archiveInfo?.fileName || "压缩包") : "Pakpak";
  inp.placeholder = `搜索 "${label}" (Ctrl+F)`;
}

// ---------------- Menus, Context menu, Dropdowns ----------------

function closeAllMenus(): void {
  el("sort-menu").classList.add("hidden");
  el("more-menu").classList.add("hidden");
  el("history-menu").classList.add("hidden");
  el("addr-history-menu").classList.add("hidden");
  el("context-menu").classList.add("hidden");
}

function positionMenuAt(menu: HTMLElement, x: number, y: number): void {
  menu.classList.remove("hidden");
  const rect = menu.getBoundingClientRect();
  const vw = window.innerWidth;
  const vh = window.innerHeight;
  let left = x;
  let top = y;
  if (left + rect.width > vw - 8) left = Math.max(8, vw - rect.width - 8);
  if (top + rect.height > vh - 8) top = Math.max(8, vh - rect.height - 8);
  menu.style.left = left + "px";
  menu.style.top = top + "px";
}

interface MenuItemSpec {
  label?: string;
  icon?: string;
  danger?: boolean;
  checked?: boolean;
  sep?: boolean;
  caption?: boolean;
  action?: () => void;
}

function buildMenuHtml(items: MenuItemSpec[]): string {
  return items
    .map((it) => {
      if (it.sep) return `<div class="menu-sep"></div>`;
      if (it.caption) return `<div class="menu-caption">${escapeHtml(it.label || "")}</div>`;
      return `<button class="menu-item ${it.danger ? "danger" : ""}" data-mi="${items.indexOf(it)}">
        <span class="menu-check">${it.checked ? icon("check", 13) : ""}</span>
        <span style="display:inline-flex;color:#5c5854">${it.icon ? icon(it.icon, 15) : ""}</span>
        <span style="flex:1">${escapeHtml(it.label || "")}</span>
      </button>`;
    })
    .join("");
}

function showContextMenu(x: number, y: number, items: MenuItemSpec[]): void {
  closeAllMenus();
  const cm = el("context-menu");
  cm.innerHTML = buildMenuHtml(items);
  cm.querySelectorAll<HTMLButtonElement>(".menu-item").forEach((btn) => {
    btn.addEventListener("click", () => {
      const idx = Number(btn.dataset.mi);
      cm.classList.add("hidden");
      items[idx]?.action?.();
    });
  });
  positionMenuAt(cm, x, y);
}

function showDropdownMenu(menuId: string, anchorRect: DOMRect, items: MenuItemSpec[], alignRight = true): void {
  const alreadyOpen = !el(menuId).classList.contains("hidden");
  closeAllMenus();
  if (alreadyOpen) return;
  const menu = el(menuId);
  menu.innerHTML = buildMenuHtml(items);
  menu.querySelectorAll<HTMLButtonElement>(".menu-item").forEach((btn) => {
    btn.addEventListener("click", () => {
      const idx = Number(btn.dataset.mi);
      menu.classList.add("hidden");
      items[idx]?.action?.();
    });
  });
  // Temporarily position to compute size
  menu.style.left = "0px";
  menu.style.top = "0px";
  menu.classList.remove("hidden");
  const w = menu.offsetWidth;
  const h = menu.offsetHeight;
  let left = alignRight ? anchorRect.right - w : anchorRect.left;
  left = Math.max(8, Math.min(window.innerWidth - w - 8, left));
  let top = anchorRect.bottom + 4;
  if (top + h > window.innerHeight - 8) top = Math.max(8, anchorRect.top - h - 4);
  menu.style.left = left + "px";
  menu.style.top = top + "px";
  // Ensure fixed positioning coordinates work for both dropdown types
  menu.style.position = "fixed";
  menu.style.right = "auto";
}

// ---------------- Row Activation, Selection & Previews ----------------

function activateSelectedSingle(): void {
  const t = activeTab();
  if (t.selected.size !== 1) return;
  const row = currentDisplayRows.find((r) => t.selected.has(r.key));
  if (row) void activateRow(row);
}

async function activateRow(r: RowItem): Promise<void> {
  const t = activeTab();
  if (t.kind === "local") {
    if (r.isDir) {
      await loadLocalIntoTab(t, r.key, true);
    } else if (r.isArchive) {
      await openArchiveFlow(r.key, { forceNewTab: true });
    } else {
      try {
        await api.openSystem(r.key);
      } catch (e) {
        toast(errMessage(e), "error");
      }
    }
    return;
  }

  if (t.kind === "archive") {
    if (r.isDir) {
      t.innerPrefix = r.entry ? r.entry.path : r.key;
      t.selected.clear();
      t.search = "";
      pushHistory(t);
      syncSearchBox();
      renderAll();
      return;
    }
    if (r.isArchive) {
      // Nested archive: extract inner file and open in a new tab
      loadingStart();
      try {
        let pwd: string | null = t.password || null;
        while (true) {
          try {
            const inner: ArchiveSessionView = await api.openNestedArchive(t.sessionId, r.key, pwd);
            const nt = createHomeTab();
            state.tabs.push(nt);
            nt.kind = "archive";
            nt.archivePath = inner.info.path;
            nt.sessionId = inner.sessionId;
            nt.password = pwd || "";
            nt.archiveInfo = inner.info;
            nt.entries = inner.entries;
            nt.innerPrefix = "";
            nt.title = archiveDisplayStem(inner.info.fileName) || inner.info.fileName;
            pushHistory(nt);
            state.activeTabId = nt.id;
            renderAll();
            break;
          } catch (e) {
            const code = errCode(e);
            const msg = errMessage(e);
            if (code === "PASSWORD_REQUIRED" || code === "BAD_PASSWORD" || code === "BAD_PASSWORD_OR_CORRUPT" || msg.includes("密码")) {
              const entered = await askPassword(r.name, pwd ? "内层压缩包密码错误或需要密码" : "内层压缩包已加密，请输入密码");
              if (!entered) break;
              pwd = entered;
            } else {
              toast("打开内层压缩包失败：" + msg, "error");
              break;
            }
          }
        }
      } finally {
        loadingDone();
      }
      return;
    }

    if (state.settings?.doubleClickAction === "preview" && isPreviewFriendly(r.name)) {
      t.selected.clear();
      t.selected.add(r.key);
      state.detailsPane = true;
      renderRowsWindow(false);
      return;
    }
    await openArchiveEntryWithSystem(r.key);
  }
}

function isPreviewFriendly(name: string): boolean {
  const ext = name.split(".").pop()?.toLowerCase() || "";
  return ["txt", "md", "json", "log", "xml", "ini", "toml", "csv", "html", "css", "js", "ts", "rs", "py", "yaml", "yml", "png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "ico"].includes(ext);
}

async function openArchiveEntryWithSystem(entryPath: string): Promise<void> {
  const t = activeTab();
  if (t.kind !== "archive") return;
  loadingStart();
  try {
    await api.openEntrySystem(t.sessionId, entryPath, t.password || null);
  } catch (e) {
    const code = errCode(e);
    if (code === "PASSWORD_REQUIRED" || code === "BAD_PASSWORD" || code === "BAD_PASSWORD_OR_CORRUPT") {
      const pwd = await askPassword(baseName(entryPath), code !== "PASSWORD_REQUIRED" ? "密码错误，请重试" : "");
      if (pwd) {
        try {
          t.password = pwd;
          await api.openEntrySystem(t.sessionId, entryPath, pwd);
          return;
        } catch (e2) {
          toast(errMessage(e2), "error");
          return;
        } finally {
          loadingDone();
        }
      }
    } else {
      toast(errMessage(e), "error");
    }
  } finally {
    loadingDone();
  }
}

// ---------------- Extraction & Compression Flows ----------------

function computeBaseDest(archivePath: string): string {
  const s = state.settings!;
  if (s.extractDirMode === "custom" && s.customExtractDir.trim()) return s.customExtractDir.trim();
  return parentLocalPath(archivePath) || archivePath;
}

function openSettingsModalFlow(initialTab?: string): void {
  if (!state.settings) return;
  void showSettingsModal({
    settings: state.settings,
    initialTab,
    formats: state.formats,
    onSave: async (next) => {
      state.settings = await api.saveSettings(next);
      renderAll();
      toast("设置已保存", "success");
    },
    onClearRecent: async () => {
      state.settings = await api.clearRecent();
      renderSidebar();
    },
  }).then(async () => {
    try {
      state.settings = await api.getSettings();
    } catch { /* ignore */ }
    renderAll();
  });
}

async function openCompressDialogFlow(presetSources?: string[], defaultDirOverride?: string): Promise<void> {
  if (!state.settings) return;
  const t = activeTab();
  let sources = presetSources;
  if (!sources) {
    if (t.kind === "local") {
      sources = t.localEntries.filter((l) => t.selected.has(l.path)).map((l) => l.path);
    } else {
      sources = [];
    }
  }
  const defaultDir =
    defaultDirOverride ||
    (t.kind === "local"
      ? t.localPath
      : t.kind === "archive"
        ? parentLocalPath(t.archivePath) || t.archivePath
        : state.drives[0]?.path || "C:\\");
  const initialDefault = presetSources?.length
    ? defaultCompressFormatSmart()
    : state.settings.defaultCompressFormat;

  const req = await showCompressModal({
    initialSources: sources || [],
    defaultDir,
    defaultFormat: initialDefault,
    settings: state.settings,
  });
  if (!req) return;
  registerTaskUi(req.taskId, `压缩到 ${baseName(req.destPath)}`, "compress");
  loadingStart();
  try {
    const res = await api.compressArchive(req);
    // Refresh local view if output written inside current folder
    if (t.kind === "local") await refreshCurrentTab(false);
    toast(`压缩完成，共写入 ${res.writtenFiles} 个文件（原始大小 ${formatBytes(res.writtenBytes)}）`, "success", {
      label: "打开压缩包",
      onClick: () => {
        void openArchiveFlow(res.destPath, { forceNewTab: true });
      },
    });
  } catch (e) {
    if (errCode(e) === "CANCELLED") toast("压缩已取消", "info");
    else toast("压缩失败：" + errMessage(e), "error");
  } finally {
    loadingDone();
  }
}

function defaultCompressFormatSmart(): string {
  return state.settings?.defaultCompressFormat || "7z";
}

async function openExtractDialogFlow(overridePaths?: string[]): Promise<void> {
  const t = activeTab();
  if (t.kind !== "archive" || !t.archiveInfo) return;
  const paths = overridePaths ?? (t.selected.size > 0 ? Array.from(t.selected) : []);
  const wantAllUnderInner = paths.length === 0;
  const chosenEntries = t.entries.filter((e) => {
    if (e.isDir) return false;
    if (!wantAllUnderInner) {
      return paths.some((p) => e.path === p || e.path.startsWith(p + "/"));
    }
    return t.innerPrefix ? e.path.startsWith(t.innerPrefix + "/") : true;
  });
  const totalBytes = chosenEntries.reduce((a, e) => a + e.size, 0);
  const baseDest = computeBaseDest(t.archivePath);
  const summary = `已选择 ${chosenEntries.length} 个文件（共 ${formatBytes(totalBytes)}）${wantAllUnderInner ? (t.innerPrefix ? " · 当前目录：" + t.innerPrefix : " · 全部内容") : ""}`;

  const result = await showExtractModal({
    archiveLabel: t.archiveInfo.fileName,
    defaultDest: baseDest,
    settings: state.settings!,
    summaryText: summary,
    encrypted: t.archiveInfo.encrypted && !t.password,
  });
  if (!result) return;

  await runExtractArchiveInto(t.sessionId, t.archivePath, {
    destDir: result.destDir,
    selectedPaths: paths,
    innerPrefix: wantAllUnderInner ? t.innerPrefix : "",
    folderMode: result.folderMode,
    overwriteMode: result.overwriteMode,
    password: result.password || t.password || null,
    openAfter: result.openAfter,
    titleLabel: t.archiveInfo.fileName,
    archiveEncrypted: t.archiveInfo.encrypted,
  });
  t.password = result.password || t.password;
  if (!result.openAfter && !state.detailsPane) {
    // Keep current tab state untouched; status bar reflects toast
  }
}

async function quickExtractActiveArchive(forceSeparateFolder = false): Promise<void> {
  const t = activeTab();
  if (t.kind !== "archive") return;
  const baseDest = computeBaseDest(t.archivePath);
  const folderModeOverride = forceSeparateFolder
    ? "separate"
    : state.settings?.extractDirMode === "ask"
      ? null
      : null;
  const selectedPaths = t.selected.size > 0 ? Array.from(t.selected) : [];

  if (!forceSeparateFolder && state.settings?.extractDirMode === "ask") {
    await openExtractDialogFlow(selectedPaths);
    return;
  }

  await runExtractArchiveInto(t.sessionId, t.archivePath, {
    destDir: baseDest,
    selectedPaths,
    innerPrefix: selectedPaths.length === 0 ? t.innerPrefix : "",
    folderMode: folderModeOverride,
    overwriteMode: null,
    password: t.password || null,
    openAfter: false,
    titleLabel: t.archiveInfo?.fileName || baseName(t.archivePath),
    archiveEncrypted: !!t.archiveInfo?.encrypted,
  });
}

async function runExtractArchiveInto(
  sessionId: string,
  archivePath: string,
  opts: {
    destDir: string;
    selectedPaths: string[];
    innerPrefix: string;
    folderMode: string | null;
    overwriteMode: string | null;
    password: string | null;
    openAfter: boolean;
    titleLabel: string;
    archiveEncrypted: boolean;
  },
): Promise<boolean> {
  let pwd = opts.password || null;
  const taskId = genTaskId("extract");
  registerTaskUi(taskId, `解压 ${opts.titleLabel}`, "extract");
  loadingStart();

  try {
    for (let attempt = 0; attempt < 6; attempt++) {
      const req: ExtractRequest = {
        sessionId,
        destDir: opts.destDir,
        selectedPaths: opts.selectedPaths,
        innerPrefix: opts.innerPrefix,
        folderMode: opts.folderMode,
        overwriteMode: opts.overwriteMode,
        password: pwd,
        taskId,
        openAfter: opts.openAfter,
      };
      try {
        const res = await api.extractArchive(req);
        toast(`解压完成：${res.writtenFiles} 个文件已写入（跳过 ${res.skippedFiles} 项）`, "success", {
          label: "打开目录",
          onClick: () => {
            api.openSystem(res.destDir);
          },
        });
        if (opts.openAfter) api.openSystem(res.destDir);
        return true;
      } catch (e) {
        const code = errCode(e);
        const msg = errMessage(e);
        if (code === "CANCELLED") {
          toast("解压已取消", "info");
          return false;
        }
        if (code === "SESSION_EXPIRED") {
          // Reopen session silently and retry once with same req
          try {
            const v = await api.openArchive(archivePath, pwd);
            sessionId = v.sessionId;
            req.sessionId = v.sessionId;
            attempt--;
            continue;
          } catch {
            toast(msg, "error");
            return false;
          }
        }
        const pwdRelated =
          code === "PASSWORD_REQUIRED" ||
          code === "BAD_PASSWORD" ||
          code === "BAD_PASSWORD_OR_CORRUPT" ||
          (opts.archiveEncrypted && (code === "CHECKSUM_MISMATCH" || code === "CHECKSUM_OR_PASSWORD"));
        if (pwdRelated) {
          const entered = await askPassword(opts.titleLabel, pwd ? "密码错误或校验失败，请重新输入密码" : "请输入解压密码");
          if (!entered) return false;
          pwd = entered;
          continue;
        }
        toast("解压失败：" + msg, "error");
        return false;
      }
    }
    return false;
  } finally {
    loadingDone();
  }
}

// Type-safe helper augmentation avoidance for small inline field check

async function extractSelectedLocalArchives(forceSeparateFolder = false): Promise<void> {
  const t = activeTab();
  if (t.kind !== "local") return;
  const candidates = t.localEntries.filter((l) => t.selected.has(l.path) && l.isArchive);
  if (candidates.length === 0) return;
  for (const item of candidates) {
    // Open session in background to get sessionId & info
    let view: ArchiveSessionView | null = null;
    let pwd: string | null = null;
    try {
      view = await api.openArchive(item.path, null);
    } catch (e) {
      if (errCode(e) === "PASSWORD_REQUIRED") {
        const p = await askPassword(item.name);
        if (!p) continue;
        pwd = p;
        try {
          view = await api.openArchive(item.path, pwd);
        } catch (e2) {
          toast(errMessage(e2), "error");
          continue;
        }
      } else {
        toast(`${item.name}：${errMessage(e)}`, "error");
        continue;
      }
    }
    await runExtractArchiveInto(view.sessionId, item.path, {
      destDir: t.localPath,
      selectedPaths: [],
      innerPrefix: "",
      folderMode: forceSeparateFolder ? "separate" : null,
      overwriteMode: null,
      password: pwd,
      openAfter: false,
      titleLabel: item.name,
      archiveEncrypted: view.info.encrypted,
    });
  }
}

async function openCompressSourcesFlow(): Promise<void> {
  const t = activeTab();
  if (t.kind === "local") {
    const sel = t.localEntries.filter((l) => t.selected.has(l.path)).map((l) => l.path);
    await openCompressDialogFlow(sel);
  } else {
    // For archive tab: prompt to choose local files or extract selected first
    await openCompressDialogFlow([]);
  }
}

async function addToZipFlow(): Promise<void> {
  const t = activeTab();
  if (t.kind !== "archive") {
    await openCompressSourcesFlow();
    return;
  }
  if (t.archiveInfo?.kind !== "zip") {
    toast("原地追加文件目前支持 ZIP 格式；如需打包新文件可点击「新建压缩包」", "info", {
      label: "新建压缩包",
      onClick: () => void openCompressDialogFlow([]),
    });
    return;
  }
  const sources = await pickLocalFiles();
  if (sources.length === 0) return;
  const taskId = genTaskId("addzip");
  registerTaskUi(taskId, `向 ${t.archiveInfo.fileName} 添加文件`, "compress");
  loadingStart();
  try {
    const view = await api.addFilesToZip(t.sessionId, sources, state.settings?.compressLevel || 5, t.password || "", taskId);
    t.sessionId = view.sessionId;
    t.entries = view.entries;
    t.archiveInfo = view.info;
    toast("已添加到 ZIP 压缩包（未修改的原有文件未重复压缩）", "success");
    renderAll();
  } catch (e) {
    toast("添加失败：" + errMessage(e), "error");
  } finally {
    loadingDone();
  }
}

async function runTestArchiveFlow(): Promise<void> {
  const t = activeTab();
  if (t.kind !== "archive") return;
  const taskId = genTaskId("test");
  registerTaskUi(taskId, `测试 ${t.archiveInfo?.fileName || "压缩包"}`, "test");
  try {
    const n = await api.testArchive(t.sessionId, t.password || null, taskId);
    toast(`完整性测试通过：共检查 ${n} 个文件，未发现错误`, "success");
  } catch (e) {
    const code = errCode(e);
    if (code === "CANCELLED") toast("测试已取消", "info");
    else if (code === "PASSWORD_REQUIRED" || code === "BAD_PASSWORD" || code === "BAD_PASSWORD_OR_CORRUPT") {
      const pwd = await askPassword(t.archiveInfo?.fileName || "", "需要正确密码才能校验全部加密条目");
      if (pwd) {
        t.password = pwd;
        const tid2 = genTaskId("test");
        registerTaskUi(tid2, `测试 ${t.archiveInfo?.fileName || "压缩包"}`, "test");
        try {
          const n = await api.testArchive(t.sessionId, pwd, tid2);
          toast(`完整性测试通过：${n} 个文件校验正常`, "success");
        } catch (e2) {
          toast("完整性测试失败：" + errMessage(e2), "error");
        }
      }
    } else {
      toast("完整性测试发现问题：" + errMessage(e), "error");
    }
  }
}

async function setPasswordForArchiveFlow(): Promise<void> {
  const t = activeTab();
  if (t.kind !== "archive") return;
  const entered = await promptText({
    title: "设置 / 更改当前会话解压密码",
    label: "输入此压缩包使用的密码（留空清除）",
    value: t.password,
    hint: "密码只保存在当前会话内存中，仅用于打开加密压缩包或解压加密条目。",
  });
  if (entered === null) return;
  loadingStart();
  try {
    const view = await api.openArchive(t.archivePath, entered || null);
    t.sessionId = view.sessionId;
    t.password = entered;
    t.archiveInfo = view.info;
    t.entries = view.entries;
    t.selected.clear();
    toast(entered ? "已验证密码并应用到当前会话" : "已清除会话密码", "success");
    renderAll();
  } catch (e) {
    toast("密码验证失败：" + errMessage(e), "error");
  } finally {
    loadingDone();
  }
}

// ---------------- Local File Operations ----------------

async function renameSelectedLocalFlow(): Promise<void> {
  const t = activeTab();
  if (t.kind !== "local" || t.selected.size !== 1) return;
  const oldPath = Array.from(t.selected)[0];
  const item = t.localEntries.find((l) => l.path === oldPath);
  if (!item) return;
  const newName = await promptText({
    title: "重命名",
    label: "新名称",
    value: item.name,
  });
  if (!newName || newName === item.name) return;
  try {
    await api.renameLocal(oldPath, newName);
    await refreshCurrentTab(false);
  } catch (e) {
    toast(errMessage(e), "error");
  }
}

async function createFolderLocalFlow(): Promise<void> {
  const t = activeTab();
  if (t.kind !== "local") return;
  const name = await promptText({ title: "新建文件夹", label: "文件夹名称", value: "新建文件夹" });
  if (!name) return;
  try {
    await api.createFolder(t.localPath, name);
    await refreshCurrentTab(false);
  } catch (e) {
    toast(errMessage(e), "error");
  }
}

async function deleteSelectedFlow(): Promise<void> {
  const t = activeTab();
  if (t.kind === "local") {
    const paths = t.localEntries.filter((l) => t.selected.has(l.path)).map((l) => l.path);
    if (paths.length === 0) return;
    const ok = await confirmAction(
      "删除项目",
      `确定将 <b>${paths.length}</b> 个项目移入 Windows 回收站吗？<br/><span style="color:#76736f;font-size:12px">（移入回收站后可在需要时还原）</span>`,
      "移入回收站",
      false,
    );
    if (!ok) return;
    try {
      await api.recycleLocal(paths);
      await refreshCurrentTab(false);
    } catch (e) {
      toast(errMessage(e), "error");
    }
  } else if (t.kind === "archive") {
    const paths = Array.from(t.selected);
    if (paths.length === 0) return;
    if (t.archiveInfo?.kind !== "zip") {
      toast("包内直接删除仅支持 ZIP 格式，以保护其他压缩格式完整性", "info");
      return;
    }
    const ok = await confirmAction("从 ZIP 中删除条目", `确定从压缩包内移除选中的 <b>${paths.length}</b> 项吗？此操作会重写压缩包。`, "删除条目", true);
    if (!ok) return;
    loadingStart();
    try {
      const view = await api.deleteEntriesFromZip(t.sessionId, paths, state.settings?.compressLevel || 5, t.password || "", genTaskId("delzip"));
      t.sessionId = view.sessionId;
      t.entries = view.entries;
      t.archiveInfo = view.info;
      t.selected.clear();
      toast("已从 ZIP 中移除所选条目", "success");
      renderAll();
    } catch (e) {
      toast("删除失败：" + errMessage(e), "error");
    } finally {
      loadingDone();
    }
  }
}

async function cutOrCopyLocal(cut: boolean): Promise<void> {
  const t = activeTab();
  if (t.kind !== "local") return;
  const paths = t.localEntries.filter((l) => t.selected.has(l.path)).map((l) => l.path);
  if (!paths.length) return;
  state.fileClipboard = { paths, cut };
  try {
    await navigator.clipboard.writeText(paths.join("\n"));
  } catch {
    // Clipboard permission denied is fine, internal clipboard works
  }
  renderToolbarState();
  toast(cut ? `已剪切 ${paths.length} 项，前往目标文件夹按 Ctrl+V 粘贴` : `已复制 ${paths.length} 项`, "info");
}

async function pasteIntoLocalFlow(): Promise<void> {
  const t = activeTab();
  if (t.kind !== "local" || state.fileClipboard.paths.length === 0) return;
  try {
    const n = await api.pasteLocal(state.fileClipboard.paths, t.localPath, state.fileClipboard.cut);
    if (state.fileClipboard.cut) state.fileClipboard = { paths: [], cut: false };
    await refreshCurrentTab(false);
    toast(`已粘贴 ${n} 项`, "success");
  } catch (e) {
    toast("粘贴失败：" + errMessage(e), "error");
  }
}

async function copySelectedPathsToClipboard(): Promise<void> {
  const t = activeTab();
  let text = "";
  if (t.kind === "local") text = Array.from(t.selected).join("\n");
  else if (t.kind === "archive") text = Array.from(t.selected).join("\n") || t.archivePath;
  if (!text) return;
  try {
    await navigator.clipboard.writeText(text);
    toast("路径已复制到剪贴板", "success");
  } catch {
    toast("复制失败（浏览器剪贴板受限）", "error");
  }
}

async function showPropertiesFlow(): Promise<void> {
  const t = activeTab();
  if (t.kind === "archive") {
    const sel = currentDisplayRows.find((r) => t.selected.has(r.key) && !r.isDir);
    if (sel && sel.entry) {
      const e = sel.entry;
      await showPropertiesModal({
        title: "条目属性",
        tags: e.encrypted ? ["已加密"] : [],
        rows: [
          ["名称", e.name],
          ["包内路径", e.path],
          ["类型", archiveTypeLabel(e)],
          ["大小", formatBytes(e.size)],
          ["压缩后大小", e.packedSize ? formatBytes(e.packedSize) : "—"],
          ["压缩算法", e.method || "—"],
          ["修改日期", formatDateShort(e.modified, e.modifiedTs)],
          ["CRC32", e.crc32 || "—"],
        ],
      });
      return;
    }
    const a = t.archiveInfo;
    if (a) {
      await showPropertiesModal({
        title: "压缩包属性",
        tags: [a.format, ...(a.encrypted ? ["加密"] : []), ...(a.solid ? ["固实"] : []), ...(a.multiVolume ? ["分卷"] : [])],
        rows: [
          ["文件名", a.fileName],
          ["所在位置", a.path],
          ["文件大小", formatBytes(a.fileSize)],
          ["原始大小", formatBytes(a.totalSize)],
          ["压缩后合计", a.packedTotal ? formatBytes(a.packedTotal) : "—"],
          ["压缩率", `${a.ratio.toFixed(1)}%`],
          ["算法说明", a.engineNote],
          ["备注", a.comment || "—"],
        ],
      });
    }
    return;
  }
  if (t.kind === "local") {
    const r = currentDisplayRows.find((x) => t.selected.has(x.key));
    if (!r) return;
    await showPropertiesModal({
      title: "属性",
      rows: [
        ["名称", r.name],
        ["类型", r.typeLabel],
        ["完整路径", r.key],
        ...(r.isDir ? [] : ([["大小", formatBytes(r.size)]] as [string, string][])),
        ["修改日期", formatDateShort(r.modified, r.modifiedTs)],
        ["创建日期", formatDateShort(r.created, r.createdTs)],
      ],
    });
  }
}

async function refreshCurrentTab(resetScroll = false): Promise<void> {
  const t = activeTab();
  if (t.kind === "local") {
    await loadLocalIntoTab(t, t.localPath, false);
  } else if (t.kind === "archive") {
    loadingStart();
    try {
      const view = await api.openArchive(t.archivePath, t.password || null);
      const keepInner = t.innerPrefix;
      t.sessionId = view.sessionId;
      t.entries = view.entries;
      t.archiveInfo = view.info;
      t.innerPrefix = view.entries.some((e) => e.path.startsWith(keepInner + "/")) || !keepInner ? keepInner : "";
      t.selected.clear();
      if (resetScroll) el("list-viewport").scrollTop = 0;
      renderAll();
    } catch (e) {
      toast("刷新失败：" + errMessage(e), "error");
    } finally {
      loadingDone();
    }
  } else {
    await refreshDrivesAndRecent();
    renderAll();
  }
}

async function refreshDrivesAndRecent(): Promise<void> {
  try {
    state.drives = await api.getDrives();
    state.settings = await api.getSettings();
  } catch {
    // ignore
  }
}

// ---------------- Progress Cards ----------------

function registerTaskUi(id: string, title: string, phase: string): void {
  state.taskUi.set(id, {
    id,
    title,
    phase,
    last: null,
    startedAt: Date.now(),
    dismissed: false,
  });
  // Keep only last 4 visible task cards
  const visible = Array.from(state.taskUi.values()).filter((x) => !x.dismissed);
  if (visible.length > 4) {
    visible.sort((a, b) => a.startedAt - b.startedAt);
    for (let i = 0; i < visible.length - 4; i++) visible[i].dismissed = true;
  }
  renderTaskCards();
}

const taskCardNodes = new Map<string, HTMLDivElement>();
let taskCardsDelegated = false;

function setText(el: HTMLElement, s: string): void {
  if (el.textContent !== s) el.textContent = s;
}

function renderTaskCards(): void {
  const root = el("task-root");
  const items = Array.from(state.taskUi.values())
    .filter((t) => !t.dismissed)
    .sort((a, b) => a.startedAt - b.startedAt)
    .slice(-4);

  if (!taskCardsDelegated) {
    taskCardsDelegated = true;
    root.addEventListener("click", (e) => {
      const btn = (e.target as HTMLElement).closest<HTMLButtonElement>("button");
      if (!btn) return;
      if (btn.dataset.taskCancel) {
        api.cancelTask(btn.dataset.taskCancel);
        btn.disabled = true;
        btn.textContent = "正在取消…";
      } else if (btn.dataset.taskDismiss) {
        state.taskUi.delete(btn.dataset.taskDismiss);
        renderTaskCards();
      } else if (btn.dataset.taskOpen) {
        const out = btn.dataset.out || "";
        if (btn.dataset.phase === "extract") api.openSystem(out);
        else api.revealPath(out);
      }
    });
  }

  const keep = new Set(items.map((t) => t.id));
  for (const [id, node] of taskCardNodes) {
    if (!keep.has(id)) {
      node.remove();
      taskCardNodes.delete(id);
    }
  }

  items.forEach((t, idx) => {
    let card = taskCardNodes.get(t.id);
    if (!card) {
      card = document.createElement("div");
      card.className = "task-card";
      card.innerHTML = `
        <div class="task-top">
          <div class="task-title"><span class="tc-icon" style="display:inline-flex;flex-shrink:0" data-tc="icon"></span><span data-tc="title" style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap"></span></div>
          <span class="task-pct" data-tc="pct"></span>
        </div>
        <div class="task-bar" data-tc="bar"><div data-tc="fill"></div></div>
        <div class="task-meta"><span data-tc="mleft"></span><span data-tc="mright"></span></div>
        <div class="task-file" data-tc="file" style="display:none"></div>
        <div class="task-actions" data-tc="actions"></div>`;
      // Only animate once on creation, then pin animation to none so re-parenting never replays it
      const createdCard: HTMLDivElement = card;
      window.setTimeout(() => {
        createdCard.style.animation = "none";
      }, 250);
      taskCardNodes.set(t.id, card);
    }

    const cardEl: HTMLDivElement = card;
    const last = t.last;
    const done = last?.done ?? false;
    const success = last?.success ?? false;
    const pct = done && success ? 100 : last ? last.percent : 0;
    const indet = !done && (!last || last.total === 0);
    const phaseName = t.phase === "extract" ? "正在解压" : t.phase === "compress" ? "正在压缩" : "正在测试";

    const q = <T extends HTMLElement = HTMLElement>(sel: string) => cardEl.querySelector<T>(sel)!;
    const titleEl = q('[data-tc="title"]');
    const iconEl = q('[data-tc="icon"]');
    const pctEl = q('[data-tc="pct"]');
    const barEl = q('[data-tc="bar"]');
    const fillEl = q('[data-tc="fill"]');
    const mLeft = q('[data-tc="mleft"]');
    const mRight = q('[data-tc="mright"]');
    const fileEl = q('[data-tc="file"]');
    const actEl = q('[data-tc="actions"]');

    const titleText = done
      ? success
        ? (t.phase === "extract" ? "解压完成" : t.phase === "compress" ? "压缩完成" : "测试完成")
        : last?.message === "操作已取消"
          ? "已取消"
          : "操作未完成"
      : t.title;
    setText(titleEl, titleText);
    titleEl.parentElement!.style.color = done && !success ? "#c42b1c" : done ? "#2e9e5b" : "#1c1b1a";

    const iconKey = `${done}-${success}-${t.phase}`;
    if (iconEl.dataset.k !== iconKey) {
      iconEl.dataset.k = iconKey;
      iconEl.innerHTML = done ? icon(success ? "checkCircle" : "alert", 16) : icon(t.phase === "compress" ? "package" : "extract", 16);
    }

    setText(pctEl, !done ? Math.floor(pct) + "%" : "");
    barEl.classList.toggle("indeterminate", indet);
    const wStr = `${Math.min(100, pct).toFixed(1)}%`;
    if (fillEl.style.width !== wStr) fillEl.style.width = wStr;
    const bgStr = done && success ? "rgb(46, 158, 91)" : done && !success ? "rgb(196, 43, 28)" : "";
    if (fillEl.style.background !== bgStr) fillEl.style.background = bgStr;

    const bytesInfo = last && last.total > 0
      ? `${formatBytes(last.processed)} / ${formatBytes(last.total)}`
      : last
        ? `已处理 ${formatBytes(last.processed)}`
        : "准备中…";
    setText(mLeft, done ? (success ? "已完成" : last?.message || "失败") : bytesInfo);
    setText(mRight, !done && last ? formatSpeed(last.speedBps) : "");

    if (!done && last?.currentFile) {
      fileEl.style.display = "";
      setText(fileEl, last.currentFile);
      if (fileEl.title !== last.currentFile) fileEl.title = last.currentFile;
    } else {
      fileEl.style.display = "none";
      setText(fileEl, "");
    }

    const sig = !done
      ? "run"
      : done && success
        ? `ok:${last?.outputPath || ""}:${t.phase}`
        : "err";
    if (actEl.dataset.sig !== sig) {
      actEl.dataset.sig = sig;
      actEl.innerHTML =
        (sig === "run" ? `<button class="btn sm" data-task-cancel="${escapeHtml(t.id)}">取消</button>` : "") +
        (sig.startsWith("ok:") && last?.outputPath
          ? `<button class="btn sm primary" data-task-open="${escapeHtml(t.id)}" data-out="${escapeHtml(last.outputPath)}" data-phase="${escapeHtml(t.phase)}">${t.phase === "extract" ? "打开文件夹" : "在资源管理器中显示"}</button>`
          : "") +
        (done ? `<button class="btn sm" data-task-dismiss="${escapeHtml(t.id)}">关闭</button>` : "");
    }

    if (root.children[idx] !== card) {
      root.insertBefore(card, root.children[idx] || null);
    }
  });

  updateStatusTaskBar(items);
}

function updateStatusTaskBar(items: Array<{ id: string; title: string; phase: string; last: TaskProgress | null }>): void {
  const box = document.getElementById("status-task");
  if (!box) return;
  const running = items.filter((t) => !(t.last?.done));
  if (running.length === 0) {
    box.classList.add("hidden");
    return;
  }
  running.sort((a, b) => (a.phase === "extract" ? -1 : 0) - (b.phase === "extract" ? -1 : 0));
  const cur = running[running.length - 1];
  const last = cur.last;
  const pct = last ? Math.max(0, Math.min(100, last.percent)) : 0;
  const indet = !last || last.total === 0;
  box.classList.remove("hidden");
  box.title = `${cur.title} · ${last ? `已处理 ${formatBytes(last.processed)}${last.total > 0 ? " / " + formatBytes(last.total) : ""}${formatSpeed(last.speedBps) ? " · " + formatSpeed(last.speedBps) : ""}` : "准备中…"}`;
  (document.getElementById("status-task-label") as HTMLElement).textContent =
    (cur.phase === "extract" ? "正在解压" : cur.phase === "compress" ? "正在压缩" : "正在测试") + (indet ? "…" : ` ${Math.floor(pct)}%`);
  const bar = document.getElementById("status-task-bar") as HTMLElement;
  bar.classList.toggle("indeterminate", indet);
  (document.getElementById("status-task-fill") as HTMLElement).style.width = `${Math.min(100, pct).toFixed(1)}%`;
  (document.getElementById("status-task-bytes") as HTMLElement).textContent = indet && last
    ? formatBytes(last.processed)
    : last
      ? `${formatBytes(last.processed)}${last.total > 0 ? "/" + formatBytes(last.total) : ""}`
      : "";
  const btn = document.getElementById("status-task-cancel") as HTMLButtonElement | null;
  if (btn) {
    btn.disabled = false;
    btn.textContent = "取消";
    btn.dataset.taskId = cur.id;
  }
}

// ---------------- Context Menu Builders ----------------

function openContextMenuForSelection(x: number, y: number): void {
  const t = activeTab();
  if (t.kind === "home") return;
  const items: MenuItemSpec[] = [];

  if (t.kind === "archive") {
    const single = t.selected.size === 1 ? currentDisplayRows.find((r) => t.selected.has(r.key)) : null;
    if (single) {
      items.push({ label: single.isDir ? "打开文件夹" : single.isArchive ? "打开内层压缩包" : "打开", icon: "openFolder", action: () => void activateRow(single) });
      if (!single.isDir) items.push({ label: "在右侧预览", icon: "eye", action: () => {
        state.detailsPane = true;
        renderDetailsPane();
      } });
      items.push({ sep: true });
    }
    items.push({ label: "解压…（选择目录与选项）", icon: "extract", action: () => void openExtractDialogFlow() });
    items.push({ label: "按默认规则一键解压", icon: "extractHere", action: () => void quickExtractActiveArchive(false) });
    items.push({ label: "解压到同名新文件夹", icon: "folderPlus", action: () => void quickExtractActiveArchive(true) });
    items.push({ sep: true });
    items.push({ label: "测试压缩包完整性", icon: "shieldCheck", action: () => void runTestArchiveFlow() });
    items.push({ label: "添加文件到此 ZIP", icon: "addBox", action: () => void addToZipFlow(), caption: false });
    if (t.archiveInfo?.kind === "zip" && t.selected.size > 0) {
      items.push({ label: `从 ZIP 中删除所选（${t.selected.size}）`, icon: "trash", danger: true, action: () => void deleteSelectedFlow() });
    }
    items.push({ sep: true });
    items.push({ label: "复制所选路径", icon: "copy", action: () => void copySelectedPathsToClipboard() });
    items.push({ label: "在资源管理器中显示原压缩包", icon: "external", action: () => api.revealPath(t.archivePath) });
    items.push({ label: "属性", icon: "info", action: () => void showPropertiesFlow() });
  } else if (t.kind === "local") {
    const sel = t.localEntries.filter((l) => t.selected.has(l.path));
    if (sel.length === 0) {
      items.push({ label: "刷新", icon: "refresh", action: () => void refreshCurrentTab(false) });
      items.push({ label: "新建文件夹", icon: "folderPlus", action: () => void createFolderLocalFlow() });
      items.push({ label: "新建压缩包", icon: "newArchive", action: () => void openCompressDialogFlow([]) });
      items.push({ label: "粘贴到此处", icon: "clipboard", action: () => void pasteIntoLocalFlow() });
      items.push({ sep: true });
      items.push({ label: "在资源管理器中显示", icon: "external", action: () => api.openSystem(t.localPath) });
      showContextMenu(x, y, items);
      return;
    }

    const single = sel.length === 1 ? sel[0] : null;
    if (single?.isDir) {
      items.push({ label: "打开", icon: "openFolder", action: () => void loadLocalIntoTab(t, single.path, true) });
    } else if (single?.isArchive) {
      items.push({ label: "用 Pakpak 打开浏览", icon: "archiveOpen", action: () => void openArchiveFlow(single.path, { forceNewTab: true }) });
      items.push({ label: "解压到当前目录", icon: "extractHere", action: () => void extractSelectedLocalArchives(false) });
      items.push({ label: "解压到同名文件夹", icon: "folderPlus", action: () => void extractSelectedLocalArchives(true) });
      items.push({ label: "解压到…（高级选项）", icon: "extract", action: () => void extractSelectedLocalArchivesDialogFallback(sel.map((s) => s.path)) });
      items.push({ sep: true });
    } else if (single) {
      items.push({ label: "打开", icon: "openFolder", action: () => void activateRow(currentDisplayRows.find((r) => r.key === single.path)!) });
      items.push({ sep: true });
    }

    items.push({ label: `添加到压缩包…（${sel.length} 项）`, icon: "newArchive", action: () => void openCompressDialogFlow(sel.map((s) => s.path)) });
    if (sel.some((s) => s.isArchive)) {
      items.push({ label: "解压所选压缩包到当前目录", icon: "extract", action: () => void extractSelectedLocalArchives(false) });
    }
    items.push({ sep: true });
    items.push({ label: "剪切", icon: "cut", action: () => void cutOrCopyLocal(true) });
    items.push({ label: "复制", icon: "copy", action: () => void cutOrCopyLocal(false) });
    items.push({ label: "复制路径", icon: "copy", action: () => void copySelectedPathsToClipboard() });
    if (single) items.push({ label: "重命名", icon: "edit", action: () => void renameSelectedLocalFlow() });
    items.push({ sep: true });
    items.push({ label: "在资源管理器中显示", icon: "external", action: () => {
      if (single) api.revealPath(single.path);
      else api.openSystem(t.localPath);
    } });
    items.push({ label: `删除（移入回收站，共 ${sel.length} 项）`, icon: "trash", danger: true, action: () => void deleteSelectedFlow() });
  }

  showContextMenu(x, y, items);
}

async function extractSelectedLocalArchivesDialogFallback(paths: string[]): Promise<void> {
  const t = activeTab();
  if (t.kind !== "local") return;
  const dest = await promptText({
    title: "解压到指定目录",
    label: "目标文件夹路径",
    value: t.localPath,
    hint: "可在设置中调整智能解压与覆盖策略默认值。",
  });
  if (!dest) return;
  for (const p of paths) {
    try {
      const view = await api.openArchive(p, null);
      await runExtractArchiveInto(view.sessionId, p, {
        destDir: dest,
        selectedPaths: [],
        innerPrefix: "",
        folderMode: "separate",
        overwriteMode: null,
        password: null,
        openAfter: false,
        titleLabel: baseName(p),
        archiveEncrypted: view.info.encrypted,
      });
    } catch (e) {
      toast(errMessage(e), "error");
    }
  }
}

// ---------------- Event Wiring ----------------

function wireEvents(): void {
  const win = getCurrentWindow();

  // Window controls
  el("win-min").addEventListener("click", () => void win.minimize());
  el("win-max").addEventListener("click", () => void win.toggleMaximize());
  el("win-close").addEventListener("click", () => void win.close());
  el("titlebar").addEventListener("dblclick", (e) => {
    const target = e.target as HTMLElement;
    if (!target.closest("button, input, .search-box")) void win.toggleMaximize();
  });

  // Titlebar nav
  el("btn-nav-back").addEventListener("click", () => void goBack());
  el("btn-nav-fwd").addEventListener("click", () => void goForward());
  el("btn-title-up").addEventListener("click", () => void goUp());
  el("btn-up").addEventListener("click", () => void goUp());
  el("btn-title-refresh").addEventListener("click", () => void refreshCurrentTab(true));
  el("btn-edit-path").addEventListener("click", enterAddressEdit);

  // Search
  const searchInput = el<HTMLInputElement>("search-input");
  let searchDebounce = 0;
  searchInput.addEventListener("input", () => {
    el("btn-search-clear").classList.toggle("hidden", !searchInput.value);
    window.clearTimeout(searchDebounce);
    searchDebounce = window.setTimeout(() => {
      const t = activeTab();
      t.search = searchInput.value;
      t.selected.clear();
      renderRowsWindow(true);
    }, 140);
  });
  el("btn-search-clear").addEventListener("click", () => {
    searchInput.value = "";
    activeTab().search = "";
    el("btn-search-clear").classList.add("hidden");
    renderRowsWindow(true);
    searchInput.focus();
  });

  el("btn-history-btn").addEventListener("click", (e) => {
    e.stopPropagation();
    const t = activeTab();
    const items: MenuItemSpec[] = t.history.map((loc, idx) => ({
      label: locLabel(loc),
      checked: idx === t.historyIndex,
      icon: idx === t.historyIndex ? "checkCircle" : "clock",
      action: () => {
        t.historyIndex = idx;
        void applyLocation(t, t.history[idx]);
      },
    }));
    showDropdownMenu("history-menu", (e.currentTarget as HTMLElement).getBoundingClientRect(), items, false);
  });

  // Tabs
  el("tabs-strip").addEventListener("click", (e) => {
    const closeBtn = (e.target as HTMLElement).closest<HTMLElement>("[data-close-tab]");
    if (closeBtn) {
      e.stopPropagation();
      closeTabById(closeBtn.dataset.closeTab!);
      return;
    }
    const tabEl = (e.target as HTMLElement).closest<HTMLElement>("[data-tab-id]");
    if (tabEl) {
      state.activeTabId = tabEl.dataset.tabId!;
      syncSearchBox();
      renderAll();
    }
  });
  el("tabs-strip").addEventListener("auxclick", (e) => {
    if (e.button === 1) {
      const tabEl = (e.target as HTMLElement).closest<HTMLElement>("[data-tab-id]");
      if (tabEl) closeTabById(tabEl.dataset.tabId!);
    }
  });
  el("btn-new-tab").addEventListener("click", () => {
    void (async () => {
      const paths = await pickArchivesToOpen();
      for (const p of paths) await openArchiveFlow(p, { forceNewTab: true });
    })();
  });

  // Sidebar delegation
  el("side-home").addEventListener("click", () => {
    const t = activeTab();
    t.kind = "home";
    t.title = "主页";
    t.selected.clear();
    t.search = "";
    pushHistory(t);
    syncSearchBox();
    renderAll();
  });
  el("quick-grid").addEventListener("click", (e) => {
    const card = (e.target as HTMLElement).closest<HTMLElement>("[data-path]");
    if (!card) return;
    const p = card.dataset.path || "";
    if (p) navigateLocalInActive(p, false);
    else toast("未找到该系统文件夹", "info");
  });
  el("side-locations").addEventListener("click", (e) => {
    const item = (e.target as HTMLElement).closest<HTMLElement>("[data-open-local]");
    if (item) {
      const p = item.dataset.openLocal!;
      if (p) navigateLocalInActive(p, false);
    }
  });
  el("side-network").addEventListener("click", async () => {
    const unc = await promptText({
      title: "打开网络位置",
      label: "输入 UNC 网络共享路径",
      placeholder: "\\\\192.168.1.100\\share",
      value: "\\\\",
      hint: "例如 \\\\nas\\共享目录 或 \\\\server\\folder",
    });
    if (unc && unc !== "\\\\") navigateLocalInActive(unc, false);
  });
  el("side-recent").addEventListener("click", (e) => {
    const item = (e.target as HTMLElement).closest<HTMLElement>("[data-recent-path]");
    if (item) void openArchiveFlow(item.dataset.recentPath!, { forceNewTab: true });
  });
  el("btn-clear-recent").addEventListener("click", async () => {
    state.settings = await api.clearRecent();
    renderSidebar();
    if (activeTab().kind === "home") renderHomeView();
  });

  el("btn-about").addEventListener("click", () => openSettingsModalFlow());
  el("btn-about-dl").addEventListener("click", () => openSettingsModalFlow());
  el("btn-settings-side").addEventListener("click", () => openSettingsModalFlow());
  el("btn-settings-side").title = "设置 (Ctrl+,)";
  el("btn-plus-side").addEventListener("click", () => void openCompressDialogFlow());
  el("btn-pkg-side").addEventListener("click", () => void openArchivesPicker());
  el("btn-trash-side").addEventListener("click", () => void deleteSelectedFlow());

  // Toolbar & address bar buttons
  el("addr-open-archive").addEventListener("click", () => void openArchivesPicker());
  el("addr-new-archive").addEventListener("click", () => void openCompressDialogFlow());
  el("addr-settings").addEventListener("click", () => openSettingsModalFlow());
  el("btn-new-tab").title = "打开压缩包（新标签页）";

  el("tool-new-folder").addEventListener("click", () => void createFolderLocalFlow());
  el("tool-cut").addEventListener("click", () => void cutOrCopyLocal(true));
  el("tool-copy-file").addEventListener("click", () => void cutOrCopyLocal(false));
  el("tool-paste").addEventListener("click", () => void pasteIntoLocalFlow());
  el("tool-rename").addEventListener("click", () => void renameSelectedLocalFlow());
  el("tool-delete").addEventListener("click", () => void deleteSelectedFlow());
  el("tool-extract").addEventListener("click", () => {
    if (activeTab().kind === "archive") void openExtractDialogFlow();
    else void extractSelectedLocalArchives(false);
  });
  el("tool-extract-here").addEventListener("click", () => {
    if (activeTab().kind === "archive") void quickExtractActiveArchive(false);
    else void extractSelectedLocalArchives(false);
  });
  el("tool-add-archive").addEventListener("click", () => {
    if (activeTab().kind === "archive") void addToZipFlow();
    else void openCompressDialogFlow();
  });
  el("tool-test").addEventListener("click", () => void runTestArchiveFlow());
  el("tool-lock").addEventListener("click", () => void setPasswordForArchiveFlow());

  el("tool-details-pane").addEventListener("click", toggleDetailsPane);
  el("btn-pane-top").addEventListener("click", toggleDetailsPane);
  el("tool-view").addEventListener("click", () => {
    state.compact = !state.compact;
    renderRowsWindow(false);
  });

  el("tool-sort").addEventListener("click", (e) => {
    e.stopPropagation();
    const t = activeTab();
    const fields: { id: TabState["sortField"]; label: string }[] = [
      { id: "name", label: "名称" },
      { id: "modified", label: "修改日期" },
      { id: "type", label: "类型" },
      { id: "size", label: "大小" },
    ];
    const items: MenuItemSpec[] = [
      ...fields.map((f) => ({
        label: f.label,
        checked: t.sortField === f.id,
        action: () => {
          if (t.sortField === f.id) t.sortAsc = !t.sortAsc;
          else {
            t.sortField = f.id;
            t.sortAsc = true;
          }
          renderRowsWindow(false);
        },
      })),
      { sep: true },
      { label: "升序", checked: t.sortAsc, action: () => { t.sortAsc = true; renderRowsWindow(false); } },
      { label: "降序", checked: !t.sortAsc, action: () => { t.sortAsc = false; renderRowsWindow(false); } },
    ];
    showDropdownMenu("sort-menu", (e.currentTarget as HTMLElement).getBoundingClientRect(), items, true);
  });

  el("tool-more").addEventListener("click", (e) => {
    e.stopPropagation();
    const s = state.settings!;
    const t = activeTab();
    const items: MenuItemSpec[] = [
      {
        label: s.showHidden ? "隐藏隐藏文件（当前显示）" : "显示隐藏文件",
        checked: s.showHidden,
        icon: "eye",
        action: () => {
          void (async () => {
            s.showHidden = !s.showHidden;
            state.settings = await api.saveSettings(s);
            renderRowsWindow(false);
          })();
        },
      },
      { label: "设为默认压缩工具 / 后缀名关联…", icon: "bookmark", action: () => openSettingsModalFlow("assoc") },
      { label: "复制当前位置路径", icon: "copy", action: () => {
        const p = t.kind === "local" ? t.localPath : t.archivePath;
        if (p) {
          navigator.clipboard.writeText(p).then(() => toast("路径已复制", "success")).catch(() => toast("复制失败", "error"));
        }
      } },
      {
        label: "刷新 (F5)",
        icon: "refresh",
        action: () => void refreshCurrentTab(true),
      },
      { sep: true },
      { label: "ZIP 文件名编码", icon: "settings", caption: false, action: openSettingsModalFlow },
      ...(["auto", "gbk", "utf8", "big5", "shift_jis", "cp437"] as string[]).map((enc) => ({
        label: "   编码：" + ({ auto: "自动", gbk: "GBK 中文", utf8: "UTF-8", big5: "Big5", shift_jis: "Shift-JIS", cp437: "CP437" }[enc] || enc),
        checked: s.zipEncoding === enc,
        action: () => void switchZipEncoding(enc),
      })),
      { sep: true },
      { label: "设置…", icon: "settings", action: openSettingsModalFlow },
    ];
    showDropdownMenu("more-menu", (e.currentTarget as HTMLElement).getBoundingClientRect(), items, true);
  });

  el("status-encoding").addEventListener("click", (e) => {
    if (activeTab().kind !== "archive") return;
    const s = state.settings!;
    const encs: { id: string; label: string }[] = [
      { id: "auto", label: "自动（UTF-8 / GBK 中文优先）" },
      { id: "gbk", label: "GBK 简体中文" },
      { id: "utf8", label: "UTF-8" },
      { id: "big5", label: "Big5 繁体中文" },
      { id: "shift_jis", label: "Shift-JIS 日文" },
      { id: "cp437", label: "CP437 原始" },
    ];
    showDropdownMenu(
      "more-menu",
      (e.currentTarget as HTMLElement).getBoundingClientRect(),
      encs.map((x) => ({ label: x.label, checked: s.zipEncoding === x.id, action: () => void switchZipEncoding(x.id) })),
      false,
    );
  });

  el("btn-addr-drop").addEventListener("click", (e) => {
    e.stopPropagation();
    const t = activeTab();
    const items: MenuItemSpec[] = t.history.map((loc, idx) => ({
      label: locLabel(loc),
      checked: idx === t.historyIndex,
      action: () => {
        t.historyIndex = idx;
        void applyLocation(t, t.history[idx]);
      },
    }));
    showDropdownMenu("addr-history-menu", (e.currentTarget as HTMLElement).getBoundingClientRect(), items, true);
  });

  // Breadcrumb clicks
  el("breadcrumb").addEventListener("click", (e) => {
    const target = (e.target as HTMLElement).closest<HTMLElement>(".crumb");
    if (!target) return;
    const t = activeTab();
    if (target.dataset.crumbHome) {
      t.kind = "home";
      t.title = "主页";
      pushHistory(t);
      renderAll();
    } else if (target.dataset.localTarget) {
      void loadLocalIntoTab(t, target.dataset.localTarget!, true);
    } else if (target.dataset.arcRoot) {
      t.innerPrefix = "";
      t.selected.clear();
      t.search = "";
      pushHistory(t);
      syncSearchBox();
      renderAll();
    } else if (target.dataset.arcPrefix) {
      t.innerPrefix = target.dataset.arcPrefix!;
      t.selected.clear();
      t.search = "";
      pushHistory(t);
      syncSearchBox();
      renderAll();
    }
  });

  // Address input edit
  el("addr-pill").addEventListener("click", (e) => {
    if ((e.target as HTMLElement).closest("button")) return;
    if (!(e.target as HTMLElement).closest(".crumb")) enterAddressEdit();
  });
  const addrInput = el<HTMLInputElement>("address-input");
  let addrCommitting = false;
  const finishAddressEdit = (commit: boolean) => {
    if (addrCommitting) return;
    addrCommitting = true;
    addrInput.classList.add("hidden");
    el("breadcrumb").classList.remove("hidden");
    el("addr-chev").classList.remove("hidden");
    el("addr-pill").classList.remove("editing");
    if (commit) void commitAddressInput(addrInput.value.trim());
    window.setTimeout(() => (addrCommitting = false), 50);
  };
  addrInput.addEventListener("keydown", (e) => {
    if (e.key === "Enter") {
      e.preventDefault();
      finishAddressEdit(true);
    } else if (e.key === "Escape") {
      e.preventDefault();
      finishAddressEdit(false);
    }
  });
  addrInput.addEventListener("blur", () => finishAddressEdit(true));

  // Column header sort
  el("column-headers").addEventListener("click", (e) => {
    const h = (e.target as HTMLElement).closest<HTMLElement>("[data-sort]");
    if (!h) return;
    const field = h.dataset.sort as TabState["sortField"];
    const t = activeTab();
    if (t.sortField === field) t.sortAsc = !t.sortAsc;
    else {
      t.sortField = field;
      t.sortAsc = true;
    }
    renderColumnHeaders();
    renderRowsWindow(false);
  });

  // Virtualized list scrolling & selection
  el("list-viewport").addEventListener("scroll", () => renderVisibleSlice(), { passive: true });
  el("list-rows").addEventListener("click", (e) => {
    if (Date.now() < suppressClickUntil) return;
    const rowEl = (e.target as HTMLElement).closest<HTMLElement>(".file-row");
    const t = activeTab();
    if (!rowEl) {
      t.selected.clear();
      refreshSelectionClasses();
      return;
    }
    const key = rowEl.dataset.key!;
    const idx = rowIndexByKey.get(key);
    if (idx === undefined) return;
    if (e.shiftKey && t.anchorKey && rowIndexByKey.has(t.anchorKey)) {
      const anchorIdx = rowIndexByKey.get(t.anchorKey)!;
      const [lo, hi] = idx < anchorIdx ? [idx, anchorIdx] : [anchorIdx, idx];
      if (!e.ctrlKey) t.selected.clear();
      for (let i = lo; i <= hi; i++) t.selected.add(currentDisplayRows[i].key);
    } else if (e.ctrlKey || e.metaKey) {
      if (t.selected.has(key)) t.selected.delete(key);
      else t.selected.add(key);
      t.anchorKey = key;
    } else {
      if (!(t.selected.size > 1 && t.selected.has(key))) {
        t.selected.clear();
        t.selected.add(key);
      } else {
        // Clicking inside a multi-selection keeps selection on mouseup; simplify to single on non-drag click
        t.selected.clear();
        t.selected.add(key);
      }
      t.anchorKey = key;
    }
    refreshSelectionClasses();
  });
  el("list-rows").addEventListener("dblclick", (e) => {
    const rowEl = (e.target as HTMLElement).closest<HTMLElement>(".file-row");
    if (!rowEl) return;
    const r = currentDisplayRows.find((x) => x.key === rowEl.dataset.key);
    if (r) void activateRow(r);
  });
  el("list-rows").addEventListener("contextmenu", (e) => {
    e.preventDefault();
    const rowEl = (e.target as HTMLElement).closest<HTMLElement>(".file-row");
    const t = activeTab();
    if (rowEl) {
      const key = rowEl.dataset.key!;
      if (!t.selected.has(key)) {
        t.selected.clear();
        t.selected.add(key);
        t.anchorKey = key;
        refreshSelectionClasses();
      }
    }
    openContextMenuForSelection(e.clientX, e.clientY);
  });
  el("list-viewport").addEventListener("contextmenu", (e) => {
    if ((e.target as HTMLElement).closest(".file-row")) return;
    e.preventDefault();
    openContextMenuForSelection(e.clientX, e.clientY);
  });

  // Drag files / folders OUT of an archive into Explorer / Desktop / any folder window
  el("list-rows").addEventListener("mousedown", (e) => {
    if (e.button !== 0) return;
    const t = activeTab();
    if (t.kind !== "archive" || !t.sessionId) return;
    const rowEl = (e.target as HTMLElement).closest<HTMLElement>(".file-row");
    if (!rowEl) return;
    const key = rowEl.dataset.key!;
    const rawPaths = t.selected.has(key) ? Array.from(t.selected) : [key];
    const validSet = new Set(t.entries.map((en) => en.path));
    const entryPaths = rawPaths.filter((p) => validSet.has(p));
    if (entryPaths.length === 0) return;
    pendingArchiveDrag = {
      startX: e.clientX,
      startY: e.clientY,
      entryPaths,
      sessionId: t.sessionId,
      archiveLabel: t.archiveInfo?.fileName || baseName(t.archivePath || "压缩包"),
      password: t.password || null,
      encrypted: !!t.archiveInfo?.encrypted,
      triggered: false,
    };
  });
  window.addEventListener("mousemove", (e) => {
    const pd = pendingArchiveDrag;
    if (!pd || pd.triggered) return;
    if ((e.buttons & 1) === 0) {
      pendingArchiveDrag = null;
      return;
    }
    if (Math.hypot(e.clientX - pd.startX, e.clientY - pd.startY) < 6) return;
    pd.triggered = true;
    suppressClickUntil = Date.now() + 600;
    const copy = { ...pd };
    pendingArchiveDrag = null;
    void runArchiveDragOut(copy.entryPaths, copy.sessionId, copy.password, copy.archiveLabel, copy.encrypted);
  });
  window.addEventListener("mouseup", () => {
    pendingArchiveDrag = null;
  });

  // Home view delegation
  el("home-view").addEventListener("click", (e) => {
    const t = e.target as HTMLElement;
    const actBtn = t.closest<HTMLElement>("[data-home-act]");
    if (actBtn) {
      const a = actBtn.dataset.homeAct;
      if (a === "open") void openArchivesPicker(true);
      else if (a === "compress") void openCompressDialogFlow([]);
      else if (a === "settings") openSettingsModalFlow();
      else if (a === "assoc") openSettingsModalFlow("assoc");
      else if (a === "default-open") void quickDefaultOpenWith();
      else if (a === "clear-recent") {
        void (async () => {
          state.settings = await api.clearRecent();
          renderSidebar();
          renderHomeView();
        })();
      }
      return;
    }
    const localBtn = t.closest<HTMLElement>("[data-home-open-local]");
    if (localBtn) {
      navigateLocalInActive(localBtn.dataset.homeOpenLocal!, false);
      return;
    }
    const arcBtn = t.closest<HTMLElement>("[data-home-open-archive]");
    if (arcBtn) void openArchiveFlow(arcBtn.dataset.homeOpenArchive!, { forceNewTab: true });
  });

  // Global click closes dropdowns
  document.addEventListener("click", (e) => {
    const target = e.target as HTMLElement;
    if (!target.closest(".dropdown-menu") && !target.closest(".context-menu")) closeAllMenus();
  });

  // Keyboard shortcuts
  document.addEventListener("keydown", (e) => {
    if (hasOpenModals()) return;
    const tag = (e.target as HTMLElement)?.tagName?.toLowerCase();
    const typing = tag === "input" || tag === "textarea" || tag === "select";

    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "f") {
      e.preventDefault();
      searchInput.focus();
      searchInput.select();
      return;
    }
    if (typing) return;

    if (e.key === "F5" || ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "r")) {
      e.preventDefault();
      void refreshCurrentTab(true);
    } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "o") {
      e.preventDefault();
      void openArchivesPicker();
    } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "n") {
      e.preventDefault();
      void openCompressDialogFlow();
    } else if ((e.ctrlKey || e.metaKey) && e.key === ",") {
      e.preventDefault();
      openSettingsModalFlow();
    } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "a") {
      const t = activeTab();
      if (t.kind === "home") return;
      e.preventDefault();
      for (const r of currentDisplayRows) t.selected.add(r.key);
      refreshSelectionClasses();
    } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "c") {
      if (activeTab().kind === "local") void cutOrCopyLocal(false);
      else void copySelectedPathsToClipboard();
    } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "x") {
      void cutOrCopyLocal(true);
    } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "v") {
      void pasteIntoLocalFlow();
    } else if (e.key === "Backspace" || (e.altKey && e.key === "ArrowLeft")) {
      e.preventDefault();
      if (e.altKey) void goBack();
      else void goUp();
    } else if (e.altKey && e.key === "ArrowRight") {
      e.preventDefault();
      void goForward();
    } else if (e.altKey && e.key === "ArrowUp") {
      e.preventDefault();
      void goUp();
    } else if (e.key === "Enter") {
      activateSelectedSingle();
    } else if (e.key === "Delete") {
      void deleteSelectedFlow();
    } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      const t = activeTab();
      if (t.kind === "home" || currentDisplayRows.length === 0) return;
      e.preventDefault();
      const dir = e.key === "ArrowDown" ? 1 : -1;
      const curIdx = t.anchorKey && rowIndexByKey.has(t.anchorKey) ? rowIndexByKey.get(t.anchorKey)! : -1;
      let next = curIdx + dir;
      if (next < 0) next = 0;
      if (next >= currentDisplayRows.length) next = currentDisplayRows.length - 1;
      if (!e.shiftKey) t.selected.clear();
      const chosen = currentDisplayRows[next];
      t.selected.add(chosen.key);
      t.anchorKey = chosen.key;
      // Scroll into view if needed
      const rowH = state.compact ? 30 : 38;
      const vp = el("list-viewport");
      if (next * rowH < vp.scrollTop) vp.scrollTop = next * rowH;
      else if ((next + 1) * rowH > vp.scrollTop + vp.clientHeight) vp.scrollTop = (next + 1) * rowH - vp.clientHeight;
      renderVisibleSlice();
      refreshSelectionClasses();
    }
  });
}

function toggleDetailsPane(): void {
  state.detailsPane = !state.detailsPane;
  renderDetailsPane();
  renderRowsWindow(false);
}

async function switchZipEncoding(enc: string): Promise<void> {
  if (!state.settings) return;
  state.settings.zipEncoding = enc;
  state.settings = await api.saveSettings(state.settings);
  const t = activeTab();
  if (t.kind === "archive") {
    loadingStart();
    try {
      const view = await api.openArchive(t.archivePath, t.password || null);
      t.sessionId = view.sessionId;
      t.entries = view.entries;
      t.archiveInfo = view.info;
      t.innerPrefix = "";
      t.selected.clear();
      toast("已应用新的文件名编码并重新解码列表", "success");
    } catch (e) {
      toast("切换编码后重新打开失败：" + errMessage(e), "error");
    } finally {
      loadingDone();
    }
  }
  renderAll();
}

function enterAddressEdit(): void {
  const t = activeTab();
  if (t.kind === "home") return;
  const inp = el<HTMLInputElement>("address-input");
  let val = "";
  if (t.kind === "local") val = t.localPath;
  else val = t.innerPrefix ? `${t.archivePath}\\${t.innerPrefix.replace(/\//g, "\\")}` : t.archivePath;
  inp.value = val;
  el("breadcrumb").classList.add("hidden");
  el("addr-chev").classList.add("hidden");
  el("addr-pill").classList.add("editing");
  inp.classList.remove("hidden");
  setTimeout(() => {
    inp.focus();
    inp.select();
  }, 20);
}

async function commitAddressInput(value: string): Promise<void> {
  if (!value) return;
  const t = activeTab();
  // If inside archive and input is a relative path inside archive
  if (t.kind === "archive" && !/^[A-Za-z]:[\\/]/.test(value) && !value.startsWith("\\\\")) {
    const norm = value.replace(/\\/g, "/").replace(/^\/+/, "").replace(/\/+$/, "");
    if (norm && t.entries.some((e) => e.path === norm || e.path.startsWith(norm + "/"))) {
      t.innerPrefix = norm;
      t.selected.clear();
      pushHistory(t);
      renderAll();
      return;
    }
  }
  try {
    const listing = await api.listDirectory(value);
    await loadLocalIntoTab(t, listing.path, true);
    return;
  } catch {
    // Not a local directory; try opening as archive file
    await openArchiveFlow(value, { forceNewTab: false });
  }
}

async function openArchivesPicker(reuseHome = false): Promise<void> {
  const paths = await pickArchivesToOpen();
  if (paths.length === 0) return;
  for (let i = 0; i < paths.length; i++) {
    await openArchiveFlow(paths[i], { forceNewTab: !(reuseHome && i === 0), reuseHome: reuseHome && i === 0 });
  }
}

async function quickDefaultOpenWith(): Promise<void> {
  try {
    const statuses = await api.getAssociations();
    const recommended = statuses.filter((s) => s.recommended).map((s) => s.ext);
    const updated = await api.setDefaultOpenWith(recommended);
    const n = updated.filter((s) => s.isDefault).length;
    state.settings = await api.getSettings();
    toast(`已执行「设为默认压缩工具」：推荐压缩格式已关联 Pakpak（当前生效 ${n} 项默认，可在设置里调整）`, "success", {
      label: "后缀名关联设置",
      onClick: () => openSettingsModalFlow("assoc"),
    });
  } catch (e) {
    toast("设置默认打开方式失败：" + errMessage(e), "error");
  }
}

// ---------------- Drag & Drop and Tauri Events ----------------

function setupTauriEvents(): void {
  listen<TaskProgress>("task-progress", (event) => {
    const p = event.payload;
    const existing = state.taskUi.get(p.taskId);
    if (existing) {
      existing.last = p;
      if (p.done && !existing.hideTimer) {
        const delay = p.success || p.message === "操作已取消" ? 8000 : 15000;
        existing.hideTimer = window.setTimeout(() => {
          existing.dismissed = true;
          renderTaskCards();
        }, delay);
      }
    } else {
      state.taskUi.set(p.taskId, {
        id: p.taskId,
        title: p.phase === "extract" ? (p.taskId.startsWith("drag-out") ? "拖出解压任务" : "解压任务") : p.phase === "compress" ? "压缩任务" : "完整性测试",
        phase: p.phase,
        last: p,
        startedAt: Date.now(),
        dismissed: false,
      });
      if (p.done) {
        const id = p.taskId;
        window.setTimeout(() => {
          const st = state.taskUi.get(id);
          if (st) {
            st.dismissed = true;
            renderTaskCards();
          }
        }, 3500);
      }
    }
    renderTaskCards();
  });

  listen("pending-actions-changed", () => {
    void drainPendingActions(isOffscreenMode);
  });

  // File drag-drop
  getCurrentWebview()
    .onDragDropEvent((ev) => {
      const t = ev.payload;
      if (t.type === "enter") {
        el("drop-overlay").classList.remove("hidden");
      } else if (t.type === "leave") {
        el("drop-overlay").classList.add("hidden");
      } else if (t.type === "drop") {
        el("drop-overlay").classList.add("hidden");
        const paths = t.paths || [];
        if (paths.length === 0) return;
        handleDroppedPaths(paths);
      }
    })
    .catch(() => {});
}

function handleDroppedPaths(paths: string[]): void {
  // Ignore our own temporary drag-staging files (e.g. dropped back onto Pakpak)
  paths = paths.filter((p) => !/[\\/]pakpakdrag[\\/]/i.test(p));
  if (paths.length === 0 || isOffscreenMode) return;
  // Archives (or single file) -> open; non-archives -> prefill compress dialog
  const nonArchives = paths.filter((p) => !isArchiveExtName(baseName(p)));
  if (nonArchives.length === 0) {
    void (async () => {
      for (let i = 0; i < paths.length; i++) {
        await openArchiveFlow(paths[i], { forceNewTab: true });
      }
    })();
  } else if (paths.length === 1 && nonArchives.length === 1) {
    // Single dropped non-archive item: if user is in archive, suggest compress; else open compress dialog prefilled
    void openCompressDialogFlow(paths);
  } else {
    // Mix or multiple: prefill compress dialog with all dropped sources
    void openCompressDialogFlow(paths);
  }
}

// ---------------- Archive drag-out to Explorer / Desktop ----------------

interface PendingArchiveDrag {
  startX: number;
  startY: number;
  entryPaths: string[];
  sessionId: string;
  archiveLabel: string;
  password: string | null;
  encrypted: boolean;
  triggered: boolean;
}

let pendingArchiveDrag: PendingArchiveDrag | null = null;
let suppressClickUntil = 0;
let dragOutBusy = false;

function getDragBadge(): HTMLDivElement {
  let badge = document.getElementById("drag-out-status") as HTMLDivElement | null;
  if (!badge) {
    badge = document.createElement("div");
    badge.id = "drag-out-status";
    badge.className = "drag-out-status hidden";
    badge.innerHTML = `<span class="spinner"></span><span class="drag-out-text"></span>`;
    document.body.appendChild(badge);
  }
  return badge;
}

function showDragBadge(text: string, ready = false): void {
  const b = getDragBadge();
  b.classList.remove("hidden");
  b.classList.toggle("ready", ready);
  (b.querySelector(".drag-out-text") as HTMLElement).textContent = text;
}

function hideDragBadge(): void {
  const b = document.getElementById("drag-out-status");
  if (b) b.classList.add("hidden");
}

async function runArchiveDragOut(
  entryPaths: string[],
  sessionId: string,
  initialPwd: string | null,
  archiveLabel: string,
  encrypted: boolean,
): Promise<void> {
  if (dragOutBusy) {
    toast("已有一批文件正在拖出，请稍候", "info");
    return;
  }
  dragOutBusy = true;
  try {
    let pwd = initialPwd;
    if (encrypted && !pwd) {
      const entered = await askPassword(archiveLabel, "压缩包已加密，请输入密码后再拖出文件");
      if (!entered) return;
      pwd = entered;
    }
    const res = await api.startArchiveDragOut({
      sessionId,
      selectedPaths: entryPaths,
      password: pwd,
      taskId: genTaskId("drag-out"),
    });

    if (isOffscreenMode && res.startsWith("OffscreenStaged:")) {
      const stagingDir = res.slice("OffscreenStaged:".length);
      document.body.dataset.dragStagingDir = stagingDir;
      showDragBadge(`拖出就绪（离屏验证）：后台解压完成并已提交暂存`, true);
      window.setTimeout(() => {
        const b = document.getElementById("drag-out-status");
        if (b) b.classList.add("hidden");
      }, 8000);
    }
    // Normal mode: real extraction progress card (bottom-right) and bottom status bar progress bar
    // update live via task-progress events; cancel button cancels both worker and pending drop.
  } catch (e) {
    hideDragBadge();
    toast("拖出失败：" + errMessage(e), "error");
  } finally {
    dragOutBusy = false;
  }
}

// ---------------- Shell launch actions (CLI & Explorer right-click verbs) ----------------

let isOffscreenMode = false;
let pendingActionBuf: PendingAction[] = [];
let pendingActionTimer: number | null = null;
let pendingActionChain: Promise<void> = Promise.resolve();

function uniquePathsCi(paths: string[]): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const p of paths) {
    const k = p.toLowerCase();
    if (!seen.has(k)) {
      seen.add(k);
      out.push(p);
    }
  }
  return out;
}

function joinLocalPath(dir: string, name: string): string {
  const clean = dir.replace(/[\\/]+$/, "");
  if (!clean) return name;
  if (/^[A-Za-z]:$/.test(clean)) return clean + "\\" + name;
  return clean + "\\" + name;
}

function archiveStemName(fileName: string): string {
  const lower = fileName.toLowerCase();
  const suffixes = [
    ".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst", ".tar.lzma", ".tar.lz", ".tar.lz4", ".tar.br", ".tar.z",
    ".cpio.gz", ".cpio.xz", ".cpio.bz2", ".7z.001", ".part01.rar", ".part1.rar",
    ".zipx", ".zip", ".7z", ".rar", ".tar", ".tgz", ".txz", ".tbz2", ".tbz", ".tzst", ".taz",
    ".gz", ".bz2", ".xz", ".zst", ".lzma", ".lz", ".lz4", ".br", ".z",
    ".cab", ".iso", ".img", ".lzh", ".lha", ".cpio", ".rpm", ".deb", ".xar", ".pkg",
    ".jar", ".apk", ".epub", ".xpi", ".ova",
  ];
  for (const s of suffixes) {
    if (lower.endsWith(s)) return fileName.slice(0, fileName.length - s.length);
  }
  const idx = fileName.lastIndexOf(".");
  return idx > 0 ? fileName.slice(0, idx) : fileName;
}

function schedulePendingActions(items: PendingAction[], offEnabled: boolean): void {
  if (items.length === 0) return;
  for (const it of items) {
    if (!pendingActionBuf.some((x) => x.action === it.action && x.path.toLowerCase() === it.path.toLowerCase())) {
      pendingActionBuf.push(it);
    }
  }
  if (pendingActionTimer !== null) {
    window.clearTimeout(pendingActionTimer);
    pendingActionTimer = null;
  }
  // Explorer launches one process per selected item for static verbs; coalesce into one batch.
  const delay = offEnabled ? 60 : 450;
  pendingActionTimer = window.setTimeout(() => {
    pendingActionTimer = null;
    const batch = pendingActionBuf;
    pendingActionBuf = [];
    pendingActionChain = pendingActionChain
      .then(() => runPendingActions(batch, offEnabled))
      .catch((e) => toast("执行右键菜单操作失败：" + errMessage(e), "error"));
  }, delay);
}

async function drainPendingActions(offEnabled: boolean): Promise<void> {
  try {
    const items = await api.getPendingActions();
    if (items.length) schedulePendingActions(items, offEnabled);
  } catch {
    // Ignore in non-Tauri preview
  }
}

async function runPendingActions(batch: PendingAction[], offEnabled: boolean): Promise<void> {
  const openPaths = uniquePathsCi(batch.filter((b) => b.action === "open").map((b) => b.path));
  for (let i = 0; i < openPaths.length; i++) {
    const reuseHome = i === 0 && activeTab().kind === "home";
    await openArchiveFlow(openPaths[i], {
      reuseHome,
      forceNewTab: !reuseHome,
    });
  }

  // Explicit context-menu actions (--extract-here / --compress etc.) run the same flow even in
  // offscreen mode, so they render only on the offscreen surface and can be automated/tested safely.
  // Plain positional paths only produce "open" actions above and never reach modal dialogs.

  const bgDirs = uniquePathsCi(batch.filter((b) => b.action === "compress-here").map((b) => b.path));
  for (const dir of bgDirs) {
    try {
      const listing = await api.listDirectory(dir);
      const children = listing.entries.map((e) => e.path);
      if (children.length === 0) {
        toast("该文件夹为空，请在打包窗口中手动选择要压缩的内容", "info");
      }
      await openCompressDialogFlow(children, dir);
    } catch (e) {
      toast("读取文件夹失败：" + errMessage(e), "error");
    }
  }

  const compressSources = uniquePathsCi(batch.filter((b) => b.action === "compress").map((b) => b.path));
  if (compressSources.length > 0) {
    const firstDir = parentLocalPath(compressSources[0]) || undefined;
    await openCompressDialogFlow(compressSources, firstDir);
  }

  for (const item of batch.filter((b) => b.action === "extract-here" || b.action === "extract-to")) {
    await runContextMenuExtract(item.path, item.action === "extract-to" ? "extract-to" : "extract-here");
  }
}

async function runContextMenuExtract(archivePath: string, mode: "extract-here" | "extract-to"): Promise<void> {
  let view: ArchiveSessionView | null = null;
  let pwd: string | null = null;
  try {
    view = await api.openArchive(archivePath, null);
  } catch (e) {
    if (errCode(e) === "PASSWORD_REQUIRED") {
      pwd = await askPassword(baseName(archivePath), "压缩包已加密，请输入解压密码");
      if (!pwd) return;
      try {
        view = await api.openArchive(archivePath, pwd);
      } catch (e2) {
        toast(errMessage(e2), "error");
        return;
      }
    } else {
      toast(`${baseName(archivePath)}：${errMessage(e)}`, "error");
      return;
    }
  }
  const parent = parentLocalPath(archivePath) || archivePath;
  const destDir =
    mode === "extract-to"
      ? joinLocalPath(parent, archiveStemName(view.info.fileName || baseName(archivePath)))
      : parent;
  const ok = await runExtractArchiveInto(view.sessionId, archivePath, {
    destDir,
    selectedPaths: [],
    innerPrefix: "",
    folderMode: "direct",
    overwriteMode: state.settings?.overwriteMode ?? "rename",
    password: pwd,
    openAfter: false,
    titleLabel: view.info.fileName || baseName(archivePath),
    archiveEncrypted: view.info.encrypted,
  });
  if (ok && activeTab().kind === "local") {
    await refreshCurrentTab(false);
  }
}

// ---------------- Boot ----------------

async function initApp(): Promise<void> {
  initStaticIcons();
  wireEvents();
  setupTauriEvents();

  const home = createHomeTab();
  state.tabs = [home];
  state.activeTabId = home.id;

  loadingStart();
  try {
    const [settings, formats, quick, profile] = await Promise.all([
      api.getSettings(),
      api.getFormats(),
      api.getQuickFolders(),
      api.getUserProfile(),
    ]);
    state.settings = settings;
    state.formats = formats;
    state.quickFolders = quick;
    state.userName = profile[0];
    state.userProfile = profile[1];
    state.drives = await api.getDrives();
  } catch (e) {
    toast("初始化读取配置失败：" + errMessage(e), "error");
    state.settings = await api.getSettings().catch(() => null);
  } finally {
    loadingDone();
  }

  renderAll();

  // Offscreen state must be known before handling startup shell actions
  let offView = "";
  try {
    const [offEnabled, view] = await api.getOffscreenState();
    isOffscreenMode = offEnabled;
    offView = view;
  } catch {
    // Non-Tauri browser preview fallback
  }

  // Open startup shell actions (double-click, file association, Open with, context menu verbs)
  try {
    await drainPendingActions(isOffscreenMode);
  } catch {
    // Keep home view
  }

  // Offscreen automation view selection (no focus changes, window stays offscreen)
  if (isOffscreenMode) {
    if (offView === "assoc") {
      openSettingsModalFlow("assoc");
    } else if (offView === "ctxmenu") {
      openSettingsModalFlow("ctxmenu");
    } else if (offView === "about") {
      openSettingsModalFlow("about");
    } else if (offView === "compress") {
      void openCompressDialogFlow([]);
    } else if (offView === "progress-demo") {
      window.setTimeout(() => {
        const id = "offscreen-progress-extract";
        registerTaskUi(id, "大型项目资料.7z", "extract");
        const t = state.taskUi.get(id);
        if (t) {
          t.last = {
            taskId: id,
            phase: "extract",
            percent: 46.5,
            processed: 48 * 1024 * 1024,
            total: 104 * 1024 * 1024,
            speedBps: 24 * 1024 * 1024,
            currentFile: "资料/项目文档/2026年度报告.pdf",
            done: false,
            success: false,
            message: "",
            outputPath: "",
          };
        }
        renderTaskCards();
      }, 500);
    } else if (offView === "compress-dropdown") {
      void openCompressDialogFlow([]);
      window.setTimeout(() => {
        openFluentSelectById("cmp-format");
      }, 450);
    } else if (offView === "dragtest") {
      window.setTimeout(() => {
        const rows = Array.from(document.querySelectorAll<HTMLElement>("#list-rows .file-row"));
        const dirRow = rows.find((r) => r.querySelector(".cell-type")?.textContent === "文件夹");
        const fileRow = rows.find((r) => r.querySelector(".cell-type")?.textContent !== "文件夹");
        const first = dirRow || rows[0];
        const second = fileRow && fileRow !== first ? fileRow : rows.find((r) => r !== first);
        if (!first) return;
        // Pure synthetic DOM events (never touches OS cursor or focus)
        first.dispatchEvent(new MouseEvent("click", { bubbles: true, button: 0 }));
        if (second) second.dispatchEvent(new MouseEvent("click", { bubbles: true, button: 0, ctrlKey: true }));
        first.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0, clientX: 400, clientY: 300 }));
        window.dispatchEvent(new MouseEvent("mousemove", { bubbles: true, buttons: 1, clientX: 480, clientY: 360 }));
      }, 1100);
    } else if (offView === "extract" && activeTab().kind === "archive") {
      void openExtractDialogFlow();
    }
  }

  // Update drives periodically (every 30s) for capacity bars
  window.setInterval(() => {
    void api.getDrives().then((d) => {
      state.drives = d;
      renderSidebar();
    });
  }, 30000);
}

void initApp();
