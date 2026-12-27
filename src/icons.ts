// Crisp line icons inspired by Windows 11 Fluent / Lucide geometry.
const PATHS: Record<string, string> = {
  back: '<path d="M15 18l-6-6 6-6"/>',
  forward: '<path d="M9 6l6 6-6 6"/>',
  up: '<path d="M12 19V5M5 12l7-7 7 7"/>',
  refresh: '<path d="M21 12a9 9 0 1 1-2.64-6.36"/><path d="M21 3v6h-6"/>',
  edit: '<path d="M12 20h9"/><path d="M16.5 3.5a2.12 2.12 0 0 1 3 3L7 19l-4 1 1-4Z"/>',
  search: '<circle cx="11" cy="11" r="7"/><path d="m21 21-4.3-4.3"/>',
  history: '<path d="M3 12a9 9 0 1 0 3-6.7L3 8"/><path d="M3 3v5h5"/><path d="M12 7v5l3 2"/>',
  chevronRight: '<path d="m9 18 6-6-6-6"/>',
  chevronDown: '<path d="m6 9 6 6 6-6"/>',
  chevronLeft: '<path d="m15 18-6-6 6-6"/>',
  chevronUp: '<path d="m18 15-6-6-6 6"/>',
  home: '<path d="m3 10 9-7 9 7v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z"/><path d="M9 22V12h6v10"/>',
  monitor: '<rect x="2.5" y="3.5" width="19" height="13" rx="2"/><path d="M8 21h8M12 16.5V21"/>',
  drive: '<rect x="2.5" y="8" width="19" height="10" rx="2"/><path d="M6 14h.01M10 14h.01"/><path d="M4 8l2.5-4h11L20 8"/>',
  bookmark: '<path d="M19 21l-7-4-7 4V5a2 2 0 0 1 2-2h10a2 2 0 0 1 2 2z"/>',
  plus: '<path d="M12 5v14M5 12h14"/>',
  x: '<path d="M18 6 6 18M6 6l12 12"/>',
  minus: '<path d="M5 12h14"/>',
  maximize: '<rect x="5" y="5" width="14" height="14" rx="2"/>',
  restore: '<rect x="4" y="8" width="12" height="12" rx="1.5"/><path d="M8 5h11a1 1 0 0 1 1 1v11"/>',
  check: '<path d="M20 6 9 17l-5-5"/>',
  checkCircle: '<circle cx="12" cy="12" r="9"/><path d="m8.5 12 2.5 2.5 5-5"/>',
  shieldCheck: '<path d="M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z"/><path d="m9 12 2 2 4-4"/>',
  lock: '<rect x="4" y="11" width="16" height="10" rx="2"/><path d="M8 11V7a4 4 0 0 1 8 0v4"/>',
  unlock: '<rect x="4" y="11" width="16" height="10" rx="2"/><path d="M8 11V7a4 4 0 0 1 7.5-2"/>',
  trash: '<path d="M3 6h18M8 6V4h8v2M19 6l-1 14H6L5 6"/><path d="M10 11v6M14 11v6"/>',
  copy: '<rect x="9" y="9" width="12" height="12" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/>',
  cut: '<circle cx="6" cy="6" r="3"/><circle cx="6" cy="18" r="3"/><path d="M20 4 8.12 15.88M14.47 14.48 20 20M8.12 8.12 12 12"/>',
  clipboard: '<rect x="8" y="2" width="8" height="4" rx="1"/><path d="M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2"/>',
  settings: '<circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06A1.65 1.65 0 0 0 4.68 15a1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06A1.65 1.65 0 0 0 9 4.68a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06A1.65 1.65 0 0 0 19.4 9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"/>',
  sliders: '<path d="M4 21v-7M4 10V3M12 21v-9M12 8V3M20 21v-5M20 12V3"/><path d="M1 14h6M9 8h6M17 16h6"/>',
  sort: '<path d="M11 5h10M11 9h7M11 13h4M3 17l3 3 3-3M6 18V4"/>',
  viewList: '<path d="M8 6h13M8 12h13M8 18h13M3 6h.01M3 12h.01M3 18h.01"/>',
  viewCompact: '<path d="M4 6h16M4 12h16M4 18h16"/>',
  panelRight: '<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M15 4v16"/>',
  openFolder: '<path d="M2 7a2 2 0 0 1 2-2h5l2 2h9a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2Z"/><path d="m13 13 4 4M17 13l-4 4"/>',
  folderPlus: '<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z"/><path d="M12 11v6M9 14h6"/>',
  extract: '<path d="M21 8v13H3V8"/><path d="M12 2v13"/><path d="m7 10 5 5 5-5"/><path d="M1 8h22"/>',
  extractHere: '<path d="M12 3v11m-4-4 4 4 4-4"/><rect x="3" y="15" width="18" height="6" rx="1.5"/>',
  addBox: '<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M3 9h18M12 12v5M9.5 14.5h5"/>',
  info: '<circle cx="12" cy="12" r="9"/><path d="M12 16v-4M12 8h.01"/>',
  globe: '<circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3a15 15 0 0 1 0 18 15 15 0 0 1 0-18z"/>',
  package: '<path d="M21 8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73l7 4a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16Z"/><path d="m3.3 7 8.7 5 8.7-5M12 22V12"/>',
  clock: '<circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/>',
  user: '<circle cx="12" cy="8" r="4"/><path d="M4 21v-1a8 8 0 0 1 16 0v1"/>',
  download: '<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4M7 10l5 5 5-5M12 15V3"/>',
  upload: '<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4M17 8l-5-5-5 5M12 3v12"/>',
  zap: '<path d="M13 2 3 14h9l-1 8 10-12h-9l1-8z"/>',
  eye: '<path d="M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7-10-7-10-7z"/><circle cx="12" cy="12" r="3"/>',
  alert: '<path d="m10.29 3.86-8.18 14A2 2 0 0 0 3.82 21h16.36a2 2 0 0 0 1.71-3.14l-8.18-14a2 2 0 0 0-3.42 0z"/><path d="M12 9v4M12 17h.01"/>',
  external: '<path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/><path d="M15 3h6v6M10 14 21 3"/>',
  more: '<circle cx="5" cy="12" r="1.2" fill="currentColor"/><circle cx="12" cy="12" r="1.2" fill="currentColor"/><circle cx="19" cy="12" r="1.2" fill="currentColor"/>',
  newArchive: '<rect x="4" y="3" width="16" height="18" rx="2"/><path d="M10 3v3M14 3v3M10 9v3M14 9v3"/><path d="M12 14v4M10 16h4"/>',
  archiveOpen: '<rect x="3" y="3" width="18" height="6" rx="1"/><path d="M5 9v11h14V9M10 13h4"/>',
  terminal: '<rect x="3" y="4" width="18" height="16" rx="2"/><path d="m7 9 3 3-3 3M13 15h4"/>',
};

export function icon(name: string, size = 18, cls = ""): string {
  const body = PATHS[name] || PATHS.package;
  return `<svg class="ic ${cls}" width="${size}" height="${size}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${body}</svg>`;
}

export function folderIcon(size = 20): string {
  return `<svg width="${size}" height="${size}" viewBox="0 0 24 24" aria-hidden="true" style="flex-shrink:0">
    <defs><linearGradient id="fg${size}" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#ffe28a"/><stop offset="1" stop-color="#ffc64d"/></linearGradient></defs>
    <path d="M2.5 6.2c0-1.1.9-2 2-2h4.2l2 2h8.8c1.1 0 2 .9 2 2V17c0 1.1-.9 2-2 2h-15c-1.1 0-2-.9-2-2V6.2z" fill="#f0b429" stroke="#d99a12" stroke-width=".8"/>
    <path d="M2.5 8.6c0-.8.7-1.4 1.5-1.4h16c.8 0 1.5.6 1.5 1.4v8.2c0 1-.8 1.8-1.8 1.8H4.3c-1 0-1.8-.8-1.8-1.8V8.6z" fill="url(#fg${size})" stroke="#e3ac2a" stroke-width=".7"/>
  </svg>`;
}

export function appLogo(size = 24): string {
  return `<svg width="${size}" height="${size}" viewBox="0 0 64 64" aria-hidden="true" style="flex-shrink:0">
    <defs><linearGradient id="lg" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#ef935e"/><stop offset="1" stop-color="#c65e3d"/></linearGradient></defs>
    <rect x="7" y="17" width="50" height="41" rx="7" fill="url(#lg)"/>
    <rect x="4" y="11" width="56" height="11" rx="4" fill="#f5a370"/>
    <rect x="28" y="11" width="8" height="47" fill="#fff2e4"/>
    <rect x="25" y="24" width="14" height="12" rx="3" fill="#ffffff" stroke="#c96a45" stroke-width="2"/>
    <rect x="29" y="28" width="6" height="4" rx="1" fill="#c96a45"/>
  </svg>`;
}

export function driveIcon(size = 20): string {
  return `<svg width="${size}" height="${size}" viewBox="0 0 24 24" fill="none" stroke="#3b7dd8" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" style="flex-shrink:0">
    <rect x="2.5" y="9" width="19" height="9" rx="2" fill="#dbe9fc"/>
    <path d="M5 9l2-5h10l2 5"/>
    <circle cx="17.5" cy="13.5" r="1" fill="#3b7dd8" stroke="none"/>
    <path d="M6 13.5h4"/>
  </svg>`;
}

export function fileIconFor(ext: string, isDir: boolean, isArchive: boolean, size = 20): string {
  if (isDir) return folderIcon(size);
  if (isArchive) {
    return `<svg width="${size}" height="${size}" viewBox="0 0 24 24" style="flex-shrink:0" aria-hidden="true">
      <rect x="3.5" y="3" width="17" height="18" rx="2.4" fill="#e8a47e" stroke="#c77147" stroke-width=".8"/>
      <rect x="10" y="3" width="4" height="11" fill="#fff3e8"/>
      <rect x="9.5" y="11" width="5" height="4" rx="1" fill="#b85c3c"/>
    </svg>`;
  }
  const e = ext.toLowerCase();
  let bg = "#e8eef7", stroke = "#7b95bd", label = (e.slice(0, 4) || "FILE").toUpperCase(), fg = "#3d5a85";
  if (["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "ico", "tif", "tiff"].includes(e)) {
    bg = "#efe5fb"; stroke = "#b48ce0"; fg = "#6f42ad"; label = "IMG";
  } else if (["mp4", "mkv", "avi", "mov", "webm", "wmv", "flv"].includes(e)) {
    bg = "#fde8e8"; stroke = "#e58c8c"; fg = "#b52b2b"; label = "VID";
  } else if (["mp3", "wav", "flac", "ogg", "m4a", "aac"].includes(e)) {
    bg = "#e3f6ea"; stroke = "#74c48f"; fg = "#23773e"; label = "AUD";
  } else if (["txt", "md", "log", "ini", "cfg", "json", "csv", "toml"].includes(e)) {
    bg = "#f2f3f5"; stroke = "#c3c7ce"; fg = "#555e6b"; label = e.slice(0, 4).toUpperCase() || "TXT";
  } else if (["doc", "docx", "wps", "rtf", "odt"].includes(e)) {
    bg = "#e4effe"; stroke = "#78a5ea"; fg = "#1f5db8"; label = "DOC";
  } else if (["xls", "xlsx", "csv", "et"].includes(e)) {
    bg = "#e6f5eb"; stroke = "#74be8a"; fg = "#1e7038"; label = "XLS";
  } else if (["ppt", "pptx"].includes(e)) {
    bg = "#fdeee4"; stroke = "#e59b6e"; fg = "#b64f1c"; label = "PPT";
  } else if (["pdf"].includes(e)) {
    bg = "#fde7e7"; stroke = "#df7b7b"; fg = "#b22222"; label = "PDF";
  } else if (["rs", "js", "ts", "py", "java", "c", "cpp", "h", "go", "html", "css"].includes(e)) {
    bg = "#e4f2fd"; stroke = "#70aad8"; fg = "#1d5fa0"; label = "CODE";
  } else if (["exe", "msi", "bat", "cmd", "ps1", "com"].includes(e)) {
    bg = "#e8ebf2"; stroke = "#8d98ab"; fg = "#3a4556"; label = "EXE";
  } else if (["iso", "dmg", "img"].includes(e)) {
    bg = "#e9f0f6"; stroke = "#7b94ab"; fg = "#395670"; label = "ISO";
  }
  return `<svg width="${size}" height="${size}" viewBox="0 0 24 24" style="flex-shrink:0" aria-hidden="true">
    <path d="M5 2.8h8.5L20 9.3V20c0 1.1-.9 2-2 2H5c-1.1 0-2-.9-2-2V4.8c0-1.1.9-2 2-2z" fill="${bg}" stroke="${stroke}" stroke-width=".8"/>
    <path d="M13.5 2.8V9h6.5" fill="#ffffff" opacity=".6"/>
    <text x="12" y="16.5" text-anchor="middle" font-size="${label.length > 3 ? 5.4 : 6.5}" font-weight="700" font-family="Segoe UI, sans-serif" fill="${fg}">${label}</text>
  </svg>`;
}
