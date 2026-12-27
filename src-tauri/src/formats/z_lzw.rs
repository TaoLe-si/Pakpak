//! Self-contained Unix `compress` (.Z / LZC) LZW decoder and encoder written in pure Rust.
//!
//! Bit stream rules follow classic ncompress:
//! - 3-byte header: `1F 9D` + flags (low 5 bits = maxbits 9..16, bit 7 = block mode / CLEAR support).
//! - Codes packed LSB-first in groups of `n_bits` bytes (8 codes per group).
//! - Width changes and CLEAR resets align to the next `n_bits * 8` bit group boundary relative
//!   to the previous alignment point (`boff`).

use std::collections::HashMap;
use std::io::{self, Read, Write};

const MAGIC_1: u8 = 0x1f;
const MAGIC_2: u8 = 0x9d;
const BLOCK_MODE_FLAG: u8 = 0x80;
const INIT_BITS: u32 = 9;
const CLEAR_CODE: u32 = 256;

pub struct ZDecoder<R: Read> {
    inner: R,
    header_done: bool,
    src_eof: bool,
    stream_done: bool,
    block_mode: bool,
    maxbits: u32,
    maxmaxcode: u32,
    prefix: Vec<u32>,
    suffix: Vec<u8>,
    stack: Vec<u8>,
    win: Vec<u8>,
    win_start_bit: u64,
    phys_bit_pos: u64,
    bitpos: u64,
    boff: u64,
    n_bits: u32,
    maxcode: u32,
    free_ent: u32,
    oldcode: u32,
    finchar: u8,
    started: bool,
    out: Vec<u8>,
    out_pos: usize,
}

impl<R: Read> ZDecoder<R> {
    pub fn new(inner: R) -> Self {
        Self {
            inner,
            header_done: false,
            src_eof: false,
            stream_done: false,
            block_mode: true,
            maxbits: 16,
            maxmaxcode: 1 << 16,
            prefix: Vec::new(),
            suffix: Vec::new(),
            stack: Vec::with_capacity(70000),
            win: Vec::with_capacity(64 * 1024),
            win_start_bit: 0,
            phys_bit_pos: 0,
            bitpos: 0,
            boff: 0,
            n_bits: INIT_BITS,
            maxcode: (1 << INIT_BITS) - 1,
            free_ent: 257,
            oldcode: 0,
            finchar: 0,
            started: false,
            out: Vec::with_capacity(64 * 1024),
            out_pos: 0,
        }
    }

    fn init_header(&mut self) -> io::Result<()> {
        if self.header_done {
            return Ok(());
        }
        self.header_done = true;
        let mut hdr = [0u8; 3];
        match read_exact_or_eof(&mut self.inner, &mut hdr)? {
            0 => {
                self.src_eof = true;
                self.stream_done = true;
                return Ok(());
            }
            3 => {}
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "截断的 .Z 文件头",
                ));
            }
        }
        if hdr[0] != MAGIC_1 || hdr[1] != MAGIC_2 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                ".Z 魔数不正确 (期望 1F 9D)",
            ));
        }
        self.block_mode = (hdr[2] & BLOCK_MODE_FLAG) != 0;
        self.maxbits = (hdr[2] & 0x1f) as u32;
        if !(INIT_BITS..=16).contains(&self.maxbits) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                ".Z maxbits 超出合法范围 (9..16)",
            ));
        }
        self.maxmaxcode = 1u32 << self.maxbits;
        self.prefix = vec![0u32; self.maxmaxcode as usize];
        self.suffix = vec![0u8; self.maxmaxcode as usize];
        for (i, s) in self.suffix.iter_mut().enumerate().take(256) {
            *s = i as u8;
        }
        self.free_ent = if self.block_mode { 257 } else { 256 };
        Ok(())
    }

    fn available_bits(&self) -> u64 {
        (self.win_start_bit + (self.win.len() as u64) * 8).saturating_sub(self.bitpos)
    }

    fn discard_physical_bytes(&mut self, mut bytes: u64) -> io::Result<()> {
        let mut scratch = [0u8; 8192];
        while bytes > 0 {
            let take = (bytes as usize).min(scratch.len());
            let n = read_exact_or_eof(&mut self.inner, &mut scratch[..take])?;
            if n == 0 {
                self.src_eof = true;
                break;
            }
            self.phys_bit_pos += (n as u64) * 8;
            bytes -= n as u64;
        }
        Ok(())
    }

    fn ensure_bits(&mut self, need_bits: u32) -> io::Result<bool> {
        // If bitpos jumped (group alignment) past buffered window, drop and resync physical cursor.
        let cur_win_end_bit = self.win_start_bit + (self.win.len() as u64) * 8;
        if self.bitpos > cur_win_end_bit || self.bitpos < self.win_start_bit {
            let target_byte_bit = (self.bitpos / 8) * 8;
            let byte_now = self.win_start_bit + (self.win.len() as u64) * 8;
            self.win.clear();
            self.win_start_bit = target_byte_bit;
            self.phys_bit_pos = byte_now;
            if target_byte_bit >= self.phys_bit_pos {
                let skip = (target_byte_bit - self.phys_bit_pos) / 8;
                self.discard_physical_bytes(skip)?;
            }
        } else {
            // Compact consumed whole bytes before bitpos.
            let consumed_bytes = ((self.bitpos - self.win_start_bit) / 8) as usize;
            if consumed_bytes > 0 {
                self.win.drain(..consumed_bytes);
                self.win_start_bit += (consumed_bytes as u64) * 8;
            }
        }

        if self.src_eof {
            return Ok(self.available_bits() >= need_bits as u64);
        }

        let want_bit_end = self.bitpos + need_bits as u64;
        let need_total_bytes = (want_bit_end - self.win_start_bit + 7) / 8;
        let mut tmp = [0u8; 8192];
        while (self.win.len() as u64) < need_total_bytes {
            let have = self.win.len();
            let target = (need_total_bytes as usize).saturating_sub(have);
            let take = target.min(tmp.len());
            let n = self.inner.read(&mut tmp[..take])?;
            if n == 0 {
                self.src_eof = true;
                break;
            }
            self.win.extend_from_slice(&tmp[..n]);
            self.phys_bit_pos += (n as u64) * 8;
        }
        Ok(self.available_bits() >= need_bits as u64)
    }

    fn read_code_at_width(&mut self, width: u32) -> io::Result<Option<u32>> {
        if !self.ensure_bits(width)? {
            return Ok(None);
        }
        let byte_idx = ((self.bitpos - self.win_start_bit) / 8) as usize;
        let bit_shift = ((self.bitpos - self.win_start_bit) % 8) as u32;
        let mut word: u32 = 0;
        for i in 0..4usize {
            if let Some(&b) = self.win.get(byte_idx + i) {
                word |= (b as u32) << (i * 8);
            }
        }
        let code = (word >> bit_shift) & ((1u32 << width) - 1);
        self.bitpos += width as u64;
        Ok(Some(code))
    }

    fn align_group(&mut self) {
        let g = (self.n_bits as u64) * 8;
        let p = self.bitpos - 1;
        let rel = p.saturating_sub(self.boff);
        let pad = g - ((rel % g + g) % g);
        let new_bp = p + pad;
        self.boff = new_bp;
        self.bitpos = new_bp;
    }

    fn decode_one_entry(&mut self, raw_code: u32) -> io::Result<()> {
        if self.block_mode && raw_code == CLEAR_CODE {
            self.align_group();
            self.free_ent = 257;
            self.n_bits = INIT_BITS;
            self.maxcode = (1u32 << self.n_bits) - 1;
            match self.read_code_at_width(self.n_bits)? {
                Some(lit) if lit < 256 => {
                    self.oldcode = lit;
                    self.finchar = lit as u8;
                    self.out.push(lit as u8);
                }
                Some(_) => {
                    self.stream_done = true;
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        ".Z CLEAR 后的首个代码不是字面量",
                    ));
                }
                None => self.stream_done = true,
            }
            return Ok(());
        }

        let incode = raw_code;
        let mut code = raw_code;
        self.stack.clear();
        if code > self.free_ent {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(".Z 字典代码越界: code={code}, free_ent={}", self.free_ent),
            ));
        }
        if code == self.free_ent {
            self.stack.push(self.finchar);
            code = self.oldcode;
        }
        let mut guard = 0u32;
        while code >= 256 {
            if (code as usize) >= self.suffix.len() || guard > self.maxmaxcode {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    ".Z 字典链损坏",
                ));
            }
            self.stack.push(self.suffix[code as usize]);
            code = self.prefix[code as usize];
            guard += 1;
        }
        self.finchar = code as u8;
        self.stack.push(self.finchar);
        let first_char = code as u8;
        while let Some(b) = self.stack.pop() {
            self.out.push(b);
        }

        if self.free_ent < self.maxmaxcode {
            let idx = self.free_ent as usize;
            self.prefix[idx] = self.oldcode;
            self.suffix[idx] = first_char;
            self.free_ent += 1;
            if self.free_ent > self.maxcode && self.n_bits < self.maxbits {
                self.align_group();
                self.n_bits += 1;
                self.maxcode = if self.n_bits == self.maxbits {
                    self.maxmaxcode
                } else {
                    (1u32 << self.n_bits) - 1
                };
            }
        }
        self.oldcode = incode;
        Ok(())
    }

    fn produce_output(&mut self) -> io::Result<()> {
        self.init_header()?;
        self.out.clear();
        self.out_pos = 0;
        if self.stream_done {
            return Ok(());
        }
        if !self.started {
            match self.read_code_at_width(self.n_bits)? {
                Some(c) if c < 256 => {
                    self.oldcode = c;
                    self.finchar = c as u8;
                    self.out.push(c as u8);
                    self.started = true;
                    return Ok(());
                }
                Some(_) => {
                    self.stream_done = true;
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        ".Z 首个代码不是字面量",
                    ));
                }
                None => {
                    self.stream_done = true;
                    return Ok(());
                }
            }
        }
        while self.out.is_empty() && !self.stream_done {
            match self.read_code_at_width(self.n_bits)? {
                Some(code) => self.decode_one_entry(code)?,
                None => self.stream_done = true,
            }
        }
        Ok(())
    }
}

impl<R: Read> Read for ZDecoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        while self.out_pos >= self.out.len() {
            self.produce_output()?;
            if self.out.is_empty() {
                return Ok(0);
            }
        }
        let n = (self.out.len() - self.out_pos).min(buf.len());
        buf[..n].copy_from_slice(&self.out[self.out_pos..self.out_pos + n]);
        self.out_pos += n;
        Ok(n)
    }
}

fn read_exact_or_eof<R: Read>(r: &mut R, buf: &mut [u8]) -> io::Result<usize> {
    let mut got = 0;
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

struct BitWriter<W: Write> {
    out: W,
    pending: u64,
    pending_bits: u32,
    total_bits: u64,
    byte_buf: Vec<u8>,
}

impl<W: Write> BitWriter<W> {
    fn new(out: W) -> Self {
        Self {
            out,
            pending: 0,
            pending_bits: 0,
            total_bits: 0,
            byte_buf: Vec::with_capacity(64 * 1024),
        }
    }

    fn write_bits(&mut self, code: u32, n_bits: u32) {
        self.pending |= (code as u64) << self.pending_bits;
        self.pending_bits += n_bits;
        self.total_bits += n_bits as u64;
        while self.pending_bits >= 8 {
            self.byte_buf.push((self.pending & 0xff) as u8);
            self.pending >>= 8;
            self.pending_bits -= 8;
            if self.byte_buf.len() >= 65536 {
                let _ = self.out.write_all(&self.byte_buf);
                self.byte_buf.clear();
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.byte_buf.is_empty() {
            return Ok(());
        }
        self.out.write_all(&self.byte_buf)?;
        self.byte_buf.clear();
        Ok(())
    }
}

fn pad_to_bitpos<W: Write>(bw: &mut BitWriter<W>, target_bitpos: u64) {
    while bw.total_bits < target_bitpos {
        bw.write_bits(0, 1);
    }
    let _ = bw.flush();
}

/// Compresses a stream into Unix `.Z` (block-mode LZW) format.
/// Returns the number of uncompressed bytes read.
pub fn compress_z_stream<R: Read, W: Write>(
    mut reader: R,
    writer: W,
    maxbits: u32,
) -> io::Result<u64> {
    let maxbits = maxbits.clamp(9, 16);
    let flags = (maxbits as u8) | BLOCK_MODE_FLAG;
    let mut out = writer;
    out.write_all(&[MAGIC_1, MAGIC_2, flags])?;
    let mut bw = BitWriter::new(out);

    let maxmaxcode: u32 = 1u32 << maxbits;
    let mut dict: HashMap<u64, u32> = HashMap::with_capacity(32768);
    let mut n_bits = INIT_BITS;
    let mut maxcode = (1u32 << n_bits) - 1;
    let mut free_ent: u32 = 257; // FIRST
    let mut boff: u64 = 0;

    let align_group = |bitpos: u64, nbits: u32, boff_ref: &mut u64| -> u64 {
        let g = (nbits as u64) * 8;
        let p = bitpos - 1;
        let rel = p.saturating_sub(*boff_ref);
        let pad = g - ((rel % g + g) % g);
        let new_bp = p + pad;
        *boff_ref = new_bp;
        new_bp
    };

    let mut buf = [0u8; 64 * 1024];
    let mut w: Option<u32> = None;
    let mut total_read: u64 = 0;

    loop {
        let n = read_exact_or_eof(&mut reader, &mut buf)?;
        if n == 0 {
            break;
        }
        total_read += n as u64;
        for &byte in &buf[..n] {
            let b32 = byte as u32;
            match w {
                None => w = Some(b32),
                Some(wc) => {
                    let key = ((wc as u64) << 8) | (b32 as u64);
                    if let Some(&next_code) = dict.get(&key) {
                        w = Some(next_code);
                        continue;
                    }
                    // Miss: emit current phrase at current width.
                    bw.write_bits(wc, n_bits);
                    // At this exact bitpos, both sides have free_ent = 256 + k.
                    if free_ent < maxmaxcode {
                        if free_ent > maxcode && n_bits < maxbits {
                            let bp = align_group(bw.total_bits, n_bits, &mut boff);
                            pad_to_bitpos(&mut bw, bp);
                            n_bits += 1;
                            maxcode = if n_bits == maxbits {
                                maxmaxcode
                            } else {
                                (1u32 << n_bits) - 1
                            };
                        }
                        // Insert new phrase into dictionary slot free_ent, then advance free_ent.
                        dict.insert(key, free_ent);
                        free_ent += 1;
                    }
                    w = Some(b32);

                    // If table is now full, emit CLEAR and reset block.
                    if free_ent >= maxmaxcode {
                        bw.write_bits(CLEAR_CODE, n_bits);
                        let bp = align_group(bw.total_bits, n_bits, &mut boff);
                        pad_to_bitpos(&mut bw, bp);
                        dict.clear();
                        n_bits = INIT_BITS;
                        maxcode = (1u32 << n_bits) - 1;
                        free_ent = 257;
                        // `w` stays `Some(b32)` — next miss emits it as the post-CLEAR literal `lit`.
                    }
                }
            }
        }
    }

    if let Some(wc) = w {
        bw.write_bits(wc, n_bits);
    }
    if bw.pending_bits > 0 {
        bw.byte_buf.push((bw.pending & 0xff) as u8);
        bw.pending = 0;
        bw.pending_bits = 0;
    }
    bw.flush()?;
    bw.out.flush()?;
    Ok(total_read)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_real_ncompress_fixtures() {
        let cases = [("small", 20usize, 1240984639u32), ("rep", 540usize, 3245717738u32), ("binary", 65536usize, 2676293550u32), ("large", 1062255usize, 1536293104u32), ("large12", 1062255usize, 1536293104u32)];
        for (name, expected_len, expected_crc) in cases {
            let path = format!("{}/tests/fixtures/z/{}.Z", env!("CARGO_MANIFEST_DIR"), name);
            let f = std::fs::File::open(path).unwrap();
            let mut dec = ZDecoder::new(f);
            let mut out = Vec::new();
            dec.read_to_end(&mut out).unwrap();
            assert_eq!(out.len(), expected_len, "length mismatch for {}", name);
            assert_eq!(crc32fast::hash(&out), expected_crc, "crc mismatch for {}", name);
        }
    }

    #[test]
    fn roundtrip_lzw_with_width_growth_and_clear() {
        for maxbits in [12u32, 16u32] {
            let mut data = Vec::new();
            let mut state: u32 = 0x9e3779b9;
            for i in 0..500_000u32 {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                data.push(((state >> 24) as usize % (32 + (i % 200) as usize)) as u8);
            }
            let mut compressed = Vec::new();
            compress_z_stream(&data[..], &mut compressed, maxbits).unwrap();
            assert_eq!(&compressed[..3], &[0x1f, 0x9d, (maxbits as u8) | 0x80]);
            let mut back = Vec::new();
            ZDecoder::new(&compressed[..]).read_to_end(&mut back).unwrap();
            assert_eq!(back, data);
        }
    }

    #[test]
    fn non_block_lzc_known_vector() {
        let bytes = [0x1f, 0x9d, 0x10, 0x41, 0x84, 0x00];
        let mut out = Vec::new();
        ZDecoder::new(&bytes[..]).read_to_end(&mut out).unwrap();
        assert_eq!(out, b"AB");
    }
}
