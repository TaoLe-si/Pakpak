//! Self-written RPM package reader: parses signature & main headers, detects payload compression
//! and streams the inner CPIO payload using our own CPIO parser.

use crate::codecs::{wrap_decoder_box, CodecKind};
use crate::errors::{ApiError, AppResult};
use crate::formats::cpio::{scan_cpio_stream, CpioItem};
use crate::util::SubReader;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

fn parse_rpm_header_structure(file: &mut File, pos: u64) -> AppResult<(u64, HashMap<u32, Vec<u8>>)> {
    file.seek(SeekFrom::Start(pos))?;
    let mut fixed = [0u8; 16];
    file.read_exact(&mut fixed)?;
    if fixed[0] != 0x8e || fixed[1] != 0xad || fixed[2] != 0xe8 {
        return Err(ApiError::invalid("RPM header 魔数错误"));
    }
    let nindex = u32::from_be_bytes([fixed[8], fixed[9], fixed[10], fixed[11]]) as u64;
    let hsize = u32::from_be_bytes([fixed[12], fixed[13], fixed[14], fixed[15]]) as u64;
    if nindex > 1_000_000 || hsize > 256 * 1024 * 1024 {
        return Err(ApiError::invalid("RPM header 尺寸异常"));
    }
    let data_start = pos + 16 + nindex * 16;
    let mut index_buf = vec![0u8; (nindex * 16) as usize];
    file.seek(SeekFrom::Start(pos + 16))?;
    file.read_exact(&mut index_buf)?;
    let mut data_buf = vec![0u8; hsize as usize];
    file.seek(SeekFrom::Start(data_start))?;
    file.read_exact(&mut data_buf)?;

    let mut tags: HashMap<u32, Vec<u8>> = HashMap::new();
    for i in 0..nindex as usize {
        let e = &index_buf[i * 16..i * 16 + 16];
        let tag = u32::from_be_bytes([e[0], e[1], e[2], e[3]]);
        let typ = u32::from_be_bytes([e[4], e[5], e[6], e[7]]);
        let off = u32::from_be_bytes([e[8], e[9], e[10], e[11]]) as usize;
        let count = u32::from_be_bytes([e[12], e[13], e[14], e[15]]) as usize;
        if off > data_buf.len() {
            continue;
        }
        let slice = match typ {
            6 => {
                // RPM_STRING_TYPE: one NUL-terminated string
                let mut end = off;
                while end < data_buf.len() && data_buf[end] != 0 {
                    end += 1;
                }
                data_buf[off..end].to_vec()
            }
            9 => {
                // RPM_STRING_ARRAY_TYPE
                let mut res = Vec::new();
                let mut cur = off;
                for _ in 0..count.min(1024) {
                    let mut end = cur;
                    while end < data_buf.len() && data_buf[end] != 0 {
                        end += 1;
                    }
                    if cur > off {
                        res.push(b'\n');
                    }
                    res.extend_from_slice(&data_buf[cur..end]);
                    cur = end.saturating_add(1);
                    if cur > data_buf.len() {
                        break;
                    }
                }
                res
            }
            _ => Vec::new(),
        };
        if !slice.is_empty() {
            tags.entry(tag).or_insert(slice);
        }
    }
    Ok((data_start + hsize, tags))
}

#[derive(Debug, Clone)]
pub struct RpmInfo {
    pub summary: String,
    pub payload_offset: u64,
    pub payload_codec: CodecKind,
}

fn sniff_codec_at(file: &mut File, off: u64) -> Option<CodecKind> {
    file.seek(SeekFrom::Start(off)).ok()?;
    let mut b = [0u8; 8];
    file.read_exact(&mut b).ok()?;
    if b.starts_with(&[0x1f, 0x8b]) {
        return Some(CodecKind::Gzip);
    }
    if b.starts_with(b"BZh") {
        return Some(CodecKind::Bzip2);
    }
    if b.starts_with(b"\xfd7zXZ\x00") {
        return Some(CodecKind::Xz);
    }
    if b.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
        return Some(CodecKind::Zstd);
    }
    if b.starts_with(b"070701") || b.starts_with(b"070707") || b.starts_with(b"070702") {
        return Some(CodecKind::None);
    }
    None
}

pub fn read_rpm_info(path: &Path) -> AppResult<RpmInfo> {
    let mut file = File::open(path)?;
    let total = file.metadata()?.len();
    let mut lead = [0u8; 96];
    file.read_exact(&mut lead)?;
    if lead[0..4] != [0xed, 0xab, 0xee, 0xdb] {
        return Err(ApiError::invalid("不是有效的 RPM 文件"));
    }
    let sig_end = parse_rpm_header_structure(&mut file, 96)?.0;
    let main_pos = (sig_end + 7) & !7;
    let (mut payload_off, main_tags) = parse_rpm_header_structure(&mut file, main_pos)?;

    let mut codec = sniff_codec_at(&mut file, payload_off);
    if codec.is_none() {
        // Fallback: scan up to 4 KiB after main header for payload signature
        for delta in 1..=4096u64 {
            if payload_off + delta >= total {
                break;
            }
            if let Some(c) = sniff_codec_at(&mut file, payload_off + delta) {
                payload_off += delta;
                codec = Some(c);
                break;
            }
        }
    }
    let codec = codec.ok_or_else(|| {
        ApiError::unsupported("RPM 负载使用了暂不支持的压缩格式（支持 gzip/bzip2/xz/zstd/未压缩 cpio）")
    })?;

    let get_tag = |t: u32| -> String {
        main_tags
            .get(&t)
            .map(|v| String::from_utf8_lossy(v).to_string())
            .unwrap_or_default()
    };
    let name = get_tag(1000);
    let ver = get_tag(1001);
    let rel = get_tag(1002);
    let arch = get_tag(1022);
    let summary = if !name.is_empty() {
        format!("RPM 包: {name}-{ver}-{rel}.{arch}")
    } else {
        "RPM 软件包".into()
    };

    Ok(RpmInfo {
        summary,
        payload_offset: payload_off,
        payload_codec: codec,
    })
}

pub fn read_rpm_entries(path: &Path, info: &RpmInfo) -> AppResult<Vec<CpioItem>> {
    let file = File::open(path)?;
    let total = file.metadata()?.len();
    let sub = SubReader::new(file, info.payload_offset, total.saturating_sub(info.payload_offset));
    let reader = wrap_decoder_box(info.payload_codec, Box::new(sub))?;
    let mut items = Vec::new();
    scan_cpio_stream(reader, |item, _r| {
        let clean = item
            .path
            .trim_start_matches("./")
            .trim_start_matches('/')
            .to_string();
        if !clean.is_empty() {
            items.push(CpioItem {
                path: clean,
                is_dir: item.is_dir,
                is_link: item.is_link,
                size: item.size,
                mtime: item.mtime,
                mode: item.mode,
            });
        }
        Ok(())
    })?;
    Ok(items)
}

/// Streams RPM CPIO payload entries, invoking `visit(path, size, mtime, reader)` for matching files.
pub fn scan_rpm_matching<F>(
    path: &Path,
    info: &RpmInfo,
    mut visit: F,
) -> AppResult<()>
where
    F: FnMut(&str, u64, i64, &mut dyn Read) -> AppResult<()>,
{
    let file = File::open(path)?;
    let total = file.metadata()?.len();
    let sub = SubReader::new(file, info.payload_offset, total.saturating_sub(info.payload_offset));
    let reader = wrap_decoder_box(info.payload_codec, Box::new(sub))?;
    scan_cpio_stream(reader, |item, r| {
        let clean = item
            .path
            .trim_start_matches("./")
            .trim_start_matches('/')
            .to_string();
        if item.is_link {
            return Ok(());
        }
        visit(&clean, item.size, item.mtime, r)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formats::cpio::CpioWriter;
    use flate2::write::GzEncoder;

    #[test]
    fn synthetic_rpm_with_gzip_cpio_payload() {
        let mut cpio = Vec::new();
        {
            let mut w = CpioWriter::new(&mut cpio);
            w.add_directory("usr/bin", 1700000000).unwrap();
            let data = b"#!/bin/sh\necho hello rpm\n";
            w.add_file("usr/bin/hello", data.len() as u64, 1700000001, &mut &data[..]).unwrap();
            w.finish().unwrap();
        }
        let mut gz = GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut gz, &cpio).unwrap();
        let gz_payload = gz.finish().unwrap();

        // Build minimal header with 1 string tag NAME=hello
        let name_str = b"hello\0";
        let nindex = 1u32;
        let mut hdr_data = name_str.to_vec();
        let hsize = hdr_data.len() as u32;
        let mut sig_hdr = Vec::new();
        sig_hdr.extend_from_slice(&[0x8e, 0xad, 0xe8, 1, 0, 0, 0, 0]);
        sig_hdr.extend_from_slice(&0u32.to_be_bytes());
        sig_hdr.extend_from_slice(&0u32.to_be_bytes());
        let _ = nindex;
        let _ = &mut hdr_data;

        let mut main_hdr = Vec::new();
        main_hdr.extend_from_slice(&[0x8e, 0xad, 0xe8, 1, 0, 0, 0, 0]);
        main_hdr.extend_from_slice(&1u32.to_be_bytes()); // nindex=1
        main_hdr.extend_from_slice(&hsize.to_be_bytes());
        main_hdr.extend_from_slice(&1000u32.to_be_bytes()); // NAME
        main_hdr.extend_from_slice(&6u32.to_be_bytes()); // STRING
        main_hdr.extend_from_slice(&0u32.to_be_bytes()); // offset
        main_hdr.extend_from_slice(&1u32.to_be_bytes()); // count
        main_hdr.extend_from_slice(name_str);

        let mut rpm = vec![0u8; 96];
        rpm[0..4].copy_from_slice(&[0xed, 0xab, 0xee, 0xdb]);
        rpm.extend_from_slice(&sig_hdr);
        while rpm.len() % 8 != 0 {
            rpm.push(0);
        }
        rpm.extend_from_slice(&main_hdr);
        rpm.extend_from_slice(&gz_payload);

        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("test.rpm");
        std::fs::write(&p, rpm).unwrap();
        let info = read_rpm_info(&p).unwrap();
        assert_eq!(info.summary, "RPM 包: hello--.");
        let entries = read_rpm_entries(&p, &info).unwrap();
        assert!(entries.iter().any(|e| e.path == "usr/bin/hello" && e.size == 25));
    }
}
