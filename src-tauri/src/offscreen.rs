//! Offscreen rendering & headless PNG screenshot mode for Pakpak.
//!
//! `--offscreen` starts Pakpak with the main window positioned far outside every monitor's bounds
//! (`-20000, -20000`), `focus = false` and `skip_taskbar = true` (no taskbar icon, never activates or
//! focuses, never appears on screen). WebView2 renders its surface normally offscreen.
//!
//! `--offscreen --screenshot <path.png> [archive]` optionally renders the requested view
//! (`--offscreen-view home|assoc|compress|extract`) and saves a PNG via PrintWindow + pure-Rust
//! PNG encoder, then exits cleanly without ever touching the user's screen or cursor.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default)]
pub struct OffscreenConfig {
    pub enabled: bool,
    pub screenshot_path: Option<PathBuf>,
    pub view: String,
}

impl OffscreenConfig {
    pub fn from_args(args: &[String]) -> Self {
        let mut cfg = OffscreenConfig::default();
        let mut i = 1usize;
        while i < args.len() {
            let a = args[i].as_str();
            match a {
                "--offscreen" | "--headless" => cfg.enabled = true,
                "--screenshot" => {
                    cfg.enabled = true;
                    if i + 1 < args.len() {
                        cfg.screenshot_path = Some(PathBuf::from(&args[i + 1]));
                        i += 1;
                    }
                }
                "--offscreen-view" => {
                    cfg.enabled = true;
                    if i + 1 < args.len() {
                        cfg.view = args[i + 1].clone();
                        i += 1;
                    }
                }
                _ => {
                    if let Some(v) = a.strip_prefix("--screenshot=") {
                        cfg.enabled = true;
                        cfg.screenshot_path = Some(PathBuf::from(v));
                    } else if let Some(v) = a.strip_prefix("--offscreen-view=") {
                        cfg.enabled = true;
                        cfg.view = v.to_string();
                    }
                }
            }
            i += 1;
        }
        cfg
    }

    pub fn post_capture_delay_ms(&self) -> u64 {
        match self.view.as_str() {
            "assoc" | "compress" | "extract" | "about" | "ctxmenu" => 4200,
            _ => 2600,
        }
    }
}

#[cfg(windows)]
pub fn capture_window_png(hwnd_raw: isize, out_path: &Path) -> std::io::Result<()> {
    use std::ffi::c_void;
    use std::fs;
    use std::io::Write;

    #[link(name = "user32")]
    extern "system" {
        fn GetWindowRect(hwnd: *mut c_void, lp_rect: *mut WRect) -> i32;
        fn GetDC(hwnd: *mut c_void) -> *mut c_void;
        fn ReleaseDC(hwnd: *mut c_void, hdc: *mut c_void) -> i32;
        fn PrintWindow(hwnd: *mut c_void, hdc_blt: *mut c_void, nflags: u32) -> i32;
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn CreateCompatibleDC(hdc: *mut c_void) -> *mut c_void;
        fn CreateCompatibleBitmap(hdc: *mut c_void, cx: i32, cy: i32) -> *mut c_void;
        fn SelectObject(hdc: *mut c_void, h: *mut c_void) -> *mut c_void;
        fn DeleteObject(ho: *mut c_void) -> i32;
        fn DeleteDC(hdc: *mut c_void) -> i32;
        fn GetDIBits(hdc: *mut c_void, hbm: *mut c_void, start: u32, clines: u32, lpv_bits: *mut c_void, lpbmi: *mut BmpInfo, usage: u32) -> i32;
    }

    #[repr(C)]
    struct WRect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct BmpHeader {
        bi_size: u32,
        bi_width: i32,
        bi_height: i32,
        bi_planes: u16,
        bi_bit_count: u16,
        bi_compression: u32,
        bi_size_image: u32,
        bi_x_pels: i32,
        bi_y_pels: i32,
        bi_clr_used: u32,
        bi_clr_important: u32,
    }

    #[repr(C)]
    struct BmpInfo {
        header: BmpHeader,
        colors: [u32; 3],
    }

    if hwnd_raw == 0 {
        return Err(std::io::Error::other("无效的窗口句柄"));
    }
    let hwnd = hwnd_raw as *mut c_void;
    unsafe {
        let mut rect = WRect { left: 0, top: 0, right: 0, bottom: 0 };
        if GetWindowRect(hwnd, &mut rect) == 0 {
            return Err(std::io::Error::other("GetWindowRect 失败"));
        }
        let w = (rect.right - rect.left).max(64);
        let h = (rect.bottom - rect.top).max(64);

        let hdc_screen = GetDC(std::ptr::null_mut());
        if hdc_screen.is_null() {
            return Err(std::io::Error::other("GetDC 失败"));
        }
        let hdc_mem = CreateCompatibleDC(hdc_screen);
        let hbm = CreateCompatibleBitmap(hdc_screen, w, h);
        ReleaseDC(std::ptr::null_mut(), hdc_screen);
        if hdc_mem.is_null() || hbm.is_null() {
            if !hdc_mem.is_null() { DeleteDC(hdc_mem); }
            if !hbm.is_null() { DeleteObject(hbm); }
            return Err(std::io::Error::other("创建兼容位图失败"));
        }
        let old_obj = SelectObject(hdc_mem, hbm);

        let mut ok = PrintWindow(hwnd, hdc_mem, 2); // PW_RENDERFULLCONTENT
        if ok == 0 {
            ok = PrintWindow(hwnd, hdc_mem, 0);
        }

        let mut bmi = BmpInfo {
            header: BmpHeader {
                bi_size: std::mem::size_of::<BmpHeader>() as u32,
                bi_width: w,
                bi_height: -h, // top-down DIB
                bi_planes: 1,
                bi_bit_count: 32,
                bi_compression: 0, // BI_RGB
                bi_size_image: 0,
                bi_x_pels: 0,
                bi_y_pels: 0,
                bi_clr_used: 0,
                bi_clr_important: 0,
            },
            colors: [0; 3],
        };
        let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
        let got = GetDIBits(hdc_mem, hbm, 0, h as u32, bgra.as_mut_ptr() as *mut c_void, &mut bmi, 0);

        SelectObject(hdc_mem, old_obj);
        DeleteObject(hbm);
        DeleteDC(hdc_mem);

        if ok == 0 || got == 0 {
            return Err(std::io::Error::other(format!("PrintWindow/GetDIBits 失败 (ok={ok}, got={got})")));
        }

        // Convert BGRA -> RGB scanlines with filter byte 0
        let row_rgb = (w as usize) * 3;
        let mut raw = Vec::with_capacity((row_rgb + 1) * (h as usize));
        for row in 0..(h as usize) {
            raw.push(0u8);
            let base = row * (w as usize) * 4;
            for col in 0..(w as usize) {
                let p = base + col * 4;
                raw.push(bgra[p + 2]); // R
                raw.push(bgra[p + 1]); // G
                raw.push(bgra[p]);     // B
            }
        }

        // Pure-Rust PNG encoding (zlib-rs via flate2 + crc32fast)
        let mut png: Vec<u8> = vec![137, 80, 78, 71, 13, 10, 26, 10];
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&(w as u32).to_be_bytes());
        ihdr.extend_from_slice(&(h as u32).to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit RGB
        write_png_chunk(&mut png, b"IHDR", &ihdr);

        let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::new(1));
        enc.write_all(&raw)?;
        let compressed = enc.finish()?;
        write_png_chunk(&mut png, b"IDAT", &compressed);
        write_png_chunk(&mut png, b"IEND", &[]);

        if let Some(parent) = out_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        fs::write(out_path, png)?;
        Ok(())
    }
}

#[cfg(windows)]
fn write_png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_in = Vec::with_capacity(4 + data.len());
    crc_in.extend_from_slice(kind);
    crc_in.extend_from_slice(data);
    out.extend_from_slice(&crc32fast::hash(&crc_in).to_be_bytes());
}

#[cfg(not(windows))]
pub fn capture_window_png(_hwnd_raw: isize, _out_path: &Path) -> std::io::Result<()> {
    Err(std::io::Error::other("离屏截图仅支持 Windows"))
}
