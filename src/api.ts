import { invoke, Channel } from "@tauri-apps/api/core";
import { open as openDialog, save as saveDialog } from "@tauri-apps/plugin-dialog";
import type {
  AppSettings,
  ArchiveSessionView,
  AssociationStatus,
  CompressRequest,
  CompressResult,
  ContextMenuOptions,
  ContextMenuStatus,
  DirListing,
  DragPrepareResult,
  DriveInfo,
  ExtractRequest,
  ExtractResult,
  FormatInfo,
  PendingAction,
  PreviewResult,
} from "./types";

export function errMessage(err: unknown): string {
  if (!err) return "未知错误";
  if (typeof err === "string") return err;
  if (typeof err === "object") {
    const o = err as Record<string, unknown>;
    if (typeof o.message === "string" && o.message) return o.message;
    if (typeof o.error === "string") return o.error;
  }
  return String(err);
}

export function errCode(err: unknown): string {
  if (err && typeof err === "object") {
    const c = (err as Record<string, unknown>).code;
    if (typeof c === "string") return c;
  }
  return "";
}

export const api = {
  getSettings: () => invoke<AppSettings>("get_settings"),
  saveSettings: (settings: AppSettings) => invoke<AppSettings>("save_settings", { settings }),
  clearRecent: () => invoke<AppSettings>("clear_recent_archives"),
  getFormats: () => invoke<FormatInfo[]>("get_supported_formats"),
  getPendingActions: () => invoke<PendingAction[]>("get_pending_actions"),
  getOffscreenState: () => invoke<[boolean, string]>("get_offscreen_state"),
  getQuickFolders: () => invoke<DriveInfo[]>("get_quick_folders"),
  getUserProfile: () => invoke<[string, string]>("get_user_profile"),
  getDrives: () => invoke<DriveInfo[]>("get_drives"),
  listDirectory: (path: string) => invoke<DirListing>("list_directory", { path }),

  createFolder: (parent: string, name: string) =>
    invoke<string>("create_local_folder", { parent, name }),
  renameLocal: (path: string, newName: string) =>
    invoke<string>("rename_local_entry", { path, newName }),
  recycleLocal: (paths: string[]) => invoke<number>("recycle_local_entries", { paths }),
  pasteLocal: (sources: string[], destDir: string, cut: boolean) =>
    invoke<number>("paste_local_entries", { sources, destDir, cut }),
  openSystem: (path: string) => invoke<void>("open_path_with_system", { path }),
  revealPath: (path: string) => invoke<void>("reveal_path", { path }),

  openArchive: (path: string, password?: string | null) =>
    invoke<ArchiveSessionView>("open_archive", { path, password: password || null }),
  extractArchive: (req: ExtractRequest) => invoke<ExtractResult>("extract_archive", { req }),
  compressArchive: (req: CompressRequest) => invoke<CompressResult>("compress_archive", { req }),
  testArchive: (sessionId: string, password: string | null, taskId: string) =>
    invoke<number>("test_archive", { sessionId, password: password || null, taskId }),
  cancelTask: (taskId: string) => invoke<boolean>("cancel_task", { taskId }),
  previewEntry: (sessionId: string, path: string, password?: string | null) =>
    invoke<PreviewResult>("preview_entry", { sessionId, path, password: password || null }),
  openEntrySystem: (sessionId: string, path: string, password?: string | null) =>
    invoke<string>("open_entry_with_system", { sessionId, path, password: password || null }),
  openNestedArchive: (sessionId: string, path: string, password?: string | null) =>
    invoke<ArchiveSessionView>("open_nested_archive", {
      sessionId,
      path,
      password: password || null,
    }),
  addFilesToZip: (
    sessionId: string,
    sources: string[],
    level: number,
    password: string,
    taskId: string,
  ) =>
    invoke<ArchiveSessionView>("add_files_to_zip", {
      sessionId,
      sources,
      level,
      password,
      taskId,
    }),
  deleteEntriesFromZip: (
    sessionId: string,
    paths: string[],
    level: number,
    password: string,
    taskId: string,
  ) =>
    invoke<ArchiveSessionView>("delete_entries_from_zip", {
      sessionId,
      paths,
      level,
      password,
      taskId,
    }),

  getAssociations: () => invoke<AssociationStatus[]>("get_association_status"),
  setDefaultOpenWith: (exts: string[]) =>
    invoke<AssociationStatus[]>("set_default_open_with", { exts }),
  setOpenWithAssociation: (exts: string[], enabled: boolean) =>
    invoke<AssociationStatus[]>("set_open_with_association", { exts, enabled }),
  removeAssociations: (exts: string[]) =>
    invoke<AssociationStatus[]>("remove_file_associations", { exts }),
  openWindowsDefaultApps: () => invoke<void>("open_windows_default_apps"),
  getContextMenuStatus: () => invoke<ContextMenuStatus>("get_context_menu_status"),
  applyContextMenu: (options: ContextMenuOptions) =>
    invoke<ContextMenuStatus>("apply_context_menu", { options }),

  prepareArchiveDrag: (sessionId: string, selectedPaths: string[], password: string | null, taskId: string) =>
    invoke<DragPrepareResult>("prepare_archive_drag", { sessionId, selectedPaths, password, taskId }),
  cleanupArchiveDrag: (stagingDir: string) =>
    invoke<boolean>("cleanup_archive_drag", { stagingDir }),
  /** Starts native OS drag (CF_HDROP) via tauri-plugin-drag. Resolves after drop/cancel. */
  startDragFiles: async (items: string[], iconBase64: string): Promise<string> => {
    const channel = new Channel<{ result: string; cursorPos: { x: number; y: number } }>();
    const dropResult = new Promise<string>((resolve) => {
      channel.onmessage = (msg) => resolve(msg?.result || "Cancel");
    });
    const invokeDone = invoke<void>("plugin:drag|start_drag", {
      item: items,
      image: `data:image/png;base64,${iconBase64}`,
      options: { mode: "copy" },
      onEvent: channel,
    });
    await invokeDone;
    // `on_drop_callback` runs synchronously before the command returns; guard with a short timeout anyway.
    return Promise.race([
      dropResult,
      new Promise<string>((resolve) => window.setTimeout(() => resolve("Dropped"), 3000)),
    ]);
  },
};

export async function pickArchivesToOpen(): Promise<string[]> {
  const res = await openDialog({
    title: "打开压缩包",
    multiple: true,
    directory: false,
    filters: [
      {
        name: "压缩包与归档文件",
        extensions: [
          "zip", "7z", "rar", "tar", "gz", "tgz", "bz2", "xz", "zst", "lzma", "cab",
          "iso", "lzh", "lha", "cpio", "rpm", "deb", "xar", "001", "img", "pkg", "exe",
        ],
      },
      { name: "所有文件", extensions: ["*"] },
    ],
  });
  if (!res) return [];
  return Array.isArray(res) ? res : [res];
}

export async function pickLocalFiles(): Promise<string[]> {
  const res = await openDialog({
    title: "选择要压缩的文件",
    multiple: true,
    directory: false,
  });
  if (!res) return [];
  return Array.isArray(res) ? res : [res];
}

export async function pickLocalFolder(title = "选择文件夹"): Promise<string | null> {
  const res = await openDialog({ title, multiple: false, directory: true });
  if (!res) return null;
  return typeof res === "string" ? res : null;
}

export async function saveArchivePath(defaultPath: string): Promise<string | null> {
  const res = await saveDialog({
    title: "保存压缩包",
    defaultPath,
    filters: [{ name: "压缩归档文件", extensions: ["zip", "7z", "rar", "gz", "tar"] }],
  });
  return res || null;
}
