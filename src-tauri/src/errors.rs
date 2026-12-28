use serde::Serialize;

#[derive(Debug, Clone, Serialize, thiserror::Error)]
#[error("{message}")]
pub struct ApiError {
    pub code: String,
    pub message: String,
}

impl ApiError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn password_required() -> Self {
        Self::new("PASSWORD_REQUIRED", "该压缩包已加密，需要输入密码")
    }

    pub fn bad_password() -> Self {
        Self::new("BAD_PASSWORD", "密码错误或数据校验失败，请重试")
    }

    pub fn cancelled() -> Self {
        Self::new("CANCELLED", "操作已取消")
    }

    pub fn unsupported(msg: impl Into<String>) -> Self {
        Self::new("UNSUPPORTED_FORMAT", msg)
    }

    pub fn invalid(msg: impl Into<String>) -> Self {
        Self::new("INVALID_ARCHIVE", msg)
    }

    pub fn io_err(e: std::io::Error) -> Self {
        if let Some(err) = e.get_ref().and_then(|inner| inner.downcast_ref::<Self>()) {
            return err.clone();
        }
        if e.raw_os_error().is_none() {
            let message = e.to_string().to_ascii_lowercase();
            if message.contains("invalid checksum") || message.contains("checksum mismatch") {
                return Self::new("CHECKSUM_MISMATCH", "数据校验失败，压缩包可能已损坏");
            }
        }
        #[cfg(windows)]
        match e.raw_os_error() {
            Some(32 | 33) => return Self::new("FILE_IN_USE", "文件正在被其他程序使用，请关闭占用它的程序后重试"),
            Some(39 | 112) => return Self::new("DISK_SPACE", "磁盘空间不足，请清理空间或更换保存位置"),
            _ => {}
        }
        Self::new("IO_ERROR", e.to_string())
    }

    pub fn from_message(code: &str, msg: impl Into<String>) -> Self {
        let m = msg.into();
        let lower = m.to_ascii_lowercase();
        if code == "PASSWORD_REQUIRED"
            || lower.contains("password required")
            || lower.contains("encrypted") && lower.contains("no password")
            || lower.contains("password is required")
        {
            return Self::password_required();
        }
        if code == "BAD_PASSWORD"
            || lower.contains("wrong password")
            || lower.contains("bad password")
            || lower.contains("password mismatch")
            || lower.contains("invalid password")
        {
            return Self::bad_password();
        }
        if lower.contains("cancel") {
            return Self::cancelled();
        }
        Self::new(code, m)
    }
}

impl From<std::io::Error> for ApiError {
    fn from(e: std::io::Error) -> Self {
        Self::io_err(e)
    }
}

impl From<zip::result::ZipError> for ApiError {
    fn from(e: zip::result::ZipError) -> Self {
        match e {
            zip::result::ZipError::InvalidPassword => ApiError::bad_password(),
            zip::result::ZipError::UnsupportedArchive(msg) => {
                let lower = msg.to_ascii_lowercase();
                if lower.contains("password") {
                    ApiError::password_required()
                } else {
                    ApiError::unsupported(format!("ZIP 不支持的操作: {msg}"))
                }
            }
            zip::result::ZipError::InvalidArchive(msg) => ApiError::invalid(format!("ZIP 文件损坏: {msg}")),
            zip::result::ZipError::Io(ioe) => {
                let msg = ioe.to_string();
                ApiError::from_message("IO_ERROR", msg)
            }
            zip::result::ZipError::CompressionMethodNotSupported(code) => {
                ApiError::unsupported(format!("ZIP 压缩方法 ({code}) 暂不支持"))
            }
            zip::result::ZipError::FileNotFound => {
                ApiError::new("ENTRY_NOT_FOUND", "未找到指定的压缩包条目")
            }
            other => ApiError::from_message("ARCHIVE_ERROR", other.to_string()),
        }
    }
}

impl From<sevenz_rust2::Error> for ApiError {
    fn from(e: sevenz_rust2::Error) -> Self {
        use sevenz_rust2::Error as E;
        match e {
            E::PasswordRequired => ApiError::password_required(),
            E::MaybeBadPassword(ioe) => {
                // 7z AES wrong password commonly surfaces as CRC/data error
                let s = ioe.to_string();
                if s.contains("password") {
                    ApiError::bad_password()
                } else {
                    ApiError::new("BAD_PASSWORD_OR_CORRUPT", format!("密码错误或数据损坏: {s}"))
                }
            }
            E::ChecksumVerificationFailed => ApiError::new("CHECKSUM_MISMATCH", "CRC 校验失败，压缩包数据可能已损坏"),
            other => ApiError::from_message("ARCHIVE_ERROR", other.to_string()),
        }
    }
}

impl From<rars::Error> for ApiError {
    fn from(e: rars::Error) -> Self {
        use rars::ErrorKind as K;
        let msg = e.to_string();
        match e.kind() {
            K::PasswordRequired => ApiError::password_required(),
            K::BadPassword => ApiError::bad_password(),
            K::Cancelled => ApiError::cancelled(),
            K::UnsupportedFeature | K::UnsupportedFormat => ApiError::unsupported(msg),
            K::InvalidArchive => ApiError::invalid(msg),
            _ => ApiError::new(e.kind().code(), msg),
        }
    }
}

pub type AppResult<T> = Result<T, ApiError>;
