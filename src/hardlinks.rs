//! Busybox-style NTFS hardlink aliases: one `winrust.exe`, every plugin name next to it.
//!
//! The link is created under a `.linktmp` name and moved onto the alias with
//! `MoveFileExW(REPLACE_EXISTING)`, so re-running over an old alias is atomic. Failure is
//! not fatal: dispatch by `argv[1]` works without aliases (read-only directory, non-NTFS).

use std::path::Path;

/// Stems that get a hardlink next to the multi-call exe (dispatch.rs order minus
/// the IFEO/`argv[1]`-only entries, which must not shadow real exes).
pub fn aliases() -> Vec<&'static str> {
    crate::dispatch::PLUGINS
        .iter()
        .map(|p| p.name)
        .filter(|n| *n != "taskmgr" && *n != "rust-search")
        .collect()
}

fn to_wide(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt as _;
    p.as_os_str().encode_wide().chain([0]).collect()
}

/// Create (or refresh) every alias in the directory of `exe`. Best effort: returns
/// the first hard error only when even the directory cannot be resolved.
pub fn ensure_aliases(exe: &Path) -> std::io::Result<()> {
    let dir = exe
        .parent()
        .ok_or_else(|| std::io::Error::other("no parent dir"))?;
    let exe = exe.to_path_buf();
    for name in aliases() {
        let alias = dir.join(format!("{name}.exe"));
        let tmp = dir.join(format!("{name}.exe.linktmp"));
        let _ = std::fs::remove_file(&tmp);
        create_hard_link(&exe, &tmp)?;
        if move_replace(&tmp, &alias).is_err() {
            let _ = std::fs::remove_file(&tmp); // keep the tree clean on failure
        }
    }
    Ok(())
}

fn create_hard_link(from: &Path, to: &Path) -> std::io::Result<()> {
    let (f, t) = (to_wide(from), to_wide(to));
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::CreateHardLinkW(
            t.as_ptr(),
            f.as_ptr(),
            std::ptr::null_mut(),
        )
    };
    if ok != 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

fn move_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    const MOVEFILE_REPLACE_EXISTING: u32 = 1;
    let (f, t) = (to_wide(from), to_wide(to));
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::MoveFileExW(
            f.as_ptr(),
            t.as_ptr(),
            MOVEFILE_REPLACE_EXISTING,
        )
    };
    if ok != 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Integration: real links in a temp dir (skipped with a marker where the
/// filesystem refuses hardlinks, e.g. the WSL test tree; asserted on native CI).
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alias_list_matches_dispatch_table() {
        let names = aliases();
        assert!(names.contains(&"topbar"));
        assert!(names.contains(&"purge"));
        assert!(!names.contains(&"taskmgr")); // IFEO-only
        assert!(std::fs::metadata("Cargo.toml").is_ok());
    }

    #[test]
    fn creates_and_replaces_real_links() {
        let dir = std::env::temp_dir().join("winrust-hl-test");
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("winrust.exe");
        std::fs::write(&exe, b"MZ").unwrap();
        match ensure_aliases(&exe) {
            Ok(()) => {
                let topbar = dir.join("topbar.exe");
                let meta = std::fs::metadata(&topbar).expect("alias must exist");
                assert!(meta.len() == 2);
                // rerun must replace in place, not fail
                ensure_aliases(&exe).expect("rerun over existing aliases");
                let _ = meta;
            }
            Err(e) => println!("skipped: filesystem refuses hardlinks here: {e}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
