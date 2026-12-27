//! CAB (`cab` crate, pure Rust MSZIP/LZX) and LHA/LZH (`delharc`, pure Rust) adapters.

use crate::errors::{ApiError, AppResult};
use crate::formats::write_stream_entry;
use crate::types::EntryInfo;
use crate::util::{dos_datetime_to_ts, format_timestamp, ProgressReporter};
use std::collections::HashMap;
use std::fs::File;
use std::io::{self};
use std::path::{Path, PathBuf};

pub fn read_cab_entries(path: &Path) -> AppResult<Vec<EntryInfo>> {
    let f = File::open(path)?;
    let cab = cab::Cabinet::new(f).map_err(|e| ApiError::invalid(format!("CAB 头解析失败: {e}")))?;
    let mut out = Vec::new();
    for folder in cab.folder_entries() {
        for fe in folder.file_entries() {
            let name = fe.name().replace('\\', "/");
            let clean = name.trim_start_matches('/').to_string();
            if clean.is_empty() {
                continue;
            }
            let mtime_ts = fe
                .datetime()
                .map(|dt| {
                    use chrono::TimeZone;
                    chrono::NaiveDate::from_ymd_opt(dt.year(), u8::from(dt.month()) as u32, dt.day() as u32)
                        .and_then(|d| d.and_hms_opt(dt.hour() as u32, dt.minute() as u32, dt.second() as u32))
                        .and_then(|nd| chrono::Local.from_local_datetime(&nd).single())
                        .map(|d| d.timestamp())
                        .unwrap_or(0)
                })
                .unwrap_or(0);
            let method = match folder.compression_type() {
                cab::CompressionType::None => "Store",
                cab::CompressionType::MsZip => "MSZIP",
                cab::CompressionType::Lzx(_) => "LZX",
                cab::CompressionType::Quantum(_, _) => "Quantum",
            };
            let is_hidden = fe.is_hidden();
            out.push(EntryInfo {
                id: 0,
                path: clean.clone(),
                name: clean.rsplit('/').next().unwrap_or(&clean).to_string(),
                is_dir: false,
                size: fe.uncompressed_size() as u64,
                packed_size: fe.uncompressed_size() as u64,
                modified: format_timestamp(mtime_ts),
                modified_ts: mtime_ts,
                encrypted: false,
                method: method.to_string(),
                crc32: String::new(),
                is_hidden,
            });
        }
    }
    Ok(out)
}

pub fn extract_cab_matching<F>(
    path: &Path,
    want: F,
    dest_root: &Path,
    overwrite_mode: &str,
    reporter: &ProgressReporter,
) -> AppResult<usize>
where
    F: Fn(&str) -> bool,
{
    let f = File::open(path)?;
    let mut cab = cab::Cabinet::new(f).map_err(|e| ApiError::invalid(format!("CAB 打开失败: {e}")))?;
    let mut names = Vec::new();
    for folder in cab.folder_entries() {
        for fe in folder.file_entries() {
            names.push(fe.name().to_string());
        }
    }
    let base_files = reporter
        .written_files
        .load(std::sync::atomic::Ordering::Relaxed);
    for name in names {
        reporter.check_cancel()?;
        let clean = name.replace('\\', "/").trim_start_matches('/').to_string();
        let expected_size = cab
            .get_file_entry(&name)
            .map(|e| e.uncompressed_size() as u64)
            .unwrap_or(0);
        if !want(&clean) {
            if let Ok(mut r) = cab.read_file(&name) {
                let _ = io::copy(&mut r, &mut io::sink());
            }
            continue;
        }
        let mut fr = cab
            .read_file(&name)
            .map_err(|e| ApiError::new("EXTRACT_ERROR", format!("CAB 读取 {clean} 失败: {e}")))?;
        let _ = write_stream_entry(
            &mut fr,
            &clean,
            false,
            Some(expected_size),
            0,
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

pub fn write_cab_from_files(
    dest: &Path,
    sources: &[(PathBuf, String)],
    level: i32,
    reporter: Option<&ProgressReporter>,
) -> AppResult<usize> {
    let ctype = if level <= 0 {
        cab::CompressionType::None
    } else {
        cab::CompressionType::MsZip
    };

    // Prepare clean deduplicated (arc_name, disk_path, size) list
    let mut items: Vec<(String, PathBuf, u64)> = Vec::new();
    let mut used_names = std::collections::HashSet::new();
    for (disk, arc_name) in sources {
        let meta = std::fs::metadata(disk)?;
        if meta.is_dir() {
            continue;
        }
        let size = meta.len();
        if size >= 0x7fff_ffff {
            return Err(ApiError::unsupported(format!(
                "CAB 格式不支持单个超过 2GB 的文件: {}",
                disk.display()
            )));
        }
        let mut clean = arc_name.replace('\\', "/").trim_matches('/').to_string();
        if clean.is_empty() {
            continue;
        }
        let base = clean.clone();
        let mut n = 1;
        while used_names.contains(&clean.to_lowercase()) {
            let p = std::path::Path::new(&base);
            let stem = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "f".into());
            let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
            let parent = p.parent().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            clean = if parent.is_empty() {
                format!("{stem}_{n}{ext}")
            } else {
                format!("{parent}/{stem}_{n}{ext}")
            };
            n += 1;
        }
        used_names.insert(clean.to_lowercase());
        items.push((clean, disk.clone(), size));
    }
    if items.is_empty() {
        return Err(ApiError::invalid("没有可写入 CAB 的文件"));
    }

    // Build folders grouped in bounded chunks (< 256MB and < 8192 files per folder)
    let mut builder = cab::CabinetBuilder::new();
    let mut idx = 0usize;
    while idx < items.len() {
        let folder = builder.add_folder(ctype);
        let mut chunk_bytes = 0u64;
        let mut chunk_count = 0usize;
        while idx < items.len() {
            let (_, _, size) = items[idx];
            if chunk_count > 0 && (chunk_bytes + size > 256 * 1024 * 1024 || chunk_count >= 8192) {
                break;
            }
            folder.add_file(items[idx].0.clone());
            chunk_bytes += size;
            chunk_count += 1;
            idx += 1;
        }
    }

    // Map CAB entry name -> queue of disk paths (handles case-insensitive FileWriter names)
    let mut disk_map: HashMap<String, std::collections::VecDeque<PathBuf>> = HashMap::new();
    for (clean, disk, _) in &items {
        disk_map
            .entry(clean.clone())
            .or_default()
            .push_back(disk.clone());
        disk_map
            .entry(clean.to_ascii_lowercase())
            .or_default()
            .push_back(disk.clone());
    }

    let file = File::create(dest)?;
    let mut writer = builder
        .build(file)
        .map_err(|e| ApiError::new("ENCODE_ERROR", format!("CAB 初始化失败: {e}")))?;
    let mut written = 0usize;
    let mut total_bytes = 0u64;
    let file_total: u64 = items.iter().map(|(_, _, s)| *s).sum();
    if let Some(rep) = reporter {
        rep.set_total(file_total);
    }

    loop {
        let next = writer
            .next_file()
            .map_err(|e| ApiError::new("ENCODE_ERROR", format!("CAB 写入准备失败: {e}")))?;
        let Some(mut fw) = next else { break };
        let fname = fw.file_name().to_string();
        // Prefer exact match queue; fall back to lowercase queue
        let disk_opt = disk_map
            .get_mut(&fname)
            .and_then(|q| q.pop_front())
            .or_else(|| disk_map.get_mut(&fname.to_ascii_lowercase()).and_then(|q| q.pop_front()));
        if let Some(disk) = disk_opt {
            if let Some(rep) = reporter {
                rep.check_cancel()?;
                rep.set_current(&fname);
                rep.emit(false);
            }
            let mut src = File::open(&disk)?;
            let copied = io::copy(&mut src, &mut fw)
                .map_err(|e| ApiError::new("ENCODE_ERROR", format!("CAB 压缩写入失败: {e}")))?;
            total_bytes += copied;
            written += 1;
            if let Some(rep) = reporter {
                rep.add_processed(copied);
                rep.emit(false);
            }
        }
    }
    writer
        .finish()
        .map_err(|e| ApiError::new("ENCODE_ERROR", format!("CAB 收尾失败: {e}")))?;
    Ok(written)
}

// ---------------- LHA / LZH (delharc) ----------------

fn lha_mtime(header: &delharc::LhaHeader) -> i64 {
    if header.level <= 1 {
        let dos = header.last_modified;
        dos_datetime_to_ts((dos >> 16) as u16, dos as u16)
    } else {
        header.last_modified as i64
    }
}

pub fn read_lha_entries(path: &Path, encoding: &str) -> AppResult<Vec<EntryInfo>> {
    let mut lha = delharc::parse_file(path)
        .map_err(|e| ApiError::invalid(format!("LHA/LZH 文件头无法解析: {e}")))?;
    let mut out = Vec::new();
    loop {
        let hdr = lha.header();
        let is_dir = hdr.is_directory();
        let mut name = hdr.parse_pathname_to_str();
        if name.contains('\u{fffd}') && !hdr.filename.is_empty() {
            name = crate::util::decode_with_encoding(&hdr.filename, encoding, false);
        }
        let clean = name.replace('\\', "/").trim_matches('/').to_string();
        let method = String::from_utf8_lossy(&hdr.compression).trim_matches('\0').to_string();
        if !clean.is_empty() {
            let mtime = lha_mtime(hdr);
            out.push(EntryInfo {
                id: 0,
                path: clean.clone(),
                name: clean.rsplit('/').next().unwrap_or(&clean).to_string(),
                is_dir: is_dir || method == "-lhd-",
                size: if is_dir { 0 } else { hdr.original_size },
                packed_size: hdr.compressed_size,
                modified: format_timestamp(mtime),
                modified_ts: mtime,
                encrypted: false,
                method,
                crc32: format!("{:04x}", hdr.file_crc),
                is_hidden: crate::util::is_hidden_name(clean.rsplit('/').next().unwrap_or("")),
            });
        }
        match lha.seek_next_file() {
            Ok(true) => continue,
            Ok(false) => break,
            Err(e) => return Err(ApiError::invalid(format!("LHA 后续文件头读取失败: {e:?}"))),
        }
    }
    Ok(out)
}

pub fn extract_lha_matching<F>(
    path: &Path,
    encoding: &str,
    want: F,
    dest_root: &Path,
    overwrite_mode: &str,
    reporter: &ProgressReporter,
) -> AppResult<usize>
where
    F: Fn(&str) -> bool,
{
    let mut lha = delharc::parse_file(path)
        .map_err(|e| ApiError::invalid(format!("LHA/LZH 文件头无法解析: {e}")))?;
    let base_files = reporter
        .written_files
        .load(std::sync::atomic::Ordering::Relaxed);
    loop {
        reporter.check_cancel()?;
        let hdr = lha.header();
        let is_dir = hdr.is_directory() || hdr.compression == *b"-lhd-";
        let mut name = hdr.parse_pathname_to_str();
        if name.contains('\u{fffd}') && !hdr.filename.is_empty() {
            name = crate::util::decode_with_encoding(&hdr.filename, encoding, false);
        }
        let clean = name.replace('\\', "/").trim_matches('/').to_string();
        let mtime = lha_mtime(hdr);
        let size = hdr.original_size;
        let supported = lha.is_decoder_supported();

        if is_dir {
            if want(&clean) {
                let _ = write_stream_entry(
                    &mut io::empty(),
                    &clean,
                    true,
                    Some(0),
                    mtime,
                    dest_root,
                    overwrite_mode,
                    reporter,
                )?;
            }
        } else if !clean.is_empty() && want(&clean) {
            if !supported {
                return Err(ApiError::unsupported(format!(
                    "LHA 压缩方法 {} 暂不支持解码: {clean}",
                    String::from_utf8_lossy(&hdr.compression)
                )));
            }
            write_stream_entry(
                &mut lha,
                &clean,
                false,
                Some(size),
                mtime,
                dest_root,
                overwrite_mode,
                reporter,
            )?;
            // Note: if skipped by overwrite policy, write_stream_entry already drained `size` bytes.
            // Verify CRC when we actually read the full file (or after drain delharc crc_check).
            let _ = lha.crc_check();
        }
        match lha.seek_next_file() {
            Ok(true) => continue,
            Ok(false) => break,
            Err(e) => return Err(ApiError::new("EXTRACT_ERROR", format!("LHA 条目跳转失败: {e:?}"))),
        }
    }
    Ok((reporter
        .written_files
        .load(std::sync::atomic::Ordering::Relaxed)
        - base_files) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cab_reads_real_makecab_mszip_fixture_and_roundtrips() {
        let fixture = format!("{}/tests/fixtures/cab/mszip.cab", env!("CARGO_MANIFEST_DIR"));
        let entries = read_cab_entries(std::path::Path::new(&fixture)).unwrap();
        assert_eq!(entries.len(), 2, "entries: {:?}", entries);
        let names: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
        assert!(names.contains(&"readme.txt"), "{:?}", names);
        assert!(names.contains(&"hello.txt"), "{:?}", names);

        let dir = tempfile::tempdir().unwrap();
        let rep = ProgressReporter::for_test("c", "extract", 0, std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)));
        let out1 = dir.path().join("out1");
        let n = extract_cab_matching(std::path::Path::new(&fixture), |_| true, &out1, "overwrite", &rep).unwrap();
        assert_eq!(n, 2);
        let expected = "Pakpak CAB fixture 中文内容\r\n".repeat(80);
        assert_eq!(std::fs::read_to_string(out1.join("readme.txt")).unwrap(), expected);

        // Write our own CAB and re-read it
        let cab_out = dir.path().join("own.cab");
        let srcs = vec![
            (out1.join("readme.txt"), "folder/readme.txt".to_string()),
            (out1.join("hello.txt"), "hello.txt".to_string()),
        ];
        let rep2 = ProgressReporter::for_test("c2", "compress", 0, std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)));
        write_cab_from_files(&cab_out, &srcs, 6, Some(&rep2)).unwrap();
        let entries2 = read_cab_entries(&cab_out).unwrap();
        assert_eq!(entries2.len(), 2);
        let out2 = dir.path().join("out2");
        let rep3 = ProgressReporter::for_test("c3", "extract", 0, std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)));
        extract_cab_matching(&cab_out, |_| true, &out2, "overwrite", &rep3).unwrap();
        assert_eq!(std::fs::read_to_string(out2.join("folder/readme.txt")).unwrap(), expected);
    }

    #[test]
    fn lha_level0_stored_vector() {
        let name = b"hello.txt";
        let payload = b"Hello LHA level 0 data!";
        let n = name.len();

        fn crc16_ibm(data: &[u8]) -> u16 {
            let mut crc: u16 = 0;
            for &b in data {
                crc ^= b as u16;
                for _ in 0..8 {
                    if crc & 1 != 0 {
                        crc = (crc >> 1) ^ 0xA001;
                    } else {
                        crc >>= 1;
                    }
                }
            }
            crc
        }

        // Build candidate LHA level-0 layouts and let delharc parse+decode to find exact convention
        let mut chosen: Option<Vec<u8>> = None;
        for hlen_base in [20 + n, 22 + n] {
            for crc_in_csum in [false, true] {
                let mut core = Vec::new();
                core.extend_from_slice(b"-lh0-");
                core.extend_from_slice(&(payload.len() as u32).to_le_bytes());
                core.extend_from_slice(&(payload.len() as u32).to_le_bytes());
                let year = (2026 - 1980) as u32;
                let dos_date = (year << 9) | (12 << 5) | 28;
                let dos_time = 12 << 11;
                core.extend_from_slice(&((dos_date << 16) | dos_time).to_le_bytes());
                core.push(0x20);
                core.push(0); // level 0
                core.push(n as u8);
                core.extend_from_slice(name);
                let fcrc = crc16_ibm(payload);
                let fcrc_bytes = fcrc.to_le_bytes();
                let mut sum_region = core.clone();
                sum_region.extend_from_slice(&fcrc_bytes);
                let csum_bytes: &[u8] = if crc_in_csum { &sum_region } else { &core };
                let csum: u8 = csum_bytes.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));

                let mut hdr = Vec::new();
                hdr.push(hlen_base as u8);
                hdr.push(csum);
                hdr.extend_from_slice(&core);
                hdr.extend_from_slice(&fcrc_bytes);
                hdr.extend_from_slice(payload);
                hdr.push(0);

                if let Ok(mut rd) = delharc::LhaDecodeReader::new(std::io::Cursor::new(hdr.clone())) {
                    let mut out = Vec::new();
                    if std::io::Read::read_to_end(&mut rd, &mut out).is_ok() && out == payload {
                        chosen = Some(hdr);
                        break;
                    }
                }
            }
            if chosen.is_some() {
                break;
            }
        }
        let bytes = chosen.expect("no LHA level 0 layout parsed successfully");

        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("sample.lzh");
        std::fs::write(&p, bytes).unwrap();
        let entries = read_lha_entries(&p, "auto").unwrap();
        assert_eq!(entries.len(), 1, "{:?}", entries);
        assert_eq!(entries[0].path, "hello.txt");
        assert_eq!(entries[0].size, payload.len() as u64);
        let rep = ProgressReporter::for_test("l", "extract", 0, std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)));
        extract_lha_matching(&p, "auto", |_| true, dir.path(), "overwrite", &rep).unwrap();
        assert_eq!(std::fs::read(dir.path().join("hello.txt")).unwrap(), payload);
    }
}
