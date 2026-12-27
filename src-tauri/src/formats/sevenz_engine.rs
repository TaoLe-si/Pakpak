//! 7z engine using `sevenz-rust2` (100% pure Rust LZMA/LZMA2/PPMd/BZip2/AES-256).

use crate::errors::{ApiError, AppResult};
use crate::formats::{normalize_entries_with_dirs, write_stream_entry};
use crate::types::EntryInfo;
use crate::util::{
    format_timestamp, normalize_archive_path, test_copy_with_progress, ConcatReader, ProgressReader,
    ProgressReporter, ReadSeek, SubReader,
};
use sevenz_rust2::encoder_options::{AesEncoderOptions, Lzma2Options};
use sevenz_rust2::{
    ArchiveEntry, ArchiveReader, ArchiveWriter, EncoderMethod, EntryDecision, Password,
};
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;

const FT_UNIX_EPOCH_OFFSET_SECS: u64 = 11_644_473_600;

fn nt_to_unix(nt: sevenz_rust2::NtTime, has: bool) -> i64 {
    if !has {
        return 0;
    }
    let ticks: u64 = nt.into();
    let unix_epoch_ticks = FT_UNIX_EPOCH_OFFSET_SECS * 10_000_000;
    if ticks >= unix_epoch_ticks {
        (ticks / 10_000_000) as i64 - FT_UNIX_EPOCH_OFFSET_SECS as i64
    } else {
        0
    }
}

fn unix_to_nt(ts: i64) -> sevenz_rust2::NtTime {
    let ticks = ((ts.max(0) as u64) + FT_UNIX_EPOCH_OFFSET_SECS) * 10_000_000;
    sevenz_rust2::NtTime::new(ticks)
}

pub fn make_7z_source(
    path: &Path,
    volumes: &[PathBuf],
    base_offset: u64,
) -> AppResult<Box<dyn ReadSeek>> {
    if volumes.len() > 1 {
        return Ok(Box::new(ConcatReader::open(volumes)?));
    }
    let f = File::open(path)?;
    if base_offset > 0 {
        let total = f.metadata()?.len();
        Ok(Box::new(SubReader::new(
            f,
            base_offset,
            total.saturating_sub(base_offset),
        )))
    } else {
        Ok(Box::new(f))
    }
}

pub fn open_7z_reader(
    path: &Path,
    volumes: &[PathBuf],
    base_offset: u64,
    password: &str,
) -> AppResult<ArchiveReader<Box<dyn ReadSeek>>> {
    let source = make_7z_source(path, volumes, base_offset)?;
    let pwd = if password.is_empty() {
        Password::empty()
    } else {
        Password::from(password)
    };
    ArchiveReader::new(source, pwd).map_err(ApiError::from)
}

pub fn sevenz_entries_and_flags(
    reader: &ArchiveReader<Box<dyn ReadSeek>>,
) -> (Vec<EntryInfo>, bool, bool) {
    let archive = reader.archive();
    let has_aes = archive.blocks.iter().any(|b| {
        b.coders
            .iter()
            .any(|c| c.encoder_method_id() == EncoderMethod::ID_AES256_SHA256)
    });
    let mut out = Vec::with_capacity(archive.files.len());
    for f in &archive.files {
        let norm = normalize_archive_path(&f.name);
        if norm.is_empty() || f.is_anti_item {
            continue;
        }
        let mtime = nt_to_unix(f.last_modified_date, f.has_last_modified_date);
        out.push(EntryInfo {
            id: 0,
            path: norm.clone(),
            name: norm.rsplit('/').next().unwrap_or(&norm).to_string(),
            is_dir: f.is_directory,
            size: f.size,
            packed_size: f.compressed_size,
            modified: format_timestamp(mtime),
            modified_ts: mtime,
            encrypted: has_aes && !f.is_directory,
            method: "LZMA/7z".into(),
            crc32: if f.has_crc {
                format!("{:08x}", (f.crc & 0xffff_ffff) as u32)
            } else {
                String::new()
            },
            is_hidden: crate::util::is_hidden_name(norm.rsplit('/').next().unwrap_or("")),
        });
    }
    (
        normalize_entries_with_dirs(out),
        has_aes,
        archive.is_solid,
    )
}

pub fn extract_7z_matching(
    reader: &mut ArchiveReader<Box<dyn ReadSeek>>,
    want: &dyn Fn(&str) -> bool,
    dest_root: &Path,
    overwrite_mode: &str,
    reporter: Arc<ProgressReporter>,
) -> AppResult<usize> {
    let mut err_out: Option<ApiError> = None;
    let dest = dest_root.to_path_buf();
    let mode = overwrite_mode.to_string();

    let loop_res = reader.for_each_entries_with_decision(|entry, r| {
        if reporter.cancel.load(Ordering::Relaxed) {
            return Ok(EntryDecision::Stop);
        }
        let norm = normalize_archive_path(&entry.name);
        if norm.is_empty() || entry.is_anti_item || !want(&norm) {
            return Ok(EntryDecision::Continue);
        }
        let mtime = nt_to_unix(entry.last_modified_date, entry.has_last_modified_date);
        match write_stream_entry(
            r,
            &norm,
            entry.is_directory,
            Some(entry.size),
            mtime,
            &dest,
            &mode,
            &reporter,
        ) {
            Ok(_) => Ok(EntryDecision::Continue),
            Err(e) => {
                err_out = Some(e);
                Ok(EntryDecision::Stop)
            }
        }
    });

    if let Some(e) = err_out {
        return Err(e);
    }
    reporter.check_cancel()?;
    loop_res.map_err(ApiError::from)?;
    Ok(reporter
        .written_files
        .load(Ordering::Relaxed) as usize)
}

pub fn test_7z(
    reader: &mut ArchiveReader<Box<dyn ReadSeek>>,
    reporter: &ProgressReporter,
) -> AppResult<usize> {
    let mut err_out: Option<ApiError> = None;
    let mut count = 0usize;
    let loop_res = reader.for_each_entries_with_decision(|entry, r| {
        if reporter.cancel.load(Ordering::Relaxed) {
            return Ok(EntryDecision::Stop);
        }
        if !entry.is_directory && entry.has_stream {
            reporter.set_current(&entry.name);
            reporter.emit(false);
            match test_copy_with_progress(r, &reporter) {
                Ok(_) => {
                    count += 1;
                    Ok(EntryDecision::Continue)
                }
                Err(e) => {
                    err_out = Some(ApiError::io_err(e));
                    Ok(EntryDecision::Stop)
                }
            }
        } else {
            Ok(EntryDecision::Continue)
        }
    });
    if let Some(e) = err_out {
        if reporter.cancel.load(Ordering::Relaxed) {
            return Err(ApiError::cancelled());
        }
        return Err(e);
    }
    reporter.check_cancel()?;
    loop_res.map_err(ApiError::from)?;
    Ok(count)
}

pub fn read_7z_entry_bytes(
    reader: &mut ArchiveReader<Box<dyn ReadSeek>>,
    target_norm_path: &str,
    max_bytes: u64,
) -> AppResult<Vec<u8>> {
    let mut found: Option<Vec<u8>> = None;
    let mut err_out: Option<ApiError> = None;
    let target = target_norm_path.to_string();
    let loop_res = reader.for_each_entries_with_decision(|entry, r| {
        if found.is_some() {
            return Ok(EntryDecision::Stop);
        }
        if !entry.is_directory && normalize_archive_path(&entry.name) == target {
            let mut buf = Vec::with_capacity(entry.size.min(max_bytes) as usize);
            match (&mut *r).take(max_bytes + 1).read_to_end(&mut buf) {
                Ok(_) => {
                    if buf.len() as u64 > max_bytes {
                        buf.truncate(max_bytes as usize);
                    }
                    found = Some(buf);
                    return Ok(EntryDecision::Stop);
                }
                Err(e) => {
                    err_out = Some(ApiError::io_err(e));
                    return Ok(EntryDecision::Stop);
                }
            }
        }
        Ok(EntryDecision::Continue)
    });
    if let Some(e) = err_out {
        return Err(e);
    }
    loop_res.map_err(ApiError::from)?;
    found.ok_or_else(|| ApiError::new("ENTRY_NOT_FOUND", "7z 内未找到该文件"))
}

pub fn write_7z_from_sources(
    dest: &Path,
    files: &[(PathBuf, String, u64, i64)],
    dirs: &[(String, i64)],
    level: i32,
    password: &str,
    encrypt_headers: bool,
    volume_size_mb: u64,
    reporter: Arc<ProgressReporter>,
) -> AppResult<Vec<PathBuf>> {
    let actual_target = if volume_size_mb > 0 {
        std::env::temp_dir().join(format!(
            "pakpak-7z-{}.tmp",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0)
        ))
    } else {
        dest.to_path_buf()
    };
    if let Some(parent) = actual_target.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let file = File::create(&actual_target)?;
    let mut writer = ArchiveWriter::new(file).map_err(ApiError::from)?;
    let lzma2 = Lzma2Options::from_level(level.clamp(0, 9) as u32);
    if !password.is_empty() {
        writer.set_content_methods(vec![
            AesEncoderOptions::new(Password::from(password)).into(),
            lzma2.into(),
        ]);
        writer.set_encrypt_header(encrypt_headers);
    } else {
        writer.set_content_methods(vec![lzma2.into()]);
        writer.set_encrypt_header(false);
    }

    for (name, mtime) in dirs {
        let clean = name.trim_matches('/');
        if clean.is_empty() {
            continue;
        }
        let mut entry = ArchiveEntry::new_directory(clean);
        entry.has_last_modified_date = *mtime > 0;
        if *mtime > 0 {
            entry.last_modified_date = unix_to_nt(*mtime);
        }
        writer
            .push_archive_entry(entry, None::<io::Empty>)
            .map_err(ApiError::from)?;
    }

    for (disk, arc_name, _size, mtime) in files {
        reporter.check_cancel()?;
        let clean = normalize_archive_path(arc_name);
        if clean.is_empty() {
            continue;
        }
        let mut entry = ArchiveEntry::new_file(&clean);
        entry.has_last_modified_date = *mtime > 0;
        if *mtime > 0 {
            entry.last_modified_date = unix_to_nt(*mtime);
        }
        let f = File::open(disk)?;
        let pr = ProgressReader {
            inner: f,
            reporter: &reporter,
        };
        let res = writer.push_archive_entry(entry, Some(pr));
        if let Err(err) = res {
            let _ = std::fs::remove_file(&actual_target);
            if reporter.cancel.load(Ordering::Relaxed) {
                return Err(ApiError::cancelled());
            }
            return Err(ApiError::from(err));
        }
    }
    if let Err(err) = writer.finish() {
        let _ = std::fs::remove_file(&actual_target);
        if reporter.cancel.load(Ordering::Relaxed) {
            return Err(ApiError::cancelled());
        }
        return Err(ApiError::from(err));
    }

    if volume_size_mb == 0 {
        return Ok(vec![dest.to_path_buf()]);
    }

    // Split the produced .7z into standard `<name>.001`, `<name>.002` parts and remove temp
    let part_size = (volume_size_mb * 1024 * 1024).max(64 * 1024);
    let mut parts: Vec<PathBuf> = Vec::new();
    let split_res = (|| -> AppResult<()> {
        let mut f = File::open(&actual_target)?;
        let dest_str = dest.to_string_lossy().to_string();
        let mut idx = 1usize;
        loop {
            let part_path = PathBuf::from(format!("{dest_str}.{idx:03}"));
            let mut out = File::create(&part_path)?;
            let mut written = 0u64;
            let mut buf = vec![0u8; 256 * 1024];
            loop {
                reporter.check_cancel()?;
                let want = ((part_size - written).min(buf.len() as u64)) as usize;
                if want == 0 {
                    break;
                }
                let n = f.read(&mut buf[..want])?;
                if n == 0 {
                    break;
                }
                out.write_all(&buf[..n])?;
                written += n as u64;
            }
            out.flush()?;
            if written == 0 {
                let _ = std::fs::remove_file(&part_path);
                break;
            }
            parts.push(part_path);
            idx += 1;
            if parts.len() >= 10_000 {
                break;
            }
            // Peek whether more bytes exist
            let mut probe = [0u8; 1];
            let pos = f.stream_position()?;
            let more = f.read(&mut probe)? > 0;
            f.seek(io::SeekFrom::Start(pos))?;
            if !more {
                break;
            }
        }
        Ok(())
    })();
    let _ = std::fs::remove_file(&actual_target);
    if let Err(e) = split_res {
        for p in &parts {
            let _ = std::fs::remove_file(p);
        }
        return Err(e);
    }
    if parts.is_empty() {
        return Err(ApiError::new("ENCODE_ERROR", "7z 分卷生成失败"));
    }
    Ok(parts)
}
