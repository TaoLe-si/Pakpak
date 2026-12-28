use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryInfo {
    pub id: usize,
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub packed_size: u64,
    pub modified: String,
    pub modified_ts: i64,
    pub encrypted: bool,
    pub method: String,
    pub crc32: String,
    pub is_hidden: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveInfo {
    pub path: String,
    pub file_name: String,
    pub format: String,
    pub kind: String,
    pub file_size: u64,
    pub total_size: u64,
    pub packed_total: u64,
    pub ratio: f64,
    pub encrypted: bool,
    pub header_encrypted: bool,
    pub solid: bool,
    pub multi_volume: bool,
    pub comment: String,
    pub can_update: bool,
    pub engine_note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveSessionView {
    pub session_id: String,
    pub info: ArchiveInfo,
    pub entries: Vec<EntryInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: String,
    pub modified_ts: i64,
    pub created: String,
    pub created_ts: i64,
    pub extension: String,
    pub is_archive: bool,
    pub is_hidden: bool,
    pub readonly: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirListing {
    pub path: String,
    pub parent: Option<String>,
    pub entries: Vec<LocalEntry>,
    pub total_count: usize,
    pub hidden_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveInfo {
    pub path: String,
    pub label: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub drive_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AppSettings {
    /// archive_parent: 压缩包所在目录 | custom: 指定目录 | ask: 每次询问
    pub extract_dir_mode: String,
    pub custom_extract_dir: String,
    /// smart: 智能判断是否套一层文件夹 | separate: 总是解压到压缩包名文件夹 | direct: 直接解压到目标目录
    pub folder_mode: String,
    /// overwrite | skip | rename
    pub overwrite_mode: String,
    /// auto | gbk | utf8 | shift_jis | big5 | cp437 | euc_kr
    pub zip_encoding: String,
    pub default_compress_format: String,
    pub compress_level: i32,
    pub encrypt_headers: bool,
    pub solid_archive: bool,
    pub volume_size_mb: u64,
    /// open: 用系统默认程序打开临时文件 | preview: 优先在右侧预览文本/图片
    pub double_click_action: String,
    pub show_hidden: bool,
    pub associated_extensions: Vec<String>,
    pub recent_archives: Vec<String>,
    pub ctx_menu: ContextMenuOptions,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            extract_dir_mode: "archive_parent".into(),
            custom_extract_dir: String::new(),
            folder_mode: "smart".into(),
            overwrite_mode: "rename".into(),
            zip_encoding: "auto".into(),
            default_compress_format: "7z".into(),
            compress_level: 5,
            encrypt_headers: true,
            solid_archive: true,
            volume_size_mb: 0,
            double_click_action: "open".into(),
            show_hidden: false,
            associated_extensions: Vec::new(),
            recent_archives: Vec::new(),
            ctx_menu: ContextMenuOptions::default(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractRequest {
    pub session_id: String,
    pub dest_dir: String,
    #[serde(default)]
    pub selected_paths: Vec<String>,
    #[serde(default)]
    pub inner_prefix: String,
    pub folder_mode: Option<String>,
    pub overwrite_mode: Option<String>,
    pub password: Option<String>,
    pub task_id: String,
    #[serde(default)]
    pub open_after: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractResult {
    pub dest_dir: String,
    pub written_files: usize,
    pub written_bytes: u64,
    pub skipped_files: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExistingOutput {
    pub path: String,
    pub size: String,
    pub modified: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompressRequest {
    #[serde(default)]
    pub confirmed_outputs: Vec<ExistingOutput>,
    pub sources: Vec<String>,
    pub dest_path: String,
    pub format: String,
    #[serde(default)]
    pub password: String,
    #[serde(default = "default_level")]
    pub level: i32,
    #[serde(default)]
    pub encrypt_headers: bool,
    #[serde(default = "default_true")]
    pub solid: bool,
    #[serde(default)]
    pub volume_size_mb: u64,
    pub task_id: String,
}

fn default_level() -> i32 {
    5
}
fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompressResult {
    pub dest_path: String,
    pub written_files: usize,
    pub written_bytes: u64,
    pub output_files: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskProgress {
    pub task_id: String,
    pub phase: String,
    pub percent: f64,
    pub processed: u64,
    pub total: u64,
    pub speed_bps: u64,
    pub current_file: String,
    pub done: bool,
    pub success: bool,
    pub message: String,
    pub output_path: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FormatInfo {
    pub id: String,
    pub name: String,
    pub exts: Vec<String>,
    pub group: String,
    pub recommended_assoc: bool,
    pub can_extract: bool,
    pub can_create: bool,
    pub description: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssociationStatus {
    pub ext: String,
    pub label: String,
    pub group: String,
    pub recommended: bool,
    pub is_default: bool,
    pub current_handler: String,
    pub associated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PendingAction {
    /// "open" | "compress" | "compress-here" | "extract-here" | "extract-to"
    pub action: String,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ContextMenuOptions {
    pub enabled: bool,
    pub archive_menu: bool,
    pub open_item: bool,
    pub extract_here: bool,
    pub extract_to: bool,
    pub compress_item: bool,
    pub background_item: bool,
}

impl Default for ContextMenuOptions {
    fn default() -> Self {
        Self {
            enabled: false,
            archive_menu: true,
            open_item: true,
            extract_here: true,
            extract_to: true,
            compress_item: true,
            background_item: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ContextMenuStatus {
    pub is_windows: bool,
    pub enabled: bool,
    pub archive_ext_registered: usize,
    pub archive_ext_total: usize,
    pub open_item: bool,
    pub extract_here: bool,
    pub extract_to: bool,
    pub compress_item: bool,
    pub background_item: bool,
    pub is_windows_11: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveDragOutRequest {
    pub session_id: String,
    pub selected_paths: Vec<String>,
    pub password: Option<String>,
    pub task_id: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewResult {
    pub kind: String, // "text" | "image" | "binary" | "too_large"
    pub content: String,
    pub truncated: bool,
    pub mime: String,
}
