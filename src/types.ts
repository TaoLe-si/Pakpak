export interface AppSettings {
  extractDirMode: string;
  customExtractDir: string;
  folderMode: string;
  overwriteMode: string;
  zipEncoding: string;
  defaultCompressFormat: string;
  compressLevel: number;
  encryptHeaders: boolean;
  solidArchive: boolean;
  volumeSizeMb: number;
  doubleClickAction: string;
  showHidden: boolean;
  associatedExtensions: string[];
  recentArchives: string[];
  ctxMenu: ContextMenuOptions;
}

export interface ContextMenuOptions {
  enabled: boolean;
  archiveMenu: boolean;
  openItem: boolean;
  extractHere: boolean;
  extractTo: boolean;
  compressItem: boolean;
  backgroundItem: boolean;
}

export interface ContextMenuStatus {
  isWindows: boolean;
  enabled: boolean;
  archiveExtRegistered: number;
  archiveExtTotal: number;
  openItem: boolean;
  extractHere: boolean;
  extractTo: boolean;
  compressItem: boolean;
  backgroundItem: boolean;
  isWindows11: boolean;
}

export interface PendingAction {
  action: string;
  path: string;
}

export interface DragPrepareResult {
  stagingDir: string;
  items: string[];
}

export interface EntryInfo {
  id: number;
  path: string;
  name: string;
  isDir: boolean;
  size: number;
  packedSize: number;
  modified: string;
  modifiedTs: number;
  encrypted: boolean;
  method: string;
  crc32: string;
  isHidden: boolean;
}

export interface ArchiveInfo {
  path: string;
  fileName: string;
  format: string;
  kind: string;
  fileSize: number;
  totalSize: number;
  packedTotal: number;
  ratio: number;
  encrypted: boolean;
  headerEncrypted: boolean;
  solid: boolean;
  multiVolume: boolean;
  comment: string;
  canUpdate: boolean;
  engineNote: string;
}

export interface ArchiveSessionView {
  sessionId: string;
  info: ArchiveInfo;
  entries: EntryInfo[];
}

export interface LocalEntry {
  name: string;
  path: string;
  isDir: boolean;
  size: number;
  modified: string;
  modifiedTs: number;
  created: string;
  createdTs: number;
  extension: string;
  isArchive: boolean;
  isHidden: boolean;
  readonly: boolean;
}

export interface DirListing {
  path: string;
  parent: string | null;
  entries: LocalEntry[];
  totalCount: number;
  hiddenCount: number;
}

export interface DriveInfo {
  path: string;
  label: string;
  totalBytes: number;
  freeBytes: number;
  driveType: string;
}

export interface ExtractRequest {
  sessionId: string;
  destDir: string;
  selectedPaths: string[];
  innerPrefix: string;
  folderMode: string | null;
  overwriteMode: string | null;
  password: string | null;
  taskId: string;
  openAfter: boolean;
}

export interface ExtractResult {
  destDir: string;
  writtenFiles: number;
  writtenBytes: number;
  skippedFiles: number;
}

export interface ExistingOutput {
  path: string;
  size: string;
  modified: string | null;
}

export interface CompressRequest {
  sources: string[];
  confirmedOutputs: ExistingOutput[];
  destPath: string;
  format: string;
  password: string;
  level: number;
  encryptHeaders: boolean;
  solid: boolean;
  volumeSizeMb: number;
  taskId: string;
}

export interface CompressResult {
  destPath: string;
  writtenFiles: number;
  writtenBytes: number;
  outputFiles: string[];
}

export interface TaskProgress {
  taskId: string;
  phase: string;
  percent: number;
  processed: number;
  total: number;
  speedBps: number;
  currentFile: string;
  done: boolean;
  success: boolean;
  message: string;
  outputPath: string;
}

export interface FormatInfo {
  id: string;
  name: string;
  exts: string[];
  group: string;
  recommendedAssoc: boolean;
  canExtract: boolean;
  canCreate: boolean;
  description: string;
}

export interface AssociationStatus {
  ext: string;
  label: string;
  group: string;
  recommended: boolean;
  isDefault: boolean;
  currentHandler: string;
  associated: boolean;
}

export interface PreviewResult {
  kind: string;
  content: string;
  truncated: boolean;
  mime: string;
}

export interface ApiErrorShape {
  code?: string;
  message?: string;
}
