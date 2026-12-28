//! Self-written ISO 9660 / Joliet / Rock Ridge optical image reader.
//! Supports standard 2048-byte logical sectors and raw 2352-byte CD sectors (Mode 1 / Mode 2 Form 1),
//! `;version` stripping, multi-extent files and directory cycle protection.

use crate::errors::{ApiError, AppResult};
use crate::formats::write_stream_entry;
use crate::types::EntryInfo;
use crate::util::{format_timestamp, ProgressReporter};
use chrono::{Local, NaiveDate, TimeZone};
use std::collections::HashSet;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

const LOGICAL_SECTOR: u64 = 2048;

#[derive(Debug, Clone, Copy)]
pub struct IsoGeometry {
    pub psize: u64, // physical sector size (2048 or 2352)
    pub doff: u64,  // user data offset inside a physical sector (0, 16 or 24)
}

#[derive(Debug, Clone)]
pub struct IsoItem {
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub mtime: i64,
    /// (logical byte offset, length) segments across extents.
    pub extents: Vec<(u64, u64)>,
    pub hidden: bool,
}

struct IsoSource {
    file: File,
    geom: IsoGeometry,
}

impl IsoSource {
    fn read_logical_exact(&mut self, logical_off: u64, buf: &mut [u8]) -> io::Result<()> {
        let mut done = 0usize;
        while done < buf.len() {
            let cur = logical_off + done as u64;
            let sector_idx = cur / LOGICAL_SECTOR;
            let in_sector = cur % LOGICAL_SECTOR;
            let phys = sector_idx * self.geom.psize + self.geom.doff + in_sector;
            self.file.seek(SeekFrom::Start(phys))?;
            let chunk = ((LOGICAL_SECTOR - in_sector) as usize).min(buf.len() - done);
            self.file.read_exact(&mut buf[done..done + chunk])?;
            done += chunk;
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
struct RawDirEntry {
    lba: u32,
    size: u32,
    flags: u8,
    year: i32,
    month: u32,
    day: u32,
    hour: u32,
    min: u32,
    sec: u32,
    file_id: Vec<u8>,
    su: Vec<u8>,
}

fn read_dir_entries(src: &mut IsoSource, dir_lba: u32, dir_size: u32) -> AppResult<Vec<RawDirEntry>> {
    let mut data = vec![0u8; dir_size as usize];
    src.read_logical_exact(dir_lba as u64 * LOGICAL_SECTOR, &mut data)
        .map_err(ApiError::from)?;
    let mut entries = Vec::new();
    let mut off = 0usize;
    while off < data.len() {
        let rec_len = data[off] as usize;
        if rec_len == 0 {
            // Move to next logical block boundary
            let next_blk = (off / (LOGICAL_SECTOR as usize) + 1) * (LOGICAL_SECTOR as usize);
            if next_blk <= off {
                break;
            }
            off = next_blk;
            continue;
        }
        if off + rec_len > data.len() || rec_len < 34 {
            break;
        }
        let r = &data[off..off + rec_len];
        let lba = u32::from_le_bytes([r[2], r[3], r[4], r[5]]);
        let size = u32::from_le_bytes([r[10], r[11], r[12], r[13]]);
        let year = 1900 + r[18] as i32;
        let month = (r[19] as u32).clamp(1, 12);
        let day = (r[20] as u32).clamp(1, 31);
        let hour = (r[21] as u32).min(23);
        let min = (r[22] as u32).min(59);
        let sec = (r[23] as u32).min(59);
        let flags = r[25];
        let fi_len = r[32] as usize;
        if 33 + fi_len > r.len() {
            off += rec_len;
            continue;
        }
        let file_id = r[33..33 + fi_len].to_vec();
        let mut su_off = 33 + fi_len;
        if su_off % 2 != 0 {
            su_off += 1;
        }
        let su = if su_off < r.len() {
            r[su_off..].to_vec()
        } else {
            Vec::new()
        };
        entries.push(RawDirEntry {
            lba,
            size,
            flags,
            year,
            month,
            day,
            hour,
            min,
            sec,
            file_id,
            su,
        });
        off += rec_len;
    }
    Ok(entries)
}

fn decode_rr_nm(su: &[u8]) -> Option<Vec<u8>> {
    let mut name: Vec<u8> = Vec::new();
    let mut found = false;
    let mut pos = 0usize;
    while pos + 4 <= su.len() {
        let len = su[pos + 2] as usize;
        if len < 4 || pos + len > su.len() {
            break;
        }
        if su[pos] == b'N' && su[pos + 1] == b'M' && len >= 5 {
            let flags = su[pos + 4];
            if flags & (2 | 4 | 8) != 0 {
                return None;
            }
            found = true;
            name.extend_from_slice(&su[pos + 5..pos + len]);
            if flags & 1 == 0 {
                break;
            }
        }
        pos += len;
    }
    if found && !name.is_empty() {
        Some(name)
    } else {
        None
    }
}

fn has_rock_ridge(su: &[u8]) -> bool {
    let mut pos = 0usize;
    while pos + 4 <= su.len() {
        let len = su[pos + 2] as usize;
        if len < 4 || pos + len > su.len() {
            break;
        }
        if su[pos] == b'S' && su[pos + 1] == b'P' && len >= 7 {
            if su[pos + 4] == 0xbe && su[pos + 5] == 0xef {
                return true;
            }
        }
        pos += len;
    }
    false
}

fn decode_joliet(fi: &[u8]) -> String {
    let units: Vec<u16> = fi
        .chunks_exact(2)
        .map(|c| u16::from_be_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16_lossy(&units)
}

fn clean_iso_name(name: String) -> String {
    if let Some(pos) = name.rfind(';') {
        let after = &name[pos + 1..];
        if !after.is_empty() && after.chars().all(|c| c.is_ascii_digit()) {
            let mut s = name[..pos].to_string();
            if s.ends_with('.') {
                s.pop();
            }
            return s;
        }
    }
    name
}

fn recording_ts(e: &RawDirEntry) -> i64 {
    NaiveDate::from_ymd_opt(e.year, e.month, e.day)
        .and_then(|d| d.and_hms_opt(e.hour, e.min, e.sec))
        .and_then(|nd| Local.from_local_datetime(&nd).single())
        .map(|dt| dt.timestamp())
        .unwrap_or(0)
}

fn open_iso_source(path: &Path) -> AppResult<IsoSource> {
    let file = File::open(path)?;
    let candidates = [
        IsoGeometry { psize: 2048, doff: 0 },
        IsoGeometry { psize: 2352, doff: 16 },
        IsoGeometry { psize: 2352, doff: 24 },
    ];
    for geom in candidates {
        let mut src = IsoSource {
            file: file.try_clone()?,
            geom,
        };
        let mut sec = vec![0u8; LOGICAL_SECTOR as usize];
        if src
            .read_logical_exact(16 * LOGICAL_SECTOR, &mut sec)
            .is_ok()
            && &sec[1..6] == b"CD001"
        {
            return Ok(src);
        }
    }
    Err(ApiError::invalid("ISO 镜像中未找到 ISO 9660 主卷描述符 (CD001)"))
}

pub fn read_iso_index(path: &Path) -> AppResult<(Vec<IsoItem>, bool)> {
    let mut src = open_iso_source(path)?;
    let mut joliet_root: Option<(u32, u32)> = None;
    let mut pvd_root: Option<(u32, u32)> = None;
    let mut pvd_su_root: Vec<u8> = Vec::new();

    for i in 0..32u64 {
        let mut sec = vec![0u8; LOGICAL_SECTOR as usize];
        src.read_logical_exact((16 + i) * LOGICAL_SECTOR, &mut sec)
            .map_err(ApiError::from)?;
        if &sec[1..6] != b"CD001" {
            break;
        }
        let dtype = sec[0];
        if dtype == 255 {
            break;
        }
        if dtype == 1 {
            let mut root_rec = sec[156..190].to_vec();
            let len = root_rec[0] as usize;
            if len <= sec.len() - 156 {
                root_rec.truncate(len);
                let lba = u32::from_le_bytes([root_rec[2], root_rec[3], root_rec[4], root_rec[5]]);
                let sz = u32::from_le_bytes([root_rec[10], root_rec[11], root_rec[12], root_rec[13]]);
                pvd_root = Some((lba, sz));
                let fi_len = root_rec[32] as usize;
                let mut su_off = 33 + fi_len;
                if su_off % 2 != 0 {
                    su_off += 1;
                }
                if su_off < root_rec.len() {
                    pvd_su_root = root_rec[su_off..].to_vec();
                }
            }
        } else if dtype == 2 && joliet_root.is_none() {
            // Joliet escape sequences: %/@, %/C, %/E
            if sec[88] == 0x25 && sec[89] == 0x2f && matches!(sec[90], b'@' | b'C' | b'E') {
                let len = sec[156] as usize;
                if len >= 34 && 156 + len <= sec.len() {
                    let r = &sec[156..156 + len];
                    let lba = u32::from_le_bytes([r[2], r[3], r[4], r[5]]);
                    let sz = u32::from_le_bytes([r[10], r[11], r[12], r[13]]);
                    joliet_root = Some((lba, sz));
                }
            }
        }
    }
    let use_rock_ridge = has_rock_ridge(&pvd_su_root);
    let (root_lba, root_size, is_joliet) = if use_rock_ridge {
        let (l, s) = pvd_root.ok_or_else(|| ApiError::invalid("ISO 缺少根目录记录"))?;
        (l, s, false)
    } else if let Some((l, s)) = joliet_root {
        (l, s, true)
    } else if let Some((l, s)) = pvd_root {
        (l, s, false)
    } else {
        return Err(ApiError::invalid("ISO 缺少根目录记录"));
    };

    let mut out: Vec<IsoItem> = Vec::new();
    let mut visited: HashSet<(u32, u32)> = HashSet::new();

    fn walk(
        src: &mut IsoSource,
        lba: u32,
        size: u32,
        prefix: &str,
        is_joliet: bool,
        use_rr: bool,
        depth: usize,
        visited: &mut HashSet<(u32, u32)>,
        out: &mut Vec<IsoItem>,
    ) -> AppResult<()> {
        if depth > 64 || !visited.insert((lba, size)) {
            return Ok(());
        }
        let entries = read_dir_entries(src, lba, size)?;
        // Group potential multi-extent continuation records by (name, lba?) — ISO multi-extent
        // stores consecutive records with SAME file identifier and bit 7 flag on preceding ones.
        let mut i = 0usize;
        while i < entries.len() {
            let e = &entries[i];
            if e.file_id.len() == 1 && (e.file_id[0] == 0 || e.file_id[0] == 1) {
                i += 1;
                continue;
            }
            let nm_opt = if use_rr { decode_rr_nm(&e.su) } else { None };
            let raw_name: Vec<u8> = if let Some(nm) = nm_opt {
                nm
            } else if is_joliet {
                decode_joliet(&e.file_id).into_bytes()
            } else {
                e.file_id.clone()
            };
            if !use_rr && e.file_id.len() == 1 && (e.file_id[0] == 0 || e.file_id[0] == 1) {
                i += 1;
                continue;
            }
            let name_str = clean_iso_name(String::from_utf8_lossy(&raw_name).into_owned());
            let is_dir = (e.flags & 0x02) != 0;

            let mut extents: Vec<(u64, u64)> = Vec::new();
            let mut total_sz = e.size as u64;
            let mut last_flags = e.flags;
            extents.push((e.lba as u64 * LOGICAL_SECTOR, e.size as u64));
            let mut j = i + 1;
            while last_flags & 0x80 != 0 && j < entries.len() {
                let ne = &entries[j];
                let ne_name = if is_joliet {
                    decode_joliet(&ne.file_id)
                } else {
                    String::from_utf8_lossy(&ne.file_id).into_owned()
                };
                let this_base_name = name_str.clone();
                if ne_name.split(';').next().unwrap_or("") == this_base_name.split(';').next().unwrap_or("") || use_rr {
                    total_sz += ne.size as u64;
                    last_flags = ne.flags;
                    extents.push((ne.lba as u64 * LOGICAL_SECTOR, ne.size as u64));
                    j += 1;
                } else {
                    break;
                }
            }

            if !name_str.is_empty() && name_str != "." && name_str != ".." {
                let full_path = if prefix.is_empty() {
                    name_str.clone()
                } else {
                    format!("{prefix}/{name_str}")
                };
                if is_dir {
                    out.push(IsoItem {
                        path: full_path.clone(),
                        is_dir: true,
                        size: 0,
                        mtime: recording_ts(e),
                        extents: Vec::new(),
                        hidden: (e.flags & 1) != 0,
                    });
                    walk(
                        src,
                        e.lba,
                        e.size,
                        &full_path,
                        is_joliet,
                        use_rr,
                        depth + 1,
                        visited,
                        out,
                    )?;
                } else {
                    out.push(IsoItem {
                        path: full_path,
                        is_dir: false,
                        size: total_sz,
                        mtime: recording_ts(e),
                        extents,
                        hidden: (e.flags & 1) != 0,
                    });
                }
            }
            i = j;
        }
        Ok(())
    }

    walk(
        &mut src,
        root_lba,
        root_size,
        "",
        is_joliet,
        use_rock_ridge,
        0,
        &mut visited,
        &mut out,
    )?;

    let mut entries: Vec<EntryInfo> = out
        .iter()
        .map(|it| EntryInfo {
            id: 0,
            path: it.path.clone(),
            name: it.path.rsplit('/').next().unwrap_or(&it.path).to_string(),
            is_dir: it.is_dir,
            size: it.size,
            packed_size: it.size,
            modified: format_timestamp(it.mtime),
            modified_ts: it.mtime,
            encrypted: false,
            method: "Store".into(),
            crc32: String::new(),
            is_hidden: it.hidden || crate::util::is_hidden_name(it.path.rsplit('/').next().unwrap_or("")),
        })
        .collect();
    entries = crate::formats::normalize_entries_with_dirs(entries);
    let normalized: Vec<IsoItem> = entries
        .iter()
        .filter_map(|ei| {
            if ei.is_dir {
                return Some(IsoItem {
                    path: ei.path.clone(),
                    is_dir: true,
                    size: 0,
                    mtime: ei.modified_ts,
                    extents: Vec::new(),
                    hidden: ei.is_hidden,
                });
            }
            out.iter()
                .find(|o| o.path == ei.path && !o.is_dir)
                .cloned()
        })
        .collect();

    Ok((normalized, true))
}

/// Extracts matching ISO files directly to destination root with bounded memory.
pub fn extract_iso_matching<F>(
    path: &Path,
    items: &[IsoItem],
    mut want: F,
    dest_root: &Path,
    overwrite_mode: &str,
    reporter: &ProgressReporter,
) -> AppResult<(usize, u64)>
where
    F: FnMut(&str) -> bool,
{
    let mut src = open_iso_source(path)?;
    let start_files = reporter
        .written_files
        .load(std::sync::atomic::Ordering::Relaxed);
    for it in items {
        if !want(&it.path) {
            continue;
        }
        reporter.check_cancel()?;
        if it.is_dir {
            write_stream_entry(&mut std::io::empty(), &it.path, true, Some(0), it.mtime,
                dest_root, overwrite_mode, reporter)?;
            continue;
        }
        // Check overwrite policy first to avoid decoding skipped files
        let probe_rel = crate::util::sanitize_relative_path(&it.path);
        if let Some(rel) = &probe_rel {
            let target = dest_root.join(rel);
            if crate::util::apply_overwrite_policy(&target, overwrite_mode).is_none() {
                reporter.skipped_files.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                reporter.add_processed(it.size);
                continue;
            }
        }
        let reader = IsoFileReader {
            src: &mut src,
            extents: it.extents.clone(),
            seg_idx: 0,
            seg_done: 0,
            total_left: it.size,
        };
        let mut r = reader;
        let _ = write_stream_entry(
            &mut r,
            &it.path,
            false,
            Some(it.size),
            it.mtime,
            dest_root,
            overwrite_mode,
            reporter,
        )?;
    }
    let files = (reporter
        .written_files
        .load(std::sync::atomic::Ordering::Relaxed)
        - start_files) as usize;
    Ok((files, reporter.processed()))
}

struct IsoFileReader<'a> {
    src: &'a mut IsoSource,
    extents: Vec<(u64, u64)>,
    seg_idx: usize,
    seg_done: u64,
    total_left: u64,
}

impl<'a> Read for IsoFileReader<'a> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.total_left == 0 {
            return Ok(0);
        }
        while self.seg_idx < self.extents.len() {
            let (base, len) = self.extents[self.seg_idx];
            if self.seg_done >= len {
                self.seg_idx += 1;
                self.seg_done = 0;
                continue;
            }
            let remain_seg = len - self.seg_done;
            let want = remain_seg.min(buf.len() as u64).min(self.total_left) as usize;
            let off = base + self.seg_done;
            let mut tmp = vec![0u8; want];
            self.src.read_logical_exact(off, &mut tmp)?;
            buf[..want].copy_from_slice(&tmp);
            self.seg_done += want as u64;
            self.total_left -= want as u64;
            return Ok(want);
        }
        Ok(0)
    }
}

pub fn read_iso_item_bytes(path: &Path, target_path: &str, max_bytes: u64) -> AppResult<Vec<u8>> {
    let items = read_iso_index(path)?.0;
    let it = items
        .iter()
        .find(|i| i.path == target_path && !i.is_dir)
        .ok_or_else(|| ApiError::new("ENTRY_NOT_FOUND", "ISO 内未找到该文件"))?;
    let mut src = open_iso_source(path)?;
    let mut reader = IsoFileReader {
        src: &mut src,
        extents: it.extents.clone(),
        seg_idx: 0,
        seg_done: 0,
        total_left: it.size.min(max_bytes + 1),
    };
    let mut buf = Vec::with_capacity(it.size.min(max_bytes) as usize);
    reader.read_to_end(&mut buf)?;
    if buf.len() as u64 > max_bytes {
        buf.truncate(max_bytes as usize);
    }
    Ok(buf)
}

pub fn entry_infos_from_iso(items: &[IsoItem]) -> Vec<EntryInfo> {
    items
        .iter()
        .map(|it| EntryInfo {
            id: 0,
            path: it.path.clone(),
            name: it.path.rsplit('/').next().unwrap_or(&it.path).to_string(),
            is_dir: it.is_dir,
            size: it.size,
            packed_size: it.size,
            modified: format_timestamp(it.mtime),
            modified_ts: it.mtime,
            encrypted: false,
            method: "Store".into(),
            crc32: String::new(),
            is_hidden: it.hidden,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(lba: u32, size: u32, flags: u8, fi: &[u8]) -> Vec<u8> {
        let mut len = 33 + fi.len();
        if len % 2 != 0 {
            len += 1;
        }
        let mut r = vec![0u8; len];
        r[0] = len as u8;
        r[2..6].copy_from_slice(&lba.to_le_bytes());
        r[10..14].copy_from_slice(&size.to_le_bytes());
        r[18] = 126; // 2026
        r[19] = 12;
        r[20] = 28;
        r[21] = 10;
        r[22] = 30;
        r[25] = flags;
        r[28..30].copy_from_slice(&1u16.to_le_bytes());
        r[32] = fi.len() as u8;
        r[33..33 + fi.len()].copy_from_slice(fi);
        r
    }

    #[test]
    fn iso9660_basic_tree_extraction() {
        let mut img = vec![0u8; 40 * 2048];
        // PVD sector 16
        img[16 * 2048] = 1;
        img[16 * 2048 + 1..16 * 2048 + 6].copy_from_slice(b"CD001");
        img[16 * 2048 + 6] = 1;
        img[16 * 2048 + 80..16 * 2048 + 84].copy_from_slice(&40u32.to_le_bytes());
        img[16 * 2048 + 128..16 * 2048 + 130].copy_from_slice(&2048u16.to_le_bytes());
        let root_rec = rec(20, 2048, 2, &[0]);
        img[16 * 2048 + 156..16 * 2048 + 156 + root_rec.len()].copy_from_slice(&root_rec);
        // Terminator sector 17
        img[17 * 2048] = 255;
        img[17 * 2048 + 1..17 * 2048 + 6].copy_from_slice(b"CD001");

        // Root dir sector 20
        let entries = [
            rec(20, 2048, 2, &[0]),
            rec(20, 2048, 2, &[1]),
            rec(21, 17, 0, b"HELLO.TXT;1"),
            rec(22, 2048, 2, b"DOCS"),
        ];
        let mut off = 20 * 2048;
        for e in entries {
            img[off..off + e.len()].copy_from_slice(&e);
            off += e.len();
        }
        let content = b"Hello ISO 9660!!\n";
        assert_eq!(content.len(), 17);
        img[21 * 2048..21 * 2048 + content.len()].copy_from_slice(content);

        // DOCS dir sector 22 with a Joliet-named file in a real ISO; here ASCII
        let sub_entries = [
            rec(22, 2048, 2, &[0]),
            rec(20, 2048, 2, &[1]),
            rec(23, 5, 0, b"A.TXT;1"),
        ];
        let mut off = 22 * 2048;
        for e in sub_entries {
            img[off..off + e.len()].copy_from_slice(&e);
            off += e.len();
        }
        img[23 * 2048..23 * 2048 + 5].copy_from_slice(b"abcde");

        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("test.iso");
        std::fs::write(&p, img).unwrap();

        let (items, _) = read_iso_index(&p).unwrap();
        let paths: Vec<&str> = items.iter().map(|i| i.path.as_str()).collect();
        assert!(paths.contains(&"HELLO.TXT"), "paths: {:?}", paths);
        assert!(paths.contains(&"DOCS/A.TXT"), "paths: {:?}", paths);

        let rep = ProgressReporter::for_test("iso-test", "extract", 22, std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)));
        let outdir = dir.path().join("out");
        std::fs::create_dir_all(&outdir).unwrap();
        extract_iso_matching(&p, &items, |path| path == "DOCS", &outdir, "overwrite", &rep).unwrap();
        assert_eq!(std::fs::read_dir(outdir.join("DOCS")).unwrap().count(), 0);
        extract_iso_matching(&p, &items, |_| true, &outdir, "overwrite", &rep).unwrap();
        assert_eq!(std::fs::read(outdir.join("HELLO.TXT")).unwrap(), b"Hello ISO 9660!!\n");
        assert_eq!(std::fs::read(outdir.join("DOCS/A.TXT")).unwrap(), b"abcde");
    }
}
