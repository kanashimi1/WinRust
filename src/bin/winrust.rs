//! Multi-call `winrust.exe`: one binary for the whole suite.
//!
//! Resolved in order: the file stem this exe was launched under (NTFS hardlink
//! aliases created by hardlinks.rs), then `argv[1]` (also accepts an IFEO
//! redirection path like `"C:\\...\\taskmgr.exe"`), else the installer. Busybox rules:
//! drop this one exe anywhere, and `topbar.exe`, `purge.exe`, ... materialize next
//! to it on first run.
#![allow(unsafe_op_in_unsafe_fn)]

use std::ffi::OsString;

fn run_named(name: &str, rest: &[OsString]) -> i32 {
    match name {
        "topbar" => topbar::run(rest),
        "rtaskmgr-win32" | "taskmgr" => rtaskmgr_win32::run(rest),
        "rs-du" => rs_du::run(rest),
        "rust-explorer" => rust_explorer::run(rest),
        "rs-shell" => rs_shell::run(rest),
        "wiztree" => wiztree::run(rest),
        "photoview" => photoview::run(rest),
        "debloat" => debloat::run(rest),
        "purge" => purge::run(rest),
        "rust-settings" => rust_settings::run(rest),
        "wintools" => wintools::run(rest),
        "rs" | "rust-search" => rs::run(rest),
        _ => unreachable!("resolve() only returns PLUGIN_NAMES"),
    }
}

fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if let Some(name) = plugin_launcher::dispatch::resolve(&args) {
        if plugin_launcher::dispatch::is_gui(name) {
            unsafe {
                windows_sys::Win32::System::Console::FreeConsole();
            }
        }
        std::process::exit(run_named(name, &args[1..]));
    }
    // installer modes: the wizard window does not want a console, CLI keeps its own
    if args.is_empty() {
        unsafe {
            windows_sys::Win32::System::Console::FreeConsole();
        }
    }
    let args: Vec<String> = args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    std::process::exit(plugin_launcher::run_installer(&args));
}
