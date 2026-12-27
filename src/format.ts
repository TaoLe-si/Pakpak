export function escapeHtml(s: string): string {
  return s
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

export function formatBytes(n: number): string {
  if (!n || n <= 0) return "0 B";
  if (n < 1024) return `${Math.round(n)} B`;
  const kb = n / 1024;
  if (kb < 1024) return kb < 10 ? `${kb.toFixed(1)} KB` : `${Math.round(kb)} KB`;
  const mb = kb / 1024;
  if (mb < 1024) return mb < 10 ? `${mb.toFixed(1)} MB` : `${Math.round(mb)} MB`;
  const gb = mb / 1024;
  return gb < 10 ? `${gb.toFixed(1)} GB` : `${Math.round(gb)} GB`;
}

/** Format like screenshot: 2026/9/20 1:00 */
export function formatDateShort(s: string, ts?: number): string {
  if (s) {
    const m = s.match(/^(\d{4})-(\d{2})-(\d{2})[ T](\d{2}):(\d{2})/);
    if (m) {
      return `${Number(m[1])}/${Number(m[2])}/${Number(m[3])} ${Number(m[4])}:${m[5]}`;
    }
    return s;
  }
  if (ts && ts > 0) {
    const d = new Date(ts * 1000);
    return `${d.getFullYear()}/${d.getMonth() + 1}/${d.getDate()} ${d.getHours()}:${String(d.getMinutes()).padStart(2, "0")}`;
  }
  return "";
}

export function fileTypeLabel(name: string, ext: string, isDir: boolean, isArchive: boolean): string {
  if (isDir) return "文件夹";
  const e = (ext || name.split(".").pop() || "").toLowerCase();
  const special: Record<string, string> = {
    zip: "ZIP 压缩文件",
    "7z": "7Z 压缩文件",
    rar: "RAR 压缩文件",
    tar: "TAR 归档文件",
    gz: "GZIP 压缩文件",
    bz2: "BZIP2 压缩文件",
    xz: "XZ 压缩文件",
    zst: "Zstandard 压缩文件",
    cab: "CAB Cabinet 归档",
    iso: "光盘映像文件",
    lzh: "LHA 压缩归档",
    lha: "LHA 压缩归档",
    exe: "应用程序",
    msi: "Windows 安装程序",
    txt: "文本文档",
    md: "Markdown 文档",
    json: "JSON 文档",
    log: "文本文档",
    pdf: "PDF 文档",
    doc: "Word 文档",
    docx: "Word 文档",
    xls: "Excel 工作表",
    xlsx: "Excel 工作表",
    ppt: "PowerPoint 演示文稿",
    pptx: "PowerPoint 演示文稿",
    png: "PNG 图像",
    jpg: "JPEG 图像",
    jpeg: "JPEG 图像",
    gif: "GIF 图像",
    webp: "WebP 图像",
    bmp: "BMP 图像",
    svg: "SVG 矢量图",
    mp4: "MP4 视频",
    mkv: "MKV 视频",
    mp3: "MP3 音频",
    wav: "WAV 音频",
    flac: "FLAC 音频",
    rs: "Rust 源文件",
    py: "Python 脚本",
    js: "JavaScript 脚本",
    ts: "TypeScript 文件",
    html: "HTML 网页",
    css: "CSS 样式表",
  };
  if (isArchive && !special[e]) return `${e.toUpperCase()} 压缩归档`;
  if (special[e]) return special[e];
  if (!e) return "文件";
  return `${e.toUpperCase()} 文件`;
}

export function archiveTypeLabel(e: { isDir: boolean; name: string; method: string; path: string; encrypted: boolean }): string {
  if (e.isDir) return "文件夹";
  const lower = e.name.toLowerCase();
  for (const suf of ["tar.gz", "tar.bz2", "tar.xz", "tar.zst", "7z.001", "tar.lzma", "tar.z"]) {
    if (lower.endsWith(suf)) return suf.toUpperCase() + " 压缩归档";
  }
  return fileTypeLabel(e.name, e.name.split(".").pop() || "", false, false);
}

export function baseName(p: string): string {
  const norm = p.replace(/\\/g, "/").replace(/\/+$/, "");
  return norm.split("/").pop() || p;
}

export function parentLocalPath(p: string): string | null {
  const norm = p.replace(/[\\/]+$/, "");
  if (/^[A-Za-z]:$/.test(norm)) return null; // already root like C:
  const idx = Math.max(norm.lastIndexOf("\\"), norm.lastIndexOf("/"));
  if (idx < 0) return null;
  if (idx === 2 && norm[1] === ":") return norm.slice(0, 3);
  return norm.slice(0, idx);
}

export function formatSpeed(bps: number): string {
  if (!bps) return "";
  return formatBytes(bps) + "/s";
}
