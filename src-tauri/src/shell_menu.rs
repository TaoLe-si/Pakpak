//! Windows Explorer right-click (context) menu registration under HKCU (no admin, no shell DLL).
//!
//! - Archive cascade menu ("Pakpak"): registered per **last-dot** extension under
//!   `HKCU\Software\Classes\SystemFileAssociations\.<ext>\shell\Pakpak` with `SubCommands`
//!   and child `shell` verbs. Using `SystemFileAssociations` means it works even when
//!   `.zip` default stays WinRAR (we never touch `WinRAR.ZIP\shell`).
//! - Flat "添加到 Pakpak 压缩包…" on `*\shell\PakpakCompress` and `Directory\shell\PakpakCompress`.
//! - Optional flat "在此处新建 Pakpak 压缩包…" on `Directory\Background\shell\Pakpak` (`%V`).
//!
//! Note on Windows 11: registry static verbs appear in Windows 10's menu directly, and in
//! Windows 11's classic menu ("显示更多选项" / Shift+F10). Windows 11 first-level modern menu
//! requires an `IExplorerCommand` COM DLL plus signed package identity, which we deliberately
//! avoid (no DLL injection into Explorer, no untrusted root certificates).

use crate::detect::association_specs;
use crate::errors::AppResult;
#[cfg(windows)]
use crate::errors::ApiError;
use crate::types::{ContextMenuOptions, ContextMenuStatus};
#[cfg(windows)]
use crate::win32;

/// Explorer matches verbs by the LAST dot of a filename (`a.tar.gz` -> `.gz`),
/// so `SystemFileAssociations\.tar.gz` would be ignored for `a.tar.gz`.
/// Build a clean set of last-dot extensions (plus `.001` first-volume marker).
pub fn archive_menu_exts() -> Vec<String> {
    let mut set: Vec<String> = Vec::new();
    for spec in association_specs() {
        let ext = spec.ext;
        let Some(pos) = ext.rfind('.') else { continue };
        let last = &ext[pos..]; // includes leading dot, e.g. ".gz"
        if matches!(last, ".exe" | ".dll" | ".msi" | ".bat" | ".cmd") {
            continue;
        }
        if !set.iter().any(|s| s == last) {
            set.push(last.to_string());
        }
    }
    if !set.iter().any(|s| s == ".001") {
        set.push(".001".to_string());
    }
    set.sort();
    set
}

/// Returns ordered `(subkey_name, menu_label, cli_flag)` entries enabled for the archive cascade.
pub fn archive_cascade_items(opts: &ContextMenuOptions) -> Vec<(&'static str, &'static str, &'static str)> {
    let mut v = Vec::new();
    if !opts.archive_menu {
        return v;
    }
    if opts.open_item {
        v.push(("Pakpak.Open", "用 Pakpak 打开", "--open"));
    }
    if opts.extract_here {
        v.push(("Pakpak.ExtractHere", "解压到当前文件夹", "--extract-here"));
    }
    if opts.extract_to {
        v.push(("Pakpak.ExtractTo", "解压到同名文件夹", "--extract-to"));
    }
    v
}

pub fn verb_command_line(exe: &str, flag: &str, target_var: &str) -> String {
    format!("\"{exe}\" {flag} \"{target_var}\"")
}

#[cfg(windows)]
fn icon_val(exe: &str) -> String {
    format!("\"{exe}\",0")
}

#[cfg(windows)]
mod imp {
    use super::*;
    use winreg::enums::{DELETE, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE};
    use winreg::RegKey;

    fn classes() -> AppResult<RegKey> {
        RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey_with_flags(r"Software\Classes", KEY_READ | KEY_WRITE)
            .map_err(ApiError::from)
    }

    fn key_exists(sub_path: &str) -> bool {
        RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey_with_flags(sub_path, KEY_READ)
            .is_ok()
    }

    fn write_flat_verb(classes: &RegKey, rel_key: &str, label: &str, icon: &str, cmd: &str) -> std::io::Result<()> {
        let (k, _) = classes.create_subkey(rel_key)?;
        k.set_value("", &label)?;
        k.set_value("MUIVerb", &label)?;
        k.set_value("Icon", &icon)?;
        let (ck, _) = k.create_subkey("command")?;
        ck.set_value("", &cmd)?;
        Ok(())
    }

    fn remove_flat_verb(classes: &RegKey, parent_rel: &str, leaf: &str) {
        if let Ok(pk) = classes.open_subkey_with_flags(parent_rel, KEY_READ | KEY_WRITE | DELETE) {
            let _ = pk.delete_subkey_all(leaf);
        }
    }

    fn remove_archive_key(classes: &RegKey, ext: &str) {
        let sf_parent = format!(r"SystemFileAssociations\{ext}\shell");
        remove_flat_verb(classes, &sf_parent, "Pakpak");
    }

    fn remove_all_keys() {
        if let Ok(classes) = classes() {
            for ext in archive_menu_exts() {
                remove_archive_key(&classes, &ext);
            }
            // Sweep any stale SystemFileAssociations entries whose shell\Pakpak belongs to us
            if let Ok(sfa) = classes.open_subkey_with_flags("SystemFileAssociations", KEY_READ) {
                for sub in sfa.enum_keys().flatten() {
                    if !sub.starts_with('.') {
                        continue;
                    }
                    let p = format!(r"SystemFileAssociations\{sub}\shell\Pakpak");
                    if let Ok(pk) = classes.open_subkey_with_flags(&p, KEY_READ) {
                        let mv: String = pk.get_value("MUIVerb").unwrap_or_default();
                        let dv: String = pk.get_value("").unwrap_or_default();
                        if mv == "Pakpak" || dv == "Pakpak" {
                            drop(pk);
                            remove_archive_key(&classes, &sub);
                        }
                    }
                }
            }
            remove_flat_verb(&classes, r"*\shell", "PakpakCompress");
            remove_flat_verb(&classes, r"Directory\shell", "PakpakCompress");
            remove_flat_verb(&classes, r"Directory\Background\shell", "Pakpak");
        }
    }

    fn apply_once(opts: &ContextMenuOptions) -> std::io::Result<()> {
        remove_all_keys();
        if opts.enabled {
            let exe = std::env::current_exe()
                .map(|p| p.to_string_lossy().replace(r"\\?\", "").to_string())
                .unwrap_or_else(|_| "Pakpak.exe".to_string());
            let icon = icon_val(&exe);
            let classes = RegKey::predef(HKEY_CURRENT_USER)
                .open_subkey_with_flags(r"Software\Classes", KEY_READ | KEY_WRITE)?;

            let items = archive_cascade_items(opts);
            if !items.is_empty() {
                let sub_names: Vec<&str> = items.iter().map(|(k, _, _)| *k).collect();
                let sub_list = sub_names.join(";");
                for ext in archive_menu_exts() {
                    let base = format!(r"SystemFileAssociations\{ext}\shell\Pakpak");
                    let (k, _) = classes.create_subkey(&base)?;
                    k.set_value("", &"Pakpak")?;
                    k.set_value("MUIVerb", &"Pakpak")?;
                    k.set_value("Icon", &icon)?;
                    k.set_value("SubCommands", &sub_list)?;
                    drop(k);

                    for (sub_name, label, flag) in &items {
                        let child_base = format!(r"{base}\shell\{sub_name}");
                        write_flat_verb(&classes, &child_base, label, &icon, &verb_command_line(&exe, flag, "%1"))?;
                    }
                }
            }

            if opts.compress_item {
                let cmd = verb_command_line(&exe, "--compress", "%1");
                write_flat_verb(&classes, r"*\shell\PakpakCompress", "添加到 Pakpak 压缩包…", &icon, &cmd)?;
                write_flat_verb(&classes, r"Directory\shell\PakpakCompress", "添加到 Pakpak 压缩包…", &icon, &cmd)?;
            }
            if opts.background_item {
                write_flat_verb(
                    &classes,
                    r"Directory\Background\shell\Pakpak",
                    "在此处新建 Pakpak 压缩包…",
                    &icon,
                    &verb_command_line(&exe, "--compress-here", "%V"),
                )?;
            }
        }
        win32::notify_assoc_changed();
        Ok(())
    }

    pub fn apply(opts: &ContextMenuOptions) -> AppResult<ContextMenuStatus> {
        let mut last_err: Option<std::io::Error> = None;
        for attempt in 0..3u64 {
            match apply_once(opts) {
                Ok(()) => return status(),
                Err(e) => {
                    // ERROR_KEY_DELETED (1018) / ERROR_FILE_NOT_FOUND (2) can occur transiently
                    // if another process/thread deletes an ancestor key concurrently.
                    let retryable = matches!(e.raw_os_error(), Some(1018) | Some(2));
                    if !retryable || attempt == 2 {
                        return Err(ApiError::from(e));
                    }
                    last_err = Some(e);
                    std::thread::sleep(std::time::Duration::from_millis(50 * (attempt + 1)));
                }
            }
        }
        Err(ApiError::from(last_err.unwrap()))
    }

    pub fn unregister_all() -> AppResult<()> {
        remove_all_keys();
        win32::notify_assoc_changed();
        Ok(())
    }

    pub fn status() -> AppResult<ContextMenuStatus> {
        let exts = archive_menu_exts();
        let mut registered = 0usize;
        for ext in &exts {
            if key_exists(&format!(r"Software\Classes\SystemFileAssociations\{ext}\shell\Pakpak\shell")) {
                registered += 1;
            }
        }
        let zip_base = r"Software\Classes\SystemFileAssociations\.zip\shell\Pakpak\shell";
        let open_item = registered > 0 && key_exists(&format!(r"{zip_base}\Pakpak.Open\command"));
        let extract_here = registered > 0 && key_exists(&format!(r"{zip_base}\Pakpak.ExtractHere\command"));
        let extract_to = registered > 0 && key_exists(&format!(r"{zip_base}\Pakpak.ExtractTo\command"));
        let compress_item = key_exists(r"Software\Classes\*\shell\PakpakCompress\command")
            && key_exists(r"Software\Classes\Directory\shell\PakpakCompress\command");
        let background_item = key_exists(r"Software\Classes\Directory\Background\shell\Pakpak\command");
        let enabled = registered > 0 || compress_item || background_item;

        Ok(ContextMenuStatus {
            is_windows: true,
            enabled,
            archive_ext_registered: registered,
            archive_ext_total: exts.len(),
            open_item,
            extract_here,
            extract_to,
            compress_item,
            background_item,
            is_windows_11: is_windows_11(),
        })
    }

    fn is_windows_11() -> bool {
        if let Ok(k) = RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey_with_flags(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", KEY_READ)
        {
            if let Ok(v) = k.get_value::<u32, _>("CurrentBuild") {
                return v >= 22000;
            }
            if let Ok(s) = k.get_value::<String, _>("CurrentBuild") {
                return s.parse::<u32>().unwrap_or(0) >= 22000;
            }
        }
        false
    }
}

pub fn apply(opts: &ContextMenuOptions) -> AppResult<ContextMenuStatus> {
    #[cfg(windows)]
    {
        imp::apply(opts)
    }
    #[cfg(not(windows))]
    {
        let _ = opts;
        status()
    }
}

pub fn unregister_all() -> AppResult<()> {
    #[cfg(windows)]
    {
        imp::unregister_all()
    }
    #[cfg(not(windows))]
    {
        Ok(())
    }
}

pub fn status() -> AppResult<ContextMenuStatus> {
    #[cfg(windows)]
    {
        imp::status()
    }
    #[cfg(not(windows))]
    {
        Ok(ContextMenuStatus {
            is_windows: false,
            archive_ext_total: archive_menu_exts().len(),
            ..ContextMenuStatus::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_exts_use_last_dot_only() {
        let exts = archive_menu_exts();
        assert!(exts.contains(&".gz".to_string()));
        assert!(exts.contains(&".zip".to_string()));
        assert!(exts.contains(&".001".to_string()));
        // Explorer looks up SystemFileAssociations by final extension only
        assert!(!exts.contains(&".tar.gz".to_string()));
        assert!(!exts.contains(&".exe".to_string()));
    }

    #[test]
    fn cascade_items_respect_flags_and_order() {
        let opts = ContextMenuOptions {
            enabled: true,
            archive_menu: true,
            open_item: true,
            extract_here: false,
            extract_to: true,
            compress_item: false,
            background_item: false,
        };
        let items = archive_cascade_items(&opts);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].0, "Pakpak.Open");
        assert_eq!(items[1].0, "Pakpak.ExtractTo");

        let off = ContextMenuOptions { archive_menu: false, ..opts };
        assert!(archive_cascade_items(&off).is_empty());
    }

    #[test]
    fn command_lines_quote_paths_correctly() {
        assert_eq!(
            verb_command_line(r"C:\Program Files\Pakpak\Pakpak.exe", "--extract-here", "%1"),
            r#""C:\Program Files\Pakpak\Pakpak.exe" --extract-here "%1""#
        );
        assert_eq!(
            verb_command_line("Pakpak.exe", "--compress-here", "%V"),
            r#""Pakpak.exe" --compress-here "%V""#
        );
    }
}
