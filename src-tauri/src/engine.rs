//! Central archive session store and unified format operations (100% in-process Rust algorithms).

use crate::codecs::{
    create_encoder_for_path, default_single_output_name, open_decoder_for_path, wrap_decoder_box,
    CodecKind,
};
use crate::detect::{detect_archive, FormatKind};
use crate::errors::{ApiError, AppResult};
use crate::formats::ar::{
    extract_deb_stream, read_ar_index, read_deb_index, ArMember, DebIndex,
};
use crate::formats::cab_lha::{
    extract_cab_matching, extract_lha_matching, read_cab_entries, read_lha_entries,
    write_cab_from_files,
};
use crate::formats::cpio::{scan_cpio_stream, CpioItem, CpioWriter};
use crate::formats::iso::{
    entry_infos_from_iso, extract_iso_matching, read_iso_index, read_iso_item_bytes, IsoItem,
};
use crate::formats::rar_engine::{
    build_rar_index, open_rar_archives, process_rar_stream, read_rar_entry_bytes,
    write_rar_from_sources,
};
use crate::formats::rpm::{read_rpm_entries, read_rpm_info, scan_rpm_matching, RpmInfo};
use crate::formats::sevenz_engine::{
    extract_7z_matching, open_7z_reader, read_7z_entry_bytes, sevenz_entries_and_flags,
    test_7z, write_7z_from_sources,
};
use crate::formats::tar::{
    read_tar_index_seekable, scan_tar_stream, TarItem, TarWriter,
};
use crate::formats::xar::{
    read_xar_index, read_xar_item_bytes, xar_items_to_entry_info, extract_xar_matching, XarItem,
};
use crate::formats::zip_engine::{
    collect_raw_meta, extract_zip_matching, meta_to_entry_infos, read_zip_entry_bytes,
    test_zip, write_zip_from_sources, RawZipMeta,
};
use crate::formats::{
    compute_effective_dest, normalize_entries_with_dirs, write_stream_entry,
};
use crate::types::{
    AppSettings, ArchiveInfo, ArchiveSessionView, CompressRequest, CompressResult, EntryInfo,
    ExistingOutput, ExtractRequest, ExtractResult, PreviewResult,
};
use crate::util::{
    collect_sources_cancellable, decode_with_encoding, extended_path, format_timestamp, normalize_archive_path,
    sanitize_relative_path, ProgressReporter, ProgressReader,
};
use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use zip::ZipArchive;

const MAX_SESSIONS: usize = 12;
const STOP_SCAN_CODE: &str = "__PAKPAK_STOP_SCAN__";

fn stop_scan() -> ApiError {
    ApiError::new(STOP_SCAN_CODE, "")
}

fn is_stop(e: &ApiError) -> bool {
    e.code == STOP_SCAN_CODE
}

#[derive(Debug, Clone)]
pub enum SessionExtra {
    Zip { raw_meta: Vec<RawZipMeta> },
    Rar { member_index: HashMap<String, usize> },
    Tar { items: Vec<TarItem>, codec: CodecKind },
    Cpio,
    Single { codec: CodecKind, estimated_size: Option<u64>, mtime: i64 },
    Iso { items: Vec<IsoItem> },
    Cab,
    Lha,
    Ar { members: Vec<ArMember> },
    Deb { index: DebIndex },
    Rpm { info: RpmInfo },
    Xar { items: Vec<XarItem> },
}

#[derive(Debug, Clone)]
pub struct Session {
    pub id: String,
    pub encoding: String,
    pub open_path: PathBuf,
    pub volumes: Vec<PathBuf>,
    pub base_offset: u64,
    pub kind: FormatKind,
    pub password: String,
    pub entries: Vec<EntryInfo>,
    pub info: ArchiveInfo,
    pub extra: SessionExtra,
    pub created_at: Instant,
    sources: Vec<SourceStamp>,
}

#[derive(Debug, Clone)]
struct SourceStamp {
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
}

impl SourceStamp {
    fn read(path: &Path) -> AppResult<Self> {
        let meta = std::fs::metadata(path)?;
        Ok(Self { path: path.to_owned(), len: meta.len(), modified: meta.modified().ok() })
    }

    fn verify(&self) -> AppResult<()> {
        if let Ok(meta) = std::fs::metadata(&self.path) {
            if meta.len() == self.len && meta.modified().ok() == self.modified {
                return Ok(());
            }
        }
        Err(ApiError::new("ARCHIVE_CHANGED", format!(
            "压缩包或分卷已更改或无法访问，请重新打开：{}", self.path.display()
        )))
    }
}

impl Session {
    pub(crate) fn validate_selection(&self, selected: &[String], prefix: &str) -> AppResult<()> {
        let mut missing: std::collections::HashSet<_> = selected.iter().map(String::as_str).collect();
        if missing.is_empty() && !prefix.is_empty() {
            missing.insert(prefix);
        }
        if missing.is_empty() { return Ok(()); }
        for entry in &self.entries {
            missing.remove(entry.path.as_str());
            if missing.is_empty() { return Ok(()); }
        }
        Err(ApiError::new("ENTRY_NOT_FOUND", format!(
            "所选条目已不存在，请刷新后重试：{}", missing.iter().next().unwrap()
        )))
    }

    fn check_extraction_targets(&self, dest: &Path, want: &dyn Fn(&str) -> bool,
                                reporter: &ProgressReporter) -> AppResult<()> {
        if !dest.is_dir() { return Ok(()); }
        let inputs = self.sources.iter().map(|s| s.path.canonicalize())
            .collect::<std::io::Result<std::collections::HashSet<_>>>()?;
        for entry in self.entries.iter().filter(|e| !e.is_dir && want(&e.path)) {
            reporter.check_cancel()?;
            if let Some(rel) = sanitize_relative_path(&entry.path) {
                let target = dest.join(rel);
                if target.try_exists()? && inputs.contains(&target.canonicalize()?) {
                    return Err(ApiError::new("OUTPUT_IS_SOURCE",
                        "解压会覆盖当前压缩包或分卷，请更换目录或选择自动重命名"));
                }
            }
        }
        Ok(())
    }
}

pub struct SessionStore {
    map: Mutex<HashMap<String, Arc<Session>>>,
    order: Mutex<VecDeque<String>>,
}

impl SessionStore {
    pub fn new() -> Self {
        Self {
            map: Mutex::new(HashMap::new()),
            order: Mutex::new(VecDeque::new()),
        }
    }

    pub fn put(&self, session: Session) -> Arc<Session> {
        let arc = Arc::new(session);
        let id = arc.id.clone();
        if let Ok(mut m) = self.map.lock() {
            m.insert(id.clone(), arc.clone());
        }
        if let Ok(mut o) = self.order.lock() {
            o.retain(|x| x != &id);
            o.push_back(id.clone());
            while o.len() > MAX_SESSIONS {
                if let Some(old) = o.pop_front() {
                    if let Ok(mut m) = self.map.lock() {
                        m.remove(&old);
                    }
                } else {
                    break;
                }
            }
        }
        arc
    }

    pub fn get(&self, id: &str) -> AppResult<Arc<Session>> {
        let session = self.map.lock().ok().and_then(|m| m.get(id).cloned()).ok_or_else(|| {
            ApiError::new("SESSION_EXPIRED", "压缩包会话已过期，请重新打开该压缩包")
        })?;
        // Do filesystem I/O without holding the shared registry lock.
        for stamp in &session.sources {
            stamp.verify()?;
        }
        Ok(session)
    }

    pub fn replace_password(&self, id: &str, password: &str) {
        if let Ok(mut m) = self.map.lock() {
            if let Some(old) = m.get(id).cloned() {
                let mut s = (*old).clone();
                s.password = password.to_string();
                m.insert(id.to_string(), Arc::new(s));
            }
        }
    }

    pub fn invalidate_path(&self, path: &Path) {
        let pstr = path.to_string_lossy().to_string();
        if let Ok(mut m) = self.map.lock() {
            m.retain(|_, s| s.open_path.to_string_lossy() != pstr);
        }
    }
}

pub fn default_extract_base_dir(archive_path: &Path, settings: &AppSettings) -> PathBuf {
    match settings.extract_dir_mode.as_str() {
        "custom" if !settings.custom_extract_dir.trim().is_empty() => {
            PathBuf::from(settings.custom_extract_dir.trim())
        }
        "temp" => std::env::temp_dir().join("Pakpak"),
        _ => archive_path
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from(".")),
    }
}

fn file_size_or_zero(p: &Path) -> u64 {
    fs_metadata_len(p)
}

fn fs_metadata_len(p: &Path) -> u64 {
    std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)
}

fn build_archive_info(
    det_path: &Path,
    kind: FormatKind,
    format_label: String,
    file_size: u64,
    entries: &[EntryInfo],
    encrypted: bool,
    header_encrypted: bool,
    solid: bool,
    multi_volume: bool,
    comment: String,
    engine_note: &str,
) -> ArchiveInfo {
    let mut total = 0u64;
    let mut packed = 0u64;
    for e in entries {
        if !e.is_dir {
            total += e.size;
            packed += e.packed_size;
        }
    }
    let ratio = if total > 0 {
        (packed as f64 / total as f64) * 100.0
    } else {
        100.0
    };
    ArchiveInfo {
        path: det_path.to_string_lossy().to_string(),
        file_name: det_path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default(),
        format: format_label,
        kind: kind.id(),
        file_size,
        total_size: total,
        packed_total: packed,
        ratio,
        encrypted,
        header_encrypted,
        solid,
        multi_volume,
        comment,
        can_update: kind.can_update(),
        engine_note: engine_note.to_string(),
    }
}

fn session_id_for(path: &Path) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let h = {
        use std::hash::{Hash, Hasher};
        let mut s = std::collections::hash_map::DefaultHasher::new();
        (nanos, std::thread::current().id()).hash(&mut s);
        format!("{:016x}", s.finish())
    };
    format!("s-{}-{}", &h[..8], path.metadata_len_hex())
}

trait PathMetaExt {
    fn metadata_len_hex(&self) -> String;
}
impl PathMetaExt for Path {
    fn metadata_len_hex(&self) -> String {
        format!("{:x}", self.metadata().map(|m| m.len()).unwrap_or(0))
    }
}

fn map_tar_items(items: &[TarItem], codec: CodecKind) -> Vec<EntryInfo> {
    let mlabel = if codec == CodecKind::None {
        "Store".to_string()
    } else {
        codec.display_short().to_string()
    };
    let raw: Vec<EntryInfo> = items
        .iter()
        .filter(|it| !it.path.trim_matches('/').is_empty())
        .map(|it| EntryInfo {
            id: 0,
            path: normalize_archive_path(&it.path),
            name: it
                .path
                .trim_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or(&it.path)
                .to_string(),
            is_dir: it.is_dir,
            size: it.size,
            packed_size: if codec == CodecKind::None { it.size } else { 0 },
            modified: format_timestamp(it.mtime),
            modified_ts: it.mtime,
            encrypted: false,
            method: if it.is_link {
                "Link".into()
            } else {
                mlabel.clone()
            },
            crc32: String::new(),
            is_hidden: crate::util::is_hidden_name(it.path.rsplit('/').next().unwrap_or("")),
        })
        .collect();
    normalize_entries_with_dirs(raw)
}

fn map_cpio_items(items: &[CpioItem], codec: CodecKind) -> Vec<EntryInfo> {
    let raw: Vec<EntryInfo> = items
        .iter()
        .filter(|it| !it.path.is_empty())
        .map(|it| EntryInfo {
            id: 0,
            path: normalize_archive_path(&it.path),
            name: it.path.rsplit('/').next().unwrap_or(&it.path).to_string(),
            is_dir: it.is_dir,
            size: it.size,
            packed_size: if codec == CodecKind::None { it.size } else { 0 },
            modified: format_timestamp(it.mtime),
            modified_ts: it.mtime,
            encrypted: false,
            method: if it.is_link { "Link".into() } else { codec.display_short().into() },
            crc32: String::new(),
            is_hidden: crate::util::is_hidden_name(it.path.rsplit('/').next().unwrap_or("")),
        })
        .collect();
    normalize_entries_with_dirs(raw)
}

/// Opens an archive, builds its flat entry index and stores an in-memory session.
pub fn open_archive_session(
    store: &SessionStore,
    path_str: &str,
    password: Option<&str>,
    encoding: &str,
) -> AppResult<ArchiveSessionView> {
    let path = PathBuf::from(path_str);
    let det = detect_archive(&path)?;
    let inputs = if det.volumes.is_empty() { std::slice::from_ref(&det.open_path) } else { &det.volumes };
    let sources = inputs.iter().map(|path| SourceStamp::read(path)).collect::<AppResult<Vec<_>>>()?;
    let pwd = password.unwrap_or("").to_string();
    let file_size = file_size_or_zero(&det.open_path);

    let (entries, extra, info) = match det.kind {
        FormatKind::Zip => {
            let f = File::open(&det.open_path)?;
            let mut za = ZipArchive::new(f)?;
            let raw_meta = collect_raw_meta(&mut za, encoding)?;
            let (entries, comment) = meta_to_entry_infos(&mut za, &raw_meta)?;
            // Validate password early on first encrypted entry if provided
            if !pwd.is_empty() {
                if let Some(enc_m) = raw_meta.iter().find(|m| m.encrypted && !m.is_dir) {
                    let _ = zip::read::ZipArchive::by_index_decrypt(
                        &mut za,
                        enc_m.idx,
                        pwd.as_bytes(),
                    )
                    .map_err(|e| ApiError::from(e))?;
                }
            }
            let has_enc = raw_meta.iter().any(|m| m.encrypted);
            let info = build_archive_info(
                &det.open_path,
                det.kind,
                "ZIP".into(),
                file_size,
                &entries,
                has_enc,
                false,
                false,
                false,
                comment,
                det.kind.engine_note(),
            );
            (entries, SessionExtra::Zip { raw_meta }, info)
        }
        FormatKind::SevenZ => {
            let mut reader = open_7z_reader(&det.open_path, &det.volumes, det.base_offset, &pwd)?;
            let (entries, has_aes, is_solid) = sevenz_entries_and_flags(&reader);
            let info = build_archive_info(
                &det.open_path,
                det.kind,
                if has_aes { "7Z (加密)".into() } else { "7Z".into() },
                file_size,
                &entries,
                has_aes,
                has_aes && !pwd.is_empty(),
                is_solid,
                det.volumes.len() > 1,
                String::new(),
                det.kind.engine_note(),
            );
            let _ = &mut reader;
            (entries, SessionExtra::Cpio, info)
        }
        FormatKind::Rar => {
            let (archives, _tok) =
                open_rar_archives(&det.open_path, &det.volumes, &pwd, encoding)?;
            let rmeta = build_rar_index(&archives, encoding)?;
            let info = build_archive_info(
                &det.open_path,
                det.kind,
                rmeta.format_label.clone(),
                file_size,
                &rmeta.entries,
                rmeta.has_encrypted_files,
                rmeta.header_encrypted,
                rmeta.is_solid,
                rmeta.is_volume,
                String::new(),
                det.kind.engine_note(),
            );
            (
                rmeta.entries,
                SessionExtra::Rar {
                    member_index: rmeta.member_index,
                },
                info,
            )
        }
        FormatKind::Tar(codec) => {
            let items: Vec<TarItem> = if codec == CodecKind::None {
                let mut f = File::open(&det.open_path)?;
                read_tar_index_seekable(&mut f, encoding)?
            } else {
                let reader = open_decoder_for_path(&det.open_path, codec)?;
                let mut items = Vec::new();
                let enc = encoding.to_string();
                scan_tar_stream(reader, &enc, |it, _r| {
                    items.push(it.clone());
                    Ok(())
                })?;
                items
            };
            let entries = map_tar_items(&items, codec);
            let info = build_archive_info(
                &det.open_path,
                det.kind,
                det.kind.display_name(),
                file_size,
                &entries,
                false,
                false,
                false,
                false,
                String::new(),
                det.kind.engine_note(),
            );
            (entries, SessionExtra::Tar { items, codec }, info)
        }
        FormatKind::Cpio(codec) => {
            let reader = open_decoder_for_path(&det.open_path, codec)?;
            let mut items = Vec::new();
            scan_cpio_stream(reader, |it, _r| {
                items.push(it.clone());
                Ok(())
            })?;
            let entries = map_cpio_items(&items, codec);
            let info = build_archive_info(
                &det.open_path,
                det.kind,
                det.kind.display_name(),
                file_size,
                &entries,
                false,
                false,
                false,
                false,
                String::new(),
                det.kind.engine_note(),
            );
            (entries, SessionExtra::Cpio, info)
        }
        FormatKind::Single(codec) => {
            let name = default_single_output_name(&det.open_path, codec);
            let estimated: Option<u64> = match codec {
                CodecKind::Gzip => {
                    let mut f = File::open(&det.open_path)?;
                    let len = f.metadata()?.len();
                    if len >= 18 {
                        f.seek(SeekFrom::End(-4))?;
                        let mut b = [0u8; 4];
                        f.read_exact(&mut b)?;
                        Some(u32::from_le_bytes(b) as u64)
                    } else {
                        None
                    }
                }
                CodecKind::Lzma => {
                    let mut f = File::open(&det.open_path)?;
                    let mut b = [0u8; 13];
                    f.read_exact(&mut b)?;
                    let sz = u64::from_le_bytes(b[5..13].try_into().unwrap());
                    if sz != u64::MAX && sz < (1u64 << 50) {
                        Some(sz)
                    } else {
                        None
                    }
                }
                _ => None,
            };
            let mtime = std::fs::metadata(&det.open_path)
                .and_then(|m| m.modified())
                .map(|t| crate::util::system_time_to_ts(t))
                .unwrap_or(0);
            let entry = EntryInfo {
                id: 0,
                path: name.clone(),
                name: name.clone(),
                is_dir: false,
                size: estimated.unwrap_or(0),
                packed_size: file_size,
                modified: format_timestamp(mtime),
                modified_ts: mtime,
                encrypted: false,
                method: codec.display_short().into(),
                crc32: String::new(),
                is_hidden: crate::util::is_hidden_name(&name),
            };
            let entries = vec![entry];
            let info = build_archive_info(
                &det.open_path,
                det.kind,
                det.kind.display_name(),
                file_size,
                &entries,
                false,
                false,
                false,
                false,
                String::new(),
                det.kind.engine_note(),
            );
            (
                entries,
                SessionExtra::Single {
                    codec,
                    estimated_size: estimated,
                    mtime,
                },
                info,
            )
        }
        FormatKind::Iso => {
            let (items, _) = read_iso_index(&det.open_path)?;
            let entries = entry_infos_from_iso(&items);
            let entries = normalize_entries_with_dirs(entries);
            let info = build_archive_info(
                &det.open_path,
                det.kind,
                "ISO 9660".into(),
                file_size,
                &entries,
                false,
                false,
                false,
                false,
                "支持 Joliet / Rock Ridge".into(),
                det.kind.engine_note(),
            );
            (entries, SessionExtra::Iso { items }, info)
        }
        FormatKind::Cab => {
            let entries = read_cab_entries(&det.open_path)?;
            let entries = normalize_entries_with_dirs(entries);
            let info = build_archive_info(
                &det.open_path,
                det.kind,
                "CAB".into(),
                file_size,
                &entries,
                false,
                false,
                false,
                false,
                String::new(),
                det.kind.engine_note(),
            );
            (entries, SessionExtra::Cab, info)
        }
        FormatKind::Lha => {
            let entries = read_lha_entries(&det.open_path, encoding)?;
            let entries = normalize_entries_with_dirs(entries);
            let info = build_archive_info(
                &det.open_path,
                det.kind,
                "LHA / LZH".into(),
                file_size,
                &entries,
                false,
                false,
                false,
                false,
                String::new(),
                det.kind.engine_note(),
            );
            (entries, SessionExtra::Lha, info)
        }
        FormatKind::Ar => {
            let mut f = File::open(&det.open_path)?;
            let members = read_ar_index(&mut f)?;
            let raw: Vec<EntryInfo> = members
                .iter()
                .filter(|m| !m.name.is_empty())
                .map(|m| EntryInfo {
                    id: 0,
                    path: normalize_archive_path(&m.name),
                    name: m.name.rsplit('/').next().unwrap_or(&m.name).to_string(),
                    is_dir: false,
                    size: m.size,
                    packed_size: m.size,
                    modified: format_timestamp(m.mtime),
                    modified_ts: m.mtime,
                    encrypted: false,
                    method: "Store".into(),
                    crc32: String::new(),
                    is_hidden: false,
                })
                .collect();
            let entries = normalize_entries_with_dirs(raw);
            let info = build_archive_info(
                &det.open_path,
                det.kind,
                "AR".into(),
                file_size,
                &entries,
                false,
                false,
                false,
                false,
                String::new(),
                det.kind.engine_note(),
            );
            (entries, SessionExtra::Ar { members }, info)
        }
        FormatKind::Deb => {
            let deb_index = read_deb_index(&det.open_path, encoding)?;
            let raw: Vec<EntryInfo> = deb_index
                .entries
                .iter()
                .map(|e| EntryInfo {
                    id: 0,
                    path: e.display_path.clone(),
                    name: e.display_path.rsplit('/').next().unwrap_or(&e.display_path).to_string(),
                    is_dir: e.is_dir,
                    size: e.size,
                    packed_size: e.size,
                    modified: format_timestamp(e.mtime),
                    modified_ts: e.mtime,
                    encrypted: false,
                    method: "Store".into(),
                    crc32: String::new(),
                    is_hidden: crate::util::is_hidden_name(&e.display_path),
                })
                .collect();
            let entries = normalize_entries_with_dirs(raw);
            let info = build_archive_info(
                &det.open_path,
                det.kind,
                "DEB".into(),
                file_size,
                &entries,
                false,
                false,
                false,
                false,
                "Debian 二进制软件包（data.tar -> 文件树，control.tar -> DEBIAN/）".into(),
                det.kind.engine_note(),
            );
            (entries, SessionExtra::Deb { index: deb_index }, info)
        }
        FormatKind::Rpm => {
            let rpm_info = read_rpm_info(&det.open_path)?;
            let citems = read_rpm_entries(&det.open_path, &rpm_info)?;
            let entries = map_cpio_items(&citems, rpm_info.payload_codec);
            let info = build_archive_info(
                &det.open_path,
                det.kind,
                "RPM".into(),
                file_size,
                &entries,
                false,
                false,
                false,
                false,
                rpm_info.summary.clone(),
                det.kind.engine_note(),
            );
            (entries, SessionExtra::Rpm { info: rpm_info }, info)
        }
        FormatKind::Xar => {
            let (items, comment) = read_xar_index(&det.open_path)?;
            let entries = normalize_entries_with_dirs(xar_items_to_entry_info(&items));
            let info = build_archive_info(
                &det.open_path,
                det.kind,
                "XAR".into(),
                file_size,
                &entries,
                false,
                false,
                false,
                false,
                comment,
                det.kind.engine_note(),
            );
            (entries, SessionExtra::Xar { items }, info)
        }
    };

    let id = session_id_for(&det.open_path);
    let session = Session {
        id: id.clone(),
        encoding: encoding.to_owned(),
        open_path: det.open_path,
        volumes: det.volumes,
        base_offset: det.base_offset,
        kind: det.kind,
        password: pwd,
        entries: entries.clone(),
        info: info.clone(),
        extra,
        sources,
        created_at: Instant::now(),
    };
    store.put(session);
    Ok(ArchiveSessionView {
        session_id: id,
        info,
        entries,
    })
}

fn selected_want_fn<'a>(
    selected: &'a [String],
    inner_prefix: &'a str,
) -> impl Fn(&str) -> bool + 'a {
    let selected: std::collections::HashSet<_> = selected.iter().map(String::as_str).collect();
    move |p: &str| {
        if selected.is_empty() {
            if inner_prefix.is_empty() {
                true
            } else {
                p == inner_prefix || p.starts_with(&format!("{inner_prefix}/"))
            }
        } else {
            selected.contains(p) || p.match_indices('/').any(|(i, _)| selected.contains(&p[..i]))
        }
    }
}

fn total_selected_bytes(entries: &[EntryInfo], want: &dyn Fn(&str) -> bool) -> u64 {
    entries
        .iter()
        .filter(|e| !e.is_dir && want(&e.path))
        .map(|e| e.size)
        .fold(0, u64::saturating_add)
}

pub fn extract_archive_session(
    store: &SessionStore,
    req: &ExtractRequest,
    settings: &AppSettings,
    reporter: Arc<ProgressReporter>,
) -> AppResult<ExtractResult> {
    reporter.check_cancel()?;
    if req.dest_dir.trim().is_empty() {
        return Err(ApiError::new("INVALID_REQUEST", "请指定解压目录"));
    }
    let session = store.get(&req.session_id)?;
    session.validate_selection(&req.selected_paths, &req.inner_prefix)?;
    let pwd = req
        .password
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| session.password.clone());

    let dest_dir = PathBuf::from(&req.dest_dir);
    let mode = req
        .overwrite_mode
        .clone()
        .unwrap_or_else(|| settings.overwrite_mode.clone());
    let folder_mode = req
        .folder_mode
        .clone()
        .unwrap_or_else(|| settings.folder_mode.clone());

    let all_paths: Vec<String> = session.entries.iter().map(|e| e.path.clone()).collect();
    let eff_dest = compute_effective_dest(
        &dest_dir,
        &session.open_path,
        &all_paths,
        &req.selected_paths,
        &folder_mode,
        &req.inner_prefix,
    );

    // Disk space safety check
    let want = selected_want_fn(&req.selected_paths, &req.inner_prefix);
    if mode == "overwrite" {
        session.check_extraction_targets(&eff_dest, &want, &reporter)?;
    }
    let est_total = total_selected_bytes(&session.entries, &want);
    if est_total > 0 {
        if let Some(free) = crate::win32::disk_free_space(&eff_dest) {
            if free < est_total {
                return Err(ApiError::new(
                    "DISK_SPACE",
                    format!(
                        "目标磁盘可用空间不足：预计需要 {}，可用 {}",
                        human_bytes(est_total),
                        human_bytes(free)
                    ),
                ));
            }
        }
    }

    std::fs::create_dir_all(extended_path(&eff_dest))?;
    reporter.set_total(est_total);
    reporter.set_processed(0);
    reporter.written_files.store(0, Ordering::Relaxed);
    reporter.written_bytes.store(0, Ordering::Relaxed);
    reporter.skipped_files.store(0, Ordering::Relaxed);
    reporter.emit(true);

    let enc = session.encoding.as_str();
    let exec_res: AppResult<()> = (|| {
        match (&session.kind, &session.extra) {
            (FormatKind::Zip, SessionExtra::Zip { raw_meta }) => {
                let f = File::open(&session.open_path)?;
                let mut za = ZipArchive::new(f)?;
                let pwd_bytes = if pwd.is_empty() { None } else { Some(pwd.as_bytes()) };
                extract_zip_matching(
                    &mut za,
                    raw_meta,
                    pwd_bytes,
                    &want,
                    &eff_dest,
                    &mode,
                    &reporter,
                )?;
            }
            (FormatKind::SevenZ, _) => {
                let mut reader = open_7z_reader(
                    &session.open_path,
                    &session.volumes,
                    session.base_offset,
                    &pwd,
                )?;
                extract_7z_matching(&mut reader, &want, &eff_dest, &mode, reporter.clone())?;
            }
            (FormatKind::Rar, _) => {
                let (archives, token) =
                    open_rar_archives(&session.open_path, &session.volumes, &pwd, enc)?;
                process_rar_stream(
                    &archives,
                    enc,
                    &pwd,
                    &token,
                    &want,
                    Some(&eff_dest),
                    &mode,
                    reporter.clone(),
                )?;
            }
            (FormatKind::Tar(codec), SessionExtra::Tar { items, .. }) => {
                if *codec == CodecKind::None {
                    for it in items {
                        reporter.check_cancel()?;
                        if it.is_link || !want(&it.path) {
                            continue;
                        }
                        if it.is_dir {
                            if let Some(rel) = sanitize_relative_path(&it.path) {
                                std::fs::create_dir_all(extended_path(&eff_dest.join(rel)))?;
                            }
                            continue;
                        }
                        let f = File::open(&session.open_path)?;
                        let mut sub = crate::util::SubReader::new(f, it.data_offset, it.size);
                        let _ = write_stream_entry(
                            &mut sub,
                            &it.path,
                            false,
                            Some(it.size),
                            it.mtime,
                            &eff_dest,
                            &mode,
                            &reporter,
                        )?;
                    }
                } else {
                    let reader = open_decoder_for_path(&session.open_path, *codec)?;
                    let dest_c = eff_dest.clone();
                    let mode_c = mode.clone();
                    let rep_c = reporter.clone();
                    scan_tar_stream(reader, enc, |it, r| {
                        if it.is_link || !want(&it.path) {
                            return Ok(());
                        }
                        let _ = write_stream_entry(
                            r,
                            &it.path,
                            it.is_dir,
                            if it.is_dir { Some(0) } else { Some(it.size) },
                            it.mtime,
                            &dest_c,
                            &mode_c,
                            &rep_c,
                        )?;
                        Ok(())
                    })?;
                }
            }
            (FormatKind::Cpio(codec), _) => {
                let reader = open_decoder_for_path(&session.open_path, *codec)?;
                let dest_c = eff_dest.clone();
                let mode_c = mode.clone();
                let rep_c = reporter.clone();
                scan_cpio_stream(reader, |it, r| {
                    if it.is_link {
                        return Ok(());
                    }
                    let p = normalize_archive_path(&it.path);
                    if !want(&p) {
                        return Ok(());
                    }
                    let _ = write_stream_entry(
                        r,
                        &p,
                        it.is_dir,
                        if it.is_dir { Some(0) } else { Some(it.size) },
                        it.mtime,
                        &dest_c,
                        &mode_c,
                        &rep_c,
                    )?;
                    Ok(())
                })?;
            }
            (FormatKind::Single(codec), SessionExtra::Single { mtime, .. }) => {
                // Find virtual entry path
                if let Some(ve) = session.entries.first() {
                    if want(&ve.path) {
                        let mut dec = open_decoder_for_path(&session.open_path, *codec)?;
                        // Standalone stream sizes (e.g. gzip ISIZE) are estimates only.
                        let _ = write_stream_entry(
                            &mut dec,
                            &ve.path,
                            false,
                            None,
                            *mtime,
                            &eff_dest,
                            &mode,
                            &reporter,
                        )?;
                    }
                }
            }
            (FormatKind::Iso, SessionExtra::Iso { items }) => {
                extract_iso_matching(
                    &session.open_path,
                    items,
                    |p| want(p),
                    &eff_dest,
                    &mode,
                    &reporter,
                )?;
            }
            (FormatKind::Cab, _) => {
                extract_cab_matching(
                    &session.open_path,
                    |p| want(p),
                    &eff_dest,
                    &mode,
                    &reporter,
                )?;
            }
            (FormatKind::Lha, _) => {
                extract_lha_matching(
                    &session.open_path,
                    enc,
                    |p| want(p),
                    &eff_dest,
                    &mode,
                    &reporter,
                )?;
            }
            (FormatKind::Ar, SessionExtra::Ar { members }) => {
                for m in members {
                    reporter.check_cancel()?;
                    let p = normalize_archive_path(&m.name);
                    if !want(&p) {
                        continue;
                    }
                    let f = File::open(&session.open_path)?;
                    let mut sub = crate::util::SubReader::new(f, m.data_offset, m.size);
                    let _ = write_stream_entry(
                        &mut sub,
                        &p,
                        false,
                        Some(m.size),
                        m.mtime,
                        &eff_dest,
                        &mode,
                        &reporter,
                    )?;
                }
            }
            (FormatKind::Deb, SessionExtra::Deb { index }) => {
                extract_deb_stream(
                    &session.open_path,
                    index,
                    enc,
                    &|p| want(p),
                    &eff_dest,
                    &mode,
                    &reporter,
                )?;
            }
            (FormatKind::Rpm, SessionExtra::Rpm { info }) => {
                let dest_c = eff_dest.clone();
                let mode_c = mode.clone();
                let rep_c = reporter.clone();
                scan_rpm_matching(&session.open_path, info, |clean_path, size, mtime, r| {
                    if clean_path.is_empty() || !want(clean_path) {
                        return Ok(());
                    }
                    let _ = write_stream_entry(
                        r,
                        clean_path,
                        false,
                        Some(size),
                        mtime,
                        &dest_c,
                        &mode_c,
                        &rep_c,
                    )?;
                    Ok(())
                })?;
            }
            (FormatKind::Xar, SessionExtra::Xar { items }) => {
                extract_xar_matching(
                    &session.open_path,
                    items,
                    |p| want(p),
                    &eff_dest,
                    &mode,
                    &reporter,
                )?;
            }
            _ => return Err(ApiError::invalid("会话类型与索引结构不匹配")),
        }
        Ok(())
    })();

    match exec_res {
        Ok(()) => {
            if !pwd.is_empty() {
                store.replace_password(&req.session_id, &pwd);
            }
            reporter.finish(true, "解压完成", eff_dest.to_string_lossy().to_string());
            Ok(ExtractResult {
                dest_dir: eff_dest.to_string_lossy().to_string(),
                written_files: reporter.written_files.load(Ordering::Relaxed) as usize,
                written_bytes: reporter.written_bytes.load(Ordering::Relaxed),
                skipped_files: reporter.skipped_files.load(Ordering::Relaxed) as usize,
            })
        }
        Err(e) => {
            reporter.finish(false, e.message.clone(), "");
            Err(e)
        }
    }
}

pub fn test_archive_session(
    store: &SessionStore,
    session_id: &str,
    password: Option<&str>,
    _settings: &AppSettings,
    reporter: Arc<ProgressReporter>,
) -> AppResult<usize> {
    let session = store.get(session_id)?;
    let pwd = password
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| session.password.clone());
    reporter.set_total(session.info.total_size);
    reporter.set_processed(0);
    reporter.emit(true);

    let enc = session.encoding.as_str();
    let res: AppResult<usize> = (|| {
        match (&session.kind, &session.extra) {
            (FormatKind::Zip, SessionExtra::Zip { raw_meta }) => {
                let f = File::open(&session.open_path)?;
                let mut za = ZipArchive::new(f)?;
                let pb = if pwd.is_empty() { None } else { Some(pwd.as_bytes()) };
                test_zip(&mut za, raw_meta, pb, &reporter)
            }
            (FormatKind::SevenZ, _) => {
                let mut r = open_7z_reader(&session.open_path, &session.volumes, session.base_offset, &pwd)?;
                test_7z(&mut r, &reporter)
            }
            (FormatKind::Rar, _) => {
                let (archives, token) = open_rar_archives(&session.open_path, &session.volumes, &pwd, enc)?;
                let (n, _) = process_rar_stream(
                    &archives,
                    enc,
                    &pwd,
                    &token,
                    &|_| true,
                    None,
                    "overwrite",
                    reporter.clone(),
                )?;
                Ok(n)
            }
            (FormatKind::Tar(codec), SessionExtra::Tar { items, .. }) => {
                if *codec == CodecKind::None {
                    let mut tested = 0usize;
                    for it in items.iter().filter(|i| !i.is_dir && !i.is_link) {
                        reporter.check_cancel()?;
                        let f = File::open(&session.open_path)?;
                        let mut sub = crate::util::SubReader::new(f, it.data_offset, it.size);
                        crate::util::copy_with_progress(&mut sub, &mut std::io::sink(), Some(it.size), &reporter)?;
                        tested += 1;
                    }
                    Ok(tested)
                } else {
                    let reader = open_decoder_for_path(&session.open_path, *codec)?;
                    let mut tested = 0usize;
                    let rep_c = reporter.clone();
                    scan_tar_stream(reader, enc, |it, r| {
                        if !it.is_dir && !it.is_link {
                            crate::util::copy_with_progress(r, &mut std::io::sink(), Some(it.size), &rep_c)?;
                            tested += 1;
                        }
                        Ok(())
                    })?;
                    Ok(tested)
                }
            }
            (FormatKind::Cpio(codec), _) => {
                let reader = open_decoder_for_path(&session.open_path, *codec)?;
                let mut tested = 0usize;
                let rep_c = reporter.clone();
                scan_cpio_stream(reader, |it, r| {
                    if !it.is_dir && !it.is_link {
                        crate::util::copy_with_progress(r, &mut std::io::sink(), Some(it.size), &rep_c)?;
                        tested += 1;
                    }
                    Ok(())
                })?;
                Ok(tested)
            }
            (FormatKind::Single(codec), _) => {
                let mut dec = open_decoder_for_path(&session.open_path, *codec)?;
                crate::util::test_copy_with_progress(&mut dec, &reporter)?;
                Ok(1)
            }
            _ => Err(ApiError::unsupported(
                "该格式的完整性测试请直接解压验证（当前支持 ZIP/7Z/RAR/TAR/CPIO/单流 测试）",
            )),
        }
    })();

    match res {
        Ok(n) => {
            reporter.finish(true, format!("测试通过，共 {n} 个文件无错误"), "");
            Ok(n)
        }
        Err(e) => {
            reporter.finish(false, e.message.clone(), "");
            Err(e)
        }
    }
}

/// Reads bytes of one entry inside an archive (bounded by `max_bytes`).
pub fn read_entry_bytes(
    session: &Session,
    target_path: &str,
    password: Option<&str>,
    max_bytes: u64,
    encoding: &str,
) -> AppResult<Vec<u8>> {
    let pwd = password
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| session.password.clone());
    let pbytes = if pwd.is_empty() { None } else { Some(pwd.as_bytes()) };

    match (&session.kind, &session.extra) {
        (FormatKind::Zip, SessionExtra::Zip { raw_meta }) => {
            let f = File::open(&session.open_path)?;
            let mut za = ZipArchive::new(f)?;
            read_zip_entry_bytes(&mut za, raw_meta, target_path, pbytes, max_bytes)
        }
        (FormatKind::SevenZ, _) => {
            let mut r = open_7z_reader(&session.open_path, &session.volumes, session.base_offset, &pwd)?;
            read_7z_entry_bytes(&mut r, target_path, max_bytes)
        }
        (FormatKind::Rar, SessionExtra::Rar { member_index }) => {
            let idx = member_index
                .get(target_path)
                .copied()
                .ok_or_else(|| ApiError::new("ENTRY_NOT_FOUND", "索引中未找到该条目"))?;
            let (archives, _tok) = open_rar_archives(&session.open_path, &session.volumes, &pwd, encoding)?;
            read_rar_entry_bytes(&archives, idx, &pwd, encoding, max_bytes)
        }
        (FormatKind::Tar(codec), SessionExtra::Tar { items, .. }) => {
            if *codec == CodecKind::None {
                let it = items
                    .iter()
                    .find(|i| !i.is_dir && normalize_archive_path(&i.path) == target_path)
                    .ok_or_else(|| ApiError::new("ENTRY_NOT_FOUND", "TAR 内未找到该文件"))?;
                let f = File::open(&session.open_path)?;
                let sub = crate::util::SubReader::new(f, it.data_offset, it.size);
                let mut buf = Vec::with_capacity(it.size.min(max_bytes) as usize);
                sub.take(max_bytes + 1).read_to_end(&mut buf)?;
                Ok(buf)
            } else {
                let reader = open_decoder_for_path(&session.open_path, *codec)?;
                let mut found: Option<Vec<u8>> = None;
                let res = scan_tar_stream(reader, encoding, |it, r| {
                    if !it.is_dir && normalize_archive_path(&it.path) == target_path {
                        let mut buf = Vec::with_capacity(it.size.min(max_bytes) as usize);
                        (&mut *r).take(max_bytes + 1).read_to_end(&mut buf)?;
                        found = Some(buf);
                        return Err(stop_scan());
                    }
                    Ok(())
                });
                if let Err(e) = res {
                    if !is_stop(&e) {
                        return Err(e);
                    }
                }
                found.ok_or_else(|| ApiError::new("ENTRY_NOT_FOUND", "TAR 内未找到该文件"))
            }
        }
        (FormatKind::Cpio(codec), _) => {
            let reader = open_decoder_for_path(&session.open_path, *codec)?;
            let mut found: Option<Vec<u8>> = None;
            let res = scan_cpio_stream(reader, |it, r| {
                if !it.is_dir && normalize_archive_path(&it.path) == target_path {
                    let mut buf = Vec::with_capacity(it.size.min(max_bytes) as usize);
                    (&mut *r).take(max_bytes + 1).read_to_end(&mut buf)?;
                    found = Some(buf);
                    return Err(stop_scan());
                }
                Ok(())
            });
            if let Err(e) = res {
                if !is_stop(&e) {
                    return Err(e);
                }
            }
            found.ok_or_else(|| ApiError::new("ENTRY_NOT_FOUND", "CPIO 内未找到该文件"))
        }
        (FormatKind::Single(codec), _) => {
            let mut dec = open_decoder_for_path(&session.open_path, *codec)?;
            let mut buf = Vec::new();
            (&mut dec).take(max_bytes + 1).read_to_end(&mut buf)?;
            if buf.len() as u64 > max_bytes {
                buf.truncate(max_bytes as usize);
            }
            Ok(buf)
        }
        (FormatKind::Iso, _) => read_iso_item_bytes(&session.open_path, target_path, max_bytes),
        (FormatKind::Cab, _) => {
            let f = File::open(&session.open_path)?;
            let mut cab = cab::Cabinet::new(f)
                .map_err(|e| ApiError::invalid(format!("CAB 打开失败: {e}")))?;
            let mut orig_name = None;
            for folder in cab.folder_entries() {
                for fe in folder.file_entries() {
                    let clean = fe.name().replace('\\', "/").trim_start_matches('/').to_string();
                    if clean == target_path {
                        orig_name = Some(fe.name().to_string());
                        break;
                    }
                }
                if orig_name.is_some() {
                    break;
                }
            }
            let on = orig_name.ok_or_else(|| ApiError::new("ENTRY_NOT_FOUND", "CAB 内未找到该文件"))?;
            let mut fr = cab
                .read_file(&on)
                .map_err(|e| ApiError::new("IO_ERROR", e.to_string()))?;
            let mut buf = Vec::new();
            fr.by_ref().take(max_bytes + 1).read_to_end(&mut buf)?;
            if buf.len() as u64 > max_bytes {
                buf.truncate(max_bytes as usize);
            }
            Ok(buf)
        }
        (FormatKind::Lha, _) => {
            let mut lha = delharc::parse_file(&session.open_path)
                .map_err(|e| ApiError::invalid(e.to_string()))?;
            loop {
                let hdr = lha.header();
                let mut name = hdr.parse_pathname_to_str();
                if name.contains('\u{fffd}') && !hdr.filename.is_empty() {
                    name = decode_with_encoding(&hdr.filename, encoding, false);
                }
                let clean = name.replace('\\', "/").trim_matches('/').to_string();
                if clean == target_path && !hdr.is_directory() {
                    let mut buf = Vec::new();
                    lha.by_ref().take(max_bytes + 1).read_to_end(&mut buf)?;
                    if buf.len() as u64 > max_bytes {
                        buf.truncate(max_bytes as usize);
                    }
                    return Ok(buf);
                }
                if !lha.seek_next_file().map_err(|e| ApiError::invalid(format!("{e:?}")))? {
                    break;
                }
            }
            Err(ApiError::new("ENTRY_NOT_FOUND", "LHA 内未找到该文件"))
        }
        (FormatKind::Ar, SessionExtra::Ar { members }) => {
            let m = members
                .iter()
                .find(|m| normalize_archive_path(&m.name) == target_path)
                .ok_or_else(|| ApiError::new("ENTRY_NOT_FOUND", "ar 内未找到该成员"))?;
            let f = File::open(&session.open_path)?;
            let sub = crate::util::SubReader::new(f, m.data_offset, m.size);
            let mut buf = Vec::new();
            sub.take(max_bytes + 1).read_to_end(&mut buf)?;
            if buf.len() as u64 > max_bytes {
                buf.truncate(max_bytes as usize);
            }
            Ok(buf)
        }
        (FormatKind::Deb, SessionExtra::Deb { index }) => {
            let e = index
                .entries
                .iter()
                .find(|e| e.display_path == target_path && !e.is_dir)
                .ok_or_else(|| ApiError::new("ENTRY_NOT_FOUND", "DEB 内未找到该文件"))?;
            let info = if e.part == "data" { index.data_part } else { index.control_part };
            let Some((off, len, codec)) = info else {
                return Err(ApiError::new("ENTRY_NOT_FOUND", "DEB 缺少对应数据段"));
            };
            let f = File::open(&session.open_path)?;
            let sub = crate::util::SubReader::new(f, off, len);
            let reader = wrap_decoder_box(codec, Box::new(sub))?;
            let tar_target = e.tar_path.clone();
            let mut found: Option<Vec<u8>> = None;
            let res = scan_tar_stream(reader, encoding, |it, r| {
                if it.path == tar_target && !it.is_dir {
                    let mut buf = Vec::with_capacity(it.size.min(max_bytes) as usize);
                    (&mut *r).take(max_bytes + 1).read_to_end(&mut buf)?;
                    found = Some(buf);
                    return Err(stop_scan());
                }
                Ok(())
            });
            if let Err(err) = res {
                if !is_stop(&err) {
                    return Err(err);
                }
            }
            found.ok_or_else(|| ApiError::new("ENTRY_NOT_FOUND", "DEB 内层 TAR 未找到该文件"))
        }
        (FormatKind::Rpm, SessionExtra::Rpm { info }) => {
            let mut found: Option<Vec<u8>> = None;
            let res = scan_rpm_matching(&session.open_path, info, |clean_path, size, _mtime, r| {
                if clean_path == target_path {
                    let mut buf = Vec::with_capacity(size.min(max_bytes) as usize);
                    (&mut *r).take(max_bytes + 1).read_to_end(&mut buf)?;
                    found = Some(buf);
                    return Err(stop_scan());
                }
                Ok(())
            });
            if let Err(err) = res {
                if !is_stop(&err) {
                    return Err(err);
                }
            }
            found.ok_or_else(|| ApiError::new("ENTRY_NOT_FOUND", "RPM 内未找到该文件"))
        }
        (FormatKind::Xar, SessionExtra::Xar { items }) => {
            let item = items
                .iter()
                .find(|i| i.path == target_path && !i.is_dir)
                .ok_or_else(|| ApiError::new("ENTRY_NOT_FOUND", "XAR 内未找到该文件"))?;
            read_xar_item_bytes(&session.open_path, item, max_bytes)
        }
        _ => Err(ApiError::unsupported("该格式暂不支持单文件预览")),
    }
}

pub fn preview_entry(
    store: &SessionStore,
    session_id: &str,
    entry_path: &str,
    password: Option<&str>,
    _encoding: &str,
) -> AppResult<PreviewResult> {
    let session = store.get(session_id)?;
    let entry = session
        .entries
        .iter()
        .find(|e| e.path == entry_path && !e.is_dir)
        .ok_or_else(|| ApiError::new("ENTRY_NOT_FOUND", "未找到该文件"))?;
    if entry.size > 48 * 1024 * 1024 {
        return Ok(PreviewResult {
            kind: "too_large".into(),
            content: format!("文件大小为 {}，超过预览上限，请解压后打开", human_bytes(entry.size)),
            truncated: true,
            mime: String::new(),
        });
    }

    let ext = Path::new(entry_path)
        .extension()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let image_mime = match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "bmp" => Some("image/bmp"),
        "ico" => Some("image/x-icon"),
        "svg" => Some("image/svg+xml"),
        _ => None,
    };
    let limit = if image_mime.is_some() {
        16 * 1024 * 1024
    } else {
        2 * 1024 * 1024
    };
    let bytes = read_entry_bytes(&session, entry_path, password, limit + 1, &session.encoding)?;
    let truncated = bytes.len() as u64 > limit;
    let slice = if truncated { &bytes[..limit as usize] } else { &bytes[..] };

    if let Some(mime) = image_mime {
        use base64::Engine as _;
        let b64 = base64::engine::general_purpose::STANDARD.encode(slice);
        return Ok(PreviewResult {
            kind: "image".into(),
            content: b64,
            truncated: false,
            mime: mime.to_string(),
        });
    }

    let looks_text = matches!(
        ext.as_str(),
        "txt" | "md" | "markdown" | "json" | "rs" | "js" | "ts" | "tsx" | "jsx" | "html" | "htm"
            | "css" | "xml" | "toml" | "ini" | "cfg" | "conf" | "log" | "sh" | "bat" | "cmd"
            | "py" | "c" | "cpp" | "h" | "hpp" | "java" | "go" | "yaml" | "yml" | "csv"
            | "sql" | "properties" | "env" | "gitignore" | "nsh" | "nsi" | "lic"
            | "license" | "readme"
    ) || !slice[..slice.len().min(4096)].contains(&0);

    if looks_text {
        let text_limit = 256 * 1024;
        let text_trunc = truncated || slice.len() > text_limit;
        let sub = if slice.len() > text_limit { &slice[..text_limit] } else { slice };
        let text = decode_with_encoding(sub, "auto", false);
        return Ok(PreviewResult {
            kind: "text".into(),
            content: text,
            truncated: text_trunc,
            mime: "text/plain".into(),
        });
    }

    // Hex preview first 128 bytes
    let hex_n = slice.len().min(128);
    let hex = slice[..hex_n]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ");
    Ok(PreviewResult {
        kind: "binary".into(),
        content: format!("二进制文件（共 {}）\n前 {hex_n} 字节十六进制：\n{hex}", human_bytes(entry.size)),
        truncated: true,
        mime: "application/octet-stream".into(),
    })
}

/// Extracts a single entry into the Pakpak temp cache directory and returns the extracted disk path.
pub fn extract_entry_to_cache(
    store: &SessionStore,
    session_id: &str,
    entry_path: &str,
    password: Option<&str>,
    settings: &AppSettings,
) -> AppResult<String> {
    let cache_root = std::env::temp_dir().join("PakpakTemp").join(session_id);
    std::fs::create_dir_all(&cache_root)?;
    let fake_req = ExtractRequest {
        session_id: session_id.to_string(),
        dest_dir: cache_root.to_string_lossy().to_string(),
        selected_paths: vec![entry_path.to_string()],
        inner_prefix: String::new(),
        folder_mode: Some("direct".into()),
        overwrite_mode: Some("overwrite".into()),
        password: password.map(|s| s.to_string()),
        task_id: "internal-cache".into(),
        open_after: false,
    };
    let token = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let rep = Arc::new(ProgressReporter::for_test("internal-cache", "extract", 0, token));
    let res = extract_archive_session(store, &fake_req, settings, rep)?;
    let rel = sanitize_relative_path(entry_path)
        .ok_or_else(|| ApiError::invalid("不安全的目标路径"))?;
    let file = PathBuf::from(&res.dest_dir).join(rel);
    if res.written_files == 0 || !file.is_file() {
        return Err(ApiError::new("EXTRACT_ERROR", "未能定位解压出的临时文件"));
    }
    Ok(file.to_string_lossy().to_string())
}

// Resolve existing paths before publishing, including differently cased names
// and paths reached through a directory junction on Windows.
fn check_output_paths(outputs: &[PathBuf], bundle: &crate::util::SourceBundle) -> AppResult<()> {
    let mut existing = std::collections::HashSet::new();
    for path in outputs {
        if path.try_exists()? {
            if !path.is_file() {
                return Err(ApiError::new("INVALID_REQUEST", format!("目标不是文件：{}", path.display())));
            }
            existing.insert(path.canonicalize()?);
        }
    }
    if !existing.is_empty() {
        for (src, ..) in &bundle.files {
            if existing.contains(&src.canonicalize()?) {
                return Err(ApiError::new("OUTPUT_IS_SOURCE", "输出文件也是压缩来源，请更换保存路径"));
            }
        }
    }
    Ok(())
}

fn validate_compression(req: &CompressRequest) -> AppResult<()> {
    let fmt = req.format.as_str();
    let volumes = matches!(fmt, "7z" | "rar" | "rar4");
    if req.sources.is_empty() || req.dest_path.trim().is_empty() || Path::new(&req.dest_path).file_name().is_none() {
        return Err(ApiError::new("INVALID_REQUEST", "请选择压缩来源并指定输出文件名"));
    }
    if req.volume_size_mb > 1_048_576 || (req.volume_size_mb > 0 && !volumes) {
        return Err(ApiError::new("INVALID_REQUEST", "分卷大小超出范围或所选格式不支持分卷"));
    }
    if !req.password.is_empty() && fmt != "zip" && !volumes {
        return Err(ApiError::new("INVALID_REQUEST", "所选格式不支持密码保护"));
    }
    if req.encrypt_headers && (!volumes || req.password.is_empty()) {
        return Err(ApiError::new("INVALID_REQUEST", "文件头加密需要使用 7z 或 RAR 并设置密码"));
    }
    if single_codec_for_id(fmt).is_some() &&
        (req.sources.len() != 1 || !Path::new(&req.sources[0]).is_file()) {
        return Err(ApiError::new("INVALID_REQUEST", "单文件压缩格式只支持一个普通文件，文件夹请使用 ZIP、7Z、RAR 或 TAR"));
    }
    Ok(())
}

fn output_parent(path: &Path) -> &Path {
    path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."))
}

fn existing_output(path: &Path) -> AppResult<ExistingOutput> {
    let meta = std::fs::metadata(path)?;
    if !meta.is_file() {
        return Err(ApiError::new("INVALID_REQUEST", format!("目标不是文件：{}", path.display())));
    }
    Ok(ExistingOutput {
        path: path.to_string_lossy().into_owned(),
        size: meta.len().to_string(),
        modified: meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos().to_string()),
    })
}

/// Only consider physical output names. A split archive does not replace the
/// unsplit .7z or .rar next to its volumes.
pub fn compression_conflicts(req: &CompressRequest) -> AppResult<Vec<ExistingOutput>> {
    validate_compression(req)?;
    let target = Path::new(&req.dest_path);
    if req.volume_size_mb == 0 {
        return if target.try_exists()? { Ok(vec![existing_output(target)?]) } else { Ok(Vec::new()) };
    }
    let parent = output_parent(target);
    if !parent.try_exists()? { return Ok(Vec::new()); }
    let seven = req.format == "7z";
    let (prefix, suffix) = if seven {
        (format!("{}.", target.file_name().unwrap().to_string_lossy()), "")
    } else {
        (format!("{}.part", crate::formats::archive_stem(target)), ".rar")
    };
    let prefix = prefix.to_lowercase();
    let mut existing = Vec::new();
    for item in std::fs::read_dir(parent)? {
        let name = item?.file_name();
        let lower = name.to_string_lossy().to_lowercase();
        let Some(digits) = lower.strip_prefix(&prefix).and_then(|s| s.strip_suffix(suffix)) else { continue };
        if !digits.bytes().all(|c| c.is_ascii_digit()) { continue; }
        let Ok(index) = digits.parse::<usize>() else { continue };
        if index == 0 || (seven && digits != format!("{index:03}")) { continue; }
        existing.push(existing_output(&target.with_file_name(name))?);
    }
    existing.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(existing)
}

fn confirmed_outputs(req: &CompressRequest) -> AppResult<Vec<ExistingOutput>> {
    let existing = compression_conflicts(req)?;
    if existing != req.confirmed_outputs {
        return Err(ApiError::new("OUTPUT_CHANGED", "输出文件已存在或已变更，请重新确认保存位置"));
    }
    Ok(existing)
}

/// Move old volumes aside first. Never delete a recovery directory containing
/// an original that could not be restored (e.g. a concurrent file lock).
fn publish_volumes(staged: &[PathBuf], outputs: &[PathBuf], existing: &[ExistingOutput],
                   reporter: &ProgressReporter) -> AppResult<()> {
    use crate::util::move_no_replace;
    let names = outputs.iter().filter_map(|p| p.file_name())
        .map(|n| n.to_string_lossy().to_lowercase()).collect::<std::collections::HashSet<_>>();
    if existing.iter().any(|old| !names.contains(&Path::new(&old.path).file_name().unwrap().to_string_lossy().to_lowercase())) {
        return Err(ApiError::new("STALE_VOLUMES", "已有分卷与新分卷数量或命名不符，请更换压缩包名称，以免混用新旧分卷"));
    }
    let recovery = tempfile::Builder::new().prefix(".pakpak-restore-").tempdir_in(output_parent(&outputs[0]))?;
    let mut saved = Vec::new();
    let mut published = 0usize;
    let transaction = (|| -> AppResult<()> {
        for old in existing {
            reporter.check_cancel()?;
            let path = Path::new(&old.path);
            let backup = recovery.path().join(path.file_name().unwrap());
            move_no_replace(path, &backup)?;
            saved.push((backup, path));
        }
        for (from, to) in staged.iter().zip(outputs) {
            reporter.check_cancel()?;
            move_no_replace(from, to)?;
            published += 1;
        }
        Ok(())
    })();
    if let Err(error) = transaction {
        let mut failed = false;
        for (from, to) in staged.iter().zip(outputs).take(published).rev() {
            failed |= move_no_replace(to, from).is_err();
        }
        for (backup, original) in saved.iter().rev() {
            failed |= move_no_replace(backup, original).is_err();
        }
        if failed {
            return Err(ApiError::new("ROLLBACK_FAILED", format!(
                "{}。部分分卷未能恢复，请检查输出目录和备份目录 {}", error.message, recovery.keep().display()
            )));
        }
        return Err(error);
    }
    Ok(())
}

/// Unified creation dispatcher for all supported output formats.
pub fn compress_files(
    req: &CompressRequest,
    reporter: Arc<ProgressReporter>,
) -> AppResult<CompressResult> {
    reporter.check_cancel()?;
    validate_compression(req)?;
    let bundle = collect_sources_cancellable(&req.sources, Some(&reporter))?;
    let target = PathBuf::from(&req.dest_path);
    let name = target.file_name().ok_or_else(|| ApiError::invalid("请指定输出文件名"))?;
    let parent = output_parent(&target);
    let split = req.volume_size_mb > 0;
    if !split {
        check_output_paths(std::slice::from_ref(&target), &bundle)?;
    }
    confirmed_outputs(req)?;
    std::fs::create_dir_all(extended_path(parent))?;
    // Keep all codecs on the destination volume. Errors and cancellation
    // discard only this operation's private files, never the previous output.
    let staging = tempfile::Builder::new().prefix(".pakpak-").tempdir_in(parent)?;
    let dest = staging.path().join(name);

    reporter.set_total(bundle.total_bytes.max(1));
    reporter.set_processed(0);
    reporter.written_files.store(0, Ordering::Relaxed);
    reporter.emit(true);

    let fmt = req.format.as_str();
    let run_res: AppResult<(usize, u64, Vec<PathBuf>)> = (|| {
        match fmt {
            "zip" => {
                let (n, b) = write_zip_from_sources(
                    &dest,
                    &bundle.files,
                    &bundle.dirs,
                    req.level,
                    &req.password,
                    &reporter,
                )?;
                Ok((n, b, vec![dest.clone()]))
            }
            "7z" => {
                let outs = write_7z_from_sources(
                    &dest,
                    &bundle.files,
                    &bundle.dirs,
                    req.level,
                    &req.password,
                    req.encrypt_headers,
                    req.volume_size_mb,
                    reporter.clone(),
                )?;
                Ok((bundle.files.len(), bundle.total_bytes, outs))
            }
            "rar" | "rar4" => {
                let outs = write_rar_from_sources(
                    &dest,
                    &bundle.files,
                    &bundle.dirs,
                    fmt == "rar4",
                    req.level,
                    &req.password,
                    req.encrypt_headers,
                    req.solid,
                    req.volume_size_mb,
                    reporter.clone(),
                )?;
                Ok((bundle.files.len(), bundle.total_bytes, outs))
            }
            "cab" => {
                let srcs: Vec<(PathBuf, String)> = bundle
                    .files
                    .iter()
                    .map(|(p, n, _, _)| (p.clone(), n.clone()))
                    .collect();
                let n = write_cab_from_files(&dest, &srcs, req.level, Some(&reporter))?;
                Ok((n, bundle.total_bytes, vec![dest.clone()]))
            }
            f if f == "tar" || f.starts_with("tar.") => {
                let codec = tar_codec_for_id(f)
                    .ok_or_else(|| ApiError::unsupported(format!("未知 TAR 压缩格式: {f}")))?;
                let enc = create_encoder_for_path(codec, &dest, req.level)?;
                write_tar_into_encoder(enc, &bundle, &reporter)?;
                Ok((bundle.files.len(), bundle.total_bytes, vec![dest.clone()]))
            }
            f if f == "cpio" || f.starts_with("cpio.") => {
                let codec = cpio_codec_for_id(f)
                    .ok_or_else(|| ApiError::unsupported(format!("未知 CPIO 压缩格式: {f}")))?;
                let enc = create_encoder_for_path(codec, &dest, req.level)?;
                let mut writer = CpioWriter::new(enc);
                for (dname, dtime) in &bundle.dirs {
                    reporter.check_cancel()?;
                    writer.add_directory(dname, *dtime).map_err(ApiError::from)?;
                }
                for (disk, arc_name, size, mtime) in &bundle.files {
                    reporter.check_cancel()?;
                    reporter.set_current(arc_name);
                    reporter.emit(false);
                    let f = File::open(disk)?;
                    let mut pr = ProgressReader {
                        inner: f,
                        reporter: &reporter,
                    };
                    writer
                        .add_file(arc_name, *size, *mtime, &mut pr)
                        .map_err(ApiError::from)?;
                }
                let enc_back = writer.finish().map_err(ApiError::from)?;
                enc_back.finish_box()?;
                Ok((bundle.files.len(), bundle.total_bytes, vec![dest.clone()]))
            }
            _ => {
                let codec = single_codec_for_id(fmt)
                    .ok_or_else(|| ApiError::unsupported(format!("不支持创建格式: {fmt}")))?;
                if bundle.files.len() != 1 || bundle.files[0].1.contains('/') {
                    return Err(ApiError::invalid(format!(
                        "{} 是单文件压缩格式，一次只能压缩一个文件；多文件/文件夹请使用 ZIP、7Z、RAR 或 TAR.* 格式",
                        fmt
                    )));
                }
                let (disk, _, size, _mtime) = &bundle.files[0];
                let mut src = BufReader::new(File::open(disk)?);
                let mut enc = create_encoder_for_path(codec, &dest, req.level)?;
                let copied = crate::util::copy_with_progress(&mut src, &mut enc, Some(*size), &reporter)?;
                enc.finish_box()?;
                Ok((1, copied, vec![dest.clone()]))
            }
        }
    })();

    let run_res = run_res.and_then(|(n, bytes, staged)| {
        // Some codecs read from paths directly. Check the original scan
        // before publishing so an interrupted or resized source is not accepted.
        for (path, _, size, mtime) in &bundle.files {
            reporter.check_cancel()?;
            let meta = std::fs::metadata(path)?;
            let modified = meta.modified().map(crate::util::system_time_to_ts).unwrap_or(0);
            if meta.len() != *size || modified != *mtime {
                return Err(ApiError::new("SOURCE_CHANGED",
                    format!("压缩时源文件已改变，请重试：{}", path.display())));
            }
        }
        let outputs = staged.iter().map(|p| {
            p.file_name().map(|name| target.with_file_name(name))
                .ok_or_else(|| ApiError::invalid("压缩输出路径无效"))
        }).collect::<AppResult<Vec<_>>>()?;
        if outputs.is_empty() {
            return Err(ApiError::new("COMPRESS_ERROR", "压缩未生成输出文件"));
        }
        if split {
            check_output_paths(&outputs, &bundle)?;
        }
        let existing = confirmed_outputs(req)?;
        reporter.check_cancel()?;
        if split {
            publish_volumes(&staged, &outputs, &existing, &reporter)?;
        } else if existing.is_empty() {
            crate::util::move_no_replace(&staged[0], &outputs[0])?;
        } else {
            std::fs::rename(extended_path(&staged[0]), extended_path(&outputs[0]))?;
        }
        Ok((n, bytes, outputs))
    });
    match run_res {
        Ok((written_files, written_bytes, outputs)) => {
            let out_strs: Vec<String> = outputs
                .iter()
                .map(|p| p.to_string_lossy().to_string())
                .collect();
            reporter.finish(true, "压缩完成", out_strs.first().cloned().unwrap_or_default());
            Ok(CompressResult {
                dest_path: out_strs.first().cloned().unwrap_or_else(|| req.dest_path.clone()),
                written_files,
                written_bytes,
                output_files: out_strs,
            })
        }
        Err(e) => {
            reporter.finish(false, e.message.clone(), "");
            Err(e)
        }
    }
}

#[cfg(test)]
mod output_tests {
    use super::*;

    #[test]
    fn failed_publication_restores_previously_replaced_volumes() {
        let tmp = tempfile::tempdir().unwrap();
        let old = [tmp.path().join("set.001"), tmp.path().join("set.002")];
        let new = [tmp.path().join("new.001"), tmp.path().join("new.002")];
        std::fs::write(&old[0], b"first").unwrap();
        std::fs::write(&old[1], b"second").unwrap();
        let existing = [existing_output(&old[0]).unwrap(), existing_output(&old[1]).unwrap()];
        std::fs::write(&new[0], b"new").unwrap();
        // The second temporary file disappeared after the compressor returned.
        let reporter = ProgressReporter::for_test("rollback", "compress", 0, Arc::default());
        assert!(publish_volumes(&new, &old, &existing, &reporter).is_err());
        assert_eq!(std::fs::read(&old[0]).unwrap(), b"first");
        assert_eq!(std::fs::read(&old[1]).unwrap(), b"second");
        assert_eq!(std::fs::read(&new[0]).unwrap(), b"new");
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 3);
    }
}

fn write_tar_into_encoder(
    enc: Box<dyn crate::codecs::StreamEncoder>,
    bundle: &crate::util::SourceBundle,
    reporter: &Arc<ProgressReporter>,
) -> AppResult<()> {
    let mut tw = TarWriter::new(enc);
    for (dname, dtime) in &bundle.dirs {
        reporter.check_cancel()?;
        tw.add_directory(dname, *dtime).map_err(ApiError::from)?;
    }
    for (disk, arc_name, size, mtime) in &bundle.files {
        reporter.check_cancel()?;
        reporter.set_current(arc_name);
        reporter.emit(false);
        let f = File::open(disk)?;
        let mut pr = ProgressReader {
            inner: f,
            reporter,
        };
        tw.add_file(arc_name, *size, *mtime, &mut pr)
            .map_err(ApiError::from)?;
    }
    let enc_back = tw.finish().map_err(ApiError::from)?;
    enc_back.finish_box()?;
    Ok(())
}

fn tar_codec_for_id(id: &str) -> Option<CodecKind> {
    match id {
        "tar" => Some(CodecKind::None),
        "tar.gz" => Some(CodecKind::Gzip),
        "tar.bz2" => Some(CodecKind::Bzip2),
        "tar.xz" => Some(CodecKind::Xz),
        "tar.zst" => Some(CodecKind::Zstd),
        "tar.lzma" => Some(CodecKind::Lzma),
        "tar.lz" => Some(CodecKind::Lzip),
        "tar.z" => Some(CodecKind::UnixZ),
        "tar.lz4" => Some(CodecKind::Lz4),
        "tar.br" => Some(CodecKind::Brotli),
        _ => None,
    }
}

fn cpio_codec_for_id(id: &str) -> Option<CodecKind> {
    match id {
        "cpio" => Some(CodecKind::None),
        "cpio.gz" => Some(CodecKind::Gzip),
        "cpio.xz" => Some(CodecKind::Xz),
        "cpio.bz2" => Some(CodecKind::Bzip2),
        "cpio.zst" => Some(CodecKind::Zstd),
        _ => None,
    }
}

fn single_codec_for_id(id: &str) -> Option<CodecKind> {
    match id {
        "gz" => Some(CodecKind::Gzip),
        "bz2" => Some(CodecKind::Bzip2),
        "xz" => Some(CodecKind::Xz),
        "zst" => Some(CodecKind::Zstd),
        "lzma" => Some(CodecKind::Lzma),
        "lz" => Some(CodecKind::Lzip),
        "lz4" => Some(CodecKind::Lz4),
        "br" => Some(CodecKind::Brotli),
        "z" => Some(CodecKind::UnixZ),
        _ => None,
    }
}

/// Extracts selected archive entries into a staging directory for OS drag-out using an external reporter.
pub fn extract_for_drag_with_reporter(
    store: &SessionStore,
    session_id: &str,
    selected_paths: &[String],
    password: Option<String>,
    staging_dir: &Path,
    rep: std::sync::Arc<ProgressReporter>,
) -> AppResult<Vec<PathBuf>> {
    let uniq = crate::dragout::drag_selection(selected_paths)?;
    rep.check_cancel()?;
    std::fs::create_dir_all(staging_dir)?;
    if std::fs::read_dir(staging_dir)?.next().transpose()?.is_some() {
        return Err(ApiError::new("DRAG_STAGING_BUSY", "拖出暂存目录已有文件，请重试"));
    }
    let settings = AppSettings {
        folder_mode: "direct".into(),
        overwrite_mode: "overwrite".into(),
        ..AppSettings::default()
    };
    let task_id = rep.task_id.clone();
    let req = ExtractRequest {
        session_id: session_id.to_string(),
        dest_dir: staging_dir.to_string_lossy().to_string(),
        selected_paths: uniq.clone(),
        inner_prefix: String::new(),
        folder_mode: Some("direct".into()),
        overwrite_mode: Some("overwrite".into()),
        password,
        task_id,
        open_after: false,
    };
    // The drag command owns a TempDir and drops it on every error. Never
    // recursively delete a caller-supplied path inside the extraction engine.
    extract_archive_session(store, &req, &settings, rep)?;

    let mut items: Vec<PathBuf> = Vec::new();
    for p in &uniq {
        if let Some(rel) = sanitize_relative_path(p) {
            let full = staging_dir.join(rel);
            if full.exists() {
                items.push(full);
            }
        }
    }
    if items.len() != uniq.len() {
        return Err(ApiError::new("EXTRACT_ERROR", "部分选中的拖出项目未能解压"));
    }
    items.sort();
    Ok(items)
}

pub fn extract_for_drag(
    store: &SessionStore,
    session_id: &str,
    selected_paths: &[String],
    password: Option<String>,
    staging_dir: &Path,
) -> AppResult<Vec<PathBuf>> {
    let rep = std::sync::Arc::new(ProgressReporter::for_test(
        &format!("drag-{}", chrono::Local::now().timestamp_millis()),
        "extract",
        0,
        std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
    ));
    extract_for_drag_with_reporter(store, session_id, selected_paths, password, staging_dir, rep)
}

pub fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let mut val = n as f64;
    let mut u = 0;
    while val >= 1024.0 && u < UNITS.len() - 1 {
        val /= 1024.0;
        u += 1;
    }
    format!("{:.1} {}", val, UNITS[u])
}
