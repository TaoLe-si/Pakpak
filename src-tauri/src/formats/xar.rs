//! Self-written XAR (eXtensible ARchive) reader with a compact XML TOC parser.
//! Supports raw, zlib/gzip deflate, bzip2 and lzma heap blobs and nested `<file>` trees.

use crate::codecs::{wrap_decoder_box, CodecKind};
use crate::errors::{ApiError, AppResult};
use crate::formats::write_stream_entry;
use crate::types::EntryInfo;
use crate::util::{SubReader, ProgressReporter};
use chrono::DateTime;
use flate2::read::ZlibDecoder;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

#[derive(Debug, Clone)]
pub struct XarItem {
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub packed_size: u64,
    pub mtime: i64,
    pub encoding: String,
    pub offset_in_heap: u64,
}

#[derive(Debug, Clone)]
pub struct XmlNode {
    pub name: String,
    pub text: String,
    pub attrs: HashMap<String, String>,
    pub children: Vec<XmlNode>,
}

impl XmlNode {
    fn child(&self, name: &str) -> Option<&XmlNode> {
        self.children.iter().find(|c| c.name == name)
    }
    fn child_text(&self, name: &str) -> String {
        self.child(name).map(|c| c.text.trim().to_string()).unwrap_or_default()
    }
}

fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 1..];
        if let Some(end) = after.find(';') {
            let ent = &after[..end];
            let decoded = match ent {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => {
                    if let Some(hex) = ent.strip_prefix("#x").or_else(|| ent.strip_prefix("#X")) {
                        u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                    } else if let Some(dec) = ent.strip_prefix('#') {
                        dec.parse::<u32>().ok().and_then(char::from_u32)
                    } else {
                        None
                    }
                }
            };
            if let Some(ch) = decoded {
                out.push(ch);
                rest = &after[end + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

struct XmlParser<'a> {
    s: &'a [u8],
    pos: usize,
}

impl<'a> XmlParser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.s.len() && (self.s[self.pos] as char).is_whitespace() {
            self.pos += 1;
        }
    }

    fn skip_misc(&mut self) {
        loop {
            self.skip_ws();
            if self.s[self.pos..].starts_with(b"<?") {
                if let Some(p) = find_sub(&self.s[self.pos..], b"?>") {
                    self.pos += p + 2;
                } else {
                    self.pos = self.s.len();
                    return;
                }
            } else if self.s[self.pos..].starts_with(b"<!--") {
                if let Some(p) = find_sub(&self.s[self.pos..], b"-->") {
                    self.pos += p + 3;
                } else {
                    self.pos = self.s.len();
                    return;
                }
            } else if self.s[self.pos..].starts_with(b"<!") {
                if let Some(p) = self.s[self.pos..].iter().position(|&b| b == b'>') {
                    self.pos += p + 1;
                } else {
                    self.pos = self.s.len();
                    return;
                }
            } else {
                break;
            }
        }
    }

    fn parse_element(&mut self, depth: usize) -> AppResult<XmlNode> {
        if depth > 256 {
            return Err(ApiError::invalid("XAR XML 嵌套过深"));
        }
        self.skip_misc();
        if self.pos >= self.s.len() || self.s[self.pos] != b'<' {
            return Err(ApiError::invalid("XAR XML 期望元素开始标签"));
        }
        self.pos += 1; // '<'
        let name_start = self.pos;
        while self.pos < self.s.len() {
            let c = self.s[self.pos] as char;
            if c.is_whitespace() || c == '/' || c == '>' {
                break;
            }
            self.pos += 1;
        }
        let name = String::from_utf8_lossy(&self.s[name_start..self.pos]).to_string();
        let mut attrs = HashMap::new();
        let mut self_closing = false;
        loop {
            self.skip_ws();
            if self.pos >= self.s.len() {
                break;
            }
            if self.s[self.pos] == b'/' {
                self_closing = true;
                self.pos += 1;
                continue;
            }
            if self.s[self.pos] == b'>' {
                self.pos += 1;
                break;
            }
            let k_start = self.pos;
            while self.pos < self.s.len()
                && !(self.s[self.pos] as char).is_whitespace()
                && self.s[self.pos] != b'='
                && self.s[self.pos] != b'>'
            {
                self.pos += 1;
            }
            let key = String::from_utf8_lossy(&self.s[k_start..self.pos]).to_string();
            self.skip_ws();
            let mut val = String::new();
            if self.pos < self.s.len() && self.s[self.pos] == b'=' {
                self.pos += 1;
                self.skip_ws();
                if self.pos < self.s.len() {
                    let q = self.s[self.pos];
                    self.pos += 1;
                    let v_start = self.pos;
                    while self.pos < self.s.len() && self.s[self.pos] != q {
                        self.pos += 1;
                    }
                    val = decode_entities(&String::from_utf8_lossy(&self.s[v_start..self.pos]));
                    if self.pos < self.s.len() {
                        self.pos += 1;
                    }
                }
            }
            if !key.is_empty() {
                attrs.insert(key, val);
            }
        }

        let mut children = Vec::new();
        let mut text_buf = Vec::new();
        if !self_closing {
            loop {
                if self.pos >= self.s.len() {
                    break;
                }
                if self.s[self.pos..].starts_with(b"</") {
                    if let Some(p) = self.s[self.pos..].iter().position(|&b| b == b'>') {
                        self.pos += p + 1;
                    } else {
                        self.pos = self.s.len();
                    }
                    break;
                }
                if self.s[self.pos..].starts_with(b"<!--") || self.s[self.pos..].starts_with(b"<![CDATA[") {
                    if self.s[self.pos..].starts_with(b"<![CDATA[") {
                        if let Some(p) = find_sub(&self.s[self.pos + 9..], b"]]>") {
                            text_buf.extend_from_slice(&self.s[self.pos + 9..self.pos + 9 + p]);
                            self.pos += 9 + p + 3;
                            continue;
                        }
                    }
                    self.skip_misc();
                    continue;
                }
                if self.s[self.pos] == b'<' {
                    children.push(self.parse_element(depth + 1)?);
                } else {
                    text_buf.push(self.s[self.pos]);
                    self.pos += 1;
                }
            }
        }
        let text = decode_entities(&String::from_utf8_lossy(&text_buf));
        Ok(XmlNode {
            name,
            text,
            attrs,
            children,
        })
    }
}

fn find_sub(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn parse_mtime_iso(s: &str) -> i64 {
    if s.is_empty() {
        return 0;
    }
    DateTime::parse_from_rfc3339(s)
        .map(|dt| dt.timestamp())
        .unwrap_or(0)
}

pub fn read_xar_index(path: &Path) -> AppResult<(Vec<XarItem>, String)> {
    let mut f = File::open(path)?;
    let mut hdr = [0u8; 28];
    f.read_exact(&mut hdr)?;
    if &hdr[..4] != b"xar!" {
        return Err(ApiError::invalid("不是 XAR 归档"));
    }
    let header_size = u16::from_be_bytes([hdr[4], hdr[5]]) as u64;
    let toc_comp_len = u64::from_be_bytes(hdr[8..16].try_into().unwrap());
    if toc_comp_len > 512 * 1024 * 1024 || header_size < 28 {
        return Err(ApiError::invalid("XAR TOC 尺寸异常"));
    }
    f.seek(SeekFrom::Start(header_size))?;
    let mut toc_comp = vec![0u8; toc_comp_len as usize];
    f.read_exact(&mut toc_comp)?;
    let mut zlib = ZlibDecoder::new(&toc_comp[..]);
    let mut toc_xml = Vec::new();
    zlib.read_to_end(&mut toc_xml)?;

    let mut parser = XmlParser {
        s: &toc_xml,
        pos: 0,
    };
    let root = parser.parse_element(0)?;
    let toc = root
        .child("toc")
        .ok_or_else(|| ApiError::invalid("XAR TOC 中缺少 <toc> 元素"))?;

    let heap_start = header_size + toc_comp_len;
    let mut items = Vec::new();
    let mut cursor: u64 = 0;

    fn walk_files(
        node: &XmlNode,
        prefix: &str,
        cursor: &mut u64,
        out: &mut Vec<XarItem>,
        depth: usize,
    ) {
        if depth > 128 {
            return;
        }
        for child in &node.children {
            if child.name != "file" {
                continue;
            }
            let name = child.child_text("name");
            if name.is_empty() || name.contains('/') || name == "." || name == ".." {
                continue;
            }
            let ftype = child.child_text("type");
            let is_dir = ftype == "directory";
            let is_symlink = ftype == "symlink" || ftype == "link";
            let path = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            let mtime = parse_mtime_iso(&child.child_text("mtime"));

            if is_dir {
                out.push(XarItem {
                    path: path.clone(),
                    is_dir: true,
                    size: 0,
                    packed_size: 0,
                    mtime,
                    encoding: String::new(),
                    offset_in_heap: 0,
                });
                walk_files(child, &path, cursor, out, depth + 1);
            } else if !is_symlink {
                // Main data stream (<data>), ignore <ea> streams
                let data_node = child.child("data");
                if let Some(dn) = data_node {
                    let size = dn
                        .child_text("size")
                        .parse::<u64>()
                        .unwrap_or_else(|_| dn.child_text("length").parse::<u64>().unwrap_or(0));
                    let packed = dn
                        .child_text("length")
                        .parse::<u64>()
                        .unwrap_or(size);
                    let off = dn
                        .child_text("offset")
                        .parse::<u64>()
                        .unwrap_or(*cursor);
                    let encoding = dn
                        .child("encoding")
                        .and_then(|e| e.attrs.get("style").cloned())
                        .unwrap_or_default();
                    if off + packed > *cursor {
                        *cursor = off + packed;
                    }
                    out.push(XarItem {
                        path,
                        is_dir: false,
                        size,
                        packed_size: packed,
                        mtime,
                        encoding,
                        offset_in_heap: off,
                    });
                } else {
                    walk_files(child, &path, cursor, out, depth + 1);
                }
            }
        }
    }

    // Stash heap_start inside a special 0-size marker? Better store in item offsets directly:
    walk_files(toc, "", &mut cursor, &mut items, 0);
    // Convert offset_in_heap to absolute file offset so callers needn't recompute
    for it in &mut items {
        it.offset_in_heap += heap_start;
    }

    Ok((items, format!("XAR 归档（{heap_start} 字节头+TOC 区）")))
}

fn make_blob_reader(f: File, abs_off: u64, packed_len: u64, encoding: &str) -> AppResult<Box<dyn Read>> {
    // Sniff first 2 bytes to distinguish gzip/zlib/raw deflate reliably
    let sub = SubReader::new(f, abs_off, packed_len);
    match encoding {
        "application/x-gzip" | "application/gzip" | "application/x-deflate" => {
            // Peek header inside a small prefix buffer? SubReader<File> implements Seek; seek(0) resets it.
            let mut s = sub;
            let mut h = [0u8; 2];
            let n = s.read(&mut h).unwrap_or(0);
            s.seek(SeekFrom::Start(0))?;
            if n == 2 && h == [0x1f, 0x8b] {
                Ok(Box::new(flate2::read::MultiGzDecoder::new(s)))
            } else if n == 2 && (h[0] & 0x0f) == 8 && (u16::from_be_bytes(h) % 31) == 0 {
                Ok(Box::new(ZlibDecoder::new(s)))
            } else {
                Ok(Box::new(flate2::read::DeflateDecoder::new(s)))
            }
        }
        "application/x-bzip2" => Ok(Box::new(bzip2::read::BzDecoder::new(sub))),
        "application/x-lzma" => wrap_decoder_box(CodecKind::Lzma, Box::new(sub)),
        _ => Ok(Box::new(sub)),
    }
}

pub fn extract_xar_matching<F>(
    path: &Path,
    items: &[XarItem],
    mut want: F,
    dest_root: &Path,
    overwrite_mode: &str,
    reporter: &ProgressReporter,
) -> AppResult<(usize, u64)>
where
    F: FnMut(&str) -> bool,
{
    let start_files = reporter
        .written_files
        .load(std::sync::atomic::Ordering::Relaxed);
    let base_processed = reporter.processed();
    for it in items {
        if it.is_dir {
            continue;
        }
        if !want(&it.path) {
            continue;
        }
        reporter.check_cancel()?;
        let f = File::open(path)?;
        let mut r = make_blob_reader(f, it.offset_in_heap, it.packed_size, &it.encoding)?;
        let _ = write_stream_entry(
            &mut *r,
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
    Ok((files, reporter.processed() - base_processed))
}

pub fn read_xar_item_bytes(path: &Path, item: &XarItem, max_bytes: u64) -> AppResult<Vec<u8>> {
    let f = File::open(path)?;
    let mut r = make_blob_reader(f, item.offset_in_heap, item.packed_size, &item.encoding)?;
    let mut buf = Vec::with_capacity(item.size.min(max_bytes) as usize);
    let mut take = r.by_ref().take(max_bytes + 1);
    take.read_to_end(&mut buf)?;
    if buf.len() as u64 > max_bytes {
        buf.truncate(max_bytes as usize);
    }
    Ok(buf)
}

pub fn xar_items_to_entry_info(items: &[XarItem]) -> Vec<EntryInfo> {
    items
        .iter()
        .map(|it| EntryInfo {
            id: 0,
            path: it.path.clone(),
            name: it.path.rsplit('/').next().unwrap_or(&it.path).to_string(),
            is_dir: it.is_dir,
            size: it.size,
            packed_size: it.packed_size,
            modified: crate::util::format_timestamp(it.mtime),
            modified_ts: it.mtime,
            encrypted: false,
            method: if it.encoding.is_empty() { "Store".into() } else { it.encoding.clone() },
            crc32: String::new(),
            is_hidden: crate::util::is_hidden_name(it.path.rsplit('/').next().unwrap_or("")),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use std::io::Write;

    #[test]
    fn xar_roundtrip_synthetic() {
        // Blob 0 raw "hello world" (11 bytes), blob 1 gzip compressed text
        let b0 = b"hello world";
        let mut ge = GzEncoder::new(Vec::new(), flate2::Compression::default());
        let b1_raw = b"nested gzip blob content for pakpak!";
        ge.write_all(b1_raw).unwrap();
        let b1_gz = ge.finish().unwrap();
        let mut heap = Vec::new();
        // Put 2 dummy checksum bytes first to test non-zero offset handling
        heap.extend_from_slice(&[0xaa, 0xbb]);
        heap.extend_from_slice(b0);
        heap.extend_from_slice(&b1_gz);

        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<xar><toc>
<file><name>dir&amp;sub</name><type>directory</type></file>
</toc></xar>"#,
        );
        // Real XAR nests child files inside parent <file> and omits unneeded close of self-closing <encoding>
        let xml = r#"<?xml version="1.0"?><xar><toc>
<file><name>docs</name><type>directory</type>
  <file><name>a &amp; b.txt</name><type>file</type><data><size>11</size><length>11</length><offset>2</offset></data></file>
  <file><name>g.txt</name><type>file</type><data><size>34</size><length>L1</length><offset>13</offset><encoding style="application/x-gzip"/></data></file>
</file>
</toc></xar>"#
            .replace("L1", &b1_gz.len().to_string())
            .replace("34", &b1_raw.len().to_string());
        let _ = xml;
        let xml = r#"<?xml version="1.0"?><xar><toc>
<file><name>docs</name><type>directory</type>
  <file><name>a &amp; b.txt</name><type>file</type><data><size>11</size><length>11</length><offset>2</offset></data></file>
  <file><name>g.txt</name><type>file</type><data><size>SZ2</size><length>L1</length><offset>13</offset><encoding style="application/x-gzip"/></data></file>
</file>
</toc></xar>"#
            .replace("SZ2", &b1_raw.len().to_string())
            .replace("L1", &b1_gz.len().to_string());

        let mut zenc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        zenc.write_all(xml.as_bytes()).unwrap();
        let toc_z = zenc.finish().unwrap();

        let mut xar = Vec::new();
        xar.extend_from_slice(b"xar!");
        xar.extend_from_slice(&28u16.to_be_bytes());
        xar.extend_from_slice(&1u16.to_be_bytes());
        xar.extend_from_slice(&(toc_z.len() as u64).to_be_bytes());
        xar.extend_from_slice(&(xml.len() as u64).to_be_bytes());
        xar.extend_from_slice(&1u32.to_be_bytes());
        xar.extend_from_slice(&toc_z);
        xar.extend_from_slice(&heap);

        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("sample.xar");
        std::fs::write(&p, xar).unwrap();
        let (items, _) = read_xar_index(&p).unwrap();
        assert_eq!(items.len(), 3);
        let outdir = dir.path().join("out");
        let rep = ProgressReporter::for_test("x", "extract", 45, std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)));
        extract_xar_matching(&p, &items, |_| true, &outdir, "overwrite", &rep).unwrap();
        assert_eq!(std::fs::read(outdir.join("docs/a & b.txt")).unwrap(), b0);
        assert_eq!(std::fs::read(outdir.join("docs/g.txt")).unwrap(), b1_raw);
    }
}
