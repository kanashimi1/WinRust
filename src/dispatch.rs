//! The multi-call plugin table: which file stem runs what.
//!
//! `winrust.exe` is one binary for all of them. [`PLUGIN_NAMES`] are the hardlink
//! alias stems created next to it by [`crate::hardlinks`]; the same table resolves
//! `argv[1]` dispatch and IFEO redirections (a redirected `taskmgr.exe` arrives as
//! a quoted path in `argv[1]`, reduced by [`winrust_common::dispatch::strip_ifeo_prefix`]).

use std::ffi::OsString;

pub type Run = fn(&[OsString]) -> i32;

pub struct Plugin {
    pub name: &'static str,
    pub run: Run,
    /// GUI plugin: a console-subsystem `winrust.exe` detaches its console for these.
    pub gui: bool,
}

/// Dispatch order is also the hardlink alias order (see hardlinks::aliases).
pub const PLUGINS: &[Plugin] = &[
    Plugin {
        name: "topbar",
        run: topbar::run,
        gui: true,
    },
    Plugin {
        name: "rtaskmgr-win32",
        run: rtaskmgr_win32::run,
        gui: true,
    },
    Plugin {
        name: "taskmgr",
        run: rtaskmgr_win32::run,
        gui: true,
    }, // IFEO redirection stem, no alias
    Plugin {
        name: "rs-du",
        run: rs_du::run,
        gui: false,
    },
    Plugin {
        name: "rust-explorer",
        run: rust_explorer::run,
        gui: true,
    },
    Plugin {
        name: "rs-shell",
        run: rs_shell::run,
        gui: true,
    },
    Plugin {
        name: "wiztree",
        run: wiztree::run,
        gui: true,
    },
    Plugin {
        name: "photoview",
        run: photoview::run,
        gui: true,
    },
    Plugin {
        name: "debloat",
        run: debloat::run,
        gui: false,
    },
    Plugin {
        name: "purge",
        run: purge::run,
        gui: false,
    },
    Plugin {
        name: "rust-settings",
        run: rust_settings::run,
        gui: true,
    },
    Plugin {
        name: "wintools",
        run: wintools::run,
        gui: false,
    },
    Plugin {
        name: "rs",
        run: rs::run,
        gui: false,
    },
    Plugin {
        name: "rust-search",
        run: rs::run,
        gui: false,
    }, // alias stem for the same service, no extra link
];

/// Whether the plugin this invocation names is a GUI one (winrust.exe detaches
/// its console before running those).
pub fn last_gui(args: &[OsString]) -> bool {
    let names: Vec<&str> = PLUGINS.iter().map(|p| p.name).collect();
    match winrust_common::dispatch::match_plugin(&names, args) {
        Some(i) => PLUGINS[i].gui,
        None => false,
    }
}

/// `Some(exit code)` when this invocation names a plugin (by alias stem, by
/// `argv[1]`, or by an IFEO path); `None` when it is the installer's call.
pub fn dispatch(args: &[OsString]) -> Option<i32> {
    let names: Vec<&str> = PLUGINS.iter().map(|p| p.name).collect();
    let i = winrust_common::dispatch::match_plugin(&names, args)?;
    // Plugin args start after the dispatch token; the plugin records them itself.
    Some((PLUGINS[i].run)(&args[1..]))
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
        let mut names: Vec<&str> = PLUGINS.iter().map(|p| p.name).collect();
        for n in &names {
            assert_eq!(*n, n.to_lowercase(), "table must be lowercase: {n}");
        }
        let dup = names.iter().filter(|n| **n == "taskmgr").count();
        assert_eq!(dup, 1);
        names.sort();
        names.dedup();
        assert_eq!(names.len(), PLUGINS.len());
    }

    #[test]
    fn dispatch_resolves_stem_argv1_and_ifeo_path() {
        assert!(dispatch(&[a("topbar")]).is_some());
        assert!(dispatch(&[a("rs"), a("--scan")]).is_some());
        assert!(dispatch(&[a("\"C:\\Windows\\System32\\taskmgr.exe\"")]).is_some());
        assert!(dispatch(&[a("TASKMGR.EXE")]).is_some());
    }

    #[test]
    fn installer_args_do_not_dispatch() {
        assert!(dispatch(&[a("--install")]).is_none());
        assert!(dispatch(&[a("--remove"), a("topbar")]).is_none());
        assert!(dispatch(&[]).is_none());
    }
}
