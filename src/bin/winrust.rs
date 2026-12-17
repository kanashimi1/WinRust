//! Multi-call `winrust.exe`: one binary for the whole suite.
//!
//! Resolved in order: the file stem this exe was launched under (NTFS hardlink
//! aliases created by hardlinks.rs), then `argv[1]` (also accepts an IFEO
//! redirection path like `"C:\\...\\taskmgr.exe"`), else the installer. Busybox rules:
//! drop this one exe anywhere, and `topbar.exe`, `purge.exe`, ... materialize next
//! to it on first run.
#![allow(unsafe_op_in_unsafe_fn)]

use std::ffi::OsString;

fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if let Some(code) = plugin_launcher::dispatch::dispatch(&args) {
        if plugin_launcher::dispatch::last_gui(&args) {
            unsafe {
                windows_sys::Win32::System::Console::FreeConsole();
            }
        }
        std::process::exit(code);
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
