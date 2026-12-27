//! Native drag-out with ZERO pre-extraction: exports standard virtual-file clipboard formats
//! (`FileGroupDescriptorW` built from archive metadata + `FileContents` streams) and extracts
//! selected entries ONLY when Explorer requests actual file contents at mouse release (Drop).
//!
//! - Hovering over a folder (DragEnter/DragOver) only reads descriptors — no extraction happens.
//! - Cancelling a drag (Esc / dropping on an invalid target) never calls `GetData(FileContents)`
//!   and therefore extracts nothing at all.
//! - On drop, the first `GetData(FileContents)` extracts selected entries once to a private
//!   staging dir (with real progress events) and then serves disk-backed `IStream`s via
//!   `SHCreateStreamOnFileW` for every requested file. Explorer creates folders/files from the
//!   descriptor list and copies the streams into the destination folder.
//! - `DoDragDrop` MUST run on the UI thread; `ReleaseCapture()` is called right before it so
//!   WebView/Chromium mouse capture does not interfere with OLE mouse tracking.
//! - Pointer feedback uses native OLE `DRAGDROP_S_USEDEFAULTCURSORS`; no drag bitmap is drawn.
//! - `SHCreateDataObject(NULL, ...)` crashes inside shell32 and is NEVER used.

use crate::errors::{ApiError, AppResult};
use crate::util::ProgressReporter;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

#[cfg(windows)]
use crate::engine::SessionStore;

#[derive(Debug, Clone)]
pub struct DropDescriptor {
    /// Relative path inside the drop (e.g. `docs\sub\data.bin`), shown to Explorer in the virtual file list.
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified_ts: i64,
    /// Archive entry path for files (used to locate the staged file after on-drop extraction).
    pub entry_path: Option<String>,
}

pub struct DropOnDemandState {
    #[cfg(windows)]
    pub ss: Arc<SessionStore>,
    #[cfg(windows)]
    pub session_id: String,
    #[cfg(windows)]
    pub selected: Vec<String>,
    #[cfg(windows)]
    pub password: Option<String>,
    pub staging_dir: PathBuf,
    pub reporter: Arc<ProgressReporter>,
    pub descriptors: Vec<DropDescriptor>,
    pub result: Mutex<Option<Result<Vec<PathBuf>, (String, String)>>>,
}

#[cfg(windows)]
pub fn new_drop_state(
    ss: Arc<SessionStore>,
    session_id: String,
    selected: Vec<String>,
    password: Option<String>,
    staging_dir: PathBuf,
    reporter: Arc<ProgressReporter>,
) -> AppResult<Arc<DropOnDemandState>> {
    let session = ss.get(&session_id)?;
    let mut descriptors: Vec<DropDescriptor> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for sel in &selected {
        let sel_clean = sel.trim_matches('/');
        let parent = sel_clean.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
        for e in &session.entries {
            let matches = e.path == sel_clean || e.path.starts_with(&format!("{sel_clean}/"));
            if !matches {
                continue;
            }
            let rel = if parent.is_empty() {
                e.path.as_str()
            } else {
                e.path.strip_prefix(&format!("{parent}/")).unwrap_or(&e.path)
            };
            let name = rel.replace('/', "\\");
            let key = name.to_ascii_lowercase();
            if seen.contains(&key) {
                continue;
            }
            seen.push(key);
            descriptors.push(DropDescriptor {
                name,
                is_dir: e.is_dir,
                size: e.size,
                modified_ts: e.modified_ts,
                entry_path: if e.is_dir { None } else { Some(e.path.clone()) },
            });
        }
    }
    if descriptors.is_empty() {
        return Err(ApiError::new("INVALID_REQUEST", "没有可拖出的文件"));
    }
    Ok(Arc::new(DropOnDemandState {
        ss,
        session_id,
        selected: selected.to_vec(),
        password,
        staging_dir,
        reporter,
        descriptors,
        result: Mutex::new(None),
    }))
}

impl DropOnDemandState {
    pub fn cached_result(&self) -> Option<Result<Vec<PathBuf>, (String, String)>> {
        let g = match self.result.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        g.clone()
    }

    #[cfg(windows)]
    fn extract_once(&self) -> Result<Vec<PathBuf>, (String, String)> {
        let mut guard = match self.result.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if let Some(r) = guard.as_ref() {
            return r.clone();
        }
        let r = crate::engine::extract_for_drag_with_reporter(
            &self.ss,
            &self.session_id,
            &self.selected,
            self.password.clone(),
            &self.staging_dir,
            self.reporter.clone(),
        )
        .map_err(|e| (e.code.clone(), e.message.clone()));
        *guard = Some(r.clone());
        r
    }
}

#[cfg(windows)]
mod win {
    use super::{DropDescriptor, DropOnDemandState};
    use crate::errors::{ApiError, AppResult};
    use std::sync::{Arc, Mutex, OnceLock};
    use windows::core::*;
    use windows::Win32::Foundation::{
        BOOL, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, DV_E_FORMATETC,
        DV_E_LINDEX, E_NOTIMPL, FILETIME, GlobalFree, HGLOBAL, OLE_E_ADVISENOTSUPPORTED, S_OK,
    };
    use windows::Win32::System::Com::{
        IAdviseSink, IDataObject, IDataObject_Impl, IEnumFORMATETC, IEnumFORMATETC_Impl,
        IEnumSTATDATA, IStream, DVASPECT_CONTENT, FORMATETC, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
        TYMED_ISTREAM,
    };
    use windows::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT,
    };
    use windows::Win32::System::Ole::{
        DoDragDrop, OleInitialize, OleUninitialize, IDropSource, IDropSource_Impl, DROPEFFECT,
        DROPEFFECT_COPY,
    };
    use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
    use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
    use windows::Win32::UI::Shell::{
        ShellExecuteExW, FD_ATTRIBUTES, FD_FILESIZE, FD_PROGRESSUI, FD_WRITESTIME, FILEDESCRIPTORW,
        SEE_MASK_INVOKEIDLIST, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, SHCreateMemStream,
        SHCreateStreamOnFileW,
    };
    use windows::Win32::UI::WindowsAndMessaging::SW_NORMAL;

    #[link(name = "user32")]
    extern "system" {
        fn RegisterClipboardFormatW(lpsz_format: PCWSTR) -> u32;
    }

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

    fn register_clipboard_format(name: &str) -> u16 {
        let w = wide_null(name);
        unsafe { RegisterClipboardFormatW(PCWSTR(w.as_ptr())) as u16 }
    }

    pub fn cf_filedescriptor() -> u16 {
        static V: OnceLock<u16> = OnceLock::new();
        *V.get_or_init(|| register_clipboard_format("FileGroupDescriptorW"))
    }

    pub fn cf_filecontents() -> u16 {
        static V: OnceLock<u16> = OnceLock::new();
        *V.get_or_init(|| register_clipboard_format("FileContents"))
    }

    fn unix_to_filetime(ts: i64) -> FILETIME {
        if ts <= 0 {
            return FILETIME::default();
        }
        let ticks = ((ts + 11_644_473_600i64).max(0) as u64).saturating_mul(10_000_000);
        FILETIME {
            dwLowDateTime: (ticks & 0xFFFF_FFFF) as u32,
            dwHighDateTime: (ticks >> 32) as u32,
        }
    }

    #[implement(IDropSource)]
    struct PakDropSource;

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
            // Native OLE pointer feedback (standard copy/move drag cursor); no custom bitmap.
            DRAGDROP_S_USEDEFAULTCURSORS
        }
    }

    struct OleGuard;
    impl Drop for OleGuard {
        fn drop(&mut self) {
            unsafe { OleUninitialize() };
        }
    }

    fn descriptor_format() -> FORMATETC {
        FORMATETC {
            cfFormat: cf_filedescriptor(),
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        }
    }

    fn contents_format() -> FORMATETC {
        FORMATETC {
            cfFormat: cf_filecontents(),
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_ISTREAM.0 as u32,
        }
    }

    #[implement(IEnumFORMATETC)]
    struct VirtualFormatEnum {
        idx: Mutex<usize>,
    }

    impl VirtualFormatEnum {
        fn new_at(pos: usize) -> Self {
            Self { idx: Mutex::new(pos) }
        }
        fn clone_self(&self) -> IEnumFORMATETC {
            let cur = self.idx.lock().map(|g| *g).unwrap_or(0);
            let e: IEnumFORMATETC = VirtualFormatEnum::new_at(cur).into();
            e
        }
    }

    impl IEnumFORMATETC_Impl for VirtualFormatEnum {
        fn Next(&self, celt: u32, rgelt: *mut FORMATETC, pceltfetched: *mut u32) -> windows::core::Result<()> {
            if rgelt.is_null() || celt == 0 {
                if !pceltfetched.is_null() {
                    unsafe { *pceltfetched = 0 };
                }
                return Err(hr_err(S_FALSE_HRESULT));
            }
            let formats = [descriptor_format(), contents_format()];
            let mut idx = self.idx.lock().map_err(|_| hr_err(E_FAIL_HRESULT))?;
            let mut fetched = 0u32;
            for i in 0..celt {
                let pos = *idx + i as usize;
                if pos < formats.len() {
                    unsafe { *rgelt.add(i as usize) = formats[pos] };
                    fetched += 1;
                }
            }
            *idx += fetched as usize;
            if !pceltfetched.is_null() {
                unsafe { *pceltfetched = fetched };
            }
            if fetched == celt { Ok(()) } else { Err(hr_err(S_FALSE_HRESULT)) }
        }

        fn Skip(&self, celt: u32) -> windows::core::Result<()> {
            let mut idx = self.idx.lock().map_err(|_| hr_err(E_FAIL_HRESULT))?;
            let target = (*idx).saturating_add(celt as usize);
            *idx = target.min(2);
            if target <= 2 { Ok(()) } else { Err(hr_err(S_FALSE_HRESULT)) }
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

    pub fn build_filedescriptor_hglobal(descs: &[DropDescriptor]) -> windows::core::Result<HGLOBAL> {
        if descs.is_empty() {
            return Err(hr_err(DV_E_FORMATETC));
        }
        let item_size = std::mem::size_of::<FILEDESCRIPTORW>();
        // FILEGROUPDESCRIPTORW = { UINT cItems; FILEDESCRIPTORW fgd[1]; } -> 4-byte count prefix!
        let total = 4 + item_size * descs.len();
        unsafe {
            let hg = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, total)?;
            let base = GlobalLock(hg);
            if base.is_null() {
                let _ = GlobalFree(hg);
                return Err(hr_err(DV_E_FORMATETC));
            }
            std::ptr::write(base as *mut u32, descs.len() as u32);
            let items_base = (base as *mut u8).add(4);
            for (i, d) in descs.iter().enumerate() {
                let mut fd: FILEDESCRIPTORW = std::mem::zeroed();
                fd.dwFlags = (FD_ATTRIBUTES.0 | FD_FILESIZE.0 | FD_WRITESTIME.0 | FD_PROGRESSUI.0) as u32;
                fd.dwFileAttributes = if d.is_dir { FILE_ATTRIBUTE_DIRECTORY.0 } else { FILE_ATTRIBUTE_NORMAL.0 };
                fd.ftLastWriteTime = unix_to_filetime(d.modified_ts);
                let sz = if d.is_dir { 0 } else { d.size };
                fd.nFileSizeHigh = (sz >> 32) as u32;
                fd.nFileSizeLow = (sz & 0xFFFF_FFFF) as u32;
                let units: Vec<u16> = d.name.encode_utf16().take(259).collect();
                for (j, u) in units.iter().enumerate() {
                    fd.cFileName[j] = *u;
                }
                std::ptr::write(items_base.add(i * item_size) as *mut FILEDESCRIPTORW, fd);
            }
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
    pub struct DropDataObject {
        pub state: Arc<DropOnDemandState>,
        pub stored: Mutex<Vec<(u16, Vec<u8>)>>,
    }

    impl IDataObject_Impl for DropDataObject {
        fn GetData(&self, pformatetc: *const FORMATETC) -> windows::core::Result<STGMEDIUM> {
            unsafe {
                if pformatetc.is_null() {
                    return Err(hr_err(DV_E_FORMATETC));
                }
                let fe = *pformatetc;
                if fe.cfFormat == cf_filedescriptor()
                    && fe.dwAspect == DVASPECT_CONTENT.0
                    && (fe.tymed & (TYMED_HGLOBAL.0 as u32)) != 0
                {
                    // Metadata only — NEVER extracts anything.
                    let hg = build_filedescriptor_hglobal(&self.state.descriptors)?;
                    return Ok(STGMEDIUM {
                        tymed: TYMED_HGLOBAL.0 as u32,
                        u: STGMEDIUM_0 { hGlobal: hg },
                        pUnkForRelease: std::mem::ManuallyDrop::new(None),
                    });
                }
                if fe.cfFormat == cf_filecontents()
                    && fe.dwAspect == DVASPECT_CONTENT.0
                    && (fe.tymed & (TYMED_ISTREAM.0 as u32)) != 0
                {
                    // Frame content request: THIS only happens when the user drops on a real target.
                    // Note: Explorer passes a combined mask (H GLOBAL|ISTREAM|ISTORAGE = 13); we may
                    // choose any medium in the mask and return TYMED_ISTREAM.
                    if fe.lindex < 0 {
                        return Err(hr_err(DV_E_LINDEX));
                    }
                    let idx = fe.lindex as usize;
                    let desc = self.state.descriptors.get(idx).ok_or_else(|| hr_err(DV_E_LINDEX))?;
                    if desc.is_dir {
                        // Directory entries carry no data stream; satisfy callers with an empty stream.
                        if let Some(empty) = SHCreateMemStream(Some(&[])) {
                            return Ok(STGMEDIUM {
                                tymed: TYMED_ISTREAM.0 as u32,
                                u: STGMEDIUM_0 { pstm: std::mem::ManuallyDrop::new(Some(empty)) },
                                pUnkForRelease: std::mem::ManuallyDrop::new(None),
                            });
                        }
                        return Err(hr_err(DV_E_FORMATETC));
                    }
                    // First FileContents request at drop triggers the single on-demand extraction.
                    self.state.extract_once().map_err(|_| hr_err(DV_E_FORMATETC))?;
                    let entry_path = desc.entry_path.as_deref().ok_or_else(|| hr_err(DV_E_FORMATETC))?;
                    let rel = crate::util::sanitize_relative_path(entry_path).ok_or_else(|| hr_err(DV_E_FORMATETC))?;
                    let file_path = self.state.staging_dir.join(rel);
                    let clean = clean_path_str(&file_path);
                    let wide = wide_null(&clean);
                    let stream: IStream = SHCreateStreamOnFileW(PCWSTR(wide.as_ptr()), 0 /* STGM_READ */)
                        .map_err(|_| hr_err(DV_E_FORMATETC))?;
                    return Ok(STGMEDIUM {
                        tymed: TYMED_ISTREAM.0 as u32,
                        u: STGMEDIUM_0 { pstm: std::mem::ManuallyDrop::new(Some(stream)) },
                        pUnkForRelease: std::mem::ManuallyDrop::new(None),
                    });
                }
                // Serve any SetData-stored HGLOBAL formats (pure-Rust map; never SHCreateDataObject).
                if fe.tymed == (TYMED_HGLOBAL.0 as u32) {
                    if let Ok(map) = self.stored.lock() {
                        if let Some((_, bytes)) = map.iter().find(|(cf, _)| *cf == fe.cfFormat) {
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
                let fe = *pformatetc;
                if fe.cfFormat == cf_filedescriptor()
                    && fe.dwAspect == DVASPECT_CONTENT.0
                    && (fe.tymed & (TYMED_HGLOBAL.0 as u32)) != 0
                {
                    return S_OK;
                }
                if fe.cfFormat == cf_filecontents()
                    && fe.dwAspect == DVASPECT_CONTENT.0
                    && (fe.tymed & (TYMED_ISTREAM.0 as u32)) != 0
                {
                    if fe.lindex < 0 {
                        return S_OK;
                    }
                    return match self.state.descriptors.get(fe.lindex as usize) {
                        Some(d) if !d.is_dir => S_OK,
                        Some(_) => DV_E_LINDEX,
                        None => DV_E_LINDEX,
                    };
                }
                if fe.tymed == (TYMED_HGLOBAL.0 as u32) {
                    if let Ok(map) = self.stored.lock() {
                        if map.iter().any(|(cf, _)| *cf == fe.cfFormat) {
                            return S_OK;
                        }
                    }
                }
            }
            DV_E_FORMATETC
        }

        fn GetCanonicalFormatEtc(&self, _pformatectin: *const FORMATETC, pformatetcout: *mut FORMATETC) -> HRESULT {
            unsafe {
                if !pformatetcout.is_null() {
                    (*pformatetcout).ptd = std::ptr::null_mut();
                }
            }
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
            let e: IEnumFORMATETC = VirtualFormatEnum::new_at(0).into();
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

    pub fn make_drop_data_object(state: Arc<DropOnDemandState>) -> IDataObject {
        let obj: IDataObject = DropDataObject { state, stored: Mutex::new(Vec::new()) }.into();
        obj
    }

    /// Runs the real OLE DoDragDrop with our virtual-file data object.
    /// MUST run on the UI thread (so OLE has accurate mouse/keyboard state).
    pub fn run_ole_drag_object(data_object: IDataObject) -> AppResult<String> {
        unsafe { let _ = OleInitialize(Some(std::ptr::null_mut())); }
        let _ole_guard = OleGuard;
        crate::win32::release_capture();
        let ds: IDropSource = PakDropSource.into();
        let mut effect = DROPEFFECT_COPY;
        let hr = unsafe { DoDragDrop(&data_object, &ds, DROPEFFECT_COPY, &mut effect) };
        if hr == DRAGDROP_S_DROP && (effect.0 & DROPEFFECT_COPY.0) != 0 {
            Ok("Dropped".to_string())
        } else {
            Ok("Cancel".to_string())
        }
    }

    /// Launches Explorer's native Open With dialog (`openas` verb) for one extension.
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

}

#[cfg(windows)]
pub use win::*;
