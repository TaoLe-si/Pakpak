//! Windows file association & default handler integration under HKCU (no admin needed).
//! Writes per-extension ProgIDs (`Pakpak.<ext>`), Capabilities/RegisteredApplications for
//! Windows Settings -> Default Apps, OpenWithProgids ("Open with" menu), and sets defaults
//! on explicit user action with proper UserChoice handling and SHChangeNotify broadcast.

use crate::detect::{association_specs, AssocExtSpec};
use crate::errors::{ApiError, AppResult};
use crate::types::AssociationStatus;
use crate::win32;
use std::path::PathBuf;

#[cfg(windows)]
use winreg::enums::{DELETE, HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};
#[cfg(windows)]
use winreg::RegKey;

fn current_exe_string() -> String {
    let p = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("pakpak.exe"));
    let mut s = p.to_string_lossy().to_string();
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        s = rest.to_string();
    }
    s
}

fn open_cmd(exe: &str) -> String {
    format!("\"{exe}\" \"%1\"")
}

fn icon_value(exe: &str) -> String {
    format!("\"{exe}\",0")
}

pub fn prog_id_for(ext_with_dot: &str) -> String {
    format!("Pakpak{}", ext_with_dot) // Pakpak.zip
}

#[cfg(windows)]
fn hkcu_classes() -> AppResult<RegKey> {
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(r"Software\Classes", KEY_READ | KEY_WRITE)
        .map_err(ApiError::from)
}

#[cfg(windows)]
fn ensure_prog_id(classes: &RegKey, spec: &AssocExtSpec, exe: &str) -> AppResult<()> {
    let progid = prog_id_for(spec.ext);
    let (k, _) = classes
        .create_subkey(&progid)
        .map_err(ApiError::from)?;
    k.set_value("", &spec.label).map_err(ApiError::from)?;
    k.set_value("FriendlyTypeName", &spec.label).map_err(ApiError::from)?;
    let (icon_k, _) = k.create_subkey("DefaultIcon").map_err(ApiError::from)?;
    icon_k.set_value("", &icon_value(exe)).map_err(ApiError::from)?;
    let (cmd_k, _) = k.create_subkey(r"shell\open\command").map_err(ApiError::from)?;
    cmd_k.set_value("", &open_cmd(exe)).map_err(ApiError::from)?;

    // Add Pakpak to the "Open with" list without touching default value
    let (ext_k, _) = classes.create_subkey(spec.ext).map_err(ApiError::from)?;
    let (owp, _) = ext_k.create_subkey("OpenWithProgids").map_err(ApiError::from)?;
    owp.set_value(&progid, &"").map_err(ApiError::from)?;
    Ok(())
}

#[cfg(windows)]
pub fn ensure_registered() -> AppResult<()> {
    let exe = current_exe_string();
    let classes = hkcu_classes()?;
    let specs = association_specs();
    for spec in &specs {
        ensure_prog_id(&classes, spec, &exe)?;
    }

    // Capabilities & RegisteredApplications (shows Pakpak in Windows Default Apps settings)
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (pak_key, _) = hkcu
        .create_subkey(r"Software\Pakpak\Capabilities\FileAssociations")
        .map_err(ApiError::from)?;
    let cap_key = hkcu
        .open_subkey_with_flags(r"Software\Pakpak\Capabilities", KEY_READ | KEY_WRITE)
        .map_err(ApiError::from)?;
    cap_key.set_value("ApplicationName", &"Pakpak").map_err(ApiError::from)?;
    cap_key
        .set_value(
            "ApplicationDescription",
            &"纯 Rust 实现的解压与压缩工具（RAR/7Z/ZIP/ISO/CAB/LHA/TAR 等，无外部解压引擎）",
        )
        .map_err(ApiError::from)?;
    cap_key
        .set_value("ApplicationIcon", &icon_value(&exe))
        .map_err(ApiError::from)?;
    for spec in &specs {
        pak_key
            .set_value(spec.ext, &prog_id_for(spec.ext))
            .map_err(ApiError::from)?;
    }
    let (regapps, _) = hkcu
        .create_subkey(r"Software\RegisteredApplications")
        .map_err(ApiError::from)?;
    regapps
        .set_value("Pakpak", &r"Software\Pakpak\Capabilities")
        .map_err(ApiError::from)?;

    // Register Applications\<exe name> with SupportedTypes
    let exe_file_name = std::path::Path::new(&exe)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "pakpak.exe".into());
    let app_path = format!(r"Software\Classes\Applications\{exe_file_name}");
    let (app_key, _) = hkcu.create_subkey(&app_path).map_err(ApiError::from)?;
    app_key.set_value("FriendlyAppName", &"Pakpak").map_err(ApiError::from)?;
    app_key
        .set_value("ApplicationDescription", &"Pakpak 纯 Rust 压缩解压工具")
        .map_err(ApiError::from)?;
    let (app_cmd, _) = app_key.create_subkey(r"shell\open\command").map_err(ApiError::from)?;
    app_cmd.set_value("", &open_cmd(&exe)).map_err(ApiError::from)?;
    let (app_icon, _) = app_key.create_subkey("DefaultIcon").map_err(ApiError::from)?;
    app_icon.set_value("", &icon_value(&exe)).map_err(ApiError::from)?;
    let (supp, _) = app_key.create_subkey("SupportedTypes").map_err(ApiError::from)?;
    for spec in &specs {
        supp.set_value(spec.ext, &"").map_err(ApiError::from)?;
    }

    Ok(())
}

#[cfg(not(windows))]
pub fn ensure_registered() -> AppResult<()> {
    Ok(())
}

#[cfg(windows)]
fn read_classes_default(ext: &str) -> String {
    if let Ok(k) = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(format!(r"Software\Classes\{ext}"), KEY_READ)
    {
        if let Ok(v) = k.get_value::<String, _>("") {
            return v;
        }
    }
    if let Ok(k) = RegKey::predef(HKEY_CLASSES_ROOT).open_subkey_with_flags(ext, KEY_READ) {
        if let Ok(v) = k.get_value::<String, _>("") {
            return v;
        }
    }
    String::new()
}

#[cfg(windows)]
fn friendly_name_for_progid(progid: &str) -> String {
    if progid.is_empty() {
        return String::new();
    }
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    if let Ok(k) = hkcu.open_subkey_with_flags(format!(r"Software\Classes\{progid}"), KEY_READ) {
        if let Ok(v) = k.get_value::<String, _>("FriendlyTypeName") {
            if !v.trim().is_empty() {
                return v;
            }
        }
        if let Ok(v) = k.get_value::<String, _>("") {
            if !v.trim().is_empty() {
                return v;
            }
        }
    }
    if let Ok(k) = RegKey::predef(HKEY_CLASSES_ROOT).open_subkey_with_flags(progid, KEY_READ) {
        if let Ok(v) = k.get_value::<String, _>("FriendlyTypeName") {
            if !v.trim().is_empty() {
                return v;
            }
        }
        if let Ok(v) = k.get_value::<String, _>("") {
            if !v.trim().is_empty() {
                return v;
            }
        }
    }
    progid.to_string()
}

#[cfg(windows)]
fn read_user_choice(ext: &str) -> String {
    let path = format!(
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{}\UserChoice",
        ext
    );
    if let Ok(k) = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(path, KEY_READ) {
        if let Ok(v) = k.get_value::<String, _>("ProgId") {
            return v;
        }
    }
    String::new()
}

/// Decides whether Pakpak is the explicit default handler for an extension.
///
/// Important: `AssocQueryStringW` falls back to `OpenWithProgids` entries when an extension has
/// no default ProgID. Pakpak writes its own `OpenWithProgids` entries on registration, so relying
/// on `AssocQueryStringW` alone would misreport mere "Open with" candidates as defaults.
/// Real defaults come from (1) Explorer `UserChoice\ProgId` (highest priority), then
/// (2) `HKCU`/`HKCR` `Software\Classes\.<ext>` default value string — never `OpenWithProgids`.
fn resolve_explicit_default(user_choice: &str, classes_default: &str, my_prog: &str) -> bool {
    let chosen = explicit_default_progid(user_choice, classes_default);
    !chosen.is_empty() && chosen.eq_ignore_ascii_case(my_prog)
}

fn explicit_default_progid<'a>(user_choice: &'a str, classes_default: &'a str) -> &'a str {
    if !user_choice.trim().is_empty() {
        user_choice.trim()
    } else {
        classes_default.trim()
    }
}

/// True only when BOTH the explicit association record AND the Windows shell's actual
/// resolver (`AssocQueryStringW`, i.e. what double-click launches) agree on Pakpak.
///
/// Why dual-check: Windows 10/11 hash protection silently ignores un-hashed HKCU writes for
/// protected extensions like `.zip` (`HKCU\Software\Classes\.zip` = `Pakpak.zip` while
/// `AssocQueryStringW` and Explorer still open `WinRAR.ZIP`). Trusting HKCU alone would
/// falsely show "默认：Pakpak" while double-click still opens WinRAR.
fn resolve_is_default(user_choice: &str, classes_default: &str, effective_progid: &str, my_prog: &str) -> bool {
    if !resolve_explicit_default(user_choice, classes_default, my_prog) {
        return false;
    }
    let eff = effective_progid.trim();
    eff.is_empty() || eff.eq_ignore_ascii_case(my_prog)
}

#[cfg(windows)]
pub fn statuses() -> AppResult<Vec<AssociationStatus>> {
    let specs = association_specs();
    let mut out = Vec::with_capacity(specs.len());
    for spec in &specs {
        let my_prog = prog_id_for(spec.ext);
        let user_choice = read_user_choice(spec.ext);
        let classes_def = read_classes_default(spec.ext);
        let chosen_explicit = explicit_default_progid(&user_choice, &classes_def);
        let effective = win32::effective_prog_id(spec.ext);
        let is_default = resolve_is_default(&user_choice, &classes_def, &effective, &my_prog);
        let associated = is_default
            || classes_def.eq_ignore_ascii_case(&my_prog)
            || RegKey::predef(HKEY_CURRENT_USER)
                .open_subkey_with_flags(
                    format!(r"Software\Classes\{}\OpenWithProgids", spec.ext),
                    KEY_READ,
                )
                .ok()
                .map(|k| k.get_raw_value(&my_prog).is_ok())
                .unwrap_or(false);
        let current_handler = if is_default {
            friendly_name_for_progid(&my_prog)
        } else if !effective.trim().is_empty() && !effective.eq_ignore_ascii_case(&my_prog) {
            // What double-click would really open right now (e.g. WinRAR)
            friendly_name_for_progid(effective.trim())
        } else if !effective.trim().is_empty() && effective.eq_ignore_ascii_case(&my_prog) {
            // Only reached via OpenWithProgids fallback, not real default -> show candidate status
            String::new()
        } else if !chosen_explicit.is_empty() {
            friendly_name_for_progid(chosen_explicit)
        } else {
            String::new()
        };
        out.push(AssociationStatus {
            ext: spec.ext.to_string(),
            label: spec.label.to_string(),
            group: spec.group.to_string(),
            recommended: spec.recommended,
            is_default,
            current_handler,
            associated,
        });
    }
    Ok(out)
}

#[cfg(not(windows))]
pub fn statuses() -> AppResult<Vec<AssociationStatus>> {
    Ok(Vec::new())
}

/// Applies the user's desired default open-with associations.
/// `make_default = true`: registers and sets `desired` extensions as default.
/// `make_default = false`: removes Pakpak default association for `desired` extensions only.
#[cfg(windows)]
pub fn set_associations(exts: &[String], make_default: bool) -> AppResult<Vec<AssociationStatus>> {
    ensure_registered()?;
    let exe = current_exe_string();
    let classes = hkcu_classes()?;
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let wanted: Vec<String> = exts.iter().map(|s| s.to_ascii_lowercase()).collect();

    for spec in &association_specs() {
        let progid = prog_id_for(spec.ext);
        if make_default && wanted.contains(&spec.ext.to_ascii_lowercase()) {
            let (ext_key, _) = classes.create_subkey(spec.ext).map_err(ApiError::from)?;
            ext_key.set_value("", &progid).map_err(ApiError::from)?;

            // Windows Explorer caches UserChoice per extension; remove stale UserChoice for
            // extensions we were asked to make default so the new ProgID takes effect.
            let file_ext_path = format!(
                r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{}",
                spec.ext
            );
            if let Ok(fk) = hkcu.open_subkey_with_flags(&file_ext_path, KEY_READ | KEY_WRITE | DELETE) {
                if let Ok(uc) = fk.open_subkey_with_flags("UserChoice", KEY_READ) {
                    let p: String = uc.get_value("ProgId").unwrap_or_default();
                    if !p.is_empty() && !p.eq_ignore_ascii_case(&progid) {
                        let _ = fk.delete_subkey_all("UserChoice");
                    }
                }
            }
            // Also set SystemFileAssociations / OpenWithList not necessary.
        } else if !make_default && wanted.contains(&spec.ext.to_ascii_lowercase()) {
            // Uncheck: remove our default mapping if it points to us
            let (ext_key, _) = classes.create_subkey(spec.ext).map_err(ApiError::from)?;
            let cur: String = ext_key.get_value("").unwrap_or_default();
            if cur.eq_ignore_ascii_case(&progid) {
                let _ = ext_key.delete_value("");
            }
            // Clear UserChoice only if it currently points to Pakpak and user is unchecking
            let file_ext_path = format!(
                r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{}\UserChoice",
                spec.ext
            );
            if let Ok(uc) = hkcu.open_subkey_with_flags(&file_ext_path, KEY_READ | KEY_WRITE) {
                let p: String = uc.get_value("ProgId").unwrap_or_default();
                if p.eq_ignore_ascii_case(&progid) {
                    drop(uc);
                    let _ = hkcu.open_subkey_with_flags(
                        format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{}", spec.ext),
                        KEY_READ | KEY_WRITE | DELETE,
                    ).and_then(|fk| fk.delete_subkey_all("UserChoice"));
                }
            }
        }
        // Ensure ProgID paths point to current exe
        let _ = ensure_prog_id(&classes, spec, &exe);
    }

    win32::notify_assoc_changed();
    std::thread::sleep(std::time::Duration::from_millis(150));
    statuses()
}

#[cfg(not(windows))]
pub fn set_associations(_exts: &[String], _make_default: bool) -> AppResult<Vec<AssociationStatus>> {
    Ok(Vec::new())
}

pub fn open_windows_default_apps_settings() -> AppResult<()> {
    win32::shell_open("ms-settings:defaultapps").map_err(|_| ApiError::new("SHELL_ERROR", "无法打开设置"))
}

/// Removes only Pakpak-owned association data (used by NSIS uninstall cleanup).
/// Never removes a default value or UserChoice that points to another application.
#[cfg(windows)]
pub fn unregister_all() -> AppResult<()> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let classes = hkcu_classes()?;
    let specs = association_specs();

    for spec in &specs {
        let progid = prog_id_for(spec.ext);
        if let Ok(ext_k) = classes.open_subkey_with_flags(spec.ext, KEY_READ | KEY_WRITE | DELETE) {
            let cur: String = ext_k.get_value("").unwrap_or_default();
            if cur.eq_ignore_ascii_case(&progid) {
                let _ = ext_k.delete_value("");
            }
            if let Ok(owp) = ext_k.open_subkey_with_flags("OpenWithProgids", KEY_READ | KEY_WRITE) {
                let _ = owp.delete_value(&progid);
            }
        }
        let fe_parent = format!(
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{}",
            spec.ext
        );
        if let Ok(fk) = hkcu.open_subkey_with_flags(&fe_parent, KEY_READ | KEY_WRITE | DELETE) {
            if let Ok(uc) = fk.open_subkey_with_flags("UserChoice", KEY_READ) {
                let p: String = uc.get_value("ProgId").unwrap_or_default();
                drop(uc);
                if p.eq_ignore_ascii_case(&progid) {
                    let _ = fk.delete_subkey_all("UserChoice");
                }
            }
        }
        let _ = classes.delete_subkey_all(&progid);
    }

    if let Ok(cap_fa) = hkcu.open_subkey_with_flags(
        r"Software\Pakpak\Capabilities\FileAssociations",
        KEY_READ | KEY_WRITE,
    ) {
        for spec in &specs {
            let _ = cap_fa.delete_value(spec.ext);
        }
    }
    if let Ok(cap_k) = hkcu.open_subkey_with_flags(r"Software\Pakpak\Capabilities", KEY_READ | KEY_WRITE | DELETE) {
        drop(cap_k);
        if let Ok(pk) = hkcu.open_subkey_with_flags(r"Software\Pakpak", KEY_READ | KEY_WRITE | DELETE) {
            let _ = pk.delete_subkey_all("Capabilities");
        }
    }

    let exe = current_exe_string();
    let exe_name = std::path::Path::new(&exe)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "pakpak.exe".into());
    let app_sub = format!(r"Applications\{exe_name}");
    let should_remove_app_key = hkcu
        .open_subkey_with_flags(&format!(r"Software\Classes\{app_sub}"), KEY_READ)
        .ok()
        .map(|k| k.get_value::<String, _>("FriendlyAppName").unwrap_or_default() == "Pakpak")
        .unwrap_or(false);
    if should_remove_app_key {
        if let Ok(ak) = classes.open_subkey_with_flags("Applications", KEY_READ | KEY_WRITE | DELETE) {
            let _ = ak.delete_subkey_all(&exe_name);
        }
    }

    if let Ok(ra) = hkcu.open_subkey_with_flags(r"Software\RegisteredApplications", KEY_READ | KEY_WRITE) {
        let _ = ra.delete_value("Pakpak");
    }
    win32::notify_assoc_changed();
    Ok(())
}

#[cfg(not(windows))]
pub fn unregister_all() -> AppResult<()> {
    Ok(())
}

/// Associates (adds to "Open with" candidates) or disassociates selected extensions without changing defaults.
pub fn set_open_with_association(exts: &[String], enabled: bool) -> AppResult<Vec<AssociationStatus>> {
    set_open_with_impl(exts, enabled)
}

#[cfg(windows)]
fn set_open_with_impl(exts: &[String], enabled: bool) -> AppResult<Vec<AssociationStatus>> {
    ensure_registered()?;
    let classes = hkcu_classes()?;
    let wanted: Vec<String> = exts.iter().map(|s| s.to_ascii_lowercase()).collect();
    for spec in &association_specs() {
        if !wanted.contains(&spec.ext.to_ascii_lowercase()) {
            continue;
        }
        let progid = prog_id_for(spec.ext);
        if enabled {
            let (ext_key, _) = classes.create_subkey(spec.ext).map_err(ApiError::from)?;
            let (owp, _) = ext_key.create_subkey("OpenWithProgids").map_err(ApiError::from)?;
            owp.set_value(&progid, &"").map_err(ApiError::from)?;
        } else if let Ok(ext_key) = classes.open_subkey_with_flags(spec.ext, KEY_READ | KEY_WRITE) {
            if let Ok(owp) = ext_key.open_subkey_with_flags("OpenWithProgids", KEY_READ | KEY_WRITE) {
                let _ = owp.delete_value(&progid);
            }
        }
    }
    win32::notify_assoc_changed();
    std::thread::sleep(std::time::Duration::from_millis(120));
    statuses()
}

#[cfg(not(windows))]
fn set_open_with_impl(_exts: &[String], _enabled: bool) -> AppResult<Vec<AssociationStatus>> {
    Ok(Vec::new())
}

#[cfg(test)]
mod tests {
    use super::{prog_id_for, resolve_explicit_default};

    #[test]
    fn open_with_candidate_is_not_default() {
        // Simulates: OpenWithProgids contains Pakpak.cpio (so AssocQueryStringW falls back to it),
        // but UserChoice and Classes default value are both unset.
        let prog = prog_id_for(".cpio");
        assert_eq!(prog, "Pakpak.cpio");
        assert!(!resolve_explicit_default("", "", &prog));
        assert!(!resolve_explicit_default("", "   ", &prog));
    }

    #[test]
    fn userchoice_takes_precedence_over_classes_default() {
        let prog = prog_id_for(".zip");
        assert!(resolve_explicit_default("", "Pakpak.ZIP", &prog));
        assert!(resolve_explicit_default("pakpak.zip", "WinRAR.ZIP", &prog));
        // Stale HKCU Classes default pointing to Pakpak must NOT count as default if Explorer UserChoice picks WinRAR.
        assert!(!resolve_explicit_default("WinRAR.ZIP", "Pakpak.zip", &prog));
        assert!(!resolve_explicit_default("", "WinRAR.ZIP", &prog));
    }

    #[test]
    fn default_requires_real_shell_resolution_too() {
        use super::resolve_is_default;
        // The exact failure user reported: HKCU written to Pakpak.zip, but Windows resolver still WinRAR.ZIP
        assert!(!resolve_is_default("", "Pakpak.zip", "WinRAR.ZIP", "Pakpak.zip"));
        // Unprotected extension where HKCU write really works end-to-end
        assert!(resolve_is_default("", "Pakpak.cpio", "Pakpak.cpio", "Pakpak.cpio"));
        // Candidate-only via OpenWithProgids fallback: explicit empty, effective Pakpak -> NOT default
        assert!(!resolve_is_default("", "", "Pakpak.epub", "Pakpak.epub"));
        // Official UserChoice hash set via system UI -> default
        assert!(resolve_is_default("Pakpak.zip", "WinRAR.ZIP", "Pakpak.zip", "Pakpak.zip"));
        // AssocQueryString failed (empty) but explicit HKCU/UserChoice points to Pakpak -> accept
        assert!(resolve_is_default("", "Pakpak.xz", "", "Pakpak.xz"));
    }
}
