#![windows_subsystem = "windows"]
fn main() {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    std::process::exit(rtaskmgr_win32::run(&args));
}
