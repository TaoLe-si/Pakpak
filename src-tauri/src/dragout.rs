//! Native drag-out (`DoDragDrop`) with deferred `CF_HDROP` delivery and system cursor feedback.
//!
//! - `DoDragDrop` starts IMMEDIATELY on a dedicated OLE STA thread at drag threshold. Because OLE
//!   tracks the mouse button from the start, releasing early never triggers a bogus instant drop.
//! - A background worker extracts selected entries to a private staging dir while emitting real
//!   `task-progress` events (task card + bottom status bar progress bar update live).
//! - `DragOutDataObject` serves `CF_HDROP`: when Explorer drops on a target and calls `GetData`,
//!   it waits on a Condvar for staging extraction (or aborts immediately if cancelled).
//! - No custom bitmap drag images are drawn — `GiveFeedback` switches the pointer itself to the
//!   system copy pointer (`OCR_COPY` = 32651, arrow with `+`), restoring arrow on end.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub struct StageInner {
    pub finished: bool,
    pub success: bool,
    pub items: Vec<PathBuf>,
}

pub struct DragStageShared {
    pub mu: Mutex<StageInner>,
    pub cv: Condvar,
    pub cancel: Arc<AtomicBool>,
}

pub fn new_drag_stage_shared(cancel: Arc<AtomicBool>) -> Arc<DragStageShared> {
    Arc::new(DragStageShared {
        mu: Mutex::new(StageInner { finished: false, success: false, items: Vec::new() }),
        cv: Condvar::new(),
        cancel,
    })
}

pub fn complete_drag_stage(shared: &DragStageShared, ok_items: Option<Vec<PathBuf>>) {
    if let Ok(mut g) = shared.mu.lock() {
        if !g.finished {
            match ok_items {
                Some(items) if !items.is_empty() => {
                    g.items = items;
                    g.success = true;
                }
                _ => {
                    g.success = false;
                }
            }
            g.finished = true;
        }
        shared.cv.notify_all();
    }
}

pub fn abort_drag_stage(shared: &DragStageShared) {
    if let Ok(mut g) = shared.mu.lock() {
        if !g.finished {
            g.success = false;
            g.finished = true;
        }
        shared.cv.notify_all();
    }
}

/// Pure-Rust wait (cross-platform, testable without COM or UI). Returns Some(items) only if
/// extraction completed successfully and was not cancelled.
pub fn wait_for_stage_items(shared: &DragStageShared, timeout_ms: u64) -> Option<Vec<PathBuf>> {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut g = shared.mu.lock().ok()?;
    loop {
        if g.finished {
            if g.success && !g.items.is_empty() {
                return Some(g.items.clone());
            }
            return None;
        }
        if shared.cancel.load(Ordering::Relaxed) {
            return None;
        }
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        let remaining = (deadline - now).min(Duration::from_millis(150));
        let (guard, _) = shared.cv.wait_timeout(g, remaining).ok()?;
        g = guard;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn stage_wait_blocks_until_worker_finishes_then_returns_items() {
        let cancel = Arc::new(AtomicBool::new(false));
        let shared = new_drag_stage_shared(cancel);
        let s2 = shared.clone();
        let h = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(60));
            complete_drag_stage(&s2, Some(vec![PathBuf::from("C:/tmp/a.txt"), PathBuf::from("C:/tmp/docs")]));
        });
        let got = wait_for_stage_items(&shared, 3000).expect("should return staged items");
        assert_eq!(got.len(), 2);
        h.join().unwrap();
    }

    #[test]
    fn stage_wait_aborts_immediately_on_cancel_or_failure() {
        let cancel = Arc::new(AtomicBool::new(true));
        let shared = new_drag_stage_shared(cancel);
        let t0 = Instant::now();
        assert!(wait_for_stage_items(&shared, 30_000).is_none());
        assert!(t0.elapsed().as_millis() < 1000, "cancel must not block waiter");

        let cancel2 = Arc::new(AtomicBool::new(false));
        let shared2 = new_drag_stage_shared(cancel2);
        complete_drag_stage(&shared2, None);
        assert!(wait_for_stage_items(&shared2, 1000).is_none());
    }
}

#[cfg(windows)]
mod win {
    use super::{wait_for_stage_items, DragStageShared};
    use crate::errors::{ApiError, AppResult};
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use windows::core::*;
    use windows::Win32::Foundation::{
        BOOL, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, DV_E_FORMATETC,
        E_NOTIMPL, GlobalFree, HGLOBAL, HINSTANCE, OLE_E_ADVISENOTSUPPORTED, S_OK,
    };
    use windows::Win32::System::Com::{
        IDataObject, IDataObject_Impl, IAdviseSink, IEnumFORMATETC, IEnumFORMATETC_Impl, IEnumSTATDATA,
        FORMATETC, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL, DVASPECT_CONTENT,
    };
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
    use windows::Win32::System::Ole::{
        DoDragDrop, OleInitialize, OleUninitialize, IDropSource, IDropSource_Impl, CF_HDROP,
        DROPEFFECT, DROPEFFECT_COPY,
    };
    use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
    use windows::Win32::UI::Shell::{
        DragQueryFileW, HDROP, ShellExecuteExW, SHELLEXECUTEINFOW, SEE_MASK_INVOKEIDLIST,
        SEE_MASK_NOCLOSEPROCESS, DROPFILES,
    };
    use windows::Win32::UI::WindowsAndMessaging::{LoadCursorW, SetCursor, IDC_ARROW, SW_NORMAL};

    // Standard system OLE copy cursor resource (OCR_COPY = 32651, arrow with "+" badge)
    const IDC_COPY_PTR: PCWSTR = PCWSTR(32651usize as *const u16);
    const S_FALSE_HRESULT: HRESULT = HRESULT(1);
    const E_FAIL_HRESULT: HRESULT = HRESULT(-2147467259i32);

    fn hr_err(hr: HRESULT) -> windows::core::Error {
        windows::core::Error::new(hr, HSTRING::new())
    }

    fn wide_null(s: &str) -> Vec<u16> {
        let mut v: Vec<u16> = s.encode_utf16().collect();
        v.push(0);
        v
    }

    fn clean_path_str(p: &std::path::Path) -> String {
        let s = p.to_string_lossy().to_string();
        s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
    }

    unsafe fn set_copy_pointer() {
        if let Ok(cur) = LoadCursorW(HINSTANCE::default(), IDC_COPY_PTR) {
            let _ = SetCursor(cur);
        }
    }

    unsafe fn set_arrow_pointer() {
        if let Ok(cur) = LoadCursorW(HINSTANCE::default(), IDC_ARROW) {
            let _ = SetCursor(cur);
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

        fn GiveFeedback(&self, dweffect: DROPEFFECT) -> HRESULT {
            unsafe {
                let cursor_pcw = if (dweffect.0 & DROPEFFECT_COPY.0) != 0 { IDC_COPY_PTR } else { IDC_ARROW };
                match LoadCursorW(HINSTANCE::default(), cursor_pcw) {
                    Ok(cur) => {
                        let _ = SetCursor(cur);
                        S_OK
                    }
                    Err(_) => DRAGDROP_S_USEDEFAULTCURSORS,
                }
            }
        }
    }

    fn cf_hdrop_format() -> FORMATETC {
        FORMATETC {
            cfFormat: CF_HDROP.0,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        }
    }

    fn is_cfhdrop_supported(pformatetc: *const FORMATETC) -> bool {
        unsafe {
            if let Some(fe) = pformatetc.as_ref() {
                fe.cfFormat == CF_HDROP.0
                    && fe.dwAspect == DVASPECT_CONTENT.0
                    && fe.tymed == (TYMED_HGLOBAL.0 as u32)
            } else {
                false
            }
        }
    }

    #[implement(IEnumFORMATETC)]
    struct HDropFormatEnum {
        idx: Mutex<usize>,
    }

    impl HDropFormatEnum {
        fn new_at(pos: usize) -> Self {
            Self { idx: Mutex::new(pos) }
        }
        fn clone_self(&self) -> IEnumFORMATETC {
            let cur = self.idx.lock().map(|g| *g).unwrap_or(0);
            let e: IEnumFORMATETC = HDropFormatEnum::new_at(cur).into();
            e
        }
    }

    impl IEnumFORMATETC_Impl for HDropFormatEnum {
        fn Next(&self, celt: u32, rgelt: *mut FORMATETC, pceltfetched: *mut u32) -> windows::core::Result<()> {
            if rgelt.is_null() || celt == 0 {
                if !pceltfetched.is_null() {
                    unsafe { *pceltfetched = 0 };
                }
                return Err(hr_err(S_FALSE_HRESULT));
            }
            let mut idx = self.idx.lock().map_err(|_| hr_err(E_FAIL_HRESULT))?;
            let mut fetched = 0u32;
            for i in 0..celt {
                if *idx == 0 {
                    unsafe { *rgelt.add(i as usize) = cf_hdrop_format() };
                    *idx += 1;
                    fetched += 1;
                }
            }
            if !pceltfetched.is_null() {
                unsafe { *pceltfetched = fetched };
            }
            if fetched == celt { Ok(()) } else { Err(hr_err(S_FALSE_HRESULT)) }
        }

        fn Skip(&self, celt: u32) -> windows::core::Result<()> {
            let mut idx = self.idx.lock().map_err(|_| hr_err(E_FAIL_HRESULT))?;
            let target = (*idx).saturating_add(celt as usize);
            *idx = target.min(1);
            if target <= 1 { Ok(()) } else { Err(hr_err(S_FALSE_HRESULT)) }
        }

        fn Reset(&self) -> windows::core::Result<()> {
            if let Ok(mut idx) = self.idx.lock() {
                *idx = 0;
            }
            Ok(())
        }

        fn Clone(&self) -> windows::core::Result<IEnumFORMATETC> {
            Ok(self.clone_self())
        }
    }

    pub fn build_cfhdrop_hglobal(paths: &[PathBuf]) -> windows::core::Result<HGLOBAL> {
        if paths.is_empty() {
            return Err(hr_err(DV_E_FORMATETC));
        }
        let mut wide: Vec<u16> = Vec::new();
        for p in paths {
            let s = clean_path_str(p);
            wide.extend(s.encode_utf16());
            wide.push(0);
        }
        wide.push(0);

        let header_size = std::mem::size_of::<DROPFILES>();
        let total = header_size + wide.len() * 2;
        unsafe {
            let hg = GlobalAlloc(GMEM_MOVEABLE, total)?;
            let ptr = GlobalLock(hg);
            if ptr.is_null() {
                let _ = GlobalFree(hg);
                return Err(hr_err(DV_E_FORMATETC));
            }
            let hdr = ptr as *mut DROPFILES;
            std::ptr::write_bytes(hdr, 0, 1);
            (*hdr).pFiles = header_size as u32;
            (*hdr).fWide = BOOL(1);
            std::ptr::copy_nonoverlapping(wide.as_ptr(), (ptr as *mut u8).add(header_size) as *mut u16, wide.len());
            let _ = GlobalUnlock(hg);
            Ok(hg)
        }
    }

    fn hglobal_to_vec(hg: HGLOBAL) -> Vec<u8> {
        unsafe {
            let sz = GlobalSize(hg);
            if sz == 0 {
                return Vec::new();
            }
            let ptr = GlobalLock(hg);
            if ptr.is_null() {
                return Vec::new();
            }
            let mut v = vec![0u8; sz];
            std::ptr::copy_nonoverlapping(ptr as *const u8, v.as_mut_ptr(), sz);
            let _ = GlobalUnlock(hg);
            v
        }
    }

    fn vec_to_hglobal(v: &[u8]) -> windows::core::Result<HGLOBAL> {
        unsafe {
            let hg = GlobalAlloc(GMEM_MOVEABLE, v.len().max(1))?;
            let ptr = GlobalLock(hg);
            if ptr.is_null() {
                let _ = GlobalFree(hg);
                return Err(hr_err(DV_E_FORMATETC));
            }
            if !v.is_empty() {
                std::ptr::copy_nonoverlapping(v.as_ptr(), ptr as *mut u8, v.len());
            }
            let _ = GlobalUnlock(hg);
            Ok(hg)
        }
    }

    #[implement(IDataObject)]
    pub struct DragOutDataObject {
        pub shared: Arc<DragStageShared>,
        pub stored: Mutex<Vec<(u16, Vec<u8>)>>, // pure-Rust SetData property storage (NO SHCreateDataObject!)
    }

    impl IDataObject_Impl for DragOutDataObject {
        fn GetData(&self, pformatetc: *const FORMATETC) -> windows::core::Result<STGMEDIUM> {
            unsafe {
                if pformatetc.is_null() {
                    return Err(hr_err(DV_E_FORMATETC));
                }
                if is_cfhdrop_supported(pformatetc) {
                    let items = wait_for_stage_items(&self.shared, 300_000)
                        .ok_or_else(|| hr_err(DV_E_FORMATETC))?;
                    let hg = build_cfhdrop_hglobal(&items)?;
                    return Ok(STGMEDIUM {
                        tymed: TYMED_HGLOBAL.0 as u32,
                        u: STGMEDIUM_0 { hGlobal: hg },
                        pUnkForRelease: std::mem::ManuallyDrop::new(None),
                    });
                }
                // Serve previously SetData stored formats from our own pure-Rust map
                if (*pformatetc).tymed == (TYMED_HGLOBAL.0 as u32) {
                    if let Ok(map) = self.stored.lock() {
                        if let Some((_, bytes)) = map.iter().find(|(cf, _)| *cf == (*pformatetc).cfFormat) {
                            let hg = vec_to_hglobal(bytes)?;
                            return Ok(STGMEDIUM {
                                tymed: TYMED_HGLOBAL.0 as u32,
                                u: STGMEDIUM_0 { hGlobal: hg },
                                pUnkForRelease: std::mem::ManuallyDrop::new(None),
                            });
                        }
                    }
                }
                Err(hr_err(DV_E_FORMATETC))
            }
        }

        fn GetDataHere(&self, _pformatetc: *const FORMATETC, _pmedium: *mut STGMEDIUM) -> windows::core::Result<()> {
            Err(hr_err(DV_E_FORMATETC))
        }

        fn QueryGetData(&self, pformatetc: *const FORMATETC) -> HRESULT {
            unsafe {
                if pformatetc.is_null() {
                    return DV_E_FORMATETC;
                }
                if is_cfhdrop_supported(pformatetc) {
                    return S_OK;
                }
                if (*pformatetc).tymed == (TYMED_HGLOBAL.0 as u32) {
                    if let Ok(map) = self.stored.lock() {
                        if map.iter().any(|(cf, _)| *cf == (*pformatetc).cfFormat) {
                            return S_OK;
                        }
                    }
                }
            }
            DV_E_FORMATETC
        }

        fn GetCanonicalFormatEtc(&self, _pformatectin: *const FORMATETC, pformatetcout: *mut FORMATETC) -> HRESULT {
            unsafe { if !pformatetcout.is_null() { (*pformatetcout).ptd = std::ptr::null_mut() } };
            E_NOTIMPL
        }

        fn SetData(&self, pformatetc: *const FORMATETC, pmedium: *const STGMEDIUM, frelease: BOOL) -> windows::core::Result<()> {
            unsafe {
                if pformatetc.is_null() || pmedium.is_null() {
                    return Ok(());
                }
                if (*pmedium).tymed == (TYMED_HGLOBAL.0 as u32) {
                    let hg = (*pmedium).u.hGlobal;
                    let bytes = hglobal_to_vec(hg);
                    let cf = (*pformatetc).cfFormat;
                    if let Ok(mut map) = self.stored.lock() {
                        map.retain(|(c, _)| *c != cf);
                        map.push((cf, bytes));
                    }
                    if frelease.as_bool() {
                        let _ = GlobalFree(hg);
                    }
                }
            }
            Ok(())
        }

        fn EnumFormatEtc(&self, _dwdirection: u32) -> windows::core::Result<IEnumFORMATETC> {
            let e: IEnumFORMATETC = HDropFormatEnum::new_at(0).into();
            Ok(e)
        }

        fn DAdvise(
            &self,
            _pformatetc: *const FORMATETC,
            _advf: u32,
            _padvsink: Option<&IAdviseSink>,
        ) -> windows::core::Result<u32> {
            Err(hr_err(OLE_E_ADVISENOTSUPPORTED))
        }

        fn DUnadvise(&self, _dwconnection: u32) -> windows::core::Result<()> {
            Err(hr_err(OLE_E_ADVISENOTSUPPORTED))
        }

        fn EnumDAdvise(&self) -> windows::core::Result<IEnumSTATDATA> {
            Err(hr_err(OLE_E_ADVISENOTSUPPORTED))
        }
    }

    pub fn create_deferred_data_object(shared: Arc<DragStageShared>) -> AppResult<IDataObject> {
        let obj: IDataObject = DragOutDataObject { shared, stored: Mutex::new(Vec::new()) }.into();
        Ok(obj)
    }

    struct CursorGuard;
    impl Drop for CursorGuard {
        fn drop(&mut self) {
            unsafe { set_arrow_pointer() };
        }
    }

    /// Runs on a DEDICATED OLE STA thread (never on main window UI thread, never on async pool).
    struct OleGuard;
    impl Drop for OleGuard {
        fn drop(&mut self) {
            unsafe { OleUninitialize() };
        }
    }

    pub fn run_deferred_ole_drag_on_this_thread(shared: Arc<DragStageShared>) -> AppResult<String> {
        unsafe { let _ = OleInitialize(Some(std::ptr::null_mut())); }
        let _ole_guard = OleGuard;       // dropped last
        let _cursor_guard = CursorGuard; // dropped first -> restores arrow cursor before OleUninitialize
        let data_object = create_deferred_data_object(shared)?;
        let ds: IDropSource = PakDropSource.into();

        unsafe { set_copy_pointer() };
        let mut effect = DROPEFFECT(0);
        let hr = unsafe { DoDragDrop(&data_object, &ds, DROPEFFECT_COPY, &mut effect) };

        if hr == DRAGDROP_S_DROP {
            Ok("Dropped".to_string())
        } else {
            Ok("Cancel".to_string())
        }
    }

    pub fn launch_openas_dialog(hwnd_main: isize, file_path: &str) -> AppResult<(bool, isize)> {
        unsafe {
            let verb = wide_null("openas");
            let file_w = wide_null(file_path.strip_prefix(r"\\?\").unwrap_or(file_path));
            let mut sei = SHELLEXECUTEINFOW::default();
            sei.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
            sei.fMask = SEE_MASK_INVOKEIDLIST | SEE_MASK_NOCLOSEPROCESS;
            sei.hwnd = windows::Win32::Foundation::HWND(hwnd_main);
            sei.lpVerb = PCWSTR(verb.as_ptr());
            sei.lpFile = PCWSTR(file_w.as_ptr());
            sei.nShow = SW_NORMAL.0;
            match ShellExecuteExW(&mut sei) {
                Ok(()) => Ok((true, sei.hProcess.0 as isize)),
                Err(e) => Err(ApiError::new("SHELL_OPENAS_FAIL", format!("无法打开系统打开方式窗口：{}", e))),
            }
        }
    }

    /// Test helper: builds CF_HDROP HGLOBAL and reads it back via DragQueryFileW.
    #[allow(dead_code)]
    pub fn test_cfhdrop_roundtrip_paths(paths: &[PathBuf]) -> Vec<String> {
        unsafe {
            let hg = match build_cfhdrop_hglobal(paths) {
                Ok(h) => h,
                Err(_) => return Vec::new(),
            };
            let hd = HDROP(hg.0 as isize);
            let count = DragQueryFileW(hd, 0xFFFF_FFFF, None);
            let mut out = Vec::new();
            for i in 0..count {
                let mut buf = [0u16; 1024];
                let n = DragQueryFileW(hd, i, Some(buf.as_mut_slice()));
                if n > 0 {
                    out.push(String::from_utf16_lossy(&buf[..n as usize]));
                }
            }
            let _ = GlobalFree(hg);
            out
        }
    }
}

#[cfg(windows)]
pub use win::*;
