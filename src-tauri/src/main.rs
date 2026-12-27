#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Compatibility relaunch handshake: wait until previous instance fully exits
    // so the single-instance plugin does not hand off to a dying process.
    if let Ok(pid_str) = std::env::var("PAKPAK_WAIT_PID") {
        if let Ok(pid) = pid_str.parse::<u32>() {
            pakpak_lib::win32::wait_for_process_exit(pid, 10000);
        }
        std::env::remove_var("PAKPAK_WAIT_PID");
    }

    if std::env::var("PAKPAK_WV_COMPAT").as_deref() == Ok("1") {
        let prev = std::env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS").unwrap_or_default();
        if !prev.contains("--no-sandbox") {
            let merged = format!("{prev} --no-sandbox --disable-gpu-sandbox");
            std::env::set_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", merged.trim());
        }
    }

    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--uninstall-cleanup") {
        let r1 = pakpak_lib::shell_menu::unregister_all();
        let r2 = pakpak_lib::win_assoc::unregister_all();
        std::process::exit(if r1.is_ok() && r2.is_ok() { 0 } else { 1 });
    }
    if args.iter().any(|a| a == "--register-context-menu") {
        let opts = pakpak_lib::types::ContextMenuOptions { enabled: true, ..Default::default() };
        let ok = pakpak_lib::shell_menu::apply(&opts).is_ok();
        if ok {
            let sm = pakpak_lib::settings::SettingsManager::load();
            let mut s = sm.get();
            s.ctx_menu = opts;
            sm.update(s);
        }
        std::process::exit(if ok { 0 } else { 1 });
    }
    if args.iter().any(|a| a == "--unregister-context-menu") {
        let ok = pakpak_lib::shell_menu::unregister_all().is_ok();
        if ok {
            let sm = pakpak_lib::settings::SettingsManager::load();
            let mut s = sm.get();
            s.ctx_menu.enabled = false;
            sm.update(s);
        }
        std::process::exit(if ok { 0 } else { 1 });
    }
    if args.iter().any(|a| a == "--register-associations") {
        match pakpak_lib::win_assoc::ensure_registered() {
            Ok(()) => std::process::exit(0),
            Err(e) => {
                eprintln!("{}: {}", e.code, e.message);
                std::process::exit(1);
            }
        }
    }
    pakpak_lib::run();
}
