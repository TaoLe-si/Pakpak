//! Pure-Rust native drag-out (`DoDragDrop`) with a real file-icon stack drag image that follows
//! the cursor, plus `ShellExecuteEx` `openas` verb launcher for Windows system association dialog.
//!
//! Why custom instead of `tauri-plugin-drag`: that plugin builds drag bitmaps with GDI `CreateBitmap`
//! (device-dependent, loses alpha channel) and ignores `IDragSourceHelper::InitializeFromBitmap`
//! errors (`let _ =`), which results in NO drag image following the cursor. Here we build a true
//! 32-bit premultiplied BGRA DIB section (`CreateDIBSection`) with real shell file icons and a count
//! badge, call `InitializeFromBitmap` with explicit result checking, and fall back safely.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BgraImage {
    pub w: u32,
    pub h: u32,
    pub data: Vec<u8>, // premultiplied BGRA, length = w*h*4
}

/// Pure-Rust alpha-over blend for premultiplied BGRA pixels.
fn blend_px(dst: &mut [u8], sb: u8, sg: u8, sr: u8, sa: u8) {
    if sa == 0 {
        return;
    }
    if sa == 255 {
        dst[0] = sb;
        dst[1] = sg;
        dst[2] = sr;
        dst[3] = 255;
        return;
    }
    let inv = 255u32 - sa as u32;
    let a = sa as u32;
    dst[0] = (sb as u32 + (dst[0] as u32 * inv + 127) / 255).min(255) as u8;
    dst[1] = (sg as u32 + (dst[1] as u32 * inv + 127) / 255).min(255) as u8;
    dst[2] = (sr as u32 + (dst[2] as u32 * inv + 127) / 255).min(255) as u8;
    dst[3] = (a + (dst[3] as u32 * inv + 127) / 255).min(255) as u8;
}

fn overlay_scaled(dst: &mut BgraImage, src: &BgraImage, dx: i32, dy: i32, dw: i32, dh: i32) {
    if dw <= 0 || dh <= 0 || src.w == 0 || src.h == 0 {
        return;
    }
    for y in 0..dh {
        let py = dy + y;
        if py < 0 || py >= dst.h as i32 {
            continue;
        }
        let sy = (y as u32 * src.h / dw as u32).min(src.h - 1);
        for x in 0..dw {
            let px = dx + x;
            if px < 0 || px >= dst.w as i32 {
                continue;
            }
            let sx = (x as u32 * src.w / dw as u32).min(src.w - 1);
            let si = ((sy * src.w + sx) * 4) as usize;
            let di = ((py as u32 * dst.w + px as u32) * 4) as usize;
            blend_px(&mut dst.data[di..di + 4], src.data[si], src.data[si + 1], src.data[si + 2], src.data[si + 3]);
        }
    }
}

// 5x7 bitmap glyphs for digits 0-9 (each row's lower 5 bits: bit4 = leftmost pixel)
const DIGITS: [[u8; 7]; 10] = [
    [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110], // 0
    [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110], // 1
    [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111], // 2
    [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110], // 3
    [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010], // 4
    [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110], // 5
    [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110], // 6
    [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000], // 7
    [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110], // 8
    [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100], // 9
];

fn draw_digit(dst: &mut BgraImage, ch: u8, x0: i32, y0: i32, scale: i32) {
    if !(b'0'..=b'9').contains(&ch) {
        return;
    }
    let g = DIGITS[(ch - b'0') as usize];
    for (ry, row_bits) in g.iter().enumerate() {
        for col in 0..5 {
            if (row_bits >> (4 - col)) & 1 == 0 {
                continue;
            }
            for sy in 0..scale {
                for sx in 0..scale {
                    let px = x0 + col * scale + sx;
                    let py = y0 + ry as i32 * scale + sy;
                    if px >= 0 && py >= 0 && (px as u32) < dst.w && (py as u32) < dst.h {
                        let di = ((py as u32 * dst.w + px as u32) * 4) as usize;
                        dst.data[di..di + 4].copy_from_slice(&[255, 255, 255, 255]);
                    }
                }
            }
        }
    }
}

/// Composes a file-icon stack with a Pakpak terracotta count badge (pure pixel math, testable anywhere).
pub fn compose_drag_preview(layers: &[BgraImage], count: usize) -> BgraImage {
    let (w, h) = (136u32, 126u32);
    let mut out = BgraImage { w, h, data: vec![0u8; (w * h * 4) as usize] };

    // Fallback generic folder card if icons failed to rasterize
    if layers.is_empty() {
        let mut fallback = BgraImage { w: 60, h: 48, data: vec![0u8; 60 * 48 * 4] };
        for y in 4..44 {
            for x in 2..56 {
                let i = ((y * 60 + x) * 4) as usize;
                fallback.data[i..i + 4].copy_from_slice(&[58, 128, 224, 255]); // warm amber folder (BGR)
            }
        }
        overlay_scaled(&mut out, &fallback, 20, 24, 76, 60);
    }

    // Draw bottom layer(s) first, top layer last (offset stack like Explorer)
    let bottom = layers.iter().rev().skip(1).next();
    if let Some(b) = bottom {
        overlay_scaled(&mut out, b, 8, 12, 68, 68);
    }
    if let Some(top) = layers.first() {
        overlay_scaled(&mut out, top, 26, 22, 72, 72);
    }

    // Count badge bottom-right when dragging multiple items
    if count > 1 {
        let cx: i32 = 108;
        let cy: i32 = 102;
        let r_outer: i32 = 23;
        let r_inner: i32 = 20;
        for y in (cy - r_outer)..=(cy + r_outer) {
            for x in (cx - r_outer)..=(cx + r_outer) {
                if x < 0 || y < 0 || x >= w as i32 || y >= h as i32 {
                    continue;
                }
                let d2 = (x - cx) * (x - cx) + (y - cy) * (y - cy);
                let di = ((y as u32 * w + x as u32) * 4) as usize;
                if d2 <= r_outer * r_outer && d2 > r_inner * r_inner {
                    out.data[di..di + 4].copy_from_slice(&[255, 255, 255, 255]);
                } else if d2 <= r_inner * r_inner {
                    // #b55d44 -> B=68, G=93, R=181
                    out.data[di..di + 4].copy_from_slice(&[68, 93, 181, 255]);
                }
            }
        }
        // Draw count (1..=99, else "99")
        let label = if count >= 99 { "99".to_string() } else { count.to_string() };
        let total_w = (label.len() as i32 * 5 + (label.len() as i32 - 1) * 2) * 2; // glyph 5px + gap 1px, scale 2
        let start_x = cx - total_w / 2;
        let start_y = cy - 7; // 7 rows * scale 2 / 2
        for (idx, ch) in label.bytes().enumerate() {
            draw_digit(&mut out, ch, start_x + idx as i32 * 14, start_y, 2);
        }
    }

    // Safety: enforce premultiplied invariant
    for px in out.data.chunks_exact_mut(4) {
        let a = px[3];
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        } else {
            px[0] = px[0].min(a);
            px[1] = px[1].min(a);
            px[2] = px[2].min(a);
        }
    }
    out
}

#[cfg(windows)]
mod imp {
    use super::{compose_drag_preview, BgraImage};
    use crate::errors::{ApiError, AppResult};
    use std::ffi::c_void;
    use windows::core::*;
    use windows::Win32::Foundation::*;
    use windows::Win32::Graphics::Gdi::{
        BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject,
        GdiFlush, SelectObject, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC,
    };
    use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER, IDataObject};
    use windows::Win32::System::Ole::{
        DoDragDrop, OleInitialize, IDropSource, IDropSource_Impl, DROPEFFECT, DROPEFFECT_COPY,
    };
    use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
    use windows::Win32::UI::Shell::{
        BHID_DataObject, CLSID_DragDropHelper, IDragSourceHelper, ILCreateFromPathW,
        SHCreateShellItemArrayFromIDLists, SHDRAGIMAGE, SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON,
        SHGFI_LARGEICON,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        DestroyIcon, DrawIconEx, DI_NORMAL, HICON,
    };
    use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;
    use windows::Win32::UI::Shell::{
        ShellExecuteExW, SHELLEXECUTEINFOW, SEE_MASK_INVOKEIDLIST, SEE_MASK_NOCLOSEPROCESS,
    };
    use windows::Win32::UI::WindowsAndMessaging::SW_NORMAL;

    fn wide_null(s: &str) -> Vec<u16> {
        let mut v: Vec<u16> = s.encode_utf16().collect();
        v.push(0);
        v
    }

    fn strip_verbatim(p: &str) -> String {
        p.strip_prefix(r"\\?\").unwrap_or(p).to_string()
    }

    /// Rasterizes a shell HICON into a transparent-backed 32bpp premultiplied BGRA image.
    unsafe fn hicon_to_bgra(hicon: HICON, size: i32) -> Option<BgraImage> {
        if hicon.0 == 0 {
            return None;
        }
        let hdc: HDC = CreateCompatibleDC(HDC::default()); if hdc.0 == 0 { return None; }
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = size;
        bmi.bmiHeader.biHeight = -size; // top-down
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB.0 as u32;
        let mut bits: *mut c_void = std::ptr::null_mut();
        let hbm = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, HANDLE::default(), 0).ok()?;
        let old = SelectObject(hdc, hbm);
        std::ptr::write_bytes(bits as *mut u8, 0, (size * size * 4) as usize);
        let drew = DrawIconEx(hdc, 0, 0, hicon, size, size, 0, windows::Win32::Graphics::Gdi::HBRUSH::default(), DI_NORMAL);
        GdiFlush();
        let mut pixels = vec![0u8; (size * size * 4) as usize];
        std::ptr::copy_nonoverlapping(bits as *const u8, pixels.as_mut_ptr(), pixels.len());
        let _ = drew;
        SelectObject(hdc, old);
        let _ = DeleteObject(hbm);
        let _ = DeleteDC(hdc);

        // Convert straight-alpha to premultiplied if GDI produced straight alpha pixels
        let has_unpremult = pixels.chunks_exact(4).any(|p| p[3] < 255 && (p[0] > p[3] || p[1] > p[3] || p[2] > p[3]));
        if has_unpremult {
            for p in pixels.chunks_exact_mut(4) {
                let a = p[3] as u32;
                p[0] = ((p[0] as u32 * a + 127) / 255) as u8;
                p[1] = ((p[1] as u32 * a + 127) / 255) as u8;
                p[2] = ((p[2] as u32 * a + 127) / 255) as u8;
            }
        }
        Some(BgraImage { w: size as u32, h: size as u32, data: pixels })
    }

    fn shell_icon_layer(path: &str, is_dir: bool) -> Option<BgraImage> {
        unsafe {
            let p = strip_verbatim(path);
            let w = wide_null(&p);
            let mut shfi: SHFILEINFOW = std::mem::zeroed();
            let attr = FILE_FLAGS_AND_ATTRIBUTES(if is_dir { 0x10 } else { 0 });
            let flags = SHGFI_ICON | SHGFI_LARGEICON;
            let r = SHGetFileInfoW(PCWSTR(w.as_ptr()), attr, Some(&mut shfi), std::mem::size_of::<SHFILEINFOW>() as u32, flags);
            if r == 0 || shfi.hIcon.0 == 0 {
                return None;
            }
            let out = hicon_to_bgra(shfi.hIcon, 64);
            let _ = DestroyIcon(shfi.hIcon);
            out
        }
    }

    fn upload_dib_section(img: &BgraImage) -> Option<HBITMAP> {
        unsafe {
            let hdc: HDC = CreateCompatibleDC(HDC::default()); if hdc.0 == 0 { return None; }
            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = img.w as i32;
            bmi.bmiHeader.biHeight = -(img.h as i32);
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB.0 as u32;
            let mut bits: *mut c_void = std::ptr::null_mut();
            let hbm = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, HANDLE::default(), 0).ok()?;
            let need = (img.w * img.h * 4) as usize;
            std::ptr::copy_nonoverlapping(img.data.as_ptr(), bits as *mut u8, need);
            let _ = DeleteDC(hdc);
            Some(hbm)
        }
    }

    pub fn make_shell_data_object(paths: &[String]) -> Option<IDataObject> {
        unsafe {
            let mut pidls: Vec<*const windows::Win32::UI::Shell::Common::ITEMIDLIST> = Vec::new();
            for p in paths {
                let clean = strip_verbatim(p);
                let w = wide_null(&clean);
                let pidl = ILCreateFromPathW(PCWSTR(w.as_ptr()));
                if pidl.is_null() {
                    for q in &pidls {
                        CoTaskMemFree(Some(*q as *mut c_void));
                    }
                    return None;
                }
                pidls.push(pidl);
            }
            let arr_res = SHCreateShellItemArrayFromIDLists(&pidls);
            for q in &pidls {
                CoTaskMemFree(Some(*q as *mut c_void));
            }
            let arr = arr_res.ok()?;
            arr.BindToHandler(None, &BHID_DataObject).ok()
        }
    }

    #[implement(IDropSource)]
    pub struct PakDropSource;

    impl IDropSource_Impl for PakDropSource {
        fn QueryContinueDrag(&self, fescapepressed: BOOL, grfkeystate: MODIFIERKEYS_FLAGS) -> HRESULT {
            if fescapepressed.as_bool() {
                DRAGDROP_S_CANCEL
            } else if (grfkeystate & MK_LBUTTON) == MODIFIERKEYS_FLAGS(0) {
                DRAGDROP_S_DROP
            } else {
                S_OK
            }
        }

        fn GiveFeedback(&self, _dweffect: DROPEFFECT) -> HRESULT {
            DRAGDROP_S_USEDEFAULTCURSORS
        }
    }

    /// Must run on the UI thread (OLE apartment already initialized by WebView2).
    pub fn run_ole_drag_with_preview(hwnd_main: isize, paths: &[String]) -> AppResult<String> {
        let paths: Vec<String> = paths.iter().filter(|p| std::path::Path::new(p).exists()).cloned().collect();
        if paths.is_empty() {
            return Err(ApiError::new("DRAG_EMPTY", "拖出文件列表为空或文件已不存在"));
        }

        unsafe {
            let _ = OleInitialize(Some(std::ptr::null_mut()));
            let data_object = make_shell_data_object(&paths)
                .ok_or_else(|| ApiError::new("DRAG_DATAOBJECT", "无法创建 Shell 拖拽数据对象"))?;

            let mut layers = Vec::new();
            for p in paths.iter().take(2) {
                let is_dir = std::fs::metadata(p).map(|m| m.is_dir()).unwrap_or(false);
                if let Some(l) = shell_icon_layer(p, is_dir) {
                    layers.push(l);
                }
            }
            let preview = compose_drag_preview(&layers, paths.len());
            let hbm = upload_dib_section(&preview)
                .ok_or_else(|| ApiError::new("DRAG_BITMAP", "创建拖拽预览位图失败"))?;

            let mut drop_source: Option<IDropSource> = None;
            let drop_result: AppResult<String> = (|| {
                // Attach custom preview image to shell data object via IDragSourceHelper
                if let Ok(helper) = CoCreateInstance::<_, IDragSourceHelper>(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER) {
                    let shdi = SHDRAGIMAGE {
                        sizeDragImage: SIZE { cx: preview.w as i32, cy: preview.h as i32 },
                        ptOffset: POINT { x: 28, y: 26 },
                        hbmpDragImage: hbm,
                        crColorKey: COLORREF(0),
                    };
                    match helper.InitializeFromBitmap(&shdi, &data_object) {
                        Ok(()) => eprintln!("Pakpak drag preview InitializeFromBitmap OK ({}x{})", preview.w, preview.h),
                        Err(e) => {
                            eprintln!("InitializeFromBitmap failed: {:?}, falling back to InitializeFromWindow", e);
                            let hwnd = HWND(hwnd_main);
                            if hwnd.0 == 0 {
                                let _ = e;
                            } else if let Err(e2) = helper.InitializeFromWindow(hwnd, None, &data_object) {
                                eprintln!("InitializeFromWindow fallback also failed: {:?}", e2);
                            }
                        }
                    }
                }

                let ds: IDropSource = PakDropSource.into();
                drop_source = Some(ds.clone());
                let mut effect = DROPEFFECT(0);
                let hr = DoDragDrop(&data_object, &ds, DROPEFFECT_COPY, &mut effect);
                if hr == DRAGDROP_S_DROP {
                    Ok("Dropped".to_string())
                } else {
                    Ok("Cancel".to_string())
                }
            })();
            drop(drop_source);
            let _ = DeleteObject(hbm);
            drop_result
        }
    }

    /// Launches Explorer's native Open With dialog (`openas` verb) which on Windows 10/11 includes
    /// the "始终使用此应用打开" checkbox and writes a valid hashed UserChoice when user confirms.
    /// Returns `(success, process_handle)` (caller owns `process_handle` if nonzero).
    pub fn launch_openas_dialog(hwnd_main: isize, file_path: &str) -> AppResult<(bool, isize)> {
        unsafe {
            let verb = wide_null("openas");
            let file_w = wide_null(&strip_verbatim(file_path));
            let mut sei = SHELLEXECUTEINFOW::default();
            sei.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
            sei.fMask = SEE_MASK_INVOKEIDLIST | SEE_MASK_NOCLOSEPROCESS;
            sei.hwnd = HWND(hwnd_main);
            sei.lpVerb = PCWSTR(verb.as_ptr());
            sei.lpFile = PCWSTR(file_w.as_ptr());
            sei.nShow = SW_NORMAL.0;
            match ShellExecuteExW(&mut sei) {
                Ok(()) => {
                    let h = sei.hProcess.0 as isize;
                    Ok((true, h))
                }
                Err(e) => Err(ApiError::new("SHELL_OPENAS_FAIL", format!("无法打开系统打开方式窗口：{}", e))),
            }
        }
    }

    /// Builds the real DIB bitmap and checks InitializeFromBitmap succeeds on a shell data object.
    /// Does NOT call DoDragDrop (never touches cursor or screen) — safe for integration tests.
    pub fn test_initialize_drag_image(paths: &[String]) -> (bool, bool, usize) {
        unsafe {
            let _ = OleInitialize(Some(std::ptr::null_mut()));
            let data_object = match make_shell_data_object(paths) {
                Some(d) => d,
                None => return (false, false, 0),
            };
            let mut layers = Vec::new();
            for p in paths.iter().take(2) {
                if let Some(l) = shell_icon_layer(p, false) {
                    layers.push(l);
                }
            }
            let _layer_count = layers.len();
            let preview = compose_drag_preview(&layers, paths.len());
            let opaque_px = preview.data.chunks_exact(4).filter(|p| p[3] > 32).count();

            // 2) Our proper DIB section approach -> InitializeFromBitmap must return S_OK
            let ok_dib = if let Some(hbm) = upload_dib_section(&preview) {
                let mut shdi = SHDRAGIMAGE {
                    sizeDragImage: SIZE { cx: preview.w as i32, cy: preview.h as i32 },
                    ptOffset: POINT { x: 28, y: 26 },
                    hbmpDragImage: hbm,
                    crColorKey: COLORREF(0),
                };
                let ok = if let Ok(helper) = CoCreateInstance::<_, IDragSourceHelper>(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER) {
                    helper.InitializeFromBitmap(&shdi, &data_object).is_ok()
                } else {
                    false
                };
                let _ = DeleteObject(hbm);
                ok
            } else {
                false
            };
            (ok_dib, true, opaque_px)
        }
    }
}

pub use imp::*;

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_icon(w: u32, h: u32, b: u8, g: u8, r: u8) -> BgraImage {
        let mut data = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            data.extend_from_slice(&[b, g, r, 255]);
        }
        BgraImage { w, h, data }
    }

    #[test]
    fn preview_composes_stack_and_count_badge_premultiplied() {
        let l1 = solid_icon(32, 32, 10, 20, 30);
        let l2 = solid_icon(32, 32, 40, 50, 60);
        let out = compose_drag_preview(&[l1, l2], 3);
        assert_eq!((out.w, out.h), (136, 126));
        assert_eq!(out.data.len(), (136 * 126 * 4) as usize);
        let opaque = out.data.chunks_exact(4).filter(|p| p[3] == 255).count();
        assert!(opaque > 3000, "expected stacked icons + badge opaque pixels, got {opaque}");
        // Accent badge present (BGR ~ 68,93,181 opaque)
        let badge_px = out.data.chunks_exact(4).filter(|p| p[3] == 255 && p[2] == 181 && p[1] == 93 && p[0] == 68).count();
        assert!(badge_px > 500, "badge circle missing (pixels={badge_px})");
        // Premultiplied invariant holds for every pixel
        assert!(out.data.chunks_exact(4).all(|p| p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3]));
    }

    #[test]
    fn single_item_has_no_badge_and_empty_layers_has_fallback() {
        let l1 = solid_icon(20, 20, 5, 5, 5);
        let single = compose_drag_preview(&[l1], 1);
        let badge_px = single.data.chunks_exact(4).filter(|p| p[3] == 255 && p[2] == 181 && p[1] == 93 && p[0] == 68).count();
        assert_eq!(badge_px, 0, "single-item drag should not draw count badge");
        let empty = compose_drag_preview(&[], 1);
        assert!(empty.data.chunks_exact(4).any(|p| p[3] > 200), "fallback icon should render when layers empty");
    }
}
