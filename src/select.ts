/**
 * Replaces native <select> popups (which use unstyled Win32 menus and classic arrow scrollbars)
 * with a Fluent dropdown panel styled entirely by our CSS, synced to the underlying <select>
 * element so existing `.value` getters/setters and `change` listeners work unchanged.
 */

interface OpenController {
  close: () => void;
}

let activeOpen: OpenController | null = null;
const CHECK_SVG = `<svg class="fluent-opt-check" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><polyline points="20 6 9 17 4 12"/></svg>`;
const CHEV_SVG = `<svg class="fluent-chev" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="6 9 12 15 18 9"/></svg>`;

interface OptionNode {
  value: string;
  label: string;
  disabled: boolean;
}

interface PanelGroup {
  label: string | null; // null = options before first optgroup
  options: OptionNode[];
}

function collectGroups(sel: HTMLSelectElement): PanelGroup[] {
  const groups: PanelGroup[] = [];
  let current: PanelGroup = { label: null, options: [] };
  for (const child of Array.from(sel.children)) {
    if (child instanceof HTMLOptGroupElement) {
      if (current.options.length > 0 || current.label !== null) groups.push(current);
      current = { label: child.label || child.getAttribute("label") || "", options: [] };
      for (const opt of Array.from(child.querySelectorAll("option"))) {
        current.options.push({ value: opt.value, label: opt.label || opt.textContent || opt.value, disabled: opt.disabled });
      }
      groups.push(current);
      current = { label: null, options: [] };
    } else if (child instanceof HTMLOptionElement) {
      current.options.push({ value: child.value, label: child.label || child.textContent || child.value, disabled: child.disabled });
    }
  }
  if (current.options.length > 0) groups.push(current);
  return groups;
}

export function closeOpenFluentSelect(): boolean {
  if (!activeOpen) return false;
  const ctl = activeOpen;
  activeOpen = null;
  ctl.close();
  return true;
}

export function openFluentSelectById(selectId: string): boolean {
  const sel = document.getElementById(selectId);
  if (!(sel instanceof HTMLSelectElement)) return false;
  const wrap = sel.nextElementSibling as HTMLElement | null;
  const btn = wrap?.classList.contains("fluent-select") ? wrap.querySelector<HTMLButtonElement>(".fluent-select-btn") : null;
  if (!btn) return false;
  btn.click();
  return !!activeOpen;
}

export function enhanceSelectsIn(root: ParentNode): void {
  root.querySelectorAll<HTMLSelectElement>("select:not([data-fluent-ready])").forEach((sel) => {
    enhanceOne(sel);
  });
}

function enhanceOne(sel: HTMLSelectElement): void {
  sel.dataset.fluentReady = "1";
  const groups = collectGroups(sel);

  // Hide native select visually while keeping it in DOM for value state and events
  sel.classList.add("fluent-native-hidden");
  sel.setAttribute("aria-hidden", "true");
  sel.tabIndex = -1;

  const wrap = document.createElement("div");
  wrap.className = "fluent-select";
  const inlineW = sel.style.width.trim();
  wrap.style.width = inlineW && inlineW !== "100%" ? inlineW : "100%";
  wrap.style.maxWidth = "100%";
  if (inlineW && inlineW !== "100%") wrap.style.flexShrink = "0";

  const btn = document.createElement("button");
  btn.type = "button";
  btn.className = "fluent-select-btn";
  btn.setAttribute("aria-haspopup", "listbox");
  btn.setAttribute("aria-expanded", "false");
  const txtSpan = document.createElement("span");
  txtSpan.className = "fluent-select-text";
  btn.appendChild(txtSpan);
  const chevWrap = document.createElement("span");
  chevWrap.className = "fluent-chev-wrap";
  chevWrap.innerHTML = CHEV_SVG;
  btn.appendChild(chevWrap);
  wrap.appendChild(btn);

  sel.insertAdjacentElement("afterend", wrap);

  const currentLabel = (): string => {
    const opt = Array.from(sel.options).find((o) => o.value === sel.value) || sel.options[sel.selectedIndex];
    return opt ? opt.label || opt.textContent || opt.value : sel.value || "";
  };

  const syncLabel = () => {
    txtSpan.textContent = currentLabel();
  };
  syncLabel();

  // Intercept programmatic `.value = ...` assignments on this instance so UI stays in sync
  const protoDesc = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")!;
  try {
    Object.defineProperty(sel, "value", {
      configurable: true,
      get(this: HTMLSelectElement) {
        return protoDesc.get!.call(this);
      },
      set(this: HTMLSelectElement, v: string) {
        protoDesc.set!.call(this, v);
        syncLabel();
      },
    });
  } catch {
    // Fallback if property cannot be redefined on exotic hosts
  }
  sel.addEventListener("change", syncLabel);

  let panel: HTMLDivElement | null = null;
  let highlightValue = sel.value;

  const closePanel = () => {
    if (!panel) return;
    panel.remove();
    panel = null;
    btn.classList.remove("open");
    btn.setAttribute("aria-expanded", "false");
    window.removeEventListener("pointerdown", onDocPointerDown, true);
    window.removeEventListener("keydown", onKeyDown, true);
    window.removeEventListener("resize", onReposition, true);
    window.removeEventListener("scroll", onReposition, true);
    if (activeOpen === myCtl) activeOpen = null;
  };

  const reposition = () => {
    if (!panel) return;
    const rect = btn.getBoundingClientRect();
    const width = Math.min(Math.max(rect.width, 240), Math.max(240, window.innerWidth - 24));
    panel.style.width = `${Math.round(width)}px`;
    panel.style.left = "0px";
    panel.style.top = "0px";
    const panelH = Math.min(panel.offsetHeight || 240, 320);
    const spaceBelow = window.innerHeight - rect.bottom - 10;
    const spaceAbove = rect.top - 10;
    let top: number;
    if (spaceBelow >= Math.min(panelH, 200) || spaceBelow >= spaceAbove) {
      top = rect.bottom + 4;
      if (top + panelH > window.innerHeight - 8) {
        panel.style.maxHeight = `${Math.max(140, window.innerHeight - top - 8)}px`;
      }
    } else {
      panel.style.maxHeight = `${Math.min(320, Math.max(150, spaceAbove - 4))}px`;
      const h = Math.min(panel.offsetHeight || panelH, spaceAbove - 4);
      top = Math.max(8, rect.top - h - 4);
    }
    const left = Math.min(Math.max(8, rect.left), Math.max(8, window.innerWidth - width - 8));
    panel.style.left = `${Math.round(left)}px`;
    panel.style.top = `${Math.round(top)}px`;
  };

  const onDocPointerDown = (e: PointerEvent) => {
    const t = e.target as Node | null;
    if (!t) return closePanel();
    if (panel && (panel.contains(t) || btn.contains(t))) return;
    closePanel();
  };

  const selectValue = (val: string) => {
    closePanel();
    if (sel.value !== val) {
      sel.value = val; // custom setter syncs label
      sel.dispatchEvent(new Event("change", { bubbles: true }));
    } else {
      syncLabel();
    }
  };

  const moveHighlight = (delta: number) => {
    if (!panel) return;
    const opts = Array.from(panel.querySelectorAll<HTMLElement>(".fluent-option:not(.disabled)"));
    if (opts.length === 0) return;
    let idx = opts.findIndex((o) => o.dataset.val === highlightValue);
    idx = idx < 0 ? 0 : (idx + delta + opts.length) % opts.length;
    highlightValue = opts[idx].dataset.val || "";
    opts.forEach((o) => o.classList.toggle("is-active", o.dataset.val === highlightValue));
    opts[idx].scrollIntoView({ block: "nearest" });
  };

  const onKeyDown = (e: KeyboardEvent) => {
    if (!panel) return;
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      closePanel();
      btn.focus();
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      e.stopPropagation();
      moveHighlight(1);
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      e.stopPropagation();
      moveHighlight(-1);
    } else if (e.key === "Enter") {
      e.preventDefault();
      e.stopPropagation();
      if (highlightValue) selectValue(highlightValue);
    } else if (e.key === "Tab") {
      closePanel();
    }
  };

  const onReposition = () => reposition();

  const openPanel = () => {
    if (panel) return;
    closeOpenFluentSelect();
    highlightValue = sel.value;

    panel = document.createElement("div");
    panel.className = "fluent-select-panel";
    panel.setAttribute("role", "listbox");
    panel.setAttribute("aria-label", currentLabel());

    const renderGroups = collectGroups(sel);
    for (const g of renderGroups) {
      if (g.label) {
        const gh = document.createElement("div");
        gh.className = "fluent-opt-group";
        gh.textContent = g.label;
        panel.appendChild(gh);
      }
      for (const opt of g.options) {
        const item = document.createElement("div");
        const isSel = opt.value === sel.value;
        item.className = "fluent-option" + (isSel ? " is-selected" : "") + (opt.disabled ? " disabled" : "") + (opt.value === highlightValue ? " is-active" : "");
        item.setAttribute("role", "option");
        item.setAttribute("aria-selected", String(isSel));
        item.dataset.val = opt.value;
        const labelSpan = document.createElement("span");
        labelSpan.className = "fluent-opt-text";
        labelSpan.textContent = opt.label;
        item.appendChild(labelSpan);
        const checkSpan = document.createElement("span");
        checkSpan.className = "fluent-check-wrap";
        checkSpan.innerHTML = isSel ? CHECK_SVG : "";
        item.appendChild(checkSpan);

        if (!opt.disabled) {
          item.addEventListener("mouseenter", () => {
            highlightValue = opt.value;
            panel?.querySelectorAll<HTMLElement>(".fluent-option").forEach((o) => o.classList.toggle("is-active", o === item));
          });
          item.addEventListener("click", (e) => {
            e.stopPropagation();
            selectValue(opt.value);
          });
        }
        panel.appendChild(item);
      }
    }

    document.body.appendChild(panel);
    btn.classList.add("open");
    btn.setAttribute("aria-expanded", "true");
    reposition();

    window.addEventListener("pointerdown", onDocPointerDown, true);
    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("resize", onReposition, true);
    window.addEventListener("scroll", onReposition, true);
  };

  const myCtl: OpenController = { close: closePanel };

  btn.addEventListener("click", (e) => {
    e.preventDefault();
    e.stopPropagation();
    if (panel) closePanel();
    else {
      openPanel();
      activeOpen = myCtl;
    }
  });
  btn.addEventListener("keydown", (e) => {
    if (!panel && (e.key === "ArrowDown" || e.key === "Enter" || e.key === " ")) {
      e.preventDefault();
      openPanel();
      activeOpen = myCtl;
    }
  });
}
