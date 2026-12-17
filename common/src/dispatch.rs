//! Multi-call argument bridge.
//!
//! `winrust.exe` dispatches on the file stem (NTFS hardlink aliases), then on
//! `argv[1]`, falling back to the installer. Each plugin library exposes
//! `run(args: &[OsString]) -> i32`; [`init_args`] stores the args it received
//! so that a plugin body can keep reading its command line through [`argv`]
//! or [`argv_os`] no matter which door it came in through. First caller wins:
//! in multi-call mode the dispatcher is that first caller, in standalone mode
//! the plugin's own thin `main` is.

use std::ffi::OsString;
use std::sync::OnceLock;

static ARGS: OnceLock<Vec<OsString>> = OnceLock::new();

/// Records the args the plugin entry point received (already without the
/// program name). No-op if something recorded them earlier.
pub fn init_args(args: &[OsString]) {
    let _ = ARGS.set(args.to_vec());
}

/// `true` when this process entered through the multi-call dispatcher.
pub fn dispatched() -> bool {
    ARGS.get().is_some()
}

fn stored() -> Option<&'static Vec<OsString>> {
    ARGS.get()
}

/// The plugin's view of the command line, program name included, wherever the
/// process came in: what a plugin body used to read with `env::args()`.
pub fn argv() -> impl Iterator<Item = String> {
    argv_os().filter_map(|a| a.into_string().ok())
}

/// Same as [`argv`] but lossless: what a plugin body used to read with
/// `env::args_os()`.
pub fn argv_os() -> impl Iterator<Item = OsString> {
    match stored() {
        Some(args) => {
            let prog = std::env::args_os().next().unwrap_or_default();
            std::iter::once(prog)
                .chain(args.iter().cloned())
                .collect::<Vec<_>>()
                .into_iter()
        }
        None => std::env::args_os().collect::<Vec<_>>().into_iter(),
    }
}

/// IFEO hands the redirected exe its target as `argv[1]`, quoted full path and
/// all (`winrust.exe "C:\\Windows\\System32\\taskmgr.exe" ...`). Reduce any
/// such token to the bare lowercase file stem a plugin is matched on.
pub fn strip_ifeo_prefix(token: &str) -> String {
    let t = token.trim_matches('"');
    let base = t.rsplit(['\\', '/']).next().unwrap_or(t);
    let stem = base
        .strip_suffix(".exe")
        .or_else(|| base.strip_suffix(".EXE"))
        .unwrap_or(base);
    stem.to_lowercase()
}

/// Index into `names` of the plugin this process should run, or `None` for the
/// installer: `args[0]` (already without the program name) is matched against
/// the plugin names via [`strip_ifeo_prefix`].
pub fn match_plugin(names: &[&str], args: &[OsString]) -> Option<usize> {
    let first = args.first()?;
    let stem = strip_ifeo_prefix(&first.to_string_lossy());
    names.iter().position(|n| n.eq_ignore_ascii_case(&stem))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_ifeo_prefix_reduces_paths_and_case() {
        assert_eq!(strip_ifeo_prefix("topbar"), "topbar");
        assert_eq!(strip_ifeo_prefix("TopBar.exe"), "topbar");
        assert_eq!(
            strip_ifeo_prefix("\"C:\\Windows\\System32\\taskmgr.exe\""),
            "taskmgr"
        );
        assert_eq!(strip_ifeo_prefix("C:/x/y/Rust-Search.exe"), "rust-search");
        assert_eq!(strip_ifeo_prefix("--install"), "--install"); // no match trap: never a plugin
    }

    #[test]
    fn match_plugin_finds_by_stem_and_ignores_flags() {
        let names = ["topbar", "taskmgr", "rs"];
        let a = |s: &str| OsString::from(s);
        assert_eq!(match_plugin(&names, &[a("taskmgr")]), Some(1));
        assert_eq!(
            match_plugin(&names, &[a("\"C:\\q\\TASKMGR.EXE\"")]),
            Some(1)
        );
        assert_eq!(match_plugin(&names, &[a("rs")]), Some(2));
        assert_eq!(match_plugin(&names, &[a("--nightlight")]), None);
        assert_eq!(match_plugin(&names, &[]), None);
    }
}
