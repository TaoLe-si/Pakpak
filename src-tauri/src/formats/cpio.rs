//! Self-written CPIO reader/writer supporting `newc` (070701), `crc` (070702) and `odc` (070707 ASCII).

use crate::errors::{ApiError, AppResult};
use std::io::{self, Read, Write};

#[derive(Debug, Clone)]
pub struct CpioItem {
    pub path: String,
    pub is_dir: bool,
    pub is_link: bool,
    pub size: u64,
    pub mtime: i64,
    pub mode: u32,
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

fn hex_field(f: &[u8]) -> AppResult<u64> {
    let s = std::str::from_utf8(f).unwrap_or("").trim();
    u64::from_str_radix(s, 16).map_err(|_| ApiError::invalid("CPIO newc 十六进制字段损坏"))
}

fn oct_field(f: &[u8]) -> AppResult<u64> {
    let s = std::str::from_utf8(f).unwrap_or("").trim_matches('\0').trim();
    if s.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(s, 8).map_err(|_| ApiError::invalid("CPIO odc 八进制字段损坏"))
}

struct LimitedReader<'a, R: Read> {
    inner: &'a mut R,
    remaining: u64,
}

impl<'a, R: Read> Read for LimitedReader<'a, R> {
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

fn skip_exact<R: Read>(r: &mut R, mut n: u64) -> AppResult<()> {
    let mut buf = [0u8; 16384];
    while n > 0 {
        let want = n.min(buf.len() as u64) as usize;
        let got = read_exact_or_eof(r, &mut buf[..want])?;
        if got == 0 {
            return Err(ApiError::invalid("CPIO 数据提前结束"));
        }
        n -= got as u64;
    }
    Ok(())
}

/// Streams entries in a CPIO stream. Unread payload bytes after `visit` are skipped automatically.
pub fn scan_cpio_stream<R: Read, F>(mut reader: R, mut visit: F) -> AppResult<()>
where
    F: FnMut(&CpioItem, &mut dyn Read) -> AppResult<()>,
{
    loop {
        let mut hdr = [0u8; 110];
        let n = read_exact_or_eof(&mut reader, &mut hdr[..6])?;
        if n == 0 {
            break;
        }
        if n < 6 {
            return Err(ApiError::invalid("CPIO 尾部不完整"));
        }
        let magic = std::str::from_utf8(&hdr[..6]).unwrap_or("");
        if magic != "070701" && magic != "070702" && magic != "070707" {
            // RPM or concatenated initramfs may have padding zeros between concatenated cpio archives:
            if hdr[..6].iter().all(|&b| b == 0) {
                continue;
            }
            return Err(ApiError::invalid(format!(
                "不支持的 CPIO 魔数: {magic}（支持 newc / crc / odc）"
            )));
        }

        let (filesize, namesize, mtime, mode, hdr_pad, data_align) = if magic == "070707" {
            read_exact_or_eof(&mut reader, &mut hdr[6..76])?;
            let mode = oct_field(&hdr[18..24])?;
            let mtime = oct_field(&hdr[48..59])?;
            let namesize = oct_field(&hdr[59..65])?;
            let filesize = oct_field(&hdr[65..76])?;
            (filesize, namesize, mtime, mode, 0u64, false)
        } else {
            read_exact_or_eof(&mut reader, &mut hdr[6..110])?;
            let mode = hex_field(&hdr[14..22])?;
            let mtime = hex_field(&hdr[46..54])?;
            let filesize = hex_field(&hdr[54..62])?;
            let namesize = hex_field(&hdr[94..102])?;
            let hdr_pad = (4 - ((110 + namesize) % 4)) % 4;
            (filesize, namesize, mtime, mode, hdr_pad, true)
        };

        if namesize == 0 || namesize > 16 * 1024 * 1024 {
            return Err(ApiError::invalid("CPIO namesize 字段异常"));
        }
        let mut name_bytes = vec![0u8; namesize as usize];
        let got = read_exact_or_eof(&mut reader, &mut name_bytes)?;
        if got < name_bytes.len() {
            return Err(ApiError::invalid("CPIO 文件名截断"));
        }
        skip_exact(&mut reader, hdr_pad)?;
        while name_bytes.last() == Some(&0) {
            name_bytes.pop();
        }
        let path = String::from_utf8_lossy(&name_bytes).replace('\\', "/");
        if path == "TRAILER!!!" {
            // Skip trailer payload if any
            skip_exact(&mut reader, filesize)?;
            break;
        }

        let ftype = mode & 0o170000;
        let is_dir = ftype == 0o040000 || path.ends_with('/');
        let is_link = ftype == 0o120000;
        let item = CpioItem {
            path: path.trim_end_matches('/').to_string(),
            is_dir,
            is_link,
            size: if is_dir || is_link { 0 } else { filesize },
            mtime: mtime as i64,
            mode: mode as u32,
        };

        let data_pad = if data_align {
            (4 - (filesize % 4)) % 4
        } else {
            0
        };
        let mut lr = LimitedReader {
            inner: &mut reader,
            remaining: if is_dir { 0 } else { filesize },
        };
        if is_dir {
            visit(&item, &mut lr)?;
        } else {
            visit(&item, &mut lr)?;
        }
        let rem = lr.remaining;
        drop(lr);
        if rem > 0 {
            skip_exact(&mut reader, rem)?;
        }
        skip_exact(&mut reader, data_pad)?;
    }
    Ok(())
}

pub struct CpioWriter<W: Write> {
    out: W,
    ino: u32,
    finished: bool,
}

impl<W: Write> CpioWriter<W> {
    pub fn new(out: W) -> Self {
        Self {
            out,
            ino: 1,
            finished: false,
        }
    }

    fn write_entry<R: Read>(&mut self, name: &str, mode: u32, size: u64, mtime: i64, reader: Option<&mut R>) -> io::Result<()> {
        let clean = name.replace('\\', "/");
        let clean = clean.trim_matches('/');
        if clean.is_empty() {
            return Ok(());
        }
        let mut nb = clean.as_bytes().to_vec();
        nb.push(0);
        let namesize = nb.len();
        let hdr_str = format!(
            "070701{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}",
            self.ino,
            mode,
            0, 0,
            1,
            mtime.max(0) as u64,
            size,
            0, 0, 0, 0,
            namesize,
            0
        );
        self.ino = self.ino.wrapping_add(1);
        self.out.write_all(hdr_str.as_bytes())?;
        self.out.write_all(&nb)?;
        let pad1 = (4 - ((110 + namesize) % 4)) % 4;
        if pad1 > 0 {
            self.out.write_all(&[0u8; 4][..pad1 as usize])?;
        }
        if let Some(r) = reader {
            let mut copied = 0u64;
            let mut limited = r.take(size);
            copied += io::copy(&mut limited, &mut self.out)?;
            if copied < size {
                let zeros = vec![0u8; (size - copied).min(1024 * 1024) as usize];
                let mut rem = size - copied;
                while rem > 0 {
                    let c = rem.min(zeros.len() as u64) as usize;
                    self.out.write_all(&zeros[..c])?;
                    rem -= c as u64;
                }
            }
        }
        let pad2 = (4 - (size % 4)) % 4;
        if pad2 > 0 {
            self.out.write_all(&[0u8; 4][..pad2 as usize])?;
        }
        Ok(())
    }

    pub fn add_file<R: Read>(&mut self, name: &str, size: u64, mtime: i64, reader: &mut R) -> io::Result<()> {
        self.write_entry(name, 0o100644, size, mtime, Some(reader))
    }

    pub fn add_directory(&mut self, name: &str, mtime: i64) -> io::Result<()> {
        if name.trim_matches('/').is_empty() {
            return Ok(());
        }
        self.write_entry(name, 0o040755, 0, mtime, None::<&mut &[u8]>)
    }

    pub fn finish(mut self) -> io::Result<W> {
        if !self.finished {
            self.write_entry("TRAILER!!!", 0, 0, 0, None::<&mut &[u8]>)?;
            self.out.flush()?;
            self.finished = true;
        }
        Ok(self.out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpio_newc_roundtrip() {
        let mut buf = Vec::new();
        {
            let mut w = CpioWriter::new(&mut buf);
            w.add_directory("usr/bin", 1700000000).unwrap();
            let d1 = b"binary payload 12345";
            w.add_file("usr/bin/tool", d1.len() as u64, 1700000001, &mut &d1[..]).unwrap();
            let d2 = b"x";
            w.add_file("odd-size.txt", d2.len() as u64, 1700000002, &mut &d2[..]).unwrap();
            w.finish().unwrap();
        }
        assert_eq!(buf.len() % 4, 0);
        let mut seen = Vec::new();
        scan_cpio_stream(&buf[..], |item, r| {
            let mut data = Vec::new();
            r.read_to_end(&mut data)?;
            seen.push((item.path.clone(), item.is_dir, data));
            Ok(())
        })
        .unwrap();
        assert_eq!(seen.len(), 3);
        assert_eq!(seen[1].0, "usr/bin/tool");
        assert_eq!(seen[1].2, b"binary payload 12345");
        assert_eq!(seen[2].0, "odd-size.txt");
        assert_eq!(seen[2].2, b"x");
    }
}
