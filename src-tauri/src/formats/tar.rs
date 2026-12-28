//! Self-written POSIX TAR reader/writer (ustar, GNU longname 'L'/'K', PAX 'x'/'g', GNU base-256).

use crate::errors::{ApiError, AppResult};
use crate::util::decode_with_encoding;
use std::collections::HashMap;
use std::io::{self, Read, Write};

#[derive(Debug, Clone)]
pub struct TarItem {
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub mtime: i64,
    /// Exact byte offset of file data (meaningful for uncompressed random access).
    pub data_offset: u64,
    pub is_link: bool,
}

struct CountingReader<R: Read> {
    inner: R,
    pos: u64,
}

impl<R: Read> Read for CountingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.pos += n as u64;
        Ok(n)
    }
}

fn read_exact_or_eof<R: Read>(r: &mut R, buf: &mut [u8]) -> io::Result<usize> {
    let mut got = 0usize;
    while got < buf.len() {
        match r.read(&mut buf[got..]) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(got)
}

fn parse_num(field: &[u8]) -> u64 {
    if field.is_empty() {
        return 0;
    }
    if field[0] & 0x80 != 0 {
        // GNU base-256 binary encoding: clear marker bit, positive big-endian
        let mut val: u64 = (field[0] & 0x7f) as u64;
        for &b in &field[1..] {
            val = (val << 8) | (b as u64);
        }
        return val;
    }
    let s = std::str::from_utf8(field).unwrap_or("");
    let trimmed = s.trim_matches(|c: char| c == '\0' || c == ' ');
    if trimmed.is_empty() {
        return 0;
    }
    let neg = trimmed.starts_with('-');
    let digits = trimmed.trim_start_matches('-').trim_end_matches('.');
    let v = u64::from_str_radix(digits, 8).unwrap_or(0);
    if neg && v < (1 << 62) {
        (-(v as i64)) as u64
    } else {
        v
    }
}

fn parse_pax_records(data: &[u8]) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut pos = 0usize;
    while pos < data.len() {
        let mut sp = pos;
        while sp < data.len() && data[sp].is_ascii_digit() {
            sp += 1;
        }
        if sp == pos || sp >= data.len() || data[sp] != b' ' {
            break;
        }
        let len_str = std::str::from_utf8(&data[pos..sp]).unwrap_or("");
        let Ok(rec_len) = len_str.parse::<usize>() else {
            break;
        };
        if rec_len == 0 || pos + rec_len > data.len() {
            break;
        }
        let body = &data[sp + 1..pos + rec_len];
        if let Some(eq) = body.iter().position(|&b| b == b'=') {
            let key = String::from_utf8_lossy(&body[..eq]).to_string();
            let mut val = &body[eq + 1..];
            if val.last() == Some(&b'\n') {
                val = &val[..val.len() - 1];
            }
            map.insert(key, String::from_utf8_lossy(val).to_string());
        }
        pos += rec_len;
    }
    map
}

fn parse_pax_mtime(s: &str) -> Option<i64> {
    let neg = s.trim().starts_with('-');
    let whole = s.trim().trim_start_matches('-').split('.').next()?.parse::<i64>().ok()?;
    Some(if neg { -whole } else { whole })
}

fn verify_header(hdr: &[u8; 512]) -> AppResult<()> {
    // Verify header checksum (allow unsigned & signed sum variants)
    let stored = parse_num(&hdr[148..156]);
    let mut unsigned_sum = 0u64;
    let mut signed_sum: i64 = 0;
    for (i, &b) in hdr[..512].iter().enumerate() {
        let val = if (148..156).contains(&i) { 32u64 } else { b as u64 };
        unsigned_sum += val;
        signed_sum += if (148..156).contains(&i) {
            32
        } else {
            (b as i8) as i64
        };
    }
    let signed_sum_u = signed_sum.max(0) as u64;
    if stored != unsigned_sum && stored != signed_sum_u {
        return Err(ApiError::invalid("TAR 头校验和错误（文件可能损坏）"));
    }
    Ok(())
}

fn padded_size(size: u64) -> AppResult<u64> {
    size.checked_add((512 - size % 512) % 512)
        .ok_or_else(|| ApiError::invalid("TAR 条目长度超出范围"))
}

fn next_header(pos: u64, size: u64, len: u64) -> AppResult<u64> {
    let padded = padded_size(size)?;
    pos.checked_add(512).and_then(|start| start.checked_add(padded))
        .filter(|end| *end <= len)
        .ok_or_else(|| ApiError::invalid("TAR 条目数据不完整，文件可能已截断"))
}

fn metadata_buffer(size: u64, max: u64) -> AppResult<Vec<u8>> {
    if size > max {
        return Err(ApiError::invalid("TAR 扩展头长度超出范围"));
    }
    Ok(vec![0; size as usize])
}

/// Streams through a TAR stream calling `visit(item, reader)` for each regular/directory entry.
/// The visitor MUST consume or skip the entry payload before returning; any unread bytes up to
/// `item.size` are drained automatically so the stream stays aligned to 512-byte blocks.
pub fn scan_tar_stream<R: Read, F>(
    reader: R,
    encoding: &str,
    mut visit: F,
) -> AppResult<()>
where
    F: FnMut(&TarItem, &mut dyn Read) -> AppResult<()>,
{
    let mut r = CountingReader { inner: reader, pos: 0 };
    let mut next_long_name: Option<String> = None;
    let mut next_pax: HashMap<String, String> = HashMap::new();
    let mut global_pax: HashMap<String, String> = HashMap::new();

    loop {
        let mut hdr = [0u8; 512];
        let n = read_exact_or_eof(&mut r, &mut hdr)?;
        if n == 0 {
            break;
        }
        if n < 512 {
            return Err(ApiError::invalid("TAR 文件末尾存在不完整的数据块"));
        }
        if hdr.iter().all(|&b| b == 0) {
            break;
        }

        verify_header(&hdr)?;
        let typeflag = hdr[156] as char;
        let raw_size = parse_num(&hdr[124..136]);
        let raw_mtime = parse_num(&hdr[136..148]) as i64;

        match typeflag {
            'L' => {
                let mut buf = metadata_buffer(raw_size, 16 * 1024 * 1024)?;
                r.read_exact(&mut buf)?;
                let skip = (512 - (raw_size % 512)) % 512;
                let mut pad = [0u8; 512];
                r.read_exact(&mut pad[..skip as usize])?;
                while buf.last() == Some(&0) || buf.last() == Some(&b'\n') {
                    buf.pop();
                }
                next_long_name = Some(decode_with_encoding(&buf, encoding, false));
                continue;
            }
            'K' => {
                // Long link name: skip payload
                let total_skip = padded_size(raw_size)?;
                skip_stream(&mut r, total_skip)?;
                continue;
            }
            'x' | 'g' => {
                let mut buf = metadata_buffer(raw_size, 64 * 1024 * 1024)?;
                r.read_exact(&mut buf)?;
                let skip = (512 - (raw_size % 512)) % 512;
                let mut pad = [0u8; 512];
                r.read_exact(&mut pad[..skip as usize])?;
                let kv = parse_pax_records(&buf);
                if typeflag == 'g' {
                    for (k, v) in kv {
                        global_pax.insert(k, v);
                    }
                } else {
                    next_pax = kv;
                }
                continue;
            }
            _ => {}
        }

        let name_raw = field_bytes(&hdr[0..100]);
        let prefix_raw = if &hdr[257..263] == b"ustar\0" || hdr[257..262] == *b"ustar" {
            field_bytes(&hdr[345..500])
        } else {
            &[][..]
        };

        let mut path = if let Some(long) = next_long_name.take() {
            long
        } else {
            let n1 = decode_with_encoding(name_raw, encoding, false);
            if !prefix_raw.is_empty() {
                let p1 = decode_with_encoding(prefix_raw, encoding, false);
                format!("{p1}/{n1}")
            } else {
                n1
            }
        };

        let mut size = raw_size;
        let mut mtime = raw_mtime;
        for (k, v) in global_pax.iter().chain(next_pax.iter()) {
            match k.as_str() {
                "path" => path = v.clone(),
                "size" => {
                    if let Ok(s) = v.parse::<u64>() {
                        size = s;
                    }
                }
                "mtime" => {
                    if let Some(t) = parse_pax_mtime(v) {
                        mtime = t;
                    }
                }
                _ => {}
            }
        }
        next_pax.clear();

        let is_dir = typeflag == '5' || (path.ends_with('/') && typeflag != '1' && typeflag != '2');
        let is_link = typeflag == '1' || typeflag == '2';
        let clean_path = path.trim_end_matches('/').replace('\\', "/");
        if clean_path.is_empty() {
            let total_skip = padded_size(size)?;
            skip_stream(&mut r, total_skip)?;
            continue;
        }

        let item = TarItem {
            path: clean_path,
            is_dir,
            size: if is_dir || is_link { 0 } else { size },
            mtime,
            data_offset: r.pos,
            is_link,
        };
        let data_skip = size;
        let mut limited = LimitedEntryReader {
            inner: &mut r,
            remaining: data_skip,
        };
        visit(&item, &mut limited)?;
        let remaining = limited.remaining;
        drop(limited);
        if remaining > 0 {
            skip_stream(&mut r, remaining)?;
        }
        let pad = (512 - (data_skip % 512)) % 512;
        skip_stream(&mut r, pad)?;
    }

    Ok(())
}

/// Reads uncompressed TAR index using Seek to skip payload data in O(1) per entry.
pub fn read_tar_index_seekable(
    file: &mut std::fs::File,
    encoding: &str,
) -> AppResult<Vec<TarItem>> {
    use std::io::{Seek, SeekFrom};
    let mut items = Vec::new();
    let len = file.metadata()?.len();
    let mut pos: u64 = 0;
    let mut next_long_name: Option<String> = None;
    let mut next_pax: HashMap<String, String> = HashMap::new();
    let mut global_pax: HashMap<String, String> = HashMap::new();

    loop {
        let mut hdr = [0u8; 512];
        file.seek(SeekFrom::Start(pos))?;
        let n = read_exact_or_eof(file, &mut hdr)?;
        if n == 0 { break; }
        if n < 512 {
            return Err(ApiError::invalid("TAR 文件末尾存在不完整的数据块"));
        }
        if hdr.iter().all(|&b| b == 0) { break; }
        verify_header(&hdr)?;
        let typeflag = hdr[156] as char;
        let raw_size = parse_num(&hdr[124..136]);
        let raw_mtime = parse_num(&hdr[136..148]) as i64;

        match typeflag {
            'L' => {
                let mut buf = metadata_buffer(raw_size, 16 * 1024 * 1024)?;
                file.seek(SeekFrom::Start(pos + 512))?;
                file.read_exact(&mut buf)?;
                while buf.last() == Some(&0) || buf.last() == Some(&b'\n') {
                    buf.pop();
                }
                next_long_name = Some(decode_with_encoding(&buf, encoding, false));
                pos = next_header(pos, raw_size, len)?;
                continue;
            }
            'K' => {
                pos = next_header(pos, raw_size, len)?;
                continue;
            }
            'x' | 'g' => {
                let mut buf = metadata_buffer(raw_size, 64 * 1024 * 1024)?;
                file.seek(SeekFrom::Start(pos + 512))?;
                file.read_exact(&mut buf)?;
                let kv = parse_pax_records(&buf);
                if typeflag == 'g' {
                    for (k, v) in kv {
                        global_pax.insert(k, v);
                    }
                } else {
                    next_pax = kv;
                }
                pos = next_header(pos, raw_size, len)?;
                continue;
            }
            _ => {}
        }

        let name_raw = field_bytes(&hdr[0..100]);
        let prefix_raw = if hdr[257..262] == *b"ustar" {
            field_bytes(&hdr[345..500])
        } else {
            &[][..]
        };
        let mut path = if let Some(long) = next_long_name.take() {
            long
        } else {
            let n1 = decode_with_encoding(name_raw, encoding, false);
            if !prefix_raw.is_empty() {
                format!("{}/{}", decode_with_encoding(prefix_raw, encoding, false), n1)
            } else {
                n1
            }
        };
        let mut size = raw_size;
        let mut mtime = raw_mtime;
        for (k, v) in global_pax.iter().chain(next_pax.iter()) {
            match k.as_str() {
                "path" => path = v.clone(),
                "size" => {
                    if let Ok(s) = v.parse::<u64>() {
                        size = s;
                    }
                }
                "mtime" => {
                    if let Some(t) = parse_pax_mtime(v) {
                        mtime = t;
                    }
                }
                _ => {}
            }
        }
        next_pax.clear();
        let is_dir = typeflag == '5' || (path.ends_with('/') && typeflag != '1' && typeflag != '2');
        let is_link = typeflag == '1' || typeflag == '2';
        let clean_path = path.trim_end_matches('/').replace('\\', "/");
        if !clean_path.is_empty() {
            items.push(TarItem {
                path: clean_path,
                is_dir,
                size: if is_dir || is_link { 0 } else { size },
                mtime,
                data_offset: pos + 512,
                is_link,
            });
        }
        pos = next_header(pos, size, len)?;
    }
    Ok(items)
}

struct LimitedEntryReader<'a, R: Read> {
    inner: &'a mut R,
    remaining: u64,
}

impl<'a, R: Read> Read for LimitedEntryReader<'a, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.remaining == 0 || buf.is_empty() {
            return Ok(0);
        }
        let want = (self.remaining as usize).min(buf.len());
        let n = self.inner.read(&mut buf[..want])?;
        self.remaining -= n as u64;
        Ok(n)
    }
}

fn skip_stream<R: Read>(r: &mut R, mut n: u64) -> io::Result<()> {
    let mut buf = [0u8; 16384];
    while n > 0 {
        let want = n.min(buf.len() as u64) as usize;
        let got = read_exact_or_eof(r, &mut buf[..want])?;
        if got == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "TAR 数据提前结束"));
        }
        n -= got as u64;
    }
    Ok(())
}

fn field_bytes(field: &[u8]) -> &[u8] {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    &field[..end]
}

// ---------------- TAR Writer ----------------

pub struct TarWriter<W: Write> {
    out: W,
    finished: bool,
}

impl<W: Write> TarWriter<W> {
    pub fn new(out: W) -> Self {
        Self {
            out,
            finished: false,
        }
    }

    fn write_raw_header(&mut self, name_bytes: &[u8], size: u64, mtime: i64, typeflag: u8, mode: u32) -> io::Result<()> {
        let mut hdr = [0u8; 512];
        let copy_n = name_bytes.len().min(100);
        hdr[..copy_n].copy_from_slice(&name_bytes[..copy_n]);
        write_octal(&mut hdr[100..108], mode as u64);
        write_octal(&mut hdr[108..116], 0);
        write_octal(&mut hdr[116..124], 0);
        write_size(&mut hdr[124..136], size);
        write_octal_signed(&mut hdr[136..148], mtime.max(0) as u64);
        for b in &mut hdr[148..156] {
            *b = b' ';
        }
        hdr[156] = typeflag;
        hdr[257..263].copy_from_slice(b"ustar\0");
        hdr[263..265].copy_from_slice(b"00");
        hdr[265..269].copy_from_slice(b"root");
        hdr[297..301].copy_from_slice(b"root");
        let sum: u64 = hdr.iter().map(|&b| b as u64).sum();
        let chk = format!("{:06o}\0 ", sum);
        hdr[148..156].copy_from_slice(chk.as_bytes());
        self.out.write_all(&hdr)
    }

    fn write_entry_name(&mut self, name: &str, size: u64, mtime: i64, typeflag: u8, mode: u32) -> io::Result<()> {
        let bytes = name.as_bytes();
        if bytes.len() <= 100 {
            return self.write_raw_header(bytes, size, mtime, typeflag, mode);
        }
        // Try ustar prefix/name split at a '/'
        let nb_all = name.as_bytes();
        if let Some(slash) = nb_all[..nb_all.len().min(256)].iter().rposition(|&b| b == b'/') {
            let prefix = &name[..slash];
            let base = &name[slash + 1..];
            if prefix.len() <= 155 && base.len() <= 100 && base.len() > 0 {
                let mut hdr = [0u8; 512];
                hdr[..base.len()].copy_from_slice(base.as_bytes());
                write_octal(&mut hdr[100..108], mode as u64);
                write_octal(&mut hdr[108..116], 0);
                write_octal(&mut hdr[116..124], 0);
                write_size(&mut hdr[124..136], size);
                write_octal_signed(&mut hdr[136..148], mtime.max(0) as u64);
                for b in &mut hdr[148..156] {
                    *b = b' ';
                }
                hdr[156] = typeflag;
                hdr[257..263].copy_from_slice(b"ustar\0");
                hdr[263..265].copy_from_slice(b"00");
                hdr[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
                let sum: u64 = hdr.iter().map(|&b| b as u64).sum();
                hdr[148..156].copy_from_slice(format!("{:06o}\0 ", sum).as_bytes());
                self.out.write_all(&hdr)?;
                return Ok(());
            }
        }
        // GNU long name extension 'L'
        let mut ldata = Vec::with_capacity(bytes.len() + 1);
        ldata.extend_from_slice(bytes);
        ldata.push(0);
        self.write_raw_header(b"./@LongLink", ldata.len() as u64, mtime, b'L', 0o644)?;
        self.out.write_all(&ldata)?;
        let pad = (512 - (ldata.len() as u64 % 512)) % 512;
        if pad > 0 {
            self.out.write_all(&vec![0u8; pad as usize])?;
        }
        let short = name.rsplit('/').next().unwrap_or(name);
        let short_b = short.as_bytes();
        let use_b: &[u8] = if short_b.len() <= 100 {
            short_b
        } else {
            b"long-name.bin"
        };
        self.write_raw_header(use_b, size, mtime, typeflag, mode)
    }

    pub fn add_directory(&mut self, name: &str, mtime: i64) -> io::Result<()> {
        let clean = name.trim_matches('/').to_string();
        if clean.is_empty() {
            return Ok(());
        }
        let with_slash = format!("{clean}/");
        self.write_entry_name(&with_slash, 0, mtime, b'5', 0o755)
    }

    pub fn add_file<R: Read>(&mut self, name: &str, size: u64, mtime: i64, reader: &mut R) -> io::Result<u64> {
        let clean = name.trim_matches('/').replace('\\', "/");
        self.write_entry_name(&clean, size, mtime, b'0', 0o644)?;
        let copied = crate::util::copy_source(reader, &mut self.out, size)?;
        let pad = (512 - (size % 512)) % 512;
        if pad > 0 {
            self.out.write_all(&[0u8; 512][..pad as usize])?;
        }
        Ok(copied)
    }

    pub fn finish(mut self) -> io::Result<W> {
        if !self.finished {
            self.out.write_all(&[0u8; 1024])?;
            self.out.flush()?;
            self.finished = true;
        }
        Ok(self.out)
    }
}

fn write_octal(field: &mut [u8], val: u64) {
    let width = field.len();
    if width < 2 {
        return;
    }
    let s = format!("{:0width$o}", val, width = width - 1);
    let b = s.as_bytes();
    if b.len() >= width {
        // Fallback to base-256
        write_size(field, val);
        return;
    }
    field.fill(0);
    let start = (width - 1) - b.len();
    field[start..start + b.len()].copy_from_slice(b);
    field[width - 1] = 0;
}

fn write_octal_signed(field: &mut [u8], val: u64) {
    write_octal(field, val);
}

fn write_size(field: &mut [u8], val: u64) {
    let width = field.len();
    // Octal max for 12 bytes is 8GB - 1 (11 octal digits)
    if val < 0o77777777777u64 {
        write_octal(field, val);
    } else {
        // GNU base-256 positive
        field.fill(0);
        let mut v = val;
        for i in (1..width).rev() {
            field[i] = (v & 0xff) as u8;
            v >>= 8;
        }
        field[0] = 0x80 | ((v & 0x7f) as u8);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tar_roundtrip_long_chinese_names_and_large_file() {
        let mut buf = Vec::new();
        let long_name = format!("目录/{}", "中文文件名测试_".repeat(20) + "内容.txt");
        {
            let mut w = TarWriter::new(&mut buf);
            w.add_directory("目录", 1700000000).unwrap();
            let data = b"hello world pakpak self-written tar!";
            w.add_file(&long_name, data.len() as u64, 1700000123, &mut &data[..])
                .unwrap();
            w.add_file("short.txt", 3, 1700000200, &mut &b"abc"[..]).unwrap();
            w.finish().unwrap();
        }
        assert_eq!(buf.len() % 512, 0);
        let mut seen = Vec::new();
        scan_tar_stream(&buf[..], "auto", |item, r| {
            let mut content = Vec::new();
            r.read_to_end(&mut content)?;
            seen.push((item.path.clone(), item.mtime, content));
            Ok(())
        })
        .unwrap();
        assert_eq!(seen.len(), 3);
        assert!(seen.iter().any(|(p, _, c)| *p == long_name && c.starts_with(b"hello world")));
        assert!(seen.iter().any(|(p, _, c)| p == "short.txt" && c == b"abc"));
    }
}
