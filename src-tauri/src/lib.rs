pub mod codecs;
pub mod detect;
pub mod engine;
pub mod errors;
pub mod formats;
pub mod local_fs;
pub mod offscreen;
pub mod settings;
pub mod shell_menu;
pub mod types;
pub mod util;
pub mod win32;
pub mod win_assoc;

use engine::SessionStore;
use errors::{ApiError, AppResult};
use formats::zip_engine::update_zip_atomic;
use settings::SettingsManager;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State};
use types::{
    AppSettings, ArchiveSessionView, AssociationStatus, CompressRequest, CompressResult,
    ContextMenuOptions, ContextMenuStatus, DirListing, DriveInfo, ExtractRequest, ExtractResult,
    FormatInfo, PendingAction, PreviewResult,
};
use util::{ProgressReporter, TaskRegistry};

pub struct PendingActions(pub Mutex<Vec<PendingAction>>);

pub struct OffscreenStateHolder(pub offscreen::OffscreenConfig);

fn clean_fs_string(s: &str) -> String {
    let p = PathBuf::from(s);
    let abs = if p.is_absolute() {
        p
    } else {
        std::env::current_dir()
            .map(|c| c.join(&p))
            .unwrap_or(p)
    };
    let s = abs.to_string_lossy().to_string();
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        s
    }
}

fn resolve_against(arg: &str, cwd: &str) -> String {
    let p = PathBuf::from(arg);
    let full = if p.is_absolute() {
        p
    } else {
        Path::new(cwd).join(p)
    };
    let s = full.to_string_lossy().to_string();
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        s
    }
}

/// Parses command-line arguments (from file association, context menu verbs, or direct launch)
/// into structured actions. Understands:
/// `--open`, `--extract-here`, `--extract-to`, `--compress`, `--compress-here` (`%V` for background),
/// plus plain positional file paths (`open`). Skips `--screenshot` / `--offscreen-view` values.
pub fn parse_launch_actions(args: &[String], cwd: &str) -> Vec<PendingAction> {
    let mut out = Vec::new();
    let mut i = 1usize;
    let mut mode = "open";
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "--screenshot" | "--offscreen-view" => {
                i += 2;
                continue;
            }
            "--extract-here" => {
                mode = "extract-here";
                i += 1;
                continue;
            }
            "--extract-to" => {
                mode = "extract-to";
                i += 1;
                continue;
            }
            "--compress" => {
                mode = "compress";
                i += 1;
                continue;
            }
            "--compress-here" => {
                mode = "compress-here";
                i += 1;
                continue;
            }
            "--open" => {
                mode = "open";
                i += 1;
                continue;
            }
            "--offscreen" | "--headless" => {
                i += 1;
                continue;
            }
            _ => {}
        }
        if a.starts_with("--screenshot=") || a.starts_with("--offscreen-view=") {
            i += 1;
            continue;
        }
        if !a.starts_with('-') && !a.is_empty() {
            let p = resolve_against(a, cwd);
            let path = Path::new(&p);
            let ok = match mode {
                "compress" => path.exists(), // files or folders
                "compress-here" => path.is_dir(), // background folder path
                _ => path.is_file(),
            };
            if ok {
                out.push(PendingAction {
                    action: mode.to_string(),
                    path: p,
                });
            }
        }
        i += 1;
    }
    out
}

fn push_pending_actions(q: &mut Vec<PendingAction>, items: Vec<PendingAction>) {
    for it in items {
        if !q.iter().any(|e| e.action == it.action && e.path.eq_ignore_ascii_case(&it.path)) {
            q.push(it);
        }
    }
}

async fn spawn_heavy<F, T>(f: F) -> AppResult<T>
where
    F: FnOnce() -> AppResult<T> + Send + 'static,
    T: Send + 'static,
{
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| ApiError::new("TASK_JOIN_ERROR", e.to_string()))?
}

// ---------------- Settings & basic queries ----------------

#[tauri::command]
fn get_settings(state: State<'_, Arc<SettingsManager>>) -> AppSettings {
    state.get()
}

#[tauri::command]
fn save_settings(state: State<'_, Arc<SettingsManager>>, settings: AppSettings) -> AppSettings {
    state.update(settings)
}

#[tauri::command]
fn clear_recent_archives(state: State<'_, Arc<SettingsManager>>) -> AppSettings {
    state.clear_recent();
    state.get()
}

#[tauri::command]
fn get_supported_formats() -> Vec<FormatInfo> {
    detect::list_format_infos()
}

#[tauri::command]
fn get_offscreen_state(state: State<'_, Arc<OffscreenStateHolder>>) -> (bool, String) {
    (state.0.enabled, state.0.view.clone())
}

#[tauri::command]
fn get_pending_actions(state: State<'_, Arc<PendingActions>>) -> Vec<PendingAction> {
    if let Ok(mut q) = state.0.lock() {
        std::mem::take(&mut *q)
    } else {
        Vec::new()
    }
}

#[tauri::command]
fn get_quick_folders() -> Vec<DriveInfo> {
    local_fs::quick_folders()
}

#[tauri::command]
fn get_user_profile() -> (String, String) {
    let user = std::env::var("USERNAME").unwrap_or_else(|_| "用户".into());
    let profile = dirs::home_dir()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    (user, profile)
}

// ---------------- Local filesystem ----------------

#[tauri::command]
async fn get_drives() -> Vec<DriveInfo> {
    spawn_heavy(|| async_move_ok(local_fs::get_drives()))
        .await
        .unwrap_or_default()
}

fn async_move_ok<T>(v: T) -> AppResult<T> {
    Ok(v)
}

#[tauri::command]
async fn list_directory(path: String) -> AppResult<DirListing> {
    spawn_heavy(move || local_fs::list_directory(&clean_fs_string(&path))).await
}

#[tauri::command]
async fn create_local_folder(parent: String, name: String) -> AppResult<String> {
    spawn_heavy(move || local_fs::create_folder(&parent, &name)).await
}

#[tauri::command]
async fn rename_local_entry(path: String, new_name: String) -> AppResult<String> {
    spawn_heavy(move || local_fs::rename_local(&path, &new_name)).await
}

#[tauri::command]
async fn recycle_local_entries(paths: Vec<String>) -> AppResult<usize> {
    spawn_heavy(move || local_fs::delete_to_recycle_bin(paths)).await
}

#[tauri::command]
async fn paste_local_entries(sources: Vec<String>, dest_dir: String, cut: bool) -> AppResult<usize> {
    spawn_heavy(move || local_fs::paste_local_entries(sources, &dest_dir, cut)).await
}

#[tauri::command]
fn open_path_with_system(path: String) -> AppResult<()> {
    win32::shell_open(&path).map_err(|e| ApiError::new("SHELL_ERROR", e))
}

#[tauri::command]
fn reveal_path(path: String) -> AppResult<()> {
    win32::reveal_in_explorer(&path).map_err(|e| ApiError::new("SHELL_ERROR", e))
}

// ---------------- Archive operations ----------------

#[tauri::command]
async fn open_archive(
    path: String,
    password: Option<String>,
    settings: State<'_, Arc<SettingsManager>>,
    sessions: State<'_, Arc<SessionStore>>,
) -> AppResult<ArchiveSessionView> {
    let st = settings.inner().clone();
    let ss = sessions.inner().clone();
    let clean = clean_fs_string(&path);
    let enc = st.get().zip_encoding;
    let view = spawn_heavy(move || {
        engine::open_archive_session(&ss, &clean, password.as_deref(), &enc)
    })
    .await?;
    st.add_recent(&view.info.path);
    Ok(view)
}

#[tauri::command]
async fn extract_archive(
    req: ExtractRequest,
    app: AppHandle,
    settings: State<'_, Arc<SettingsManager>>,
    sessions: State<'_, Arc<SessionStore>>,
    tasks: State<'_, Arc<TaskRegistry>>,
) -> AppResult<ExtractResult> {
    let settings_val = settings.get();
    let ss = sessions.inner().clone();
    let ts = tasks.inner().clone();
    let cancel = ts.begin(&req.task_id);
    let task_id = req.task_id.clone();
    let rep = Arc::new(ProgressReporter::new(app, task_id.clone(), "extract", 0, cancel));
    let ts2 = ts.clone();

    spawn_heavy(move || {
        let r = engine::extract_archive_session(&ss, &req, &settings_val, rep);
        ts2.end(&task_id);
        r
    })
    .await
}

#[tauri::command]
async fn compress_archive(
    req: CompressRequest,
    app: AppHandle,
    settings: State<'_, Arc<SettingsManager>>,
    tasks: State<'_, Arc<TaskRegistry>>,
) -> AppResult<CompressResult> {
    let st = settings.inner().clone();
    let ts = tasks.inner().clone();
    let cancel = ts.begin(&req.task_id);
    let task_id = req.task_id.clone();
    let rep = Arc::new(ProgressReporter::new(app, task_id.clone(), "compress", 0, cancel));
    let ts2 = ts.clone();

    let result = spawn_heavy(move || {
        let r = engine::compress_files(&req, rep);
        ts2.end(&task_id);
        r
    })
    .await;

    if let Ok(ref r) = result {
        if let Some(first) = r.output_files.first() {
            let p = PathBuf::from(first);
            if p.is_file() {
                st.add_recent(first);
            }
        }
    }
    result
}

#[tauri::command]
async fn test_archive(
    session_id: String,
    password: Option<String>,
    task_id: String,
    app: AppHandle,
    settings: State<'_, Arc<SettingsManager>>,
    sessions: State<'_, Arc<SessionStore>>,
    tasks: State<'_, Arc<TaskRegistry>>,
) -> AppResult<usize> {
    let settings_val = settings.get();
    let ss = sessions.inner().clone();
    let ts = tasks.inner().clone();
    let cancel = ts.begin(&task_id);
    let tid2 = task_id.clone();
    let rep = Arc::new(ProgressReporter::new(app, task_id, "test", 0, cancel));
    spawn_heavy(move || {
        let r = engine::test_archive_session(
            &ss,
            &session_id,
            password.as_deref(),
            &settings_val,
            rep,
        );
        ts.end(&tid2);
        r
    })
    .await
}

#[tauri::command]
fn cancel_task(task_id: String, tasks: State<'_, Arc<TaskRegistry>>) -> bool {
    tasks.cancel(&task_id)
}

#[tauri::command]
async fn preview_entry(
    session_id: String,
    path: String,
    password: Option<String>,
    settings: State<'_, Arc<SettingsManager>>,
    sessions: State<'_, Arc<SessionStore>>,
) -> AppResult<PreviewResult> {
    let enc = settings.get().zip_encoding;
    let ss = sessions.inner().clone();
    spawn_heavy(move || {
        engine::preview_entry(&ss, &session_id, &path, password.as_deref(), &enc)
    })
    .await
}

#[tauri::command]
async fn open_entry_with_system(
    session_id: String,
    path: String,
    password: Option<String>,
    settings: State<'_, Arc<SettingsManager>>,
    sessions: State<'_, Arc<SessionStore>>,
) -> AppResult<String> {
    let settings_val = settings.get();
    let ss = sessions.inner().clone();
    spawn_heavy(move || {
        let extracted = engine::extract_entry_to_cache(
            &ss,
            &session_id,
            &path,
            password.as_deref(),
            &settings_val,
        )?;
        win32::shell_open(&extracted).map_err(|e| ApiError::new("SHELL_ERROR", e))?;
        Ok(extracted)
    })
    .await
}

#[tauri::command]
async fn open_nested_archive(
    session_id: String,
    path: String,
    password: Option<String>,
    settings: State<'_, Arc<SettingsManager>>,
    sessions: State<'_, Arc<SessionStore>>,
) -> AppResult<ArchiveSessionView> {
    let settings_val = settings.get();
    let enc = settings_val.zip_encoding.clone();
    let ss = sessions.inner().clone();
    spawn_heavy(move || {
        let extracted = engine::extract_entry_to_cache(
            &ss,
            &session_id,
            &path,
            password.as_deref(),
            &settings_val,
        )?;
        engine::open_archive_session(&ss, &extracted, password.as_deref(), &enc)
    })
    .await
}

#[tauri::command]
async fn add_files_to_zip(
    session_id: String,
    sources: Vec<String>,
    level: i32,
    password: String,
    task_id: String,
    app: AppHandle,
    settings: State<'_, Arc<SettingsManager>>,
    sessions: State<'_, Arc<SessionStore>>,
    tasks: State<'_, Arc<TaskRegistry>>,
) -> AppResult<ArchiveSessionView> {
    let session = sessions.get(&session_id)?;
    if !matches!(session.kind, detect::FormatKind::Zip) {
        return Err(ApiError::unsupported(
            "原地追加仅支持 ZIP；其他格式请新建压缩包以保障原包安全",
        ));
    }
    let bundle = util::collect_sources(&sources)?;
    let enc = settings.get().zip_encoding;
    let existing_pwd = if password.is_empty() {
        session.password.clone()
    } else {
        password
    };
    let pwd_for_write = existing_pwd.clone();
    let open_path = session.open_path.clone();

    let ts = tasks.inner().clone();
    let cancel = ts.begin(&task_id);
    let tid2 = task_id.clone();
    let rep = Arc::new(ProgressReporter::new(app, task_id, "compress", 0, cancel));
    rep.set_total(bundle.total_bytes.max(1));

    spawn_heavy(move || -> AppResult<()> {
        let r = update_zip_atomic(
            &open_path,
            &bundle.files,
            &bundle.dirs,
            &[],
            level,
            &pwd_for_write,
            &rep,
        );
        ts.end(&tid2);
        r.map(|_| ())
    })
    .await?;

    sessions.invalidate_path(&session.open_path);
    let ss = sessions.inner().clone();
    let pstr = session.open_path.to_string_lossy().to_string();
    let pwd_reopen = if existing_pwd.is_empty() {
        None
    } else {
        Some(existing_pwd)
    };
    spawn_heavy(move || {
        engine::open_archive_session(&ss, &pstr, pwd_reopen.as_deref(), &enc)
    })
    .await
}

#[tauri::command]
async fn delete_entries_from_zip(
    session_id: String,
    paths: Vec<String>,
    level: i32,
    password: String,
    task_id: String,
    app: AppHandle,
    settings: State<'_, Arc<SettingsManager>>,
    sessions: State<'_, Arc<SessionStore>>,
    tasks: State<'_, Arc<TaskRegistry>>,
) -> AppResult<ArchiveSessionView> {
    let session = sessions.get(&session_id)?;
    if !matches!(session.kind, detect::FormatKind::Zip) {
        return Err(ApiError::unsupported("仅支持从 ZIP 中直接删除条目"));
    }
    let enc = settings.get().zip_encoding;
    let existing_pwd = if password.is_empty() {
        session.password.clone()
    } else {
        password
    };
    let pwd_write = existing_pwd.clone();
    let open_path = session.open_path.clone();

    let ts = tasks.inner().clone();
    let cancel = ts.begin(&task_id);
    let tid2 = task_id.clone();
    let rep = Arc::new(ProgressReporter::new(app, task_id, "compress", 0, cancel));

    spawn_heavy(move || {
        let r = update_zip_atomic(&open_path, &[], &[], &paths, level, &pwd_write, &rep);
        ts.end(&tid2);
        r.map(|_| ())
    })
    .await?;

    sessions.invalidate_path(&session.open_path);
    let ss = sessions.inner().clone();
    let pstr = session.open_path.to_string_lossy().to_string();
    let pwd_reopen = if existing_pwd.is_empty() {
        None
    } else {
        Some(existing_pwd)
    };
    spawn_heavy(move || {
        engine::open_archive_session(&ss, &pstr, pwd_reopen.as_deref(), &enc)
    })
    .await
}

// ---------------- File association commands ----------------

#[tauri::command]
async fn get_association_status() -> AppResult<Vec<AssociationStatus>> {
    spawn_heavy(win_assoc::statuses).await
}

#[tauri::command]
async fn set_default_open_with(
    exts: Vec<String>,
    settings: State<'_, Arc<SettingsManager>>,
) -> AppResult<Vec<AssociationStatus>> {
    let st = settings.inner().clone();
    let exts_c = exts.clone();
    let res = spawn_heavy(move || win_assoc::set_associations(&exts_c, true)).await?;
    let mut s = st.get();
    s.associated_extensions = exts;
    st.update(s);
    Ok(res)
}

#[tauri::command]
async fn remove_file_associations(
    exts: Vec<String>,
    settings: State<'_, Arc<SettingsManager>>,
) -> AppResult<Vec<AssociationStatus>> {
    let st = settings.inner().clone();
    let exts_c = exts.clone();
    let res = spawn_heavy(move || win_assoc::set_associations(&exts_c, false)).await?;
    let mut s = st.get();
    s.associated_extensions.retain(|e| !exts.contains(e));
    st.update(s);
    Ok(res)
}

#[tauri::command]
async fn set_open_with_association(exts: Vec<String>, enabled: bool) -> AppResult<Vec<AssociationStatus>> {
    spawn_heavy(move || win_assoc::set_open_with_association(&exts, enabled)).await
}

#[tauri::command]
fn open_windows_default_apps() -> AppResult<()> {
    win_assoc::open_windows_default_apps_settings()
}

#[tauri::command]
fn get_context_menu_status() -> AppResult<ContextMenuStatus> {
    shell_menu::status()
}

#[tauri::command]
async fn apply_context_menu(
    options: ContextMenuOptions,
    state: State<'_, Arc<SettingsManager>>,
) -> AppResult<ContextMenuStatus> {
    let sm = state.inner().clone();
    spawn_heavy(move || {
        let st = shell_menu::apply(&options)?;
        let mut s = sm.get();
        s.ctx_menu = options;
        sm.update(s);
        Ok(st)
    })
    .await
}

fn drag_staging_root() -> PathBuf {
    std::env::temp_dir().join("PakpakDrag")
}

/// Removes abandoned drag staging folders older than 2 hours (called once on startup).
fn cleanup_stale_drag_staging() {
    let root = drag_staging_root();
    if let Ok(rd) = std::fs::read_dir(&root) {
        let cutoff = std::time::Duration::from_secs(2 * 3600);
        for entry in rd.flatten() {
            if let Ok(md) = entry.metadata() {
                if md.is_dir() {
                    if let Ok(modified) = md.modified() {
                        if modified.elapsed().map(|d| d > cutoff).unwrap_or(false) {
                            let _ = std::fs::remove_dir_all(entry.path());
                        }
                    }
                }
            }
        }
    }
}

#[tauri::command]
async fn prepare_archive_drag(
    session_id: String,
    selected_paths: Vec<String>,
    password: Option<String>,
    sessions: State<'_, Arc<SessionStore>>,
) -> AppResult<types::DragPrepareResult> {
    let ss = sessions.inner().clone();
    spawn_heavy(move || {
        let root = drag_staging_root();
        std::fs::create_dir_all(&root)?;
        let staging = root.join(format!("drag-{}-{}", chrono::Local::now().timestamp_millis(), std::process::id()));
        std::fs::create_dir_all(&staging)?;
        let items = match engine::extract_for_drag(&ss, &session_id, &selected_paths, password, &staging) {
            Ok(v) if !v.is_empty() => v,
            Ok(_) => {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(ApiError::new("EMPTY_DRAG", "未提取到可拖出的文件或文件夹"));
            }
            Err(e) => {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(e);
            }
        };
        use base64::Engine as _;
        let icon_b64 = base64::engine::general_purpose::STANDARD.encode(include_bytes!("../icons/32x32.png") as &[u8]);
        Ok(types::DragPrepareResult {
            staging_dir: staging.to_string_lossy().to_string(),
            items: items.into_iter().map(|p| p.to_string_lossy().to_string()).collect(),
            icon_base64: icon_b64,
        })
    })
    .await
}

#[tauri::command]
fn cleanup_archive_drag(staging_dir: String) -> AppResult<bool> {
    let root = drag_staging_root();
    let target = PathBuf::from(&staging_dir);
    if let (Ok(pr), Ok(tr)) = (root.canonicalize(), target.canonicalize()) {
        let name_ok = tr
            .file_name()
            .map(|n| n.to_string_lossy().starts_with("drag-"))
            .unwrap_or(false);
        if tr.parent() == Some(pr.as_path()) && name_ok {
            std::fs::remove_dir_all(&tr)?;
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]

pub fn run() {
    let initial_args: Vec<String> = std::env::args().collect();
    let off_cfg = offscreen::OffscreenConfig::from_args(&initial_args);
    start_webview_watchdog(initial_args.clone(), off_cfg.enabled);

    let cwd = std::env::current_dir()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    let initial_actions = parse_launch_actions(&initial_args, &cwd);
    let settings_manager = Arc::new(SettingsManager::load());

    let off_enabled = off_cfg.enabled;
    let screenshot_path = off_cfg.screenshot_path.clone();
    let off_view = off_cfg.view.clone();
    let off_delay = off_cfg.post_capture_delay_ms();

    let mut builder = tauri::Builder::default()
        .manage(Arc::new(PendingActions(Mutex::new(initial_actions))))
        .manage(settings_manager.clone())
        .manage(Arc::new(SessionStore::new()))
        .manage(Arc::new(TaskRegistry::new()))
        .manage(Arc::new(OffscreenStateHolder(off_cfg)))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_drag::init());

    if !off_enabled {
        // Single-instance forwarding (offscreen instances run independently and never focus user windows)
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, argv, cwd| {
            let actions = parse_launch_actions(&argv, &cwd);
            if !actions.is_empty() {
                if let Some(state) = app.try_state::<Arc<PendingActions>>() {
                    if let Ok(mut q) = state.0.lock() {
                        push_pending_actions(&mut q, actions);
                    }
                }
                let _ = app.emit("pending-actions-changed", ());
            }
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }));
    }

    builder = builder
        .setup(move |app| {
            if off_enabled {
                if let Some(w) = app.get_webview_window("main") {
                    // Strictly enforce offscreen placement; never set focus
                    let _ = w.set_position(tauri::PhysicalPosition::new(-20000, -20000));
                }
            } else if let Some(w) = app.get_webview_window("main") {
                let _ = w.unminimize();
                let _ = w.show();
            }

            let sm_bg = settings_manager.clone();
            std::thread::spawn(move || {
                cleanup_stale_drag_staging();
                if let Err(e) = win_assoc::ensure_registered() {
                    eprintln!("Pakpak association registration warning: {}", e.message);
                }
                // Re-apply enabled context menu on startup so exe path changes are reflected
                let s = sm_bg.get();
                if s.ctx_menu.enabled {
                    if let Err(e) = shell_menu::apply(&s.ctx_menu) {
                        eprintln!("Pakpak context menu sync warning: {}", e.message);
                    }
                }
            });

            if let Some(out_png) = screenshot_path.clone() {
                let app_handle = app.handle().clone();
                std::thread::spawn(move || {
                    use tauri::Manager as _;
                    let mut captured = false;
                    for _ in 0..160 {
                        std::thread::sleep(std::time::Duration::from_millis(250));
                        let hwnd_raw = app_handle
                            .get_webview_window("main")
                            .and_then(|w| w.hwnd().ok())
                            .map(|h| h.0 as isize)
                            .unwrap_or(0);
                        if hwnd_raw != 0 && win32::has_visible_render_widget(hwnd_raw) {
                            // Give frontend async data load and layout time to finish
                            std::thread::sleep(std::time::Duration::from_millis(off_delay));
                            for attempt in 0..3 {
                                match offscreen::capture_window_png(hwnd_raw, &out_png) {
                                    Ok(()) => {
                                        captured = true;
                                        eprintln!("Offscreen screenshot saved to {}", out_png.display());
                                        break;
                                    }
                                    Err(e) => {
                                        eprintln!("Offscreen capture attempt {} failed: {}", attempt + 1, e);
                                        std::thread::sleep(std::time::Duration::from_millis(400));
                                    }
                                }
                            }
                            break;
                        }
                    }
                    // Also ensure --offscreen-view reached frontend by giving a fallback extra delay
                    let _ = off_view;
                    std::process::exit(if captured { 0 } else { 2 });
                });
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_settings,
            save_settings,
            clear_recent_archives,
            get_supported_formats,
            get_pending_actions,
            get_offscreen_state,
            get_quick_folders,
            get_user_profile,
            get_drives,
            list_directory,
            create_local_folder,
            rename_local_entry,
            recycle_local_entries,
            paste_local_entries,
            open_path_with_system,
            reveal_path,
            open_archive,
            extract_archive,
            compress_archive,
            test_archive,
            cancel_task,
            preview_entry,
            open_entry_with_system,
            open_nested_archive,
            add_files_to_zip,
            delete_entries_from_zip,
            get_association_status,
            set_default_open_with,
            set_open_with_association,
            remove_file_associations,
            open_windows_default_apps,
            get_context_menu_status,
            apply_context_menu,
            prepare_archive_drag,
            cleanup_archive_drag,
        ]);

    let mut ctx = tauri::generate_context!();
    if off_enabled {
        if let Some(wc) = ctx.config_mut().app.windows.iter_mut().find(|w| w.label == "main") {
            wc.center = false;
            wc.x = Some(-20000.0);
            wc.y = Some(-20000.0);
            wc.width = 1280.0;
            wc.height = 800.0;
            wc.focus = false;
            wc.visible = true;
            wc.skip_taskbar = true;
            wc.always_on_top = false;
        }
    }

    builder
        .run(ctx)
        .expect("error while running Pakpak application");
}

#[cfg(test)]
mod launch_tests {
    use super::{parse_launch_actions, PendingAction};

    fn touch(p: &std::path::Path) {
        if let Some(par) = p.parent() {
            std::fs::create_dir_all(par).unwrap();
        }
        std::fs::write(p, b"data").unwrap();
    }

    #[test]
    fn parses_context_menu_actions_and_skips_offscreen_values() {
        let tmp = tempfile::tempdir().unwrap();
        let f1 = tmp.path().join("a.zip");
        let f2 = tmp.path().join("b.7z");
        touch(&f1);
        touch(&f2);
        let dir = tmp.path().join("my folder");
        std::fs::create_dir_all(&dir).unwrap();

        let s = |v: &str| v.to_string();
        let a1 = parse_launch_actions(
            &[s("pakpak.exe"), s("--extract-here"), f1.to_string_lossy().into_owned()],
            "",
        );
        assert_eq!(a1, vec![PendingAction { action: "extract-here".into(), path: f1.to_string_lossy().to_string() }]);

        // Compress accepts both folders and files and stays in compress mode for subsequent positionals
        let a2 = parse_launch_actions(
            &[s("pakpak.exe"), s("--compress"), dir.to_string_lossy().into_owned(), f2.to_string_lossy().into_owned()],
            "",
        );
        assert_eq!(a2.len(), 2);
        assert!(a2.iter().all(|a| a.action == "compress"));

        // Background %V passes a directory
        let a3 = parse_launch_actions(
            &[s("pakpak.exe"), s("--compress-here"), dir.to_string_lossy().into_owned()],
            "",
        );
        assert_eq!(a3[0].action, "compress-here");
        // --open on a folder must NOT be treated as an archive file
        let a4 = parse_launch_actions(
            &[s("pakpak.exe"), s("--open"), dir.to_string_lossy().into_owned()],
            "",
        );
        assert!(a4.is_empty());

        // Offscreen flags must consume their values, not treat them as files
        let png_path = tmp.path().join("shot.png");
        touch(&png_path);
        let a5 = parse_launch_actions(
            &[
                s("pakpak.exe"), s("--offscreen"), s("--screenshot"),
                png_path.to_string_lossy().into_owned(),
                s("--offscreen-view"), s("assoc"),
                f1.to_string_lossy().into_owned(),
            ],
            "",
        );
        assert_eq!(a5, vec![PendingAction { action: "open".into(), path: f1.to_string_lossy().to_string() }]);
    }
}

/// Self-healing WebView2 startup watchdog started before Tauri initializes WebView2.
fn start_webview_watchdog(saved_args: Vec<String>, offscreen_mode: bool) {
    #[cfg(windows)]
    {
        let compat_already = std::env::var("PAKPAK_WV_COMPAT").as_deref() == Ok("1");
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(if compat_already {
                6500
            } else if offscreen_mode {
                3200
            } else {
                4000
            }));
            if win32::has_visible_render_widget_for_current_process() {
                return;
            }
            if compat_already {
                if offscreen_mode {
                    std::process::exit(3); // Offscreen never pops error dialogs on user's desktop
                }
                win32::show_error_box(
                    "Pakpak 界面引擎启动失败",
                    "WebView2 渲染组件未能正常初始化。请更新 Microsoft Edge WebView2 Runtime，或检查系统安全软件/输入法钩子是否阻止了 WebView2 子进程。",
                );
                return;
            }
            if let Ok(exe_path) = std::env::current_exe() {
                let mut cmd = std::process::Command::new(exe_path);
                if saved_args.len() > 1 {
                    cmd.args(&saved_args[1..]);
                }
                let prev_args = std::env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS").unwrap_or_default();
                let merged = format!("{prev_args} --no-sandbox --disable-gpu-sandbox");
                cmd.env("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", merged)
                    .env("PAKPAK_WV_COMPAT", "1")
                    .env("PAKPAK_WAIT_PID", std::process::id().to_string());
                if cmd.spawn().is_ok() {
                    std::process::exit(0);
                }
            }
        });
    }
}
