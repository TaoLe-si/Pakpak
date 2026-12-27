//! Self-written Unix `ar` reader/writer and Debian `.deb` package reader (ar + TAR).

use crate::codecs::{wrap_decoder_box, CodecKind};
use crate::errors::{ApiError, AppResult};
use crate::formats::tar::{scan_tar_stream, TarItem};
use crate::util::SubReader;
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct ArMember {
    pub name: String,
    pub size: u64,
    /// Offset in file of the member payload (excluding inline BSD filename).
    pub data_offset: u64,
    pub mtime: i64,
    pub mode: u64,
}

fn field_trim(f: &[u8]) -> &str {
    std::str::from_utf8(f).unwrap_or("").trim()
}

pub fn read_ar_index(file: &mut File) -> AppResult<Vec<ArMember>> {
    let total = file.metadata()?.len();
    file.seek(SeekFrom::Start(0))?;
    let mut magic = [0u8; 8];
    file.read_exact(&mut magic)?;
    if &magic != b"!<arch>\n" {
        return Err(ApiError::invalid("不是有效的 Unix ar 文件"));
    }
    let mut pos = 8u64;
    let mut str_table: Vec<u8> = Vec::new();
    let mut members = Vec::new();

    while pos + 60 <= total {
        file.seek(SeekFrom::Start(pos))?;
        let mut hdr = [0u8; 60];
        file.read_exact(&mut hdr)?;
        if &hdr[58..60] != b"`\n" {
            // Some writers pad header with newline instead; skip trailing newline bytes if needed
            return Err(ApiError::invalid("ar 成员头结束符损坏"));
        }
        let raw_name_field = std::str::from_utf8(&hdr[0..16]).unwrap_or("").trim_end().to_string();
        let size: u64 = field_trim(&hdr[48..58]).parse().unwrap_or(0);
        let mtime: i64 = field_trim(&hdr[16..28]).parse().unwrap_or(0);
        let mode_str = field_trim(&hdr[40..48]);
        let mode = u64::from_str_radix(mode_str, 8).unwrap_or(0o644);

        let mut data_offset = pos + 60;
        let mut name = raw_name_field.clone();
        let mut actual_size = size;

        if raw_name_field == "//" {
            // GNU string table
            let mut tbl = vec![0u8; size.min(64 * 1024 * 1024) as usize];
            let got = file.read(&mut tbl)?; // after hdr cursor is at data_offset
            tbl.truncate(got);
            str_table = tbl;
        } else if raw_name_field.starts_with('/') && raw_name_field[1..].chars().all(|c| c.is_ascii_digit()) {
            // GNU name offset into string table
            let off: usize = raw_name_field[1..].parse().unwrap_or(0);
            if off < str_table.len() {
                let rest = &str_table[off..];
                let end = rest
                    .windows(2)
                    .position(|w| w == b"/\n")
                    .map(|p| p + 1)
                    .or_else(|| rest.iter().position(|&b| b == 0))
                    .unwrap_or(rest.len());
                name = String::from_utf8_lossy(&rest[..end]).to_string();
            }
        } else if let Some(len_str) = raw_name_field.strip_prefix("#1/") {
            // BSD inline filename: first N bytes of payload are filename
            if let Ok(nlen) = len_str.parse::<usize>() {
                if nlen <= size as usize && nlen < 65536 {
                    let mut nb = vec![0u8; nlen];
                    file.read_exact(&mut nb)?;
                    name = String::from_utf8_lossy(&nb).into_owned();
                    data_offset += nlen as u64;
                    actual_size = size - nlen as u64;
                }
            }
        } else if raw_name_field == "/" || raw_name_field == "/SYM64/" {
            // Symbol table member - skip from listing
            pos += 60 + size + (size % 2);
            continue;
        } else if let Some(stripped) = raw_name_field.strip_suffix('/') {
            name = stripped.to_string();
        }

        if raw_name_field != "//" {
            members.push(ArMember {
                name: name.replace('\\', "/"),
                size: actual_size,
                data_offset,
                mtime,
                mode,
            });
        }
        pos += 60 + size + (size % 2);
    }
    Ok(members)
}

pub fn write_ar_file(dest: &Path, files: &[(String, PathBuf)]) -> AppResult<usize> {
    let mut out = File::create(dest)?;
    out.write_all(b"!<arch>\n")?;
    let mut count = 0usize;
    for (arc_name, disk_path) in files {
        let clean = arc_name.trim_matches('/').replace('\\', "/");
        if clean.is_empty() {
            continue;
        }
        let meta = std::fs::metadata(disk_path)?;
        if meta.is_dir() {
            continue;
        }
        let size = meta.len();
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        if clean.len() <= 15 && clean.is_ascii() {
            let mut hdr = [b' '; 60];
            hdr[0..clean.len()].copy_from_slice(clean.as_bytes());
            hdr[clean.len()] = b'/';
            write_ascii_field(&mut hdr[16..28], &format!("{mtime}"));
            write_ascii_field(&mut hdr[28..34], "0");
            write_ascii_field(&mut hdr[34..40], "0");
            write_ascii_field(&mut hdr[40..48], "100644");
            write_ascii_field(&mut hdr[48..58], &format!("{size}"));
            hdr[58] = b'`';
            hdr[59] = b'\n';
            out.write_all(&hdr)?;
            let mut f = File::open(disk_path)?;
            io::copy(&mut f, &mut out)?;
        } else {
            let nb = clean.as_bytes();
            // BSD extended name #1/<len>
            let disk_sz = size + nb.len() as u64;
            let mut hdr = [b' '; 60];
            let ns = format!("#1/{}", nb.len());
            hdr[0..ns.len()].copy_from_slice(ns.as_bytes());
            write_ascii_field(&mut hdr[16..28], &format!("{mtime}"));
            write_ascii_field(&mut hdr[28..34], "0");
            write_ascii_field(&mut hdr[34..40], "0");
            write_ascii_field(&mut hdr[40..48], "100644");
            write_ascii_field(&mut hdr[48..58], &format!("{disk_sz}"));
            hdr[58] = b'`';
            hdr[59] = b'\n';
            out.write_all(&hdr)?;
            out.write_all(nb)?;
            let mut f = File::open(disk_path)?;
            io::copy(&mut f, &mut out)?;
            if disk_sz % 2 != 0 {
                out.write_all(b"\n")?;
            }
            count += 1;
            continue;
        }
        if size % 2 != 0 {
            out.write_all(b"\n")?;
        }
        count += 1;
    }
    out.flush()?;
    Ok(count)
}

fn write_ascii_field(field: &mut [u8], s: &str) {
    let b = s.as_bytes();
    let n = b.len().min(field.len());
    field[..n].copy_from_slice(&b[..n]);
}

pub fn ar_codec_for_member(name: &str, first_bytes: &[u8]) -> CodecKind {
    let l = name.to_ascii_lowercase();
    if l.ends_with(".gz") || first_bytes.starts_with(&[0x1f, 0x8b]) {
        CodecKind::Gzip
    } else if l.ends_with(".bz2") || first_bytes.starts_with(b"BZh") {
        CodecKind::Bzip2
    } else if l.ends_with(".xz") || first_bytes.starts_with(b"\xfd7zXZ\x00") {
        CodecKind::Xz
    } else if l.ends_with(".zst") || first_bytes.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
        CodecKind::Zstd
    } else {
        CodecKind::None
    }
}

#[derive(Debug, Clone)]
pub struct DebIndexEntry {
    pub display_path: String,
    pub is_dir: bool,
    pub size: u64,
    pub mtime: i64,
    /// Which member of the DEB ar archive holds this entry ("data" or "control").
    pub part: String,
    /// Original path inside that part's TAR.
    pub tar_path: String,
}

#[derive(Debug, Clone)]
pub struct DebIndex {
    pub entries: Vec<DebIndexEntry>,
    pub members: Vec<ArMember>,
    pub data_part: Option<(u64, u64, CodecKind)>,    // offset, size, codec
    pub control_part: Option<(u64, u64, CodecKind)>,
}

fn collect_tar_items(path: &Path, member: &ArMember, codec: CodecKind, encoding: &str) -> AppResult<Vec<TarItem>> {
    let f = File::open(path)?;
    let sub = SubReader::new(f, member.data_offset, member.size);
    let reader = wrap_decoder_box(codec, Box::new(sub))?;
    let mut items = Vec::new();
    let enc = encoding.to_string();
    scan_tar_stream(reader, &enc, |item, _r| {
        items.push(item.clone());
        Ok(())
    })?;
    Ok(items)
}

fn normalize_deb_tar_path(raw: &str) -> String {
    let mut p = raw.replace('\\', "/");
    while let Some(rest) = p.strip_prefix("./") {
        p = rest.to_string();
    }
    p = p.trim_start_matches('/').trim_end_matches('/').to_string();
    p
}

pub fn read_deb_index(path: &Path, encoding: &str) -> AppResult<DebIndex> {
    let mut f = File::open(path)?;
    let members = read_ar_index(&mut f)?;
    drop(f);

    let data_m = members.iter().find(|m| m.name.starts_with("data.tar"));
    let ctrl_m = members.iter().find(|m| m.name.starts_with("control.tar"));

    let (data_part, mut entries) = if let Some(m) = data_m {
        let codec = ar_codec_for_member(&m.name, &[]);
        let codec = sniff_ar_member_codec(path, m, codec);
        let items = collect_tar_items(path, m, codec, encoding)?;
        let mut v = Vec::new();
        for it in items {
            let p = normalize_deb_tar_path(&it.path);
            if p.is_empty() {
                continue;
            }
            v.push(DebIndexEntry {
                display_path: p,
                is_dir: it.is_dir,
                size: it.size,
                mtime: it.mtime,
                part: "data".into(),
                tar_path: it.path,
            });
        }
        (Some((m.data_offset, m.size, codec)), v)
    } else {
        (None, Vec::new())
    };

    let control_part = if let Some(m) = ctrl_m {
        let codec = sniff_ar_member_codec(path, m, ar_codec_for_member(&m.name, &[]));
        if let Ok(items) = collect_tar_items(path, m, codec, encoding) {
            for it in items {
                let p = normalize_deb_tar_path(&it.path);
                if p.is_empty() {
                    continue;
                }
                entries.push(DebIndexEntry {
                    display_path: format!("DEBIAN/{p}"),
                    is_dir: it.is_dir,
                    size: it.size,
                    mtime: it.mtime,
                    part: "control".into(),
                    tar_path: it.path,
                });
            }
        }
        Some((m.data_offset, m.size, codec))
    } else {
        None
    };

    Ok(DebIndex {
        entries,
        members,
        data_part,
        control_part,
    })
}

fn sniff_ar_member_codec(path: &Path, m: &ArMember, fallback: CodecKind) -> CodecKind {
    if let Ok(mut f) = File::open(path) {
        let _ = f.seek(SeekFrom::Start(m.data_offset));
        let mut h = [0u8; 8];
        if f.read_exact(&mut h).is_ok() {
            if h.starts_with(&[0x1f, 0x8b]) {
                return CodecKind::Gzip;
            }
            if h.starts_with(b"BZh") {
                return CodecKind::Bzip2;
            }
            if h.starts_with(b"\xfd7zXZ\x00") {
                return CodecKind::Xz;
            }
            if h.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
                return CodecKind::Zstd;
            }
            return CodecKind::None;
        }
    }
    fallback
}

/// Streams selected entries of a DEB package directly to disk with bounded memory,
/// processing each inner compressed tar part only once.
pub fn extract_deb_stream(
    path: &Path,
    index: &DebIndex,
    encoding: &str,
    want_path: &dyn Fn(&str) -> bool,
    dest_dir: &Path,
    overwrite_mode: &str,
    reporter: &crate::util::ProgressReporter,
) -> AppResult<(usize, u64)> {
    use crate::formats::write_stream_entry;
    use std::collections::HashSet;

    // Build map from (part, tar_path) -> display_path for wanted entries
    let mut wanted_map: HashMap<(String, String), String> = HashMap::new();
    for e in &index.entries {
        if !e.is_dir && want_path(&e.display_path) {
            wanted_map.insert((e.part.clone(), e.tar_path.clone()), e.display_path.clone());
        }
    }
    let mut seen_keys = HashSet::new();
    let parts = [("data", index.data_part), ("control", index.control_part)];
    for (part_name, info) in parts {
        let Some((off, len, codec)) = info else { continue };
        if !wanted_map.keys().any(|(p, _)| p == part_name) {
            continue;
        }
        reporter.check_cancel()?;
        let f = File::open(path)?;
        let sub = SubReader::new(f, off, len);
        let reader = wrap_decoder_box(codec, Box::new(sub))?;
        let enc = encoding.to_string();
        scan_tar_stream(reader, &enc, |item, r| {
            let key = (part_name.to_string(), item.path.clone());
            if let Some(disp) = wanted_map.get(&key) {
                if seen_keys.insert(key) {
                    let _ = write_stream_entry(
                        r,
                        disp,
                        false,
                        Some(item.size),
                        item.mtime,
                        dest_dir,
                        overwrite_mode,
                        reporter,
                    )?;
                    return Ok(());
                }
            }
            // Drain unread bytes automatically via scan_tar_stream remainder logic
            Ok(())
        })?;
    }
    Ok((
        reporter
            .written_files
            .load(std::sync::atomic::Ordering::Relaxed) as usize,
        reporter.processed(),
    ))
}
