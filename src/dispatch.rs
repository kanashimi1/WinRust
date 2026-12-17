//! The multi-call name table: which file stem runs what.
//!
//! `winrust.exe` is one binary for all of them. [`PLUGIN_NAMES`] are the hardlink
//! alias stems created next to it by [`crate::hardlinks`]; the same table resolves
//! `argv[1]` dispatch and IFEO redirections (a redirected `taskmgr.exe` arrives as
//! a quoted path in `argv[1]`, reduced by [`winrust_common::dispatch::strip_ifeo_prefix`]).
//! Names only here: the run-function wiring lives in the `winrust` bin, so this lib
//! (and its test harness) never link the plugin libraries.

use std::ffi::OsString;

/// Dispatch order is also the hardlink alias order (see hardlinks::aliases).
pub const PLUGIN_NAMES: &[&str] = &[
    "topbar",
    "rtaskmgr-win32",
    "taskmgr", // IFEO redirection stem, no alias
    "rs-du",
    "rust-explorer",
    "rs-shell",
    "wiztree",
    "photoview",
    "debloat",
    "purge",
    "rust-settings",
    "wintools",
    "rs",
    "rust-search", // alias stem for the same service, no extra link
];

/// GUI plugins: a console-subsystem `winrust.exe` detaches its console for these.
pub const GUI_PLUGINS: &[&str] = &[
    "topbar",
    "rtaskmgr-win32",
    "taskmgr",
    "rust-explorer",
    "rs-shell",
    "wiztree",
    "photoview",
    "rust-settings",
];

/// The plugin this invocation names (by alias stem, by `argv[1]`, or by an IFEO
/// path), or `None` when it is the installer's call.
pub fn resolve(args: &[OsString]) -> Option<&'static str> {
    let i = winrust_common::dispatch::match_plugin(PLUGIN_NAMES, args)?;
    Some(PLUGIN_NAMES[i])
}

/// Whether the named plugin is a GUI one.
pub fn is_gui(name: &str) -> bool {
    GUI_PLUGINS.contains(&name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    fn a(s: &str) -> OsString {
        OsString::from(s)
    }

    #[test]
    fn names_are_unique_lowercase_stems() {
        let mut names = PLUGIN_NAMES.to_vec();
        for n in &names {
            assert_eq!(*n, n.to_lowercase(), "table must be lowercase: {n}");
        }
        names.sort_unstable();
        let dup = names.len();
        names.dedup();
        assert_eq!(dup, names.len(), "duplicate name in PLUGIN_NAMES");
    }

    #[test]
    fn resolve_hits_stem_argv1_and_ifeo_path() {
        assert_eq!(resolve(&[a("topbar")]), Some("topbar"));
        assert_eq!(resolve(&[a("rs"), a("--scan")]), Some("rs"));
        assert_eq!(
            resolve(&[a("\"C:\\Windows\\System32\\taskmgr.exe\"")]),
            Some("taskmgr")
        );
        assert_eq!(resolve(&[a("TASKMGR.EXE")]), Some("taskmgr"));
    }

    #[test]
    fn installer_args_do_not_resolve() {
        assert_eq!(resolve(&[a("--install")]), None);
        assert_eq!(resolve(&[a("--remove"), a("topbar")]), None);
        assert_eq!(resolve(&[]), None);
    }

    #[test]
    fn gui_list_is_a_subset() {
        for g in GUI_PLUGINS {
            assert!(
                PLUGIN_NAMES.contains(g),
                "GUI plugin {g} missing from PLUGIN_NAMES"
            );
        }
    }
}
