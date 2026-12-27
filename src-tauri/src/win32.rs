//! Minimal, self-contained Win32 Shell / FileSystem FFI bindings (system DLLs only).
//! Used for file associations (SHChangeNotify/AssocQueryString), ShellExecute, Recycle Bin
//! and drive free-space queries. No external archive engine or DLL is loaded.

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::path::{Path, PathBuf};

    #[link(name = "shlwapi")]
    extern "system" {
        fn AssocQueryStringW(
            flags: u32,
            str: i32,
            pszassoc: *const u16,
            pszextra: *const u16,
            pszout: *mut u16,
            pcchout: *mut u32,
        ) -> i32;
    }

    #[link(name = "shell32")]
    extern "system" {
        fn SHChangeNotify(weventid: i32, uflags: u32, dwitem1: *const c_void, dwitem2: *const c_void);
        fn ShellExecuteW(
            hwnd: *mut c_void,
            lpoperation: *const u16,
            lpfile: *const u16,
            lpparameters: *const u16,
            lpdirectory: *const u16,
            nshowcmd: i32,
        ) -> *mut c_void;
        fn SHFileOperationW(lpfileop: *mut ShFileOpStructW) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetLogicalDrives() -> u32;
        fn GetDiskFreeSpaceExW(
            lpdirectoryname: *const u16,
            lpfreebytesavailabletocaller: *mut u64,
            lptotalnumberofbytes: *mut u64,
            lptotalnumberoffreebytes: *mut u64,
        ) -> i32;
        fn GetVolumeInformationW(
            lprootpathname: *const u16,
            lpvolumenamebuffer: *mut u16,
            nvolumenamesize: u32,
            lpvolumeserialnumber: *mut u32,
            lpmaximumcomponentlength: *mut u32,
            lpfilesystemflags: *mut u32,
            lpfilesystemnamebuffer: *mut u16,
            nfilesystemnamesize: u32,
        ) -> i32;
        fn GetDriveTypeW(lprootpathname: *const u16) -> u32;
    }


    #[link(name = "user32")]
    extern "system" {
        fn EnumWindows(lp_enum_func: unsafe extern "system" fn(*mut c_void, isize) -> i32, l_param: isize) -> i32;
        fn GetWindowThreadProcessId(hwnd: *mut c_void, lpdw_process_id: *mut u32) -> u32;
        fn EnumChildWindows(hwnd_parent: *mut c_void, lp_enum_func: unsafe extern "system" fn(*mut c_void, isize) -> i32, l_param: isize) -> i32;
        fn GetClassNameW(hwnd: *mut c_void, lpclass_name: *mut u16, n_max_count: i32) -> i32;
        fn IsWindowVisible(hwnd: *mut c_void) -> i32;
        fn GetWindowRect(hwnd: *mut c_void, lp_rect: *mut WRect) -> i32;
        fn MessageBoxW(hwnd: *mut c_void, lp_text: *const u16, lp_caption: *const u16, u_type: u32) -> i32;
        fn ReleaseCapture() -> i32;
        fn GetAsyncKeyState(v_key: i32) -> i16;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(dw_desired_access: u32, b_inherit_handle: i32, dw_process_id: u32) -> *mut c_void;
        fn WaitForSingleObject(h_handle: *mut c_void, dw_milliseconds: u32) -> u32;
        fn CloseHandle(h_object: *mut c_void) -> i32;
        fn GetCurrentProcessId() -> u32;
    }

    #[repr(C)]
    struct WRect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct ShFileOpStructW {
        hwnd: *mut c_void,
        w_func: u32,
        p_from: *const u16,
        p_to: *const u16,
        f_flags: u16,
        f_any_operations_aborted: i32,
        h_name_mappings: *mut c_void,
        lpsz_progress_title: *const u16,
    }

    pub fn wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn from_wide_slice(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len])
    }

    pub struct DriveRaw {
        pub path: String,
        pub label: String,
        pub total_bytes: u64,
        pub free_bytes: u64,
        pub drive_type: String,
    }

    pub fn list_drives_raw() -> Vec<DriveRaw> {
        let mask = unsafe { GetLogicalDrives() };
        let mut out = Vec::new();
        for i in 0..26u32 {
            if mask & (1u32 << i) == 0 {
                continue;
            }
            let root = format!("{}:\\", (b'A' + i as u8) as char);
            let wroot = wide_null(&root);
            let dtype = unsafe { GetDriveTypeW(wroot.as_ptr()) };
            let drive_type = match dtype {
                2 => "removable",
                3 => "fixed",
                4 => "network",
                5 => "cdrom",
                6 => "ramdisk",
                _ => "unknown",
            };
            let mut label_buf = [0u16; 256];
            let mut fs_buf = [0u16; 64];
            let mut serial = 0u32;
            let mut max_comp = 0u32;
            let mut flags = 0u32;
            let ok = unsafe {
                GetVolumeInformationW(
                    wroot.as_ptr(),
                    label_buf.as_mut_ptr(),
                    label_buf.len() as u32,
                    &mut serial,
                    &mut max_comp,
                    &mut flags,
                    fs_buf.as_mut_ptr(),
                    fs_buf.len() as u32,
                )
            };
            let label = if ok != 0 { from_wide_slice(&label_buf) } else { String::new() };
            let mut free_avail = 0u64;
            let mut total = 0u64;
            let mut free_total = 0u64;
            let ok2 = unsafe {
                GetDiskFreeSpaceExW(
                    wroot.as_ptr(),
                    &mut free_avail,
                    &mut total,
                    &mut free_total,
                )
            };
            let (total_bytes, free_bytes) = if ok2 != 0 {
                (total, free_avail)
            } else {
                (0, 0)
            };
            out.push(DriveRaw {
                path: root,
                label,
                total_bytes,
                free_bytes,
                drive_type: drive_type.to_string(),
            });
        }
        out
    }

    pub fn disk_free_space(path: &Path) -> Option<u64> {
        // Walk up to nearest existing ancestor (drive root always exists)
        let mut cur = path.to_path_buf();
        loop {
            if cur.exists() {
                break;
            }
            if !cur.pop() {
                break;
            }
        }
        let w = wide_null(&cur.to_string_lossy());
        let mut free_avail = 0u64;
        let mut total = 0u64;
        let mut free_t = 0u64;
        let ok = unsafe {
            GetDiskFreeSpaceExW(w.as_ptr(), &mut free_avail, &mut total, &mut free_t)
        };
        if ok != 0 {
            Some(free_avail)
        } else {
            None
        }
    }

    pub fn shell_open(path: &str) -> Result<(), String> {
        let verb = wide_null("open");
        let target = wide_null(path);
        let ret = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1, // SW_SHOWNORMAL
            )
        };
        if (ret as isize) > 32 {
            Ok(())
        } else {
            Err(format!("系统无法打开该项目 (ShellExecute 返回 {:?})", ret as isize))
        }
    }

    pub fn reveal_in_explorer(path: &str) -> Result<(), String> {
        std::process::Command::new("explorer.exe")
            .arg(format!("/select,\"{path}\""))
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("打开资源管理器失败: {e}"))
    }

    pub fn move_to_recycle_bin(path: &Path) -> Result<(), String> {
        // SHFileOperationW requires double-NUL terminated path list
        let mut from: Vec<u16> = path.to_string_lossy().encode_utf16().collect();
        from.push(0);
        from.push(0);
        let mut op = ShFileOpStructW {
            hwnd: std::ptr::null_mut(),
            w_func: 3, // FO_DELETE
            p_from: from.as_ptr(),
            p_to: std::ptr::null(),
            f_flags: (0x40 | 0x10 | 0x04) as u16, // FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT
            f_any_operations_aborted: 0,
            h_name_mappings: std::ptr::null_mut(),
            lpsz_progress_title: std::ptr::null(),
        };
        let rc = unsafe { SHFileOperationW(&mut op) };
        if rc != 0 {
            return Err(format!("移入回收站失败 (错误码 {rc})"));
        }
        Ok(())
    }

    const ASSOCSTR_PROGID: i32 = 20;
    const ASSOCF_NONE: u32 = 0;

    pub fn effective_prog_id(ext_with_dot: &str) -> String {
        let assoc = wide_null(ext_with_dot);
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let hr = unsafe {
            AssocQueryStringW(
                ASSOCF_NONE,
                ASSOCSTR_PROGID,
                assoc.as_ptr(),
                std::ptr::null(),
                buf.as_mut_ptr(),
                &mut len,
            )
        };
        if hr >= 0 && len > 0 {
            let n = (len as usize).min(buf.len());
            let s = String::from_utf16_lossy(&buf[..n]);
            s.trim_end_matches('\0').to_string()
        } else {
            String::new()
        }
    }

    /// Releases mouse capture held by WebView/Chromium so OLE DoDragDrop can track the cursor.
    pub fn release_capture() {
        unsafe {
            let _ = ReleaseCapture();
        }
    }

    /// Physical left mouse button state (VK_LBUTTON high bit) — used to avoid starting an OLE drag
    /// after the user already released the button (which would instantly drop at the wrong spot).
    pub fn is_left_button_down() -> bool {
        unsafe { (GetAsyncKeyState(0x01) as u16 & 0x8000) != 0 }
    }

    pub fn close_handle_raw(h: isize) {
        if h != 0 {
            unsafe { let _ = CloseHandle(h as *mut c_void); }
        }
    }

    pub fn handle_signaled(h: isize) -> bool {
        if h == 0 {
            return false;
        }
        unsafe { WaitForSingleObject(h as *mut c_void, 0) == 0 } // WAIT_OBJECT_0
    }

    pub fn notify_assoc_changed() {
        unsafe {
            SHChangeNotify(0x0800_0000i32, 0, std::ptr::null(), std::ptr::null());
        }
    }


    /// Checks whether a WebView2 render widget window (Chrome_RenderWidgetHostHWND)
    /// has been created and is visible under the given top-level window handle.
    pub fn has_visible_render_widget(hwnd_raw: isize) -> bool {
        if hwnd_raw == 0 {
            return false;
        }
        unsafe extern "system" fn cb(hwnd: *mut c_void, lparam: isize) -> i32 {
            let found = &mut *(lparam as *mut bool);
            let mut buf = [0u16; 64];
            let n = GetClassNameW(hwnd, buf.as_mut_ptr(), 64);
            if n > 0 {
                let name = String::from_utf16_lossy(&buf[..n as usize]);
                if name == "Chrome_RenderWidgetHostHWND" && IsWindowVisible(hwnd) != 0 {
                    let mut r = WRect { left: 0, top: 0, right: 0, bottom: 0 };
                    GetWindowRect(hwnd, &mut r);
                    if r.right - r.left > 100 && r.bottom - r.top > 100 {
                        *found = true;
                    }
                }
            }
            if *found { 0 } else { 1 } // stop enumeration once found
        }
        let mut found = false;
        unsafe {
            EnumChildWindows(hwnd_raw as *mut c_void, cb, &mut found as *mut bool as isize);
        }
        found
    }


    pub fn has_visible_render_widget_for_current_process() -> bool {
        unsafe extern "system" fn top_cb(hwnd: *mut c_void, lparam: isize) -> i32 {
            let state = &mut *(lparam as *mut (u32, bool));
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == state.0 {
                let mut cls = [0u16; 64];
                let n = GetClassNameW(hwnd, cls.as_mut_ptr(), 64);
                if n > 0 {
                    let name = String::from_utf16_lossy(&cls[..n as usize]);
                    if name == "Tauri Window" && has_visible_render_widget(hwnd as isize) {
                        state.1 = true;
                    }
                }
            }
            if state.1 { 0 } else { 1 }
        }
        let mut state = (unsafe { GetCurrentProcessId() }, false);
        unsafe {
            EnumWindows(top_cb, &mut state as *mut (u32, bool) as isize);
        }
        state.1
    }

    pub fn wait_for_process_exit(pid: u32, timeout_ms: u32) {
        unsafe {
            let h = OpenProcess(0x0010_0000, 0, pid); // SYNCHRONIZE
            if !h.is_null() {
                WaitForSingleObject(h, timeout_ms);
                CloseHandle(h);
            }
        }
    }

    pub fn show_error_box(title: &str, msg: &str) {
        let t = wide_null(title);
        let m = wide_null(msg);
        unsafe {
            MessageBoxW(std::ptr::null_mut(), m.as_ptr(), t.as_ptr(), 0x10); // MB_OK | MB_ICONERROR
        }
    }

    pub fn app_config_dir() -> PathBuf {
        dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("Pakpak")
    }
}

#[cfg(windows)]
pub use imp::*;

#[cfg(not(windows))]
mod stub {
    use std::path::{Path, PathBuf};
    pub struct DriveRaw {
        pub path: String,
        pub label: String,
        pub total_bytes: u64,
        pub free_bytes: u64,
        pub drive_type: String,
    }
    pub fn list_drives_raw() -> Vec<DriveRaw> {
        Vec::new()
    }
    pub fn disk_free_space(_p: &Path) -> Option<u64> {
        None
    }
    pub fn shell_open(_p: &str) -> Result<(), String> {
        Err("此功能仅支持 Windows".to_string())
    }
    pub fn reveal_in_explorer(_p: &str) -> Result<(), String> {
        Ok(())
    }
    pub fn move_to_recycle_bin(p: &Path) -> Result<(), String> {
        std::fs::remove_file(p).map_err(|e| e.to_string())
    }
    pub fn effective_prog_id(_e: &str) -> String {
        String::new()
    }
    pub fn release_capture() {}
    pub fn is_left_button_down() -> bool { true }
    pub fn close_handle_raw(_h: isize) {}
    pub fn handle_signaled(_h: isize) -> bool { false }
    pub fn notify_assoc_changed() {}
    pub fn has_visible_render_widget(_h: isize) -> bool { true }
    pub fn has_visible_render_widget_for_current_process() -> bool { true }
    pub fn wait_for_process_exit(_pid: u32, _t: u32) {}
    pub fn show_error_box(_t: &str, _m: &str) {}
    pub fn app_config_dir() -> PathBuf {
        PathBuf::from(".")
    }
}

#[cfg(not(windows))]
pub use stub::*;
