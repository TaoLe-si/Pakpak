use crate::errors::{ApiError, AppResult};
use crate::formats::z_lzw::{compress_z_stream, ZDecoder};
use flate2::Compression;
use lzma_rust2::{
    LzipOptions, LzipReader, LzipWriter, LzmaOptions, LzmaReader, LzmaWriter, XzOptions, XzReader,
    XzWriter,
};
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::thread::JoinHandle;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodecKind {
    None,
    Gzip,
    Bzip2,
    Xz,
    Zstd,
    Lzma,
    Lzip,
    Lz4,
    Brotli,
    UnixZ,
}

impl CodecKind {
    pub fn id(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Gzip => "gz",
            Self::Bzip2 => "bz2",
            Self::Xz => "xz",
            Self::Zstd => "zst",
            Self::Lzma => "lzma",
            Self::Lzip => "lz",
            Self::Lz4 => "lz4",
            Self::Brotli => "br",
            Self::UnixZ => "z",
        }
    }

    pub fn display_short(&self) -> &'static str {
        match self {
            Self::None => "TAR",
            Self::Gzip => "GZ",
            Self::Bzip2 => "BZ2",
            Self::Xz => "XZ",
            Self::Zstd => "ZST",
            Self::Lzma => "LZMA",
            Self::Lzip => "LZ",
            Self::Lz4 => "LZ4",
            Self::Brotli => "BR",
            Self::UnixZ => "Z",
        }
    }

    pub fn display_name(&self) -> String {
        match self {
            Self::None => "未压缩流".into(),
            Self::Gzip => "GZIP".into(),
            Self::Bzip2 => "BZIP2".into(),
            Self::Xz => "XZ / LZMA2".into(),
            Self::Zstd => "Zstandard".into(),
            Self::Lzma => "LZMA-Alone".into(),
            Self::Lzip => "Lzip".into(),
            Self::Lz4 => "LZ4".into(),
            Self::Brotli => "Brotli".into(),
            Self::UnixZ => "Unix compress (.Z)".into(),
        }
    }

    /// Default extension for compressing a single uncompressed file.
    pub fn default_ext(&self) -> &'static str {
        self.id()
    }
}

fn io_invalid(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

// ---- Pure-Rust lzma-rust2 std implementations ----

// ---- Generic bounded channel pipe for pull-based encoders ----

struct ChannelReader {
    rx: Receiver<Vec<u8>>,
    cur: Vec<u8>,
    pos: usize,
    done: bool,
}

impl Read for ChannelReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if self.pos < self.cur.len() {
                let n = (self.cur.len() - self.pos).min(buf.len());
                buf[..n].copy_from_slice(&self.cur[self.pos..self.pos + n]);
                self.pos += n;
                return Ok(n);
            }
            if self.done {
                return Ok(0);
            }
            match self.rx.recv() {
                Ok(chunk) => {
                    self.cur = chunk;
                    self.pos = 0;
                }
                Err(_) => {
                    self.done = true;
                    return Ok(0);
                }
            }
        }
    }
}

pub trait StreamEncoder: Write {
    fn finish_box(self: Box<Self>) -> AppResult<()>;
}

struct PipeEncoder {
    tx: Option<SyncSender<Vec<u8>>>,
    handle: Option<JoinHandle<io::Result<()>>>,
}

impl Write for PipeEncoder {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if let Some(tx) = &self.tx {
            tx.send(buf.to_vec())
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "压缩线程提前退出"))?;
            Ok(buf.len())
        } else {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "编码器已关闭"))
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl StreamEncoder for PipeEncoder {
    fn finish_box(mut self: Box<Self>) -> AppResult<()> {
        self.tx.take();
        if let Some(h) = self.handle.take() {
            h.join()
                .map_err(|_| ApiError::new("ENCODE_ERROR", "压缩线程异常终止"))??;
        }
        Ok(())
    }
}

fn make_zst_encoder(path: &Path, level: i32) -> AppResult<Box<dyn StreamEncoder>> {
    let (tx, rx) = sync_channel::<Vec<u8>>(8);
    let path = path.to_path_buf();
    let handle = std::thread::spawn(move || -> io::Result<()> {
        let mut out = File::create(&path)?;
        let cl = if level <= 0 {
            ruzstd::encoding::CompressionLevel::Uncompressed
        } else {
            ruzstd::encoding::CompressionLevel::Fastest
        };
        ruzstd::encoding::compress(ChannelReader {
            rx,
            cur: Vec::new(),
            pos: 0,
            done: false,
        }, &mut out, cl);
        out.flush()?;
        Ok(())
    });
    Ok(Box::new(PipeEncoder {
        tx: Some(tx),
        handle: Some(handle),
    }))
}

fn make_z_encoder(path: &Path, maxbits: u32) -> AppResult<Box<dyn StreamEncoder>> {
    let (tx, rx) = sync_channel::<Vec<u8>>(8);
    let path = path.to_path_buf();
    let handle = std::thread::spawn(move || -> io::Result<()> {
        let out = File::create(&path)?;
        compress_z_stream(ChannelReader {
            rx,
            cur: Vec::new(),
            pos: 0,
            done: false,
        }, out, maxbits)?;
        Ok(())
    });
    Ok(Box::new(PipeEncoder {
        tx: Some(tx),
        handle: Some(handle),
    }))
}

// ---- Standard writer wrappers ----

struct FlateEnc(Option<flate2::write::GzEncoder<Box<dyn Write>>>);
impl Write for FlateEnc {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> { self.0.as_mut().unwrap().write(b) }
    fn flush(&mut self) -> io::Result<()> { self.0.as_mut().unwrap().flush() }
}
impl StreamEncoder for FlateEnc {
    fn finish_box(mut self: Box<Self>) -> AppResult<()> {
        self.0.take().unwrap().finish().map_err(ApiError::from)?;
        Ok(())
    }
}

struct BzEnc(Option<bzip2::write::BzEncoder<Box<dyn Write>>>);
impl Write for BzEnc {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> { self.0.as_mut().unwrap().write(b) }
    fn flush(&mut self) -> io::Result<()> { self.0.as_mut().unwrap().flush() }
}
impl StreamEncoder for BzEnc {
    fn finish_box(mut self: Box<Self>) -> AppResult<()> {
        self.0.take().unwrap().finish().map_err(ApiError::from)?;
        Ok(())
    }
}

struct PlainEnc(Option<Box<dyn Write>>);
impl Write for PlainEnc {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> { self.0.as_mut().unwrap().write(b) }
    fn flush(&mut self) -> io::Result<()> { self.0.as_mut().unwrap().flush() }
}
impl StreamEncoder for PlainEnc {
    fn finish_box(mut self: Box<Self>) -> AppResult<()> {
        if let Some(mut w) = self.0.take() {
            w.flush()?;
        }
        Ok(())
    }
}

struct XzEnc(Option<XzWriter<Box<dyn Write>>>);
impl Write for XzEnc {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> { self.0.as_mut().unwrap().write(b) }
    fn flush(&mut self) -> io::Result<()> { self.0.as_mut().unwrap().flush() }
}
impl StreamEncoder for XzEnc {
    fn finish_box(mut self: Box<Self>) -> AppResult<()> {
        self.0
            .take()
            .unwrap()
            .finish()
            .map_err(|e| ApiError::new("ENCODE_ERROR", format!("XZ 写入失败: {e:?}")))?;
        Ok(())
    }
}

struct LzmaEnc(Option<LzmaWriter<Box<dyn Write>>>);
impl Write for LzmaEnc {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> { self.0.as_mut().unwrap().write(b) }
    fn flush(&mut self) -> io::Result<()> { self.0.as_mut().unwrap().flush() }
}
impl StreamEncoder for LzmaEnc {
    fn finish_box(mut self: Box<Self>) -> AppResult<()> {
        self.0
            .take()
            .unwrap()
            .finish()
            .map_err(|e| ApiError::new("ENCODE_ERROR", format!("LZMA 写入失败: {e:?}")))?;
        Ok(())
    }
}

struct LzipEnc(Option<LzipWriter<Box<dyn Write>>>);
impl Write for LzipEnc {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> { self.0.as_mut().unwrap().write(b) }
    fn flush(&mut self) -> io::Result<()> { self.0.as_mut().unwrap().flush() }
}
impl StreamEncoder for LzipEnc {
    fn finish_box(mut self: Box<Self>) -> AppResult<()> {
        self.0
            .take()
            .unwrap()
            .finish()
            .map_err(|e| ApiError::new("ENCODE_ERROR", format!("LZIP 写入失败: {e:?}")))?;
        Ok(())
    }
}

struct Lz4Enc(Option<lz4_flex::frame::FrameEncoder<Box<dyn Write>>>);
impl Write for Lz4Enc {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.0.as_mut().unwrap().write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.as_mut().unwrap().flush()
    }
}
impl StreamEncoder for Lz4Enc {
    fn finish_box(mut self: Box<Self>) -> AppResult<()> {
        self.0
            .take()
            .unwrap()
            .finish()
            .map_err(|e| ApiError::new("ENCODE_ERROR", format!("LZ4 写入失败: {e}")))?;
        Ok(())
    }
}

struct BrEnc(Option<brotli::CompressorWriter<Box<dyn Write>>>);
impl Write for BrEnc {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.0.as_mut().unwrap().write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.as_mut().unwrap().flush()
    }
}
impl StreamEncoder for BrEnc {
    fn finish_box(mut self: Box<Self>) -> AppResult<()> {
        self.0
            .take()
            .unwrap()
            .finish()
            .map_err(ApiError::from)?;
        Ok(())
    }
}

/// Wraps a stream reader with the appropriate pure-Rust decoder.
pub fn wrap_decoder_box(codec: CodecKind, r: Box<dyn Read>) -> AppResult<Box<dyn Read>> {
    match codec {
        CodecKind::None => Ok(r),
        CodecKind::Gzip => Ok(Box::new(flate2::read::MultiGzDecoder::new(r))),
        CodecKind::Bzip2 => Ok(Box::new(bzip2::read::MultiBzDecoder::new(r))),
        CodecKind::Xz => Ok(Box::new(XzReader::new(r, true))),
        CodecKind::Zstd => {
            let dec = ruzstd::decoding::StreamingDecoder::new(r)
                .map_err(|e| ApiError::invalid(format!("Zstandard 帧头无效: {e}")))?;
            Ok(Box::new(dec))
        }
        CodecKind::Lzma => {
            let dec = LzmaReader::new_mem_limit(r, 262144, None)
                .map_err(|e| ApiError::invalid(format!("LZMA 头无效: {e}")))?;
            Ok(Box::new(dec))
        }
        CodecKind::Lzip => Ok(Box::new(LzipReader::new(r))),
        CodecKind::Lz4 => Ok(Box::new(lz4_flex::frame::FrameDecoder::new(r))),
        CodecKind::Brotli => Ok(Box::new(brotli::Decompressor::new(r, 64 * 1024))),
        CodecKind::UnixZ => Ok(Box::new(ZDecoder::new(r))),
    }
}

/// Opens a path and wraps with decoder.
pub fn open_decoder_for_path(path: &Path, codec: CodecKind) -> AppResult<Box<dyn Read>> {
    let f = File::open(path).map_err(ApiError::from)?;
    wrap_decoder_box(codec, Box::new(f))
}

/// Wraps an encoder writing to a file path, guaranteeing `.finish()` trailers are written.
pub fn create_encoder_for_path(
    codec: CodecKind,
    path: &Path,
    level: i32,
) -> AppResult<Box<dyn StreamEncoder>> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match codec {
        CodecKind::Zstd => return make_zst_encoder(path, level),
        CodecKind::UnixZ => return make_z_encoder(path, 16),
        _ => {}
    }
    let file = File::create(path)?;
    let w: Box<dyn Write> = Box::new(file);
    create_encoder_box(codec, w, level)
}

pub fn create_encoder_box(
    codec: CodecKind,
    w: Box<dyn Write>,
    level: i32,
) -> AppResult<Box<dyn StreamEncoder>> {
    match codec {
        CodecKind::None => Ok(Box::new(PlainEnc(Some(w)))),
        CodecKind::Gzip => Ok(Box::new(FlateEnc(Some(
            flate2::write::GzEncoder::new(w, Compression::new(level.clamp(0, 9) as u32)),
        )))),
        CodecKind::Bzip2 => Ok(Box::new(BzEnc(Some(bzip2::write::BzEncoder::new(
            w,
            bzip2::Compression::new(level.clamp(1, 9) as u32),
        ))))),
        CodecKind::Xz => {
            let preset = level.clamp(0, 9) as u32;
            let xw = XzWriter::new(w, XzOptions::with_preset(preset)).map_err(ApiError::from)?;
            Ok(Box::new(XzEnc(Some(xw))))
        }
        CodecKind::Lzma => {
            let preset = level.clamp(0, 9) as u32;
            let opts = LzmaOptions::with_preset(preset);
            let lw = LzmaWriter::new(w, &opts, true, true, None).map_err(ApiError::from)?;
            Ok(Box::new(LzmaEnc(Some(lw))))
        }
        CodecKind::Lzip => {
            let preset = level.clamp(0, 9) as u32;
            let lw = LzipWriter::new(w, LzipOptions::with_preset(preset));
            Ok(Box::new(LzipEnc(Some(lw))))
        }
        CodecKind::Lz4 => Ok(Box::new(Lz4Enc(Some(lz4_flex::frame::FrameEncoder::new(w))))),
        CodecKind::Brotli => {
            let q = level.clamp(0, 11) as u32;
            Ok(Box::new(BrEnc(Some(brotli::CompressorWriter::new(
                w, 64 * 1024, q, 22,
            )))))
        }
        CodecKind::Zstd | CodecKind::UnixZ => Err(ApiError::new(
            "INTERNAL",
            "Zstd/UnixZ 编码器需要文件路径接口 create_encoder_for_path",
        )),
    }
}

/// Reads up to `limit` decompressed bytes from the start of a compressed file (best-effort).
pub fn decompressed_prefix(path: &Path, codec: CodecKind, limit: usize) -> AppResult<Vec<u8>> {
    let mut dec = open_decoder_for_path(path, codec)?;
    let mut out = vec![0u8; limit.min(64 * 1024)];
    let mut total = 0usize;
    while total < out.len() {
        match dec.read(&mut out[total..]) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(_) => break,
        }
    }
    out.truncate(total);
    Ok(out)
}

/// Parses GZIP header manually per RFC 1952 to retrieve original FNAME and MTIME.
pub fn read_gzip_metadata(path: &Path) -> (Option<String>, i64) {
    let mut f = match File::open(path) {
        Ok(f) => f,
        Err(_) => return (None, 0),
    };
    let mut hdr = [0u8; 10];
    if f.read_exact(&mut hdr).is_err() || hdr[0] != 0x1f || hdr[1] != 0x8b {
        return (None, 0);
    }
    let flg = hdr[3];
    let mtime = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as i64;
    // Skip FEXTRA
    if flg & 0x04 != 0 {
        let mut xl = [0u8; 2];
        if f.read_exact(&mut xl).is_err() {
            return (None, mtime);
        }
        let xlen = u16::from_le_bytes(xl) as usize;
        let mut skip = vec![0u8; xlen];
        let _ = f.read_exact(&mut skip);
    }
    let mut fname = None;
    if flg & 0x08 != 0 {
        let mut raw = Vec::new();
        let mut b = [0u8; 1];
        for _ in 0..4096 {
            if f.read_exact(&mut b).is_err() || b[0] == 0 {
                break;
            }
            raw.push(b[0]);
        }
        let name = crate::util::decode_with_encoding(&raw, "auto", false);
        if let Some(base) = Path::new(&name).file_name() {
            fname = Some(base.to_string_lossy().to_string());
        }
    }
    (fname, mtime)
}

pub fn compress_bytes_zst(data: &[u8]) -> Vec<u8> {
    ruzstd::encoding::compress_to_vec(data, ruzstd::encoding::CompressionLevel::Fastest)
}

/// Default stripped name for single-stream archives (e.g. foo.txt.xz -> foo.txt).
pub fn default_single_output_name(path: &Path, codec: CodecKind) -> String {
    let fname = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "extracted".into());
    if codec == CodecKind::Gzip {
        let (orig, _) = read_gzip_metadata(path);
        if let Some(name) = orig {
            if !name.trim().is_empty() {
                return name;
            }
        }
    }
    let lower = fname.to_ascii_lowercase();
    let suffixes: &[&str] = match codec {
        CodecKind::Gzip => &[".tar.gz", ".gz", ".tgz"],
        CodecKind::Bzip2 => &[".tar.bz2", ".bz2", ".tbz2", ".tbz"],
        CodecKind::Xz => &[".tar.xz", ".xz", ".txz"],
        CodecKind::Zstd => &[".tar.zst", ".zst", ".tzst"],
        CodecKind::Lzma => &[".tar.lzma", ".lzma"],
        CodecKind::Lzip => &[".tar.lz", ".lz", ".tlz"],
        CodecKind::Lz4 => &[".tar.lz4", ".lz4"],
        CodecKind::Brotli => &[".tar.br", ".br"],
        CodecKind::UnixZ => &[".tar.z", ".z", ".taz"],
        CodecKind::None => &[],
    };
    for suf in suffixes {
        if lower.ends_with(suf) {
            let stem = &fname[..fname.len() - suf.len()];
            if !stem.is_empty() {
                // .tgz -> .tar naming convention
                if *suf == ".tgz" {
                    return format!("{stem}.tar");
                }
                return stem.to_string();
            }
        }
    }
    format!("{fname}.out")
}

