pub mod ar;
pub mod cab_lha;
pub mod cpio;
pub mod iso;
pub mod rar_engine;
pub mod rpm;
pub mod sevenz_engine;
pub mod tar;
pub mod xar;
pub mod zip_engine;
pub mod z_lzw;

use crate::errors::{ApiError, AppResult};
use crate::types::EntryInfo;
use crate::util::{
    apply_overwrite_policy, cleanup_staging, copy_with_progress, create_staging_file,
    extended_path, finalize_staging, sanitize_relative_path, set_file_mtime, ProgressReporter,
};
use std::collections::HashSet;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryOutcome {
    Written(u64),
    Skipped,
    Dir,
}

/// Drains `bytes` from a stream reader, discarding output while updating progress/cancel checks.
pub fn drain_stream<R: Read + ?Sized>(
    reader: &mut R,
    mut bytes: u64,
    reporter: &ProgressReporter,
) -> io::Result<u64> {
    let mut buf = vec![0u8; 128 * 1024];
    let mut drained = 0u64;
    while bytes > 0 {
        reporter
            .check_cancel()
            .map_err(|e| io::Error::other(e.message))?;
        let want = bytes.min(buf.len() as u64) as usize;
        let n = reader.read(&mut buf[..want])?;
        if n == 0 {
            break;
        }
        bytes -= n as u64;
        drained += n as u64;
        reporter.add_processed(n as u64);
        reporter.emit(false);
    }
    Ok(drained)
}

/// Writes one archive stream to destination root with path-traversal protection and staging.
/// Always drains `expected_size` bytes when skipping so sequential container readers stay aligned.
pub fn write_stream_entry<R: Read + ?Sized>(
    reader: &mut R,
    entry_path: &str,
    is_dir: bool,
    expected_size: Option<u64>,
    modified_ts: i64,
    dest_root: &Path,
    overwrite_mode: &str,
    reporter: &ProgressReporter,
) -> AppResult<EntryOutcome> {
    let rel = sanitize_relative_path(entry_path);
    let mut target = match rel {
        Some(r) => dest_root.join(r),
        None => {
            if let Some(sz) = expected_size {
                let _ = drain_stream(reader, sz, reporter)?;
            }
            return Ok(EntryOutcome::Skipped);
        }
    };

    if is_dir {
        if let Some(sz) = expected_size {
            let _ = drain_stream(reader, sz, reporter)?;
        }
        fs::create_dir_all(extended_path(&target))?;
        return Ok(EntryOutcome::Dir);
    }

    let final_target = match apply_overwrite_policy(&target, overwrite_mode) {
        Some(t) => {
            // If mode==overwrite and existing target is a symlink, replace link itself
            if overwrite_mode == "overwrite" {
                if let Ok(meta) = fs::symlink_metadata(&t) {
                    if meta.file_type().is_symlink() {
                        let _ = fs::remove_file(crate::util::extended_path(&t));
                    }
                }
            }
            t
        }
        None => {
            if let Some(sz) = expected_size {
                let _ = drain_stream(reader, sz, reporter)?;
            }
            reporter.skipped_files.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return Ok(EntryOutcome::Skipped);
        }
    };
    target = final_target;

    reporter.set_current(entry_path);
    reporter.emit(false);
    let (mut file, tmp_path) = create_staging_file(&target)?;
    let write_res = (|| -> AppResult<u64> {
        let written = copy_with_progress(reader, &mut file, expected_size, reporter)?;
        file.flush()?;
        Ok(written)
    })();

    let written = match write_res {
        Ok(w) => w,
        Err(e) => {
            drop(file);
            cleanup_staging(&tmp_path);
            return Err(if e.code == "CANCELLED" {
                ApiError::cancelled()
            } else {
                e
            });
        }
    };
    drop(file);
    finalize_staging(&tmp_path, &target)?;
    set_file_mtime(&target, modified_ts);
    reporter.written_files.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    Ok(EntryOutcome::Written(written))
}

/// Normalizes a flat entry list by adding implicit parent directories so folder navigation works
/// even when archives omit explicit directory records.
pub fn normalize_entries_with_dirs(mut raw: Vec<EntryInfo>) -> Vec<EntryInfo> {
    use crate::util::{format_timestamp, is_hidden_name};
    let mut known_dirs: HashSet<String> = HashSet::new();
    let mut seen_files: HashSet<String> = HashSet::new();

    // Deduplicate directory names & collect implied parents
    for e in &raw {
        if e.path.is_empty() {
            continue;
        }
        if e.is_dir {
            known_dirs.insert(e.path.clone());
        }
        let parts: Vec<&str> = e.path.split('/').collect();
        if parts.len() > 1 {
            let mut prefix = String::new();
            for p in &parts[..parts.len() - 1] {
                if prefix.is_empty() {
                    prefix.push_str(p);
                } else {
                    prefix.push('/');
                    prefix.push_str(p);
                }
                known_dirs.insert(prefix.clone());
            }
        }
        if !e.is_dir {
            seen_files.insert(e.path.clone());
        }
    }

    // Filter out file entries that collide with an explicit directory path
    raw.retain(|e| {
        if e.path.is_empty() {
            return false;
        }
        e.is_dir || !known_dirs.contains(&e.path)
    });
    // Deduplicate by (path, is_dir)
    let mut dedup = HashSet::new();
    raw.retain(|e| dedup.insert((e.path.clone(), e.is_dir)));

    let mut extras: Vec<EntryInfo> = Vec::new();
    for dir in &known_dirs {
        if dir.is_empty() || seen_files.contains(dir) {
            continue;
        }
        if !raw.iter().any(|e| e.path == *dir && e.is_dir) {
            let name = dir.rsplit('/').next().unwrap_or(dir).to_string();
            let is_hidden = is_hidden_name(&name);
            extras.push(EntryInfo {
                id: 0,
                path: dir.clone(),
                name,
                is_dir: true,
                size: 0,
                packed_size: 0,
                modified: String::new(),
                modified_ts: 0,
                encrypted: false,
                method: String::new(),
                crc32: String::new(),
                is_hidden,
            });
        }
    }
    raw.extend(extras);
    for (idx, e) in raw.iter_mut().enumerate() {
        e.id = idx;
        if e.modified.is_empty() && e.modified_ts > 0 {
            e.modified = format_timestamp(e.modified_ts);
        }
        if e.name.is_empty() {
            e.name = e.path.rsplit('/').next().unwrap_or(&e.path).to_string();
        }
        if !e.is_hidden {
            e.is_hidden = is_hidden_name(&e.name);
        }
    }
    // Directories first then by name (case-insensitive), matching Explorer default feel
    raw.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.path.to_lowercase().cmp(&b.path.to_lowercase()))
    });
    for (idx, e) in raw.iter_mut().enumerate() {
        e.id = idx;
    }
    raw
}

/// Matches an entry against extraction selection (`selected_paths`) and current folder prefix.
pub fn entry_selected(entry_path: &str, selected: &[String]) -> bool {
    if selected.is_empty() {
        return true;
    }
    selected.iter().any(|sel| {
        entry_path == sel || entry_path.starts_with(&format!("{sel}/"))
    })
}

/// Computes smart extraction root folder inside destination:
/// - "smart": if entries share a single top-level folder or there is a single file -> extract to dest directly;
///   otherwise create `dest/<archive_stem>/` (if non-empty).
/// - "separate": always `dest/<archive_stem>/` (unless archive already has a single top-level folder equal to stem).
/// - "direct": extract straight into `dest`.
pub fn compute_effective_dest(
    dest: &Path,
    archive_path: &Path,
    all_entry_paths: &[String],
    selected: &[String],
    folder_mode: &str,
    inner_prefix: &str,
) -> PathBuf {
    let mode = if folder_mode.is_empty() { "smart" } else { folder_mode };
    if mode == "direct" {
        return dest.to_path_buf();
    }
    let stem = archive_stem(archive_path);
    let matching: Vec<&String> = all_entry_paths
        .iter()
        .filter(|p| {
            let in_prefix = if inner_prefix.is_empty() {
                true
            } else {
                p.starts_with(&format!("{inner_prefix}/"))
            };
            in_prefix && entry_selected(p, selected)
        })
        .collect();

    let single_top: Option<String> = {
        let mut top: Option<String> = None;
        let mut multi = false;
        for p in &matching {
            let first = p.split('/').next().unwrap_or("").to_string();
            match &top {
                None => top = Some(first),
                Some(t) if *t != first => {
                    multi = true;
                    break;
                }
                _ => {}
            }
        }
        if !multi {
            top
        } else {
            None
        }
    };

    if mode == "smart" {
        if let Some(t) = single_top {
            // Single root entry/folder: extract straight into dest unless it's an explicit inner_prefix.
            let _ = t;
            return dest.to_path_buf();
        }
        if !inner_prefix.is_empty() {
            return dest.to_path_buf();
        }
        return dest.join(&stem);
    }
    // "separate"
    if let Some(t) = &single_top {
        if t == &stem {
            return dest.to_path_buf();
        }
    }
    if !inner_prefix.is_empty() {
        let sub = inner_prefix.rsplit('/').next().unwrap_or(&stem);
        return dest.join(sub);
    }
    dest.join(&stem)
}

pub fn archive_stem(p: &Path) -> String {
    let name = p
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "archive".into());
    let lower = name.to_ascii_lowercase();
    for suf in [
        ".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst", ".tar.lzma", ".tar.lz", ".tar.z",
        ".tar.lz4", ".tar.br", ".cpio.gz", ".cpio.xz", ".cpio.bz2", ".7z.001",
    ] {
        if lower.ends_with(suf) {
            return name[..name.len() - suf.len()].to_string();
        }
    }
    for suf in [
        ".tgz", ".tbz2", ".tbz", ".txz", ".tzst", ".tlz", ".taz", ".zipx", ".zip", ".7z",
        ".rar", ".tar", ".gz", ".bz2", ".xz", ".zst", ".lzma", ".lz", ".lz4", ".br", ".z",
        ".cab", ".iso", ".lzh", ".lha", ".cpio", ".deb", ".rpm", ".xar",
    ] {
        if lower.ends_with(suf) {
            return name[..name.len() - suf.len()].to_string();
        }
    }
    PathBuf::from(&name)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or(name)
}

/// Relative path after stripping current inner folder prefix (`inner_prefix`).
pub fn strip_inner_prefix(entry_path: &str, inner_prefix: &str) -> String {
    if inner_prefix.is_empty() {
        return entry_path.to_string();
    }
    let pref = format!("{inner_prefix}/");
    if entry_path.starts_with(&pref) {
        entry_path[pref.len()..].to_string()
    } else {
        entry_path.to_string()
    }
}

pub fn count_selected_files(entries: &[EntryInfo], selected: &[String], inner_prefix: &str) -> (u64, u64) {
    let mut total_size = 0u64;
    let mut count = 0u64;
    for e in entries {
        if e.is_dir {
            continue;
        }
        if !inner_prefix.is_empty()
            && !(e.path == inner_prefix || e.path.starts_with(&format!("{inner_prefix}/")))
        {
            continue;
        }
        if entry_selected(&e.path, selected) {
            total_size += e.size;
            count += 1;
        }
    }
    (total_size, count)
}

pub fn filter_by_inner_and_selection(
    entries: &[EntryInfo],
    selected: &[String],
    inner_prefix: &str,
) -> Vec<EntryInfo> {
    entries
        .iter()
        .filter(|e| {
            let in_p = if inner_prefix.is_empty() {
                true
            } else {
                e.path == inner_prefix || e.path.starts_with(&format!("{inner_prefix}/"))
            };
            in_p && entry_selected(&e.path, selected)
        })
        .cloned()
        .collect()
}
