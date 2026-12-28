//! ZIP engine using the `zip` crate with pure-Rust codecs (zlib-rs deflate, lzma-rust2,
//! libbz2-rs-sys, deflate64, ppmd-rust, aes/hmac/pbkdf2).

use crate::errors::{ApiError, AppResult};
use crate::formats::{normalize_entries_with_dirs, write_stream_entry};
use crate::types::EntryInfo;
use crate::util::{
    decode_with_encoding, dos_datetime_to_ts, format_timestamp, normalize_archive_path,
    copy_with_progress, ProgressReporter,
};
use std::collections::HashSet;
use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::path::{Path, PathBuf};
use zip::read::{ZipArchive, ZipFile};
use zip::write::SimpleFileOptions;
use zip::{AesMode, CompressionMethod, ZipWriter};

fn method_name(m: CompressionMethod) -> String {
    match m {
        CompressionMethod::Stored => "Store".into(),
        CompressionMethod::Deflated => "Deflate".into(),
        CompressionMethod::Deflate64 => "Deflate64".into(),
        CompressionMethod::Bzip2 => "BZip2".into(),
        CompressionMethod::Aes => "AES".into(),
        CompressionMethod::Lzma => "LZMA".into(),
        CompressionMethod::Xz => "XZ".into(),
        CompressionMethod::Ppmd => "PPMd".into(),
        other => format!("{other:?}"),
    }
}

#[derive(Debug, Clone)]
pub struct RawZipMeta {
    pub idx: usize,
    pub norm_path: String,
    pub is_dir: bool,
    pub size: u64,
    pub packed_size: u64,
    pub mtime: i64,
    pub encrypted: bool,
}

pub fn collect_raw_meta<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    encoding: &str,
) -> AppResult<Vec<RawZipMeta>> {
    let mut list = Vec::with_capacity(archive.len());
    for i in 0..archive.len() {
        let f = archive.by_index_raw(i)?;
        let norm_path = normalize_archive_path(&decode_with_encoding(f.name_raw(), encoding, false));
        if norm_path.is_empty() {
            continue;
        }
        let is_dir = f.is_dir()
            || f.name_raw().last() == Some(&b'/')
            || f.name_raw().last() == Some(&b'\\');
        let mtime = f
            .last_modified()
            .map(|dt| dos_datetime_to_ts(dt.datepart(), dt.timepart()))
            .unwrap_or(0);
        list.push(RawZipMeta {
            idx: i,
            norm_path,
            is_dir,
            size: f.size(),
            packed_size: f.compressed_size(),
            mtime,
            encrypted: f.encrypted(),
        });
    }
    Ok(list)
}

pub fn meta_to_entry_infos<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    raw: &[RawZipMeta],
) -> AppResult<(Vec<EntryInfo>, String)> {
    let mut entries = Vec::with_capacity(raw.len());
    for m in raw {
        let f = archive.by_index_raw(m.idx)?;
        let name = m.norm_path.rsplit('/').next().unwrap_or(&m.norm_path).to_string();
        entries.push(EntryInfo {
            id: 0,
            path: m.norm_path.clone(),
            name,
            is_dir: m.is_dir,
            size: m.size,
            packed_size: m.packed_size,
            modified: format_timestamp(m.mtime),
            modified_ts: m.mtime,
            encrypted: m.encrypted,
            method: method_name(f.compression()),
            crc32: format!("{:08x}", f.crc32()),
            is_hidden: crate::util::is_hidden_name(m.norm_path.rsplit('/').next().unwrap_or("")),
        });
    }
    let comment = String::from_utf8_lossy(archive.comment()).to_string();
    Ok((normalize_entries_with_dirs(entries), comment))
}

fn open_entry_for_read<'a, R: Read + Seek>(
    archive: &'a mut ZipArchive<R>,
    meta: &RawZipMeta,
    password: Option<&[u8]>,
) -> AppResult<ZipFile<'a, R>> {
    if meta.encrypted {
        let pwd = password.ok_or_else(ApiError::password_required)?;
        archive.by_index_decrypt(meta.idx, pwd).map_err(|e| match e {
            zip::result::ZipError::InvalidPassword => ApiError::bad_password(),
            other => ApiError::from(other),
        })
    } else {
        archive.by_index(meta.idx).map_err(ApiError::from)
    }
}

pub fn extract_zip_matching<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    raw_meta: &[RawZipMeta],
    password: Option<&[u8]>,
    want: &dyn Fn(&str) -> bool,
    dest_root: &Path,
    overwrite_mode: &str,
    reporter: &ProgressReporter,
) -> AppResult<usize> {
    // A mixed ZIP may put plain files first. Ask for a password before
    // publishing those files, so retrying with "rename" cannot duplicate them.
    reporter.check_cancel()?;
    if let Some(first) = raw_meta.iter().find(|m| m.encrypted && !m.is_dir && want(&m.norm_path)) {
        drop(open_entry_for_read(archive, first, password)?);
    }
    let base_files = reporter
        .written_files
        .load(std::sync::atomic::Ordering::Relaxed);
    for meta in raw_meta {
        if !want(&meta.norm_path) {
            continue;
        }
        reporter.check_cancel()?;
        if meta.is_dir {
            if let Some(rel) = crate::util::sanitize_relative_path(&meta.norm_path) {
                std::fs::create_dir_all(crate::util::extended_path(&dest_root.join(rel)))?;
            }
            continue;
        }
        let mut f = open_entry_for_read(archive, meta, password)?;
        let _ = write_stream_entry(
            &mut f,
            &meta.norm_path,
            false,
            Some(meta.size),
            meta.mtime,
            dest_root,
            overwrite_mode,
            reporter,
        )?;
    }
    Ok((reporter
        .written_files
        .load(std::sync::atomic::Ordering::Relaxed)
        - base_files) as usize)
}

pub fn read_zip_entry_bytes<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    raw_meta: &[RawZipMeta],
    target_norm_path: &str,
    password: Option<&[u8]>,
    max_bytes: u64,
) -> AppResult<Vec<u8>> {
    for meta in raw_meta {
        if meta.norm_path == target_norm_path && !meta.is_dir {
            let mut f = open_entry_for_read(archive, meta, password)?;
            let mut buf = Vec::with_capacity(meta.size.min(max_bytes) as usize);
            let mut take = (&mut f).take(max_bytes + 1);
            take.read_to_end(&mut buf)?;
            if buf.len() as u64 > max_bytes {
                buf.truncate(max_bytes as usize);
            }
            return Ok(buf);
        }
    }
    Err(ApiError::new("ENTRY_NOT_FOUND", "压缩包内未找到该文件"))
}

pub fn test_zip<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    raw_meta: &[RawZipMeta],
    password: Option<&[u8]>,
    reporter: &ProgressReporter,
) -> AppResult<usize> {
    let mut tested = 0usize;
    for meta in raw_meta {
        reporter.check_cancel()?;
        if meta.is_dir {
            continue;
        }
        reporter.set_current(&meta.norm_path);
        reporter.emit(true);
        let mut f = open_entry_for_read(archive, meta, password)?;
        copy_with_progress(&mut f, &mut std::io::sink(), Some(meta.size), reporter).map_err(ApiError::io_err)?;
        tested += 1;
    }
    Ok(tested)
}

pub fn write_zip_from_sources(
    dest: &Path,
    files: &[(PathBuf, String, u64, i64)],
    dirs: &[(String, i64)],
    level: i32,
    password: &str,
    reporter: &ProgressReporter,
) -> AppResult<(usize, u64)> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = File::create(dest)?;
    let mut writer = ZipWriter::new(file);
    let method = if level <= 0 {
        CompressionMethod::Stored
    } else {
        CompressionMethod::Deflated
    };
    let use_aes = !password.is_empty();

    for (name, mtime) in dirs {
        let clean = name.trim_matches('/');
        if clean.is_empty() {
            continue;
        }
        let opts = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Stored)
            .unix_permissions(0o755)
            .into_full_options();
        let opts = match if *mtime > 0 { Some(*mtime as u32) } else { None } {
            Some(ts) => opts.with_extended_timestamp(Some(ts), None, None)?,
            None => opts,
        };
        writer.add_directory(format!("{clean}/"), opts)?;
    }

    let mut written = 0usize;
    let mut total_uncompressed = 0u64;
    for (disk, arc_name, size, mtime) in files {
        reporter.check_cancel()?;
        reporter.set_current(arc_name);
        reporter.emit(true);
        let clean = arc_name.trim_matches('/').replace('\\', "/");
        if clean.is_empty() {
            continue;
        }
        let mut opts = SimpleFileOptions::default()
            .compression_method(method)
            .unix_permissions(0o644)
            .into_full_options();
        if method != CompressionMethod::Stored {
            opts = opts.compression_level(Some(level.clamp(0, 9) as i64));
        }
        let mut opts = match if *mtime > 0 { Some(*mtime as u32) } else { None } {
            Some(ts) => opts.with_extended_timestamp(Some(ts), None, None)?,
            None => opts,
        };
        if use_aes {
            opts = opts.with_aes_encryption_bytes(AesMode::Aes256, password.as_bytes());
        }
        writer.start_file(&clean, opts)?;
        let mut f = BufReader::new(File::open(disk)?);
        let copied = crate::util::copy_with_progress(&mut f, &mut writer, Some(*size), reporter)?;
        total_uncompressed += copied;
        written += 1;
    }
    writer.finish()?;
    Ok((written, total_uncompressed))
}

/// Adds new files/folders to an existing ZIP without recompressing unchanged entries (`raw_copy_file`),
/// or removes entries when `paths_to_delete` is non-empty. Atomically replaces original on success.
pub fn update_zip_atomic(
    existing_path: &Path,
    new_files: &[(PathBuf, String, u64, i64)],
    new_dirs: &[(String, i64)],
    paths_to_delete: &[String],
    level: i32,
    password: &str,
    reporter: &ProgressReporter,
) -> AppResult<usize> {
    update_zip_with_encoding(existing_path, new_files, new_dirs, paths_to_delete, level, password, "auto", reporter)
}

pub fn update_zip_with_encoding(
    existing_path: &Path,
    new_files: &[(PathBuf, String, u64, i64)],
    new_dirs: &[(String, i64)],
    paths_to_delete: &[String],
    level: i32,
    password: &str,
    encoding: &str,
    reporter: &ProgressReporter,
) -> AppResult<usize> {
    let parent = existing_path.parent().unwrap_or_else(|| Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    let written = {
        let src_file = File::open(existing_path)?;
        let mut src_zip = ZipArchive::new(src_file)?;
        let mut dst = ZipWriter::new(tmp.as_file_mut());
        dst.set_raw_comment(src_zip.comment().into())?;

        let existing_raw = collect_raw_meta(&mut src_zip, encoding)?;
        let mut replaced: std::collections::HashSet<String> = HashSet::new();
        for (_, arc_name, _, _) in new_files {
            replaced.insert(normalize_archive_path(arc_name));
        }

        let total = existing_raw.iter().map(|m| m.size).chain(new_files.iter().map(|f| f.2))
            .fold(0u64, u64::saturating_add);
        reporter.set_total(total);
        reporter.emit(true);
        let mut written = 0;
        // Raw-copy surviving original entries
        for meta in &existing_raw {
            reporter.check_cancel()?;
            // ZIP entries are case-sensitive, even on a Windows host.
            let removed = replaced.contains(&meta.norm_path) ||
                (!paths_to_delete.is_empty() && crate::formats::entry_selected(&meta.norm_path, paths_to_delete));
            if !removed {
                reporter.set_current(&meta.norm_path);
                let f_raw = src_zip.by_index_raw(meta.idx)?;
                dst.raw_copy_file(f_raw)?;
                written += usize::from(!meta.is_dir);
            }
            reporter.add_processed(meta.size);
            reporter.emit(false);
        }

        // Write new/updated entries
        for (name, _mtime) in new_dirs {
            let clean = name.trim_matches('/');
            if clean.is_empty() {
                continue;
            }
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            dst.add_directory(format!("{clean}/"), opts)?;
        }
        let method = if level <= 0 { CompressionMethod::Stored } else { CompressionMethod::Deflated };
        for (disk, arc_name, size, _mtime) in new_files {
            reporter.check_cancel()?;
            reporter.set_current(arc_name);
            let clean = normalize_archive_path(arc_name);
            if clean.is_empty() {
                continue;
            }
            let mut opts = SimpleFileOptions::default()
                .compression_method(method)
                .unix_permissions(0o644);
            if method != CompressionMethod::Stored {
                opts = opts.compression_level(Some(level.clamp(0, 9) as i64));
            }
            if !password.is_empty() {
                opts = opts.with_aes_encryption_bytes(AesMode::Aes256, password.as_bytes());
            }
            dst.start_file(&clean, opts)?;
            let mut f = BufReader::new(File::open(disk)?);
            crate::util::copy_with_progress(&mut f, &mut dst, Some(*size), reporter)?;
            written += 1;
        }
        dst.finish()?;
        written
    };
    reporter.check_cancel()?;
    tmp.persist(existing_path).map_err(|e| ApiError::from(e.error))?;
    Ok(written)
}
