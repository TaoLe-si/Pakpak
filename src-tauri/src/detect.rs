use crate::codecs::CodecKind;
use crate::errors::{ApiError, AppResult};
use crate::types::FormatInfo;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatKind {
    Zip,
    SevenZ,
    Rar,
    Cab,
    Iso,
    Lha,
    Ar,
    Deb,
    Rpm,
    Xar,
    Tar(CodecKind),
    Cpio(CodecKind),
    Single(CodecKind),
}

impl FormatKind {
    pub fn id(&self) -> String {
        match self {
            Self::Zip => "zip".into(),
            Self::SevenZ => "7z".into(),
            Self::Rar => "rar".into(),
            Self::Cab => "cab".into(),
            Self::Iso => "iso".into(),
            Self::Lha => "lha".into(),
            Self::Ar => "ar".into(),
            Self::Deb => "deb".into(),
            Self::Rpm => "rpm".into(),
            Self::Xar => "xar".into(),
            Self::Tar(c) if *c == CodecKind::None => "tar".into(),
            Self::Tar(c) => format!("tar.{}", c.id()),
            Self::Cpio(c) if *c == CodecKind::None => "cpio".into(),
            Self::Cpio(c) => format!("cpio.{}", c.id()),
            Self::Single(c) => c.id().to_string(),
        }
    }

    pub fn display_name(&self) -> String {
        match self {
            Self::Zip => "ZIP".into(),
            Self::SevenZ => "7Z".into(),
            Self::Rar => "RAR".into(),
            Self::Cab => "CAB".into(),
            Self::Iso => "ISO 9660".into(),
            Self::Lha => "LHA / LZH".into(),
            Self::Ar => "AR 归档".into(),
            Self::Deb => "DEB 软件包".into(),
            Self::Rpm => "RPM 软件包".into(),
            Self::Xar => "XAR".into(),
            Self::Tar(CodecKind::None) => "TAR".into(),
            Self::Tar(c) => format!("TAR.{}", c.display_short()),
            Self::Cpio(CodecKind::None) => "CPIO".into(),
            Self::Cpio(c) => format!("CPIO.{}", c.display_short()),
            Self::Single(c) => c.display_name(),
        }
    }

    pub fn can_update(&self) -> bool {
        matches!(self, Self::Zip | Self::SevenZ | Self::Rar)
    }

    pub fn engine_note(&self) -> &'static str {
        match self {
            Self::Zip => "纯 Rust ZIP / AES / Deflate / LZMA (zlib-rs)",
            Self::SevenZ => "纯 Rust 7z / LZMA2 / AES-256 (sevenz-rust2)",
            Self::Rar => "纯 Rust RAR 1.3–7 (rars)",
            Self::Cab => "纯 Rust CAB / MSZIP / LZX (cab)",
            Self::Iso => "自研 ISO 9660 / Joliet / Rock Ridge 解析器",
            Self::Lha => "纯 Rust LHA/LZH 解码 (delharc)",
            Self::Ar => "自研 Unix ar 解析器",
            Self::Deb => "自研 ar + TAR 解析器",
            Self::Rpm => "自研 RPM 头 + 流解码 + CPIO 解析器",
            Self::Xar => "自研 XAR 头 + TOC XML + 堆块解析器",
            Self::Tar(_) => "自研 ustar / GNU longname / PAX TAR 编解码",
            Self::Cpio(_) => "自研 newc / crc / odc CPIO 解析器",
            Self::Single(CodecKind::UnixZ) => "自研 Unix compress LZW 编解码",
            Self::Single(_) => "纯 Rust 流压缩算法",
        }
    }
}

pub struct FormatDescriptor {
    pub kind: FormatKind,
    pub exts: &'static [&'static str],
    pub group: &'static str,
    pub recommended_assoc: bool,
    pub can_create: bool,
    pub description: &'static str,
}

pub fn format_descriptors() -> Vec<FormatDescriptor> {
    use CodecKind::*;
    vec![
        FormatDescriptor { kind: FormatKind::Zip, exts: &["zip", "zipx", "jar", "apk", "epub", "xpi"], group: "压缩归档", recommended_assoc: true, can_create: true, description: "ZIP / ZIPX 及 ZIP 容器格式，支持 ZipCrypto 与 AES-256 加密、Deflate/LZMA/BZip2/PPMd" },
        FormatDescriptor { kind: FormatKind::SevenZ, exts: &["7z", "7z.001"], group: "压缩归档", recommended_assoc: true, can_create: true, description: "7z / LZMA2 / PPMd / BZip2 / BCJ，AES-256 文件与文件头加密、固实与分卷" },
        FormatDescriptor { kind: FormatKind::Rar, exts: &["rar", "part1.rar"], group: "压缩归档", recommended_assoc: true, can_create: true, description: "RAR 1.3 至 RAR 5/7（纯 Rust 算法），含 AES 加密、固实、VM 滤镜与分卷 .partN.rar / .r00；支持创建 RAR" },
        FormatDescriptor { kind: FormatKind::Tar(CodecKind::None), exts: &["tar", "ova"], group: "打包归档", recommended_assoc: true, can_create: true, description: "TAR / OVA（ustar、GNU 长文件名、PAX 扩展头）" },
        FormatDescriptor { kind: FormatKind::Tar(Gzip), exts: &["tar.gz", "tgz"], group: "压缩归档", recommended_assoc: true, can_create: true, description: "GZIP 压缩的 TAR 归档" },
        FormatDescriptor { kind: FormatKind::Tar(Bzip2), exts: &["tar.bz2", "tbz2", "tbz"], group: "压缩归档", recommended_assoc: true, can_create: true, description: "BZip2 压缩的 TAR 归档" },
        FormatDescriptor { kind: FormatKind::Tar(Xz), exts: &["tar.xz", "txz"], group: "压缩归档", recommended_assoc: true, can_create: true, description: "XZ / LZMA2 压缩的 TAR 归档（纯 Rust LZMA2）" },
        FormatDescriptor { kind: FormatKind::Tar(Zstd), exts: &["tar.zst", "tzst"], group: "压缩归档", recommended_assoc: true, can_create: true, description: "Zstandard 压缩的 TAR 归档" },
        FormatDescriptor { kind: FormatKind::Tar(Lzma), exts: &["tar.lzma"], group: "其他格式", recommended_assoc: false, can_create: true, description: "LZMA-Alone 压缩的 TAR 归档" },
        FormatDescriptor { kind: FormatKind::Tar(Lzip), exts: &["tar.lz", "tlz"], group: "其他格式", recommended_assoc: false, can_create: true, description: "Lzip 压缩的 TAR 归档" },
        FormatDescriptor { kind: FormatKind::Tar(UnixZ), exts: &["tar.z", "taz"], group: "其他格式", recommended_assoc: false, can_create: true, description: "Unix compress (.Z LZW) 压缩的 TAR 归档（自研 LZW）" },
        FormatDescriptor { kind: FormatKind::Tar(Lz4), exts: &["tar.lz4"], group: "其他格式", recommended_assoc: false, can_create: true, description: "LZ4 帧压缩的 TAR 归档" },
        FormatDescriptor { kind: FormatKind::Tar(Brotli), exts: &["tar.br"], group: "其他格式", recommended_assoc: false, can_create: true, description: "Brotli 压缩的 TAR 归档" },
        FormatDescriptor { kind: FormatKind::Gz, exts: &["gz"], group: "单文件压缩流", recommended_assoc: true, can_create: true, description: "GZIP 单文件压缩（自动识别内部是否为 TAR）" },
        FormatDescriptor { kind: FormatKind::Bz2, exts: &["bz2"], group: "单文件压缩流", recommended_assoc: true, can_create: true, description: "BZip2 单文件压缩" },
        FormatDescriptor { kind: FormatKind::Xz, exts: &["xz"], group: "单文件压缩流", recommended_assoc: true, can_create: true, description: "XZ / LZMA2 单文件压缩" },
        FormatDescriptor { kind: FormatKind::Zst, exts: &["zst"], group: "单文件压缩流", recommended_assoc: true, can_create: true, description: "Zstandard 单文件压缩" },
        FormatDescriptor { kind: FormatKind::Lzma, exts: &["lzma"], group: "单文件压缩流", recommended_assoc: true, can_create: true, description: "LZMA-Alone 单文件压缩" },
        FormatDescriptor { kind: FormatKind::Lzip, exts: &["lz"], group: "单文件压缩流", recommended_assoc: false, can_create: true, description: "Lzip 单文件压缩" },
        FormatDescriptor { kind: FormatKind::Lz4, exts: &["lz4"], group: "单文件压缩流", recommended_assoc: false, can_create: true, description: "LZ4 帧压缩文件" },
        FormatDescriptor { kind: FormatKind::Br, exts: &["br"], group: "单文件压缩流", recommended_assoc: false, can_create: true, description: "Brotli 压缩文件" },
        FormatDescriptor { kind: FormatKind::UnixZ, exts: &["z"], group: "单文件压缩流", recommended_assoc: false, can_create: true, description: "经典 Unix compress .Z（自研 LZW 编解码）" },
        FormatDescriptor { kind: FormatKind::Cab, exts: &["cab"], group: "扩展归档", recommended_assoc: true, can_create: true, description: "Microsoft Cabinet（MSZIP / LZX / 无压缩），支持创建 CAB" },
        FormatDescriptor { kind: FormatKind::Iso, exts: &["iso"], group: "光盘镜像", recommended_assoc: true, can_create: false, description: "ISO 9660 / Joliet 中文文件名 / Rock Ridge 扩展（自研解析器）" },
        FormatDescriptor { kind: FormatKind::Lha, exts: &["lzh", "lha"], group: "扩展归档", recommended_assoc: true, can_create: false, description: "LHA / LZH 老牌归档（-lh0..-lh7 / -lh1..-lhx / LArc / PMarc）" },
        FormatDescriptor { kind: FormatKind::Ar, exts: &["a"], group: "包与镜像容器", recommended_assoc: false, can_create: false, description: "Unix ar 静态库 / 通用 ar 归档（自研解析器）" },
        FormatDescriptor { kind: FormatKind::Deb, exts: &["deb"], group: "包与镜像容器", recommended_assoc: false, can_create: false, description: "Debian 软件包（data.tar -> 实际文件，control.tar -> DEBIAN/）" },
        FormatDescriptor { kind: FormatKind::Rpm, exts: &["rpm"], group: "包与镜像容器", recommended_assoc: false, can_create: false, description: "RPM 软件包（解析头部与压缩 CPIO 负载）" },
        FormatDescriptor { kind: FormatKind::Cpio(CodecKind::None), exts: &["cpio"], group: "包与镜像容器", recommended_assoc: true, can_create: true, description: "CPIO 归档（newc / crc / odc，自研解析与写出）" },
        FormatDescriptor { kind: FormatKind::Cpio(Gzip), exts: &["cpio.gz"], group: "包与镜像容器", recommended_assoc: false, can_create: true, description: "GZIP 压缩的 CPIO / initramfs" },
        FormatDescriptor { kind: FormatKind::Cpio(Xz), exts: &["cpio.xz"], group: "包与镜像容器", recommended_assoc: false, can_create: true, description: "XZ 压缩的 CPIO" },
        FormatDescriptor { kind: FormatKind::Xar, exts: &["xar"], group: "包与镜像容器", recommended_assoc: false, can_create: false, description: "Apple XAR 归档 / PKG 容器（自研 TOC 与堆块解码）" },
    ]
}

// Convenience aliases for single stream kinds expressed as FormatKind in descriptors:
#[allow(non_upper_case_globals)]
impl FormatKind {
    pub const Gz: FormatKind = FormatKind::Single(CodecKind::Gzip);
    pub const Bz2: FormatKind = FormatKind::Single(CodecKind::Bzip2);
    pub const Xz: FormatKind = FormatKind::Single(CodecKind::Xz);
    pub const Zst: FormatKind = FormatKind::Single(CodecKind::Zstd);
    pub const Lzma: FormatKind = FormatKind::Single(CodecKind::Lzma);
    pub const Lzip: FormatKind = FormatKind::Single(CodecKind::Lzip);
    pub const Lz4: FormatKind = FormatKind::Single(CodecKind::Lz4);
    pub const Br: FormatKind = FormatKind::Single(CodecKind::Brotli);
    pub const UnixZ: FormatKind = FormatKind::Single(CodecKind::UnixZ);
}

pub fn list_format_infos() -> Vec<FormatInfo> {
    format_descriptors()
        .into_iter()
        .map(|d| FormatInfo {
            id: d.kind.id(),
            name: d.kind.display_name(),
            exts: d.exts.iter().map(|s| s.to_string()).collect(),
            group: d.group.to_string(),
            recommended_assoc: d.recommended_assoc,
            can_extract: true,
            can_create: d.can_create,
            description: d.description.to_string(),
        })
        .collect()
}

pub struct AssocExtSpec {
    pub ext: &'static str, // includes leading dot, lowercase
    pub label: &'static str,
    pub group: &'static str,
    pub recommended: bool,
}

pub fn association_specs() -> Vec<AssocExtSpec> {
    let mut out = Vec::new();
    for d in format_descriptors() {
        for ext in d.exts {
            // Never associate compound pseudo keys or volumes that could confuse users by default
            if *ext == "part1.rar" || *ext == "7z.001" || *ext == "a" {
                continue;
            }
            let dotted = format!(".{ext}");
            let label: &'static str = match *ext {
                "zip" => "ZIP 压缩文件",
                "zipx" => "ZIPX 压缩文件",
                "7z" => "7Z 压缩文件",
                "rar" => "RAR 压缩文件",
                "tar" => "TAR 归档文件",
                "ova" => "OVA 虚拟设备包",
                "gz" => "GZIP 压缩文件",
                "tgz" => "TAR.GZ 压缩归档",
                "bz2" => "BZIP2 压缩文件",
                "tbz" | "tbz2" => "TAR.BZ2 压缩归档",
                "xz" => "XZ 压缩文件",
                "txz" => "TAR.XZ 压缩归档",
                "zst" => "Zstandard 压缩文件",
                "tzst" => "TAR.ZST 压缩归档",
                "lzma" => "LZMA 压缩文件",
                "lz" => "LZIP 压缩文件",
                "lz4" => "LZ4 压缩文件",
                "br" => "Brotli 压缩文件",
                "z" => "Unix compress (.Z) 文件",
                "taz" | "tar.z" => "TAR.Z 压缩归档",
                "cab" => "CAB Cabinet 归档",
                "iso" => "ISO 光盘镜像",
                "lzh" | "lha" => "LHA 压缩归档",
                "cpio" => "CPIO 归档文件",
                "jar" => "JAR 归档 (ZIP)",
                "apk" => "APK 安装包 (ZIP)",
                "epub" => "EPUB 电子书 (ZIP)",
                "xpi" => "XPI 扩展包 (ZIP)",
                "rpm" => "RPM 软件包",
                "deb" => "DEB 软件包",
                "xar" => "XAR 归档",
                "tar.gz" => "TAR.GZ 压缩归档",
                "tar.bz2" => "TAR.BZ2 压缩归档",
                "tar.xz" => "TAR.XZ 压缩归档",
                "tar.zst" => "TAR.ZST 压缩归档",
                "tar.lzma" => "TAR.LZMA 压缩归档",
                "tar.lz" => "TAR.LZ 压缩归档",
                "tar.lz4" => "TAR.LZ4 压缩归档",
                "tar.br" => "TAR.BR 压缩归档",
                "cpio.gz" => "CPIO.GZ 压缩归档",
                "cpio.xz" => "CPIO.XZ 压缩归档",
                _ => "压缩归档文件",
            };
            let is_compound = ext.contains('.');
            let group = if is_compound {
                "复合扩展名 (.tar.gz 等)"
            } else {
                d.group
            };
            let recommended = d.recommended_assoc
                && !is_compound
                && !matches!(*ext, "jar" | "apk" | "epub" | "xpi" | "ova" | "tgz" | "tbz" | "tbz2" | "txz" | "tzst");
            // Static lifetime labels for dotted keys
            out.push(AssocExtSpec {
                ext: Box::leak(dotted.into_boxed_str()),
                label,
                group,
                recommended,
            });
        }
    }
    // Add .001 and .pkg / .img as explicit optional items
    out.push(AssocExtSpec { ext: ".001", label: "分卷压缩包首卷 (.001)", group: "可选格式", recommended: false });
    out.push(AssocExtSpec { ext: ".img", label: "ISO/光盘镜像 (.img)", group: "可选格式", recommended: false });
    out.push(AssocExtSpec { ext: ".pkg", label: "XAR 软件安装包 (.pkg)", group: "可选格式", recommended: false });
    out
}

pub fn default_association_exts() -> Vec<String> {
    association_specs()
        .into_iter()
        .filter(|s| s.recommended)
        .map(|s| s.ext.to_string())
        .collect()
}

/// Ordered suffix table (longest/most-specific first).
fn suffix_table() -> Vec<(&'static str, FormatKind)> {
    use CodecKind::*;
    vec![
        (".tar.gz", FormatKind::Tar(Gzip)),
        (".tar.bz2", FormatKind::Tar(Bzip2)),
        (".tar.xz", FormatKind::Tar(Xz)),
        (".tar.zst", FormatKind::Tar(Zstd)),
        (".tar.lzma", FormatKind::Tar(Lzma)),
        (".tar.lz", FormatKind::Tar(Lzip)),
        (".tar.z", FormatKind::Tar(UnixZ)),
        (".tar.lz4", FormatKind::Tar(Lz4)),
        (".tar.br", FormatKind::Tar(Brotli)),
        (".tgz", FormatKind::Tar(Gzip)),
        (".tbz2", FormatKind::Tar(Bzip2)),
        (".tbz", FormatKind::Tar(Bzip2)),
        (".txz", FormatKind::Tar(Xz)),
        (".tzst", FormatKind::Tar(Zstd)),
        (".tlzma", FormatKind::Tar(Lzma)),
        (".tlz", FormatKind::Tar(Lzip)),
        (".taz", FormatKind::Tar(UnixZ)),
        (".cpio.gz", FormatKind::Cpio(Gzip)),
        (".cpio.xz", FormatKind::Cpio(Xz)),
        (".cpio.bz2", FormatKind::Cpio(Bzip2)),
        (".cpio.zst", FormatKind::Cpio(Zstd)),
        (".7z.001", FormatKind::SevenZ),
        (".part1.rar", FormatKind::Rar),
        (".part01.rar", FormatKind::Rar),
        (".part001.rar", FormatKind::Rar),
        (".zip", FormatKind::Zip),
        (".zipx", FormatKind::Zip),
        (".jar", FormatKind::Zip),
        (".apk", FormatKind::Zip),
        (".epub", FormatKind::Zip),
        (".xpi", FormatKind::Zip),
        (".7z", FormatKind::SevenZ),
        (".rar", FormatKind::Rar),
        (".r00", FormatKind::Rar),
        (".r01", FormatKind::Rar),
        (".tar", FormatKind::Tar(CodecKind::None)),
        (".ova", FormatKind::Tar(CodecKind::None)),
        (".gz", FormatKind::Single(Gzip)),
        (".bz2", FormatKind::Single(Bzip2)),
        (".xz", FormatKind::Single(Xz)),
        (".zst", FormatKind::Single(Zstd)),
        (".lzma", FormatKind::Single(Lzma)),
        (".lz", FormatKind::Single(Lzip)),
        (".lz4", FormatKind::Single(Lz4)),
        (".br", FormatKind::Single(Brotli)),
        (".z", FormatKind::Single(UnixZ)),
        (".cab", FormatKind::Cab),
        (".iso", FormatKind::Iso),
        (".lzh", FormatKind::Lha),
        (".lha", FormatKind::Lha),
        (".cpio", FormatKind::Cpio(CodecKind::None)),
        (".deb", FormatKind::Deb),
        (".rpm", FormatKind::Rpm),
        (".xar", FormatKind::Xar),
        (".pkg", FormatKind::Xar),
        (".a", FormatKind::Ar),
        (".ar", FormatKind::Ar),
        (".001", FormatKind::SevenZ),
        (".img", FormatKind::Iso),
        (".exe", FormatKind::Zip), // SFX candidate: refined by magic sniff
    ]
}

pub fn is_archive_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".exe") {
        return false;
    }
    suffix_table()
        .iter()
        .any(|(suf, _)| *suf != ".exe" && *suf != ".img" && lower.ends_with(suf))
}

fn looks_like_tar_block(hdr: &[u8]) -> bool {
    if hdr.len() < 512 {
        return false;
    }
    if &hdr[257..262] == b"ustar" {
        return true;
    }
    // Verify POSIX checksum
    let mut sum: u64 = 0;
    for (i, &b) in hdr[..512].iter().enumerate() {
        if (148..156).contains(&i) {
            sum += b' ' as u64;
        } else {
            sum += b as u64;
        }
    }
    if sum == 0 || hdr[..100].iter().all(|&b| b == 0) {
        return false;
    }
    let chk_str = std::str::from_utf8(&hdr[148..156]).unwrap_or("").trim_matches(|c: char| c == '\0' || c == ' ');
    let mut expected = 0u64;
    let mut any_digit = false;
    for ch in chk_str.chars() {
        if let Some(d) = ch.to_digit(8) {
            expected = expected * 8 + d as u64;
            any_digit = true;
        } else if ch != ' ' {
            return false;
        }
    }
    any_digit && sum == expected
}

fn sniff_inner_stream_kind(buf: &[u8], outer: CodecKind) -> Option<FormatKind> {
    if looks_like_tar_block(buf) {
        return Some(FormatKind::Tar(outer));
    }
    if buf.starts_with(b"070701") || buf.starts_with(b"070702") || buf.starts_with(b"070707") {
        return Some(FormatKind::Cpio(outer));
    }
    None
}

pub struct DetectedArchive {
    pub kind: FormatKind,
    /// First volume to open (may differ from input if user opened .r00 / .part2.rar).
    pub open_path: PathBuf,
    /// All physical volumes in order (empty when single-file or non-volume format).
    pub volumes: Vec<PathBuf>,
    /// Byte offset of archive payload inside a container (SFX stub offset for 7z, 0 otherwise).
    pub base_offset: u64,
}

pub fn detect_archive(path: &Path) -> AppResult<DetectedArchive> {
    if !path.exists() {
        return Err(ApiError::new("FILE_NOT_FOUND", format!("文件不存在: {}", path.display())));
    }
    if path.is_dir() {
        return Err(ApiError::invalid("不能把文件夹作为压缩包直接打开，请选择文件"));
    }

    let mut f = fs::File::open(path)?;
    let mut head = vec![0u8; 64 * 1024];
    let n = f.read(&mut head)?;
    head.truncate(n);

    let file_name = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let lower_name = file_name.to_ascii_lowercase();

    // 1. Magic signatures with absolute priority (avoid opening non-archives named .docx etc.)
    if head.len() >= 6 && head.starts_with(b"7z\xbc\xaf'\x1c") {
        let volumes = resolve_sevenz_volumes(path, &lower_name);
        return Ok(DetectedArchive {
            kind: FormatKind::SevenZ,
            open_path: volumes.first().cloned().unwrap_or_else(|| path.to_path_buf()),
            volumes,
            base_offset: 0,
        });
    }
    if head.starts_with(b"RE~^") {
        return Ok(single(FormatKind::Rar, path));
    }
    if head.len() >= 7 && (head.starts_with(b"Rar!\x1a\x07\x00") || head.starts_with(b"Rar!\x1a\x07\x01\x00")) {
        let (open_path, volumes) = resolve_rar_volumes(path, &lower_name)?;
        return Ok(DetectedArchive {
            kind: FormatKind::Rar,
            open_path,
            volumes,
            base_offset: 0,
        });
    }
    if head.starts_with(b"PK\x03\x04") || head.starts_with(b"PK\x05\x06") || head.starts_with(b"PK\x07\x08") {
        return Ok(single(FormatKind::Zip, path));
    }
    if head.starts_with(b"\x1f\x8b") {
        return Ok(classify_compressed_stream(path, CodecKind::Gzip, FormatKind::Single(CodecKind::Gzip)));
    }
    if head.starts_with(b"BZh") {
        return Ok(classify_compressed_stream(path, CodecKind::Bzip2, FormatKind::Single(CodecKind::Bzip2)));
    }
    if head.starts_with(b"\xfd7zXZ\x00") {
        return Ok(classify_compressed_stream(path, CodecKind::Xz, FormatKind::Single(CodecKind::Xz)));
    }
    if head.starts_with(b"(\xb5/\xfd") || head.starts_with(b"\x50\x2a\x4d\x18") {
        return Ok(classify_compressed_stream(path, CodecKind::Zstd, FormatKind::Single(CodecKind::Zstd)));
    }
    if head.starts_with(b"LZIP") {
        return Ok(classify_compressed_stream(path, CodecKind::Lzip, FormatKind::Single(CodecKind::Lzip)));
    }
    if head.starts_with(b"\x04\x22\x4d\x18") {
        return Ok(classify_compressed_stream(path, CodecKind::Lz4, FormatKind::Single(CodecKind::Lz4)));
    }
    if head.starts_with(b"\x1f\x9d") {
        return Ok(classify_compressed_stream(path, CodecKind::UnixZ, FormatKind::Single(CodecKind::UnixZ)));
    }
    if head.starts_with(b"MSCF") {
        return Ok(single(FormatKind::Cab, path));
    }
    if head.starts_with(b"xar!") {
        return Ok(single(FormatKind::Xar, path));
    }
    if head.starts_with(b"\xed\xab\xee\xdb") {
        return Ok(single(FormatKind::Rpm, path));
    }
    if head.starts_with(b"!<arch>\n") {
        let kind = if lower_name.ends_with(".deb") { FormatKind::Deb } else { FormatKind::Ar };
        // Detect .deb even if extension is missing by checking for debian-binary member
        if kind == FormatKind::Ar {
            let is_deb = head.get(60..76).map_or(false, |w| std::str::from_utf8(w).unwrap_or("").contains("debian-binary"));
            return Ok(single(if is_deb { FormatKind::Deb } else { FormatKind::Ar }, path));
        }
        return Ok(single(FormatKind::Deb, path));
    }
    if head.starts_with(b"070701") || head.starts_with(b"070702") {
        return Ok(single(FormatKind::Cpio(CodecKind::None), path));
    }
    if head.len() >= 512 && looks_like_tar_block(&head[..512]) {
        return Ok(single(FormatKind::Tar(CodecKind::None), path));
    }
    // ISO 9660 sector check
    if has_iso_magic(path, &head)? {
        return Ok(single(FormatKind::Iso, path));
    }

    // LZMA-Alone has no strong magic; only trust it for .lzma extension
    let ext_kind = suffix_table()
        .iter()
        .find(|(suf, _)| lower_name.ends_with(suf))
        .map(|(_, k)| *k);

    match ext_kind {
        Some(FormatKind::Single(c)) => {
            return Ok(classify_compressed_stream(path, c, FormatKind::Single(c)));
        }
        Some(FormatKind::Tar(c)) => {
            return Ok(classify_compressed_stream(path, c, FormatKind::Tar(c)));
        }
        Some(FormatKind::Cpio(c)) => {
            return Ok(single(FormatKind::Cpio(c), path));
        }
        Some(other @ (FormatKind::Rar | FormatKind::Zip | FormatKind::SevenZ | FormatKind::Cab
            | FormatKind::Lha | FormatKind::Xar | FormatKind::Rpm | FormatKind::Ar)) => {
            return Ok(single(other, path));
        }
        _ => {}
    }

    // 2. SFX scan: look for 7z or RAR signatures after a PE stub (first 16 MiB)
    if lower_name.ends_with(".exe") || ext_kind == Some(FormatKind::Zip) && !head.starts_with(b"PK") {
        let scan_len = fs::metadata(path)?.len().min(16 * 1024 * 1024);
        f.seek(SeekFrom::Start(0))?;
        let mut buf = vec![0u8; scan_len as usize];
        let mut read_tot = 0usize;
        while read_tot < buf.len() {
            let r = f.read(&mut buf[read_tot..])?;
            if r == 0 {
                break;
            }
            read_tot += r;
        }
        buf.truncate(read_tot);
        if let Some(pos) = find_subslice(&buf, b"7z\xbc\xaf'\x1c") {
            if pos > 0 {
                let mut r = fs::File::open(path)?;
                r.seek(SeekFrom::Start(pos as u64))?;
                return Ok(DetectedArchive {
                    kind: FormatKind::SevenZ,
                    open_path: path.to_path_buf(),
                    volumes: Vec::new(),
                    base_offset: pos as u64,
                });
            }
        }
        if let Some(pos) = find_subslice(&buf, b"Rar!\x1a\x07") {
            let _ = pos;
            return Ok(DetectedArchive {
                kind: FormatKind::Rar,
                open_path: path.to_path_buf(),
                volumes: Vec::new(),
                base_offset: 0, // rars finds SFX offset itself
            });
        }
        if let Some(pos) = find_subslice(&buf, b"PK\x03\x04") {
            let _ = pos;
            return Ok(single(FormatKind::Zip, path));
        }
    }

    // LZMA-Alone fallback for .lzma extension
    if lower_name.ends_with(".lzma") {
        return Ok(single(FormatKind::Single(CodecKind::Lzma), path));
    }
    if lower_name.ends_with(".br") {
        return Ok(single(FormatKind::Single(CodecKind::Brotli), path));
    }

    Err(ApiError::unsupported(format!(
        "无法识别此文件的归档格式（不在纯 Rust 支持的格式列表内，或文件头损坏）: {}",
        file_name
    )))
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn single(kind: FormatKind, path: &Path) -> DetectedArchive {
    DetectedArchive {
        kind,
        open_path: path.to_path_buf(),
        volumes: Vec::new(),
        base_offset: 0,
    }
}

fn has_iso_magic(path: &Path, head: &[u8]) -> AppResult<bool> {
    // Standard 2048-byte logical sectors
    if head.len() >= 0x8006 && &head[0x8001..0x8006] == b"CD001" {
        return Ok(true);
    }
    // Raw CD sectors of 2352 bytes (Mode 1 has 16-byte header -> data at sector*2352 + 16)
    let off_mode1 = 16usize * 2352 + 16;
    if let Ok(mut f) = fs::File::open(path) {
        let mut buf = [0u8; 6];
        if f.seek(SeekFrom::Start(off_mode1 as u64)).is_ok() && f.read_exact(&mut buf).is_ok() {
            if &buf[1..6] == b"CD001" {
                return Ok(true);
            }
        }
        // Mode 2 XA Form1 (24-byte header)
        if f.seek(SeekFrom::Start((16 * 2352 + 24) as u64)).is_ok() && f.read_exact(&mut buf).is_ok() {
            if &buf[1..6] == b"CD001" {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn classify_compressed_stream(path: &Path, codec: CodecKind, fallback: FormatKind) -> DetectedArchive {
    // Peek decompressed prefix to see if inner stream is TAR or CPIO
    let inner = crate::codecs::decompressed_prefix(path, codec, 1024);
    if let Ok(buf) = inner {
        if let Some(kind) = sniff_inner_stream_kind(&buf, codec) {
            return single(kind, path);
        }
    }
    single(fallback, path)
}

fn resolve_sevenz_volumes(path: &Path, lower_name: &str) -> Vec<PathBuf> {
    if !lower_name.ends_with(".001") {
        return Vec::new();
    }
    // path.7z.001 -> prefix path.7z; look for .001, .002 ...
    let full = path.to_string_lossy().to_string();
    let prefix = full[..full.len().saturating_sub(4)].to_string();
    let mut vols = Vec::new();
    for idx in 1..=9999 {
        let cand = format!("{}.{:03}", prefix, idx);
        let pb = PathBuf::from(&cand);
        if pb.exists() {
            vols.push(pb);
        } else {
            break;
        }
    }
    if vols.len() <= 1 {
        Vec::new()
    } else {
        vols
    }
}

/// Resolves RAR volume naming (.partN.rar, legacy .rar + .r00, .r01...).
/// Returns (first_volume_path, ordered_volume_paths).
pub fn resolve_rar_volumes(path: &Path, lower_name: &str) -> AppResult<(PathBuf, Vec<PathBuf>)> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();

    // Style A: name.partN.rar (case-insensitive)
    if lower_name.ends_with(".rar") {
        let stem = file_name[..file_name.len() - 4].to_string();
        let stem_lower = stem.to_ascii_lowercase();
        if let Some(pos) = stem_lower.rfind(".part") {
            let num_part = &stem_lower[pos + 5..];
            if !num_part.is_empty() && num_part.chars().all(|c| c.is_ascii_digit()) {
                let base_stem = &stem[..pos];
                let width = num_part.len();
                let mut vols = Vec::new();
                for i in 1..=9999usize {
                    let cand = parent.join(format!(
                        "{base_stem}.part{:0width$}.rar",
                        i,
                        width = width
                    ));
                    // Match case-insensitive on disk via parent scan fallback
                    let found = if cand.exists() {
                        Some(cand)
                    } else {
                        fs::read_dir(parent)
                            .ok()
                            .into_iter()
                            .flatten()
                            .filter_map(|e| e.ok())
                            .map(|e| e.file_name().to_string_lossy().to_string())
                            .find(|n| {
                                n.eq_ignore_ascii_case(
                                    &format!("{base_stem}.part{:0width$}.rar", i, width = width),
                                )
                            })
                            .map(|n| parent.join(n))
                    };
                    match found {
                        Some(p) => vols.push(p),
                        None => break,
                    }
                }
                if vols.len() > 1 {
                    let first = vols[0].clone();
                    return Ok((first, vols));
                }
            }
        }
        // Style B: name.rar + name.r00 + name.r01 ... (or .r00 without .rar if user clicked .r00)
        let base_no_ext = file_name[..file_name.len() - 4].to_string();
        let mut vols = vec![path.to_path_buf()];
        for i in 0..=99u32 {
            let target_lower = format!("{}.r{:02}", base_no_ext.to_ascii_lowercase(), i);
            let found = fs::read_dir(parent)
                .ok()
                .into_iter()
                .flatten()
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .find(|p| {
                    p.file_name()
                        .map(|n| n.to_string_lossy().to_ascii_lowercase() == target_lower)
                        .unwrap_or(false)
                });
            match found {
                Some(p) => vols.push(p),
                None => {
                    if i == 0 {
                        continue;
                    }
                    break;
                }
            }
        }
        if vols.len() > 1 {
            return Ok((path.to_path_buf(), vols));
        }
        return Ok((path.to_path_buf(), Vec::new()));
    }

    // Clicked .r00 or old volume directly: locate base .rar
    if lower_name.ends_with(".r00") {
        let stem = &file_name[..file_name.len() - 4];
        let mut first = None;
        for entry in fs::read_dir(parent).into_iter().flatten().filter_map(|e| e.ok()) {
            let n = entry.file_name().to_string_lossy().to_string();
            if n.eq_ignore_ascii_case(&format!("{stem}.rar")) {
                first = Some(entry.path());
                break;
            }
        }
        if let Some(f0) = first {
            let low = format!("{stem}.rar").to_ascii_lowercase();
            return resolve_rar_volumes(&f0, &low);
        }
    }

    // Generic .001 containing RAR signature: volumes .001, .002 ...
    if lower_name.ends_with(".001") {
        let prefix = &file_name[..file_name.len() - 4];
        let mut vols = Vec::new();
        for i in 1..=999usize {
            let cand_lower = format!("{}.r{:02}", prefix.to_ascii_lowercase(), i);
            let found = fs::read_dir(parent)
                .ok()
                .into_iter()
                .flatten()
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .find(|p| {
                    p.file_name()
                        .map(|n| n.to_string_lossy().to_ascii_lowercase() == cand_lower)
                        .unwrap_or(false)
                });
            if let Some(p) = found {
                vols.push(p);
            } else {
                break;
            }
        }
        if !vols.is_empty() {
            return Ok((path.to_path_buf(), Vec::new()));
        }
    }

    Ok((path.to_path_buf(), Vec::new()))
}
