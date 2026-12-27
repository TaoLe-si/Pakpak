//! Local filesystem browsing, drives, rename and Recycle-Bin deletion for the Explorer-style UI.

use crate::detect::is_archive_name;
use crate::errors::{ApiError, AppResult};
use crate::types::{DirListing, DriveInfo, LocalEntry};
use crate::util::{extended_path, system_time_to_ts};
use crate::win32;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

fn ts_from_opt(t: std::io::Result<SystemTime>) -> i64 {
    t.ok().map(system_time_to_ts).unwrap_or(0)
}

pub fn get_drives() -> Vec<DriveInfo> {
    win32::list_drives_raw()
        .into_iter()
        .map(|d| DriveInfo {
            path: d.path,
            label: d.label,
            total_bytes: d.total_bytes,
            free_bytes: d.free_bytes,
            drive_type: d.drive_type,
        })
        .collect()
}

pub fn quick_folders() -> Vec<DriveInfo> {
    let mut out = Vec::new();
    let mut push_folder = |kind: &str, path: Option<PathBuf>| {
        if let Some(p) = path {
            out.push(DriveInfo {
                path: p.to_string_lossy().to_string(),
                label: kind.to_string(),
                total_bytes: 0,
                free_bytes: 0,
                drive_type: "folder".into(),
            });
        }
    };
    push_folder("桌面", dirs::desktop_dir());
    push_folder("下载", dirs::download_dir());
    push_folder("文档", dirs::document_dir());
    push_folder("图片", dirs::picture_dir());
    out
}

pub fn list_directory(path: &str) -> AppResult<DirListing> {
    let p = PathBuf::from(path);
    if !p.exists() {
        return Err(ApiError::new("FILE_NOT_FOUND", format!("目录不存在: {path}")));
    }
    if !p.is_dir() {
        return Err(ApiError::invalid("该路径不是文件夹"));
    }
    let parent = p.parent().map(|pp| pp.to_string_lossy().to_string());
    let canonical_or_clean = clean_path_string(&p);

    let mut entries = Vec::new();
    let mut total_count = 0usize;
    let mut hidden_count = 0usize;
    let read = fs::read_dir(&p)
        .map_err(|e| ApiError::new("IO_ERROR", format!("无法访问目录 {}: {e}", p.display())))?;

    for item in read {
        let Ok(entry) = item else { continue };
        let name = entry.file_name().to_string_lossy().to_string();
        let Ok(meta) = entry.metadata() else { continue };
        let is_dir = meta.is_dir();

        let mut is_hidden = name.starts_with('.') && name != "." && name != "..";
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            // FILE_ATTRIBUTE_HIDDEN = 0x2
            if meta.file_attributes() & 0x2 != 0 {
                is_hidden = true;
            }
        }
        total_count += 1;
        if is_hidden {
            hidden_count += 1;
        }

        let ext = if is_dir {
            String::new()
        } else {
            lower_ext_label(&name)
        };
        let full_path = entry.path().to_string_lossy().to_string();
        entries.push(LocalEntry {
            name,
            path: full_path,
            is_dir,
            size: if is_dir { 0 } else { meta.len() },
            modified: crate::util::format_timestamp(ts_from_opt(meta.modified())),
            modified_ts: ts_from_opt(meta.modified()),
            created: crate::util::format_timestamp(ts_from_opt(meta.created())),
            created_ts: ts_from_opt(meta.created()),
            extension: ext,
            is_archive: !is_dir && is_archive_name(&entry.file_name().to_string_lossy()),
            is_hidden,
            readonly: meta.permissions().readonly(),
        });
    }

    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    Ok(DirListing {
        path: canonical_or_clean,
        parent,
        entries,
        total_count,
        hidden_count,
    })
}

fn clean_path_string(p: &Path) -> String {
    let s = p.to_string_lossy().to_string();
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        s
    }
}

fn lower_ext_label(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    for suf in [".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst", ".7z.001"] {
        if lower.ends_with(suf) {
            return suf[1..].to_string();
        }
    }
    Path::new(name)
        .extension()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

pub fn create_folder(parent: &str, name: &str) -> AppResult<String> {
    let clean = crate::util::sanitize_component(name);
    let target = PathBuf::from(parent).join(&clean);
    let final_p = crate::util::unique_rename_target(&target);
    fs::create_dir_all(extended_path(&final_p))?;
    Ok(clean_path_string(&final_p))
}

pub fn rename_local(path: &str, new_name: &str) -> AppResult<String> {
    let p = PathBuf::from(path);
    if !p.exists() {
        return Err(ApiError::new("FILE_NOT_FOUND", "原文件不存在"));
    }
    let clean = crate::util::sanitize_component(new_name);
    if clean.is_empty() {
        return Err(ApiError::invalid("文件名不能为空"));
    }
    let parent = p.parent().unwrap_or_else(|| Path::new(""));
    let target = parent.join(&clean);
    fs::rename(extended_path(&p), extended_path(&target)).map_err(|e| {
        ApiError::new("IO_ERROR", format!("重命名失败: {e}"))
    })?;
    Ok(clean_path_string(&target))
}

pub fn delete_to_recycle_bin(paths: Vec<String>) -> AppResult<usize> {
    let mut n = 0usize;
    for p in paths {
        let pb = PathBuf::from(&p);
        if !pb.exists() {
            continue;
        }
        win32::move_to_recycle_bin(&pb)
            .map_err(|e| ApiError::new("DELETE_ERROR", format!("{p}: {e}")))?;
        n += 1;
    }
    Ok(n)
}

pub fn path_exists(path: &str) -> bool {
    Path::new(path).exists()
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> AppResult<u64> {
    fs::create_dir_all(extended_path(dst))?;
    let mut total = 0u64;
    for e in fs::read_dir(src)? {
        let e = e?;
        let ft = e.file_type()?;
        if ft.is_symlink() {
            continue;
        }
        let s = e.path();
        let d = dst.join(e.file_name());
        if ft.is_dir() {
            total += copy_dir_recursive(&s, &d)?;
        } else if ft.is_file() {
            let target = crate::util::apply_overwrite_policy(&d, "rename").unwrap_or(d.clone());
            total += fs::copy(extended_path(&s), extended_path(&target))?;
        }
    }
    Ok(total)
}

pub fn paste_local_entries(sources: Vec<String>, dest_dir: &str, cut: bool) -> AppResult<usize> {
    let dest = PathBuf::from(dest_dir);
    if !dest.is_dir() {
        return Err(ApiError::invalid("目标位置不是文件夹"));
    }
    let mut count = 0usize;
    for src_s in sources {
        let src = PathBuf::from(&src_s);
        if !src.exists() {
            continue;
        }
        let name = src.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "item".into());
        let target_base = dest.join(&name);
        if src == target_base {
            continue; // same location
        }
        if cut {
            let target = if target_base.exists() {
                crate::util::unique_rename_target(&target_base)
            } else {
                target_base
            };
            if fs::rename(extended_path(&src), extended_path(&target)).is_ok() {
                count += 1;
            } else {
                let meta = fs::metadata(&src)?;
                if meta.is_dir() {
                    copy_dir_recursive(&src, &target)?;
                    let _ = std::process::Command::new("cmd.exe").args(["/c", "rd", "/s", "/q"]).arg(&src).status();
                } else {
                    fs::copy(extended_path(&src), extended_path(&target))?;
                    let _ = fs::remove_file(&src);
                }
                count += 1;
            }
        } else {
            let target = crate::util::unique_rename_target(&target_base);
            let meta = fs::metadata(&src)?;
            if meta.is_dir() {
                copy_dir_recursive(&src, &target)?;
            } else {
                fs::copy(extended_path(&src), extended_path(&target))?;
            }
            count += 1;
        }
    }
    Ok(count)
}
