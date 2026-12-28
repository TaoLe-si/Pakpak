use crate::errors::{ApiError, AppResult};
use crate::types::TaskProgress;
use chrono::{Local, TimeZone};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};

pub fn format_timestamp(ts: i64) -> String {
    if ts <= 0 {
        return String::new();
    }
    Local
        .timestamp_opt(ts, 0)
        .single()
        .map(|dt| dt.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

pub fn system_time_to_ts(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn dos_datetime_to_ts(date: u16, time: u16) -> i64 {
    let year = 1980 + ((date >> 9) & 0x7f) as i32;
    let month = ((date >> 5) & 0x0f).clamp(1, 12) as u32;
    let day = (date & 0x1f).clamp(1, 31) as u32;
    let hour = ((time >> 11) & 0x1f).min(23) as u32;
    let min = ((time >> 5) & 0x3f).min(59) as u32;
    let sec = ((time & 0x1f) * 2).min(59) as u32;
    chrono::NaiveDate::from_ymd_opt(year, month, day)
        .and_then(|d| d.and_hms_opt(hour, min, sec))
        .and_then(|nd| Local.from_local_datetime(&nd).single())
        .map(|dt| dt.timestamp())
        .unwrap_or(0)
}

pub fn normalize_archive_path(raw: &str) -> String {
    let s = raw.replace('\\', "/");
    let s = if s.len() >= 2 && s.as_bytes()[1] == b':' {
        &s[2..]
    } else {
        s.as_str()
    };
    let mut parts: Vec<&str> = Vec::new();
    for seg in s.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            parts.pop();
        } else {
            parts.push(seg);
        }
    }
    parts.join("/")
}

fn is_windows_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CLOCK$"
    ) || (stem.len() == 4
        && (stem.starts_with("COM") || stem.starts_with("LPT"))
        && matches!(stem.as_bytes()[3], b'1'..=b'9'))
}

pub fn sanitize_component(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for ch in seg.chars() {
        if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '|' | '?' | '*') {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    while out.ends_with(' ') || out.ends_with('.') {
        out.pop();
    }
    if out.is_empty() {
        out = "_".into();
    }
    if is_windows_reserved(&out) {
        out.insert(0, '_');
    }
    // Avoid pathological 255-byte component overflow in UTF-16/UTF-8
    if out.encode_utf16().count() > 220 {
        let mut acc = String::new();
        for ch in out.chars() {
            if acc.encode_utf16().count() + 2 > 210 {
                break;
            }
            acc.push(ch);
        }
        out = acc;
    }
    out
}

/// Converts an archive entry path to a safe relative path under dest root.
/// Returns None if nothing safe remains (e.g. pure ".." traversal).
pub fn sanitize_relative_path(entry_path: &str) -> Option<PathBuf> {
    let raw = entry_path.replace('\\', "/");
    let raw = if raw.len() >= 2 && raw.as_bytes()[1] == b':' {
        &raw[2..]
    } else {
        raw.as_str()
    };
    let mut parts: Vec<String> = Vec::new();
    for seg in raw.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            if parts.is_empty() {
                // Traversal above archive root: drop traversal segment rather than escape
                continue;
            }
            parts.pop();
            continue;
        }
        parts.push(sanitize_component(seg));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.iter().collect())
    }
}

pub fn extended_path(p: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        use std::ffi::OsString;
        
        let abs = if p.is_absolute() {
            p.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|c| c.join(p))
                .unwrap_or_else(|_| p.to_path_buf())
        };
        let s: Vec<u16> = abs.to_string_lossy().encode_utf16().collect();
        if s.len() < 230 {
            return abs;
        }
        let plain = abs.to_string_lossy().to_string();
        if plain.starts_with(r"\\?\") {
            return abs;
        }
        if plain.starts_with(r"\\") {
            let rest = &plain[2..];
            return PathBuf::from(format!(r"\\?\UNC\{rest}"));
        }
        let mut os = OsString::from(r"\\?\");
        os.push(&abs);
        PathBuf::from(os)
    }
    #[cfg(not(windows))]
    {
        p.to_path_buf()
    }
}

pub fn ensure_parent_dirs(p: &Path) -> io::Result<()> {
    if let Some(parent) = p.parent() {
        fs::create_dir_all(extended_path(parent))?;
    }
    Ok(())
}

pub fn create_staging_file(target: &Path) -> io::Result<(File, PathBuf)> {
    ensure_parent_dirs(target)?;
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    // Keep the temporary name short even for a 255-character destination.
    tempfile::Builder::new().prefix(".pakpak-").suffix(".part")
        .tempfile_in(extended_path(parent))?.keep().map_err(|e| e.error)
}

/// A check followed by fs::rename would overwrite a newly arrived file on Windows.
pub fn move_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows::{core::PCWSTR, Win32::Storage::FileSystem::MoveFileW};
        let wide = |p: &Path| extended_path(p).as_os_str().encode_wide()
            .chain(std::iter::once(0)).collect::<Vec<_>>();
        let (source, dest) = (wide(from), wide(to));
        // Both paths are NUL terminated and live for the duration of the call.
        unsafe { MoveFileW(PCWSTR(source.as_ptr()), PCWSTR(dest.as_ptr())) }
            .map_err(|e| io::Error::from_raw_os_error(e.code().0 & 0xffff))
    }
    #[cfg(not(windows))]
    {
        fs::hard_link(from, to)?;
        let _ = fs::remove_file(from);
        Ok(())
    }
}

pub fn finalize_staging(tmp: &Path, target: &Path, mode: &str) -> io::Result<Option<PathBuf>> {
    let mut output = target.to_path_buf();
    let result = loop {
        let moved = if mode == "overwrite" {
            fs::rename(extended_path(tmp), extended_path(&output))
        } else {
            move_no_replace(tmp, &output)
        };
        match moved {
            Ok(()) => return Ok(Some(output)),
            Err(e) if mode != "overwrite" && e.kind() == io::ErrorKind::AlreadyExists => {
                if mode == "skip" {
                    break Ok(None);
                }
                let next = unique_rename_target(target);
                if next == output || next == target {
                    break Err(e);
                }
                output = next;
            }
            Err(e) => break Err(e),
        }
    };
    cleanup_staging(tmp);
    result
}

pub fn cleanup_staging(tmp_path: &Path) {
    let _ = fs::remove_file(extended_path(tmp_path));
}

pub fn unique_rename_target(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".into());
    let ext = path
        .extension()
        .map(|s| format!(".{}", s.to_string_lossy()))
        .unwrap_or_default();
    for i in 1..=9999 {
        let cand = parent.join(format!("{stem} ({i}){ext}"));
        if !cand.exists() {
            return cand;
        }
    }
    path.to_path_buf()
}

pub fn apply_overwrite_policy(target: &Path, mode: &str) -> Option<PathBuf> {
    if !target.exists() {
        return Some(target.to_path_buf());
    }
    match mode {
        "overwrite" => Some(target.to_path_buf()),
        "skip" => None,
        _ => Some(unique_rename_target(target)),
    }
}

pub fn set_file_mtime(path: &Path, ts: i64) {
    if ts <= 0 {
        return;
    }
    if let Some(time) = UNIX_EPOCH.checked_add(Duration::from_secs(ts as u64)) {
        if let Ok(file) = OpenOptions::new().write(true).open(extended_path(path)) {
            let _ = file.set_modified(time);
        }
    }
}

pub fn is_hidden_name(name: &str) -> bool {
    name.starts_with('.') && name != "." && name != ".."
}

const CP437_HIGH: [char; 128] = [
    'Ç', 'ü', 'é', 'â', 'ä', 'à', 'å', 'ç', 'ê', 'ë', 'è', 'ï', 'î', 'ì', 'Ä', 'Å',
    'É', 'æ', 'Æ', 'ô', 'ö', 'ò', 'û', 'ù', 'ÿ', 'Ö', 'Ü', '¢', '£', '¥', '₧', 'ƒ',
    'á', 'í', 'ó', 'ú', 'ñ', 'Ñ', 'ª', 'º', '¿', '⌐', '¬', '½', '¼', '¡', '«', '»',
    '░', '▒', '▓', '│', '┤', '╡', '╢', '╖', '╕', '╣', '║', '╗', '╝', '╜', '╛', '┐',
    '└', '┴', '┬', '├', '─', '┼', '╞', '╟', '╚', '╔', '╩', '╦', '╠', '═', '╬', '╧',
    '╨', '╤', '╥', '╙', '╘', '╒', '╓', '╫', '╪', '┘', '┌', '█', '▄', '▌', '▐', '▀',
    'α', 'ß', 'Γ', 'π', 'Σ', 'σ', 'µ', 'τ', 'Φ', 'Θ', 'Ω', 'δ', '∞', 'φ', 'ε', '∩',
    '≡', '±', '≥', '≤', '⌠', '⌡', '÷', '≈', '°', '∙', '·', '√', 'ⁿ', '²', '■', '\u{00a0}',
];

pub fn decode_cp437(raw: &[u8]) -> String {
    raw.iter()
        .map(|&b| if b < 0x80 { b as char } else { CP437_HIGH[(b - 0x80) as usize] })
        .collect()
}

pub fn decode_with_encoding(raw: &[u8], encoding: &str, is_unicode: bool) -> String {
    if is_unicode {
        if let Ok(s) = std::str::from_utf8(raw) {
            return s.to_string();
        }
        let (s, _, _) = encoding_rs::UTF_16LE.decode(raw);
        if !s.contains('\u{fffd}') {
            return s.into_owned();
        }
        return String::from_utf8_lossy(raw).into_owned();
    }
    match encoding {
        "utf8" => String::from_utf8_lossy(raw).into_owned(),
        "gbk" => encoding_rs::GBK.decode(raw).0.into_owned(),
        "big5" => encoding_rs::BIG5.decode(raw).0.into_owned(),
        "shift_jis" => encoding_rs::SHIFT_JIS.decode(raw).0.into_owned(),
        "euc_kr" => encoding_rs::EUC_KR.decode(raw).0.into_owned(),
        "cp437" => decode_cp437(raw),
        _ => {
            // auto
            if let Ok(s) = std::str::from_utf8(raw) {
                return s.to_string();
            }
            let (gbk, _, had_err) = encoding_rs::GBK.decode(raw);
            if !had_err && gbk.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c) || ('\u{3000}'..='\u{303f}').contains(&c)) {
                return gbk.into_owned();
            }
            decode_cp437(raw)
        }
    }
}

/// Concatenated reader over multiple physical volume files presented as one virtual stream.
pub struct ConcatReader {
    paths: Vec<PathBuf>,
    lens: Vec<u64>,
    starts: Vec<u64>,
    total: u64,
    pos: u64,
    cur_idx: Option<usize>,
    cur_file: Option<File>,
}

impl ConcatReader {
    pub fn open(paths: &[PathBuf]) -> io::Result<Self> {
        let mut lens = Vec::with_capacity(paths.len());
        let mut starts = Vec::with_capacity(paths.len());
        let mut total = 0u64;
        for p in paths {
            let len = fs::metadata(p)?.len();
            starts.push(total);
            lens.push(len);
            total += len;
        }
        Ok(Self {
            paths: paths.to_vec(),
            lens,
            starts,
            total,
            pos: 0,
            cur_idx: None,
            cur_file: None,
        })
    }

    pub fn total_len(&self) -> u64 {
        self.total
    }

    fn locate(&self, pos: u64) -> Option<usize> {
        if pos >= self.total || self.lens.is_empty() {
            return None;
        }
        let cand = self.starts.partition_point(|&s| s <= pos).saturating_sub(1);
        for i in cand..self.lens.len() {
            if pos < self.starts[i] + self.lens[i] {
                return Some(i);
            }
        }
        None
    }

    fn position_file(&mut self, pos: u64) -> io::Result<()> {
        if let Some(idx) = self.locate(pos) {
            if self.cur_idx != Some(idx) || self.cur_file.is_none() {
                self.cur_file = Some(File::open(&self.paths[idx])?);
                self.cur_idx = Some(idx);
            }
            let local = pos - self.starts[idx];
            self.cur_file
                .as_mut()
                .unwrap()
                .seek(SeekFrom::Start(local))?;
        }
        Ok(())
    }
}

impl Read for ConcatReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.pos >= self.total {
            return Ok(0);
        }
        if self.cur_file.is_none() || self.cur_idx.is_none() {
            self.position_file(self.pos)?;
        }
        let mut written = 0usize;
        while written < buf.len() && self.pos < self.total {
            let idx = self
                .locate(self.pos)
                .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "分卷位置越界"))?;
            if self.cur_idx != Some(idx) || self.cur_file.is_none() {
                self.position_file(self.pos)?;
            }
            let local_off = self.pos - self.starts[idx];
            let remain_part = self.lens[idx].saturating_sub(local_off);
            let want = ((buf.len() - written) as u64).min(remain_part) as usize;
            if want == 0 {
                self.position_file(self.pos)?;
                continue;
            }
            let n = self.cur_file.as_mut().unwrap().read(&mut buf[written..written + want])?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    format!("分卷提前结束: {}", self.paths[idx].display()),
                ));
            }
            written += n;
            self.pos += n as u64;
        }
        Ok(written)
    }
}

impl Seek for ConcatReader {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let next: i128 = match pos {
            SeekFrom::Start(s) => s as i128,
            SeekFrom::Current(d) => self.pos as i128 + d as i128,
            SeekFrom::End(d) => self.total as i128 + d as i128,
        };
        self.pos = next.max(0).min(self.total as i128) as u64;
        self.position_file(self.pos)?;
        Ok(self.pos)
    }
}

/// Reader that presents a byte window `[start, start + len)` of a seekable reader as a standalone stream.
pub struct SubReader<R: Read + Seek> {
    inner: R,
    start: u64,
    len: u64,
    pos: u64,
}

impl<R: Read + Seek> SubReader<R> {
    pub fn new(inner: R, start: u64, len: u64) -> Self {
        Self {
            inner,
            start,
            len,
            pos: 0,
        }
    }
}

impl<R: Read + Seek> Read for SubReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let remain = self.len.saturating_sub(self.pos);
        if remain == 0 || buf.is_empty() {
            return Ok(0);
        }
        let want = remain.min(buf.len() as u64) as usize;
        self.inner.seek(SeekFrom::Start(self.start + self.pos))?;
        let n = self.inner.read(&mut buf[..want])?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl<R: Read + Seek> Seek for SubReader<R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let next: i128 = match pos {
            SeekFrom::Start(s) => s as i128,
            SeekFrom::Current(d) => self.pos as i128 + d as i128,
            SeekFrom::End(d) => self.len as i128 + d as i128,
        };
        self.pos = next.max(0).min(self.len as i128) as u64;
        self.inner.seek(SeekFrom::Start(self.start + self.pos))?;
        Ok(self.pos)
    }
}

pub struct ProgressReporter {
    pub app: Option<AppHandle>,
    pub task_id: String,
    pub phase: String,
    total: AtomicU64,
    processed: AtomicU64,
    pub written_files: AtomicU64,
    pub written_bytes: AtomicU64,
    pub skipped_files: AtomicU64,
    start: Instant,
    last_emit: Mutex<Instant>,
    pub cancel: Arc<AtomicBool>,
    current_file: Mutex<String>,
    /// When false, `finish()` is ignored so callers can suppress intermediate task completion
    /// (e.g. drag-out staging extraction must not show "解压完成" before files are actually placed).
    pub auto_finish: AtomicBool,
}

impl ProgressReporter {
    pub fn new(app: AppHandle, task_id: String, phase: &str, total: u64, cancel: Arc<AtomicBool>) -> Self {
        Self {
            app: Some(app),
            task_id,
            phase: phase.to_string(),
            total: AtomicU64::new(total),
            processed: AtomicU64::new(0),
            written_files: AtomicU64::new(0),
            written_bytes: AtomicU64::new(0),
            skipped_files: AtomicU64::new(0),
            start: Instant::now(),
            last_emit: Mutex::new(Instant::now() - Duration::from_millis(500)),
            cancel,
            current_file: Mutex::new(String::new()),
            auto_finish: AtomicBool::new(true),
        }
    }

    pub fn for_test(task_id: &str, phase: &str, total: u64, cancel: Arc<AtomicBool>) -> Self {
        Self {
            app: None,
            task_id: task_id.to_string(),
            phase: phase.to_string(),
            total: AtomicU64::new(total),
            processed: AtomicU64::new(0),
            written_files: AtomicU64::new(0),
            written_bytes: AtomicU64::new(0),
            skipped_files: AtomicU64::new(0),
            start: Instant::now(),
            last_emit: Mutex::new(Instant::now() - Duration::from_millis(500)),
            cancel,
            current_file: Mutex::new(String::new()),
            auto_finish: AtomicBool::new(true),
        }
    }

    pub fn total_ref(&self) -> &AtomicU64 {
        &self.total
    }

    pub fn set_total(&self, total: u64) {
        self.total.store(total, Ordering::Relaxed);
    }

    pub fn add_processed(&self, n: u64) {
        self.processed.fetch_add(n, Ordering::Relaxed);
    }

    pub fn set_processed(&self, n: u64) {
        self.processed.store(n, Ordering::Relaxed);
    }

    pub fn processed(&self) -> u64 {
        self.processed.load(Ordering::Relaxed)
    }

    pub fn set_current(&self, name: &str) {
        if let Ok(mut s) = self.current_file.lock() {
            s.clear();
            s.push_str(name);
        }
    }

    pub fn check_cancel(&self) -> AppResult<()> {
        if self.cancel.load(Ordering::Relaxed) {
            Err(ApiError::cancelled())
        } else {
            Ok(())
        }
    }

    pub fn emit(&self, force: bool) {
        if !force {
            if let Ok(mut last) = self.last_emit.lock() {
                if last.elapsed() < Duration::from_millis(90) {
                    return;
                }
                *last = Instant::now();
            }
        }
        let total = self.total.load(Ordering::Relaxed);
        let processed = self.processed.load(Ordering::Relaxed);
        let percent = if total > 0 {
            ((processed as f64 / total as f64) * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };
        let elapsed = self.start.elapsed().as_secs_f64().max(0.001);
        let speed = (processed as f64 / elapsed) as u64;
        let current_file = self
            .current_file
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default();
        if let Some(app) = &self.app {
        let _ = app.emit(
            "task-progress",
            TaskProgress {
                task_id: self.task_id.clone(),
                phase: self.phase.clone(),
                percent,
                processed,
                total,
                speed_bps: speed,
                current_file,
                done: false,
                success: false,
                message: String::new(),
                output_path: String::new(),
            },
        );
        }
    }

    pub fn finish(&self, success: bool, message: impl Into<String>, output_path: impl Into<String>) {
        if !self.auto_finish.swap(false, Ordering::Relaxed) {
            return;
        }
        let processed = self.processed.load(Ordering::Relaxed);
        let total = self.total.load(Ordering::Relaxed);
        let elapsed = self.start.elapsed().as_secs_f64().max(0.001);
        let current_file = self
            .current_file
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default();
        if let Some(app) = &self.app {
        let _ = app.emit(
            "task-progress",
            TaskProgress {
                task_id: self.task_id.clone(),
                phase: self.phase.clone(),
                percent: if success { 100.0 } else { 0.0 },
                processed,
                total,
                speed_bps: (processed as f64 / elapsed) as u64,
                current_file,
                done: true,
                success,
                message: message.into(),
                output_path: output_path.into(),
            },
        );
        }
    }
}

/// TAR and CPIO headers already contain the file size. A changed source must
/// abort the staged archive instead of adding zeroes or truncating the input.
pub fn copy_source<R: Read, W: Write>(reader: &mut R, writer: &mut W, size: u64) -> io::Result<u64> {
    let copied = io::copy(&mut reader.take(size.saturating_add(1)), writer)?;
    if copied != size {
        return Err(io::Error::other(ApiError::new(
            "SIZE_MISMATCH", "源文件大小在压缩过程中发生变化，请重试",
        )));
    }
    Ok(copied)
}

pub fn copy_with_progress<R: Read + ?Sized, W: Write + ?Sized>(
    reader: &mut R,
    writer: &mut W,
    expected: Option<u64>,
    reporter: &ProgressReporter,
) -> io::Result<u64> {
    let mut buf = vec![0u8; 128 * 1024];
    let mut total = 0u64;
    loop {
        reporter.check_cancel().map_err(io::Error::other)?;
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        writer.write_all(&buf[..n])?;
        total += n as u64;
        reporter.add_processed(n as u64);
        if expected.is_some_and(|size| total > size) {
            return Err(io::Error::other(ApiError::new("SIZE_MISMATCH", "实际数据超过声明长度，文件可能已改变或损坏")));
        }
        if expected.map_or(true, |e| total < e) {
            reporter.emit(false);
        }
    }
    reporter.check_cancel().map_err(io::Error::other)?;
    if let Some(size) = expected {
        if total != size {
            return Err(io::Error::other(ApiError::new(
                "SIZE_MISMATCH", format!("文件数据不完整，预期 {size} 字节，实际读取 {total} 字节"),
            )));
        }
    }
    Ok(total)
}

/// Copy bytes with cancellation/progress, discarding output (used for integrity test).
pub fn test_copy_with_progress<R: Read + ?Sized>(
    reader: &mut R,
    reporter: &ProgressReporter,
) -> io::Result<u64> {
    let mut sink = io::sink();
    copy_with_progress(reader, &mut sink, None, reporter)
}

pub struct TaskRegistry {
    tasks: Mutex<HashMap<String, Arc<AtomicBool>>>,
}

impl TaskRegistry {
    pub fn new() -> Self {
        Self {
            tasks: Mutex::new(HashMap::new()),
        }
    }

    pub fn begin(&self, id: &str) -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(false));
        if let Ok(mut m) = self.tasks.lock() {
            m.insert(id.to_string(), flag.clone());
        }
        flag
    }

    pub fn end(&self, id: &str) {
        if let Ok(mut m) = self.tasks.lock() {
            m.remove(id);
        }
    }

    pub fn cancel(&self, id: &str) -> bool {
        if let Ok(m) = self.tasks.lock() {
            if let Some(f) = m.get(id) {
                f.store(true, Ordering::Relaxed);
                return true;
            }
        }
        false
    }
}

pub fn component_count(p: &Path) -> usize {
    p.components()
        .filter(|c| matches!(c, Component::Normal(_)))
        .count()
}

pub trait ReadSeek: Read + Seek {}
impl<T: Read + Seek> ReadSeek for T {}

pub struct ProgressReader<'a, R: Read> {
    pub inner: R,
    pub reporter: &'a ProgressReporter,
}

impl<'a, R: Read> Read for ProgressReader<'a, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // read_exact / io::copy retry Interrupted indefinitely.
        self.reporter.check_cancel().map_err(io::Error::other)?;
        let n = self.inner.read(buf)?;
        if n > 0 {
            self.reporter.add_processed(n as u64);
            self.reporter.emit(false);
        }
        Ok(n)
    }
}

#[derive(Debug, Clone)]
pub struct SourceBundle {
    pub files: Vec<(PathBuf, String, u64, i64)>, // (disk_path, arc_name, size, mtime)
    pub dirs: Vec<(String, i64)>,
    pub total_bytes: u64,
}

/// Recursively expands user-selected source paths into archive-relative entries.
pub fn collect_sources(sources: &[String]) -> AppResult<SourceBundle> {
    collect_sources_cancellable(sources, None)
}

pub fn collect_sources_cancellable(sources: &[String], reporter: Option<&ProgressReporter>) -> AppResult<SourceBundle> {
    let mut bundle = SourceBundle {
        files: Vec::new(),
        dirs: Vec::new(),
        total_bytes: 0,
    };
    let mut used_roots: HashSet<String> = HashSet::new();
    for src in sources {
        if let Some(rep) = reporter { rep.check_cancel()?; }
        let p = PathBuf::from(src);
        if !p.exists() {
            return Err(ApiError::new("FILE_NOT_FOUND", format!("源路径不存在: {}", p.display())));
        }
        let base_name = p
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "source".into());
        let mut root_name = base_name.clone();
        let mut n = 1;
        while used_roots.contains(&root_name.to_ascii_lowercase()) {
            root_name = format!("{base_name}_{n}");
            n += 1;
        }
        used_roots.insert(root_name.to_ascii_lowercase());

        let meta = fs::symlink_metadata(&p)?;
        if meta.is_dir() {
            walk_source_dir(&p, &root_name, &mut bundle, reporter)?;
        } else if meta.is_file() {
            let mtime = meta.modified().map(system_time_to_ts).unwrap_or(0);
            bundle.files.push((p.clone(), root_name, meta.len(), mtime));
            bundle.total_bytes += meta.len();
        } else {
            return Err(ApiError::new("INVALID_REQUEST", format!("无法压缩此来源：{}", p.display())));
        }
    }
    Ok(bundle)
}

fn walk_source_dir(dir: &Path, arc_prefix: &str, bundle: &mut SourceBundle, reporter: Option<&ProgressReporter>) -> AppResult<()> {
    bundle.dirs.push((arc_prefix.to_string(), 0));
    let entries = fs::read_dir(dir).map_err(|e| {
        ApiError::new("IO_ERROR", format!("无法读取目录 {}: {e}", dir.display()))
    })?;
    for entry in entries {
        if let Some(rep) = reporter { rep.check_cancel()?; }
        let entry = entry?;
        let p = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        let arc = format!("{arc_prefix}/{name}");
        let ft = entry.file_type()?;
        if ft.is_symlink() {
            // Do not follow symlinks into unknown external trees
            continue;
        }
        if ft.is_dir() {
            walk_source_dir(&p, &arc, bundle, reporter)?;
        } else if ft.is_file() {
            let meta = entry.metadata()?;
            let mtime = meta.modified().map(system_time_to_ts).unwrap_or(0);
            bundle.files.push((p, arc, meta.len(), mtime));
            bundle.total_bytes += meta.len();
        }
    }
    Ok(())
}

