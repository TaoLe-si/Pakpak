//! RAR engine using `rars` (pure Rust RAR 1.3 – RAR5/7 decoder & writer, zero C/C++ FFI).
//!
//! Extraction streams each member into a private `.part` staging file. Members are published
//! to their final destinations only after the entire archive set succeeds (which means CRCs and
//! passwords were verified); on failure or cancellation all staging files are removed.

use crate::errors::{ApiError, AppResult};
use crate::formats::{archive_stem, normalize_entries_with_dirs};
use crate::types::EntryInfo;
use crate::util::{
    apply_overwrite_policy, cleanup_staging, create_staging_file, decode_with_encoding,
    finalize_staging, format_timestamp, normalize_archive_path, sanitize_relative_path,
    set_file_mtime, ProgressReporter,
};
use rars::filename::LegacyNameEncoding;
use rars::{
    Archive, ArchiveReader, ArchiveReadOptions, ArchiveVersion, Builder, ReadCancellation,
    VolumeMembers, WriteProgress, WriteProgressEvent,
};
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

pub fn rar_legacy_encoding(encoding: &str) -> Option<LegacyNameEncoding> {
    match encoding {
        "gbk" => Some(LegacyNameEncoding::Cp936),
        "shift_jis" => Some(LegacyNameEncoding::Cp932),
        "big5" => Some(LegacyNameEncoding::Cp950),
        "euc_kr" => Some(LegacyNameEncoding::Cp949),
        "utf8" => Some(LegacyNameEncoding::Utf8),
        "cp437" => Some(LegacyNameEncoding::Cp437),
        _ => Some(LegacyNameEncoding::Detect),
    }
}

fn make_read_options<'a>(
    password: &'a str,
    encoding: &str,
    token: &'a ReadCancellation,
) -> ArchiveReadOptions<'a> {
    let mut opts = if password.is_empty() {
        ArchiveReadOptions::new()
    } else {
        ArchiveReadOptions::with_password(password.as_bytes())
    };
    opts = opts.with_cancellation(token);
    opts.legacy_name_encoding = rar_legacy_encoding(encoding);
    opts
}

pub fn open_rar_archives(
    open_path: &Path,
    volumes: &[PathBuf],
    password: &str,
    encoding: &str,
) -> AppResult<(Vec<Archive>, ReadCancellation)> {
    let token = ReadCancellation::new();
    let paths: Vec<PathBuf> = if volumes.is_empty() {
        vec![open_path.to_path_buf()]
    } else {
        volumes.to_vec()
    };
    let mut archives = Vec::with_capacity(paths.len());
    for p in &paths {
        let opts = make_read_options(password, encoding, &token);
        let arc = ArchiveReader::read_path_with_options(p, opts).map_err(|e| {
            if token.is_cancelled() {
                ApiError::cancelled()
            } else {
                ApiError::from(e)
            }
        })?;
        archives.push(arc);
    }
    Ok((archives, token))
}

pub struct RarIndexMeta {
    pub entries: Vec<EntryInfo>,
    /// Maps normalized entry path -> member index across folded volume set.
    pub member_index: HashMap<String, usize>,
    pub header_encrypted: bool,
    pub has_encrypted_files: bool,
    pub is_solid: bool,
    pub format_label: String,
    pub is_volume: bool,
}

pub fn build_rar_index(
    archives: &[Archive],
    encoding: &str,
) -> AppResult<RarIndexMeta> {
    let first = archives
        .first()
        .ok_or_else(|| ApiError::invalid("RAR 归档为空"))?;
    let mut vm = VolumeMembers::new();
    for v in archives {
        vm.push(v).map_err(|e| ApiError::from(e))?;
    }

    let header_encrypted = first.has_encrypted_headers();
    let mut any_enc = false;
    let mut entries = Vec::new();
    let mut member_index = HashMap::new();

    for (idx, m) in vm.members().iter().enumerate() {
        let decoded: String = if encoding == "auto" {
            match m.decoded_name(Some(LegacyNameEncoding::Detect)) {
                Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                Err(_) => decode_with_encoding(&m.meta.name, encoding, m.name_is_unicode()),
            }
        } else {
            decode_with_encoding(&m.meta.name, encoding, m.name_is_unicode())
        };
        let norm = normalize_archive_path(&decoded);
        if norm.is_empty() || m.meta.is_redirection {
            continue;
        }
        let is_dir = m.meta.is_directory;
        if m.meta.is_encrypted {
            any_enc = true;
        }
        let mtime = m
            .times()
            .ok()
            .and_then(|t| t.modified)
            .map(|t| t.unix_seconds())
            .unwrap_or(0);
        member_index.entry(norm.clone()).or_insert(idx);
        let method = if m.meta.is_stored { "Store" } else { "RAR" };
        entries.push(EntryInfo {
            id: 0,
            path: norm.clone(),
            name: norm.rsplit('/').next().unwrap_or(&norm).to_string(),
            is_dir,
            size: m.meta.unpacked_size,
            packed_size: m.meta.packed_size,
            modified: format_timestamp(mtime),
            modified_ts: mtime,
            encrypted: m.meta.is_encrypted || header_encrypted,
            method: method.to_string(),
            crc32: m.crc32().map(|c| format!("{:08x}", c)).unwrap_or_default(),
            is_hidden: crate::util::is_hidden_name(norm.rsplit('/').next().unwrap_or("")),
        });
    }

    let format_label = match first.family() {
        rars::ArchiveFamily::Rar13 => "RAR 1.3".into(),
        rars::ArchiveFamily::Rar15To40 => "RAR 1.5–4.x".into(),
        rars::ArchiveFamily::Rar50Plus => "RAR 5".into(),
        _ => "RAR".into(),
    };
    let is_volume = first.is_volume() || archives.len() > 1;

    Ok(RarIndexMeta {
        entries: normalize_entries_with_dirs(entries),
        member_index,
        header_encrypted,
        has_encrypted_files: any_enc || header_encrypted,
        is_solid: first.has_solid_flag(),
        format_label,
        is_volume,
    })
}

struct StageWriter {
    file: Option<File>,
    reporter: Arc<ProgressReporter>,
    token: ReadCancellation,
}

impl Write for StageWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.reporter.cancel.load(Ordering::Relaxed) {
            self.token.cancel();
            return Err(io::Error::other(ApiError::cancelled()));
        }
        let n = self.file.as_mut().unwrap().write(buf)?;
        self.reporter.add_processed(n as u64);
        self.reporter.emit(false);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        if let Some(f) = self.file.as_mut() {
            f.flush()
        } else {
            Ok(())
        }
    }
}

struct DrainWriter {
    reporter: Arc<ProgressReporter>,
    count_progress: bool,
    token: ReadCancellation,
}

impl Write for DrainWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.reporter.cancel.load(Ordering::Relaxed) {
            self.token.cancel();
            return Err(io::Error::other(ApiError::cancelled()));
        }
        if self.count_progress {
            self.reporter.add_processed(buf.len() as u64);
            self.reporter.emit(false);
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

type PendingList = Arc<Mutex<Vec<(PathBuf, PathBuf, i64)>>>;
type ErrStore = Arc<Mutex<Option<ApiError>>>;

fn record_err(err_store: &ErrStore, err: ApiError) -> rars::Error {
    if let Ok(mut g) = err_store.lock() {
        if g.is_none() {
            *g = Some(err.clone());
        }
    }
    rars::Error::from(io::Error::other(err.message))
}

/// Runs RAR volume-set extraction. When `dest_root` is Some, extracts matching files to disk
/// via private staging; when None, verifies integrity of all members (test mode).
pub fn process_rar_stream(
    archives: &[Archive],
    encoding: &str,
    password: &str,
    token: &ReadCancellation,
    want: &dyn Fn(&str) -> bool,
    dest_root: Option<&Path>,
    overwrite_mode: &str,
    reporter: Arc<ProgressReporter>,
) -> AppResult<(usize, u64)> {
    let pending: PendingList = Arc::new(Mutex::new(Vec::new()));
    let tested = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let tested_c = tested.clone();
    let err_store: ErrStore = Arc::new(Mutex::new(None));

    let pending_c = pending.clone();
    let err_c = err_store.clone();
    let rep_c = reporter.clone();
    let tok_c = token.clone();
    let dest_owned: Option<PathBuf> = dest_root.map(|p| p.to_path_buf());
    let mode_owned = overwrite_mode.to_string();
    let enc_owned = encoding.to_string();

    let open_cb = move |meta: &rars::ExtractedEntryMeta| -> rars::Result<Box<dyn Write>> {
        if rep_c.cancel.load(Ordering::Relaxed) {
            tok_c.cancel();
            return Err(record_err(&err_c, ApiError::cancelled()));
        }
        let norm = normalize_archive_path(&decode_with_encoding(&meta.name, &enc_owned, meta.name_is_unicode));
        let mtime = meta.modified.map(|t| t.unix_seconds()).unwrap_or(0);

        let selected = want(&norm);
        let drain = || -> rars::Result<Box<dyn Write>> {
            Ok(Box::new(DrainWriter {
                reporter: rep_c.clone(),
                token: tok_c.clone(),
                count_progress: selected,
            }))
        };
        let Some(dest) = &dest_owned else {
            if !meta.is_directory && selected {
                tested_c.fetch_add(1, Ordering::Relaxed);
                rep_c.set_current(&norm);
            }
            return drain();
        };
        if !selected {
            return drain();
        }
        let Some(rel) = sanitize_relative_path(&norm) else { return drain() };
        let target = dest.join(rel);
        if meta.is_directory {
            std::fs::create_dir_all(crate::util::extended_path(&target))
                .map_err(|e| record_err(&err_c, e.into()))?;
            return drain();
        }
        if apply_overwrite_policy(&target, &mode_owned).is_none() {
            rep_c.skipped_files.fetch_add(1, Ordering::Relaxed);
            return drain();
        }

        rep_c.set_current(&norm);
        rep_c.emit(true);
        match create_staging_file(&target) {
            Ok((file, tmp_path)) => {
                if let Ok(mut list) = pending_c.lock() {
                    list.push((tmp_path, target, mtime));
                }
                Ok(Box::new(StageWriter {
                    file: Some(file),
                    reporter: rep_c.clone(),
                    token: tok_c.clone(),
                }))
            }
            Err(e) => Err(record_err(&err_c, ApiError::from(e))),
        }
    };

    let opts = make_read_options(password, encoding, token);
    let result = rars::extract_volumes_to_with_options(archives, opts, open_cb);

    let stored_err = err_store.lock().ok().and_then(|mut g| g.take());
    let cancelled = reporter.cancel.load(Ordering::Relaxed);

    if let Some(e) = stored_err {
        cleanup_pending(&pending);
        return Err(e);
    }
    if cancelled {
        cleanup_pending(&pending);
        return Err(ApiError::cancelled());
    }
    if let Err(e) = result {
        cleanup_pending(&pending);
        return Err(ApiError::from(e));
    }

    if dest_root.is_none() {
        return Ok((tested.load(Ordering::Relaxed), reporter.processed()));
    }

    // All members decoded & verified. Recheck conflicts as earlier members
    // may have claimed the same destination during this publication pass.
    let list = pending.lock().map(|g| g.clone()).unwrap_or_default();
    let result = (|| {
        let mut published = 0usize;
        for (tmp, target, mtime) in &list {
            reporter.check_cancel()?;
            let size = std::fs::metadata(tmp)?.len();
            if let Some(path) = finalize_staging(tmp, target, overwrite_mode)? {
                set_file_mtime(&path, *mtime);
                reporter.written_bytes.fetch_add(size, Ordering::Relaxed);
                reporter.written_files.fetch_add(1, Ordering::Relaxed);
                published += 1;
            } else {
                reporter.skipped_files.fetch_add(1, Ordering::Relaxed);
            }
        }
        Ok((published, reporter.processed()))
    })();
    if result.is_err() {
        cleanup_pending(&pending);
    }
    result
}

fn cleanup_pending(pending: &PendingList) {
    if let Ok(list) = pending.lock() {
        for (tmp, _, _) in list.iter() {
            cleanup_staging(tmp);
        }
    }
}

pub fn read_rar_entry_bytes(
    archives: &[Archive],
    member_index: usize,
    password: &str,
    encoding: &str,
    max_bytes: u64,
) -> AppResult<Vec<u8>> {
    let token = ReadCancellation::new();
    let opts = make_read_options(password, encoding, &token);
    let res = rars::read_volume_members_at_with_options(archives, &[member_index], opts)
        .map_err(ApiError::from)?;
    match res.into_iter().next().flatten() {
        Some(mut v) => {
            if v.len() as u64 > max_bytes {
                v.truncate(max_bytes as usize);
            }
            Ok(v)
        }
        None => Err(ApiError::new("ENTRY_NOT_FOUND", "RAR 内未找到该条目内容")),
    }
}

struct RarWriteProgressBridge {
    reporter: Arc<ProgressReporter>,
}

impl WriteProgress for RarWriteProgressBridge {
    fn report(&self, event: WriteProgressEvent<'_>) {
        match event {
            WriteProgressEvent::OperationStarted {
                total_bytes: Some(tb), ..
            } => {
                self.reporter.set_total(tb);
            }
            WriteProgressEvent::EntryStarted { name, .. } => {
                self.reporter.set_current(&String::from_utf8_lossy(name));
                self.reporter.emit(false);
            }
            WriteProgressEvent::Advanced {
                completed_bytes,
                total_bytes,
                ..
            } => {
                self.reporter.set_total(total_bytes);
                self.reporter.set_processed(completed_bytes);
                self.reporter.emit(false);
            }
            _ => {}
        }
    }

    fn is_cancelled(&self) -> bool {
        self.reporter.cancel.load(Ordering::Relaxed)
    }
}

pub fn write_rar_from_sources(
    dest: &Path,
    files: &[(PathBuf, String, u64, i64)],
    dirs: &[(String, i64)],
    rar4: bool,
    level: i32,
    password: &str,
    encrypt_headers: bool,
    solid: bool,
    volume_size_mb: u64,
    reporter: Arc<ProgressReporter>,
) -> AppResult<Vec<PathBuf>> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let ver = if rar4 {
        ArchiveVersion::Rar29
    } else {
        ArchiveVersion::Rar50
    };
    let mut builder = Builder::new(ver);
    builder = builder
        .compression_level(Some(level.clamp(0, 9) as u8))
        .store(level <= 0)
        .solid(solid);
    if !password.is_empty() {
        builder = builder
            .password(Some(password.as_bytes().to_vec()))
            .header_encryption(encrypt_headers);
    }
    if volume_size_mb > 0 {
        let bytes = (volume_size_mb * 1024 * 1024) as usize;
        builder = builder.volume_size(Some(bytes.max(64 * 1024)));
    }

    for (name, mtime) in dirs {
        let clean = name.trim_matches('/');
        if clean.is_empty() {
            continue;
        }
        let ts = if *mtime > 0 {
            Some(rars::Timestamp::from_unix_seconds(*mtime))
        } else {
            None
        };
        builder
            .add_directory(clean.as_bytes().to_vec(), ts, None)
            .map_err(ApiError::from)?;
    }
    for (disk, arc_name, _, _) in files {
        builder
            .add_path(disk, arc_name.as_bytes())
            .map_err(ApiError::from)?;
    }

    let bridge = RarWriteProgressBridge {
        reporter: reporter.clone(),
    };
    if volume_size_mb > 0 {
        let parent = dest.parent().unwrap_or_else(|| Path::new(""));
        let stem = archive_stem(dest);
        let first = parent.join(format!("{stem}.part1.rar"));
        let paths = builder
            .write_volumes_to_path(&first, true, &Default::default(), Some(&bridge))
            .map_err(|e| {
                if reporter.cancel.load(Ordering::Relaxed) {
                    ApiError::cancelled()
                } else {
                    ApiError::from(e)
                }
            })?;
        Ok(paths)
    } else {
        builder
            .write_to_path(dest, Some(&bridge))
            .map_err(|e| {
                if reporter.cancel.load(Ordering::Relaxed) {
                    ApiError::cancelled()
                } else {
                    ApiError::from(e)
                }
            })?;
        Ok(vec![dest.to_path_buf()])
    }
}
