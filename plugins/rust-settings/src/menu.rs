//! The right-click menu (#300): the COM extensions programs add to it, each of which Windows skips when its CLSID is listed
//! under "Shell Extensions\Blocked". Only the HKCU list is written, so turning a row back on undoes it completely.
//! Our entries carry the data "WinRust": uninstalling rust-settings removes exactly those (src/install/tools.rs).
// shortcut: only COM handlers (7-Zip, antivirus, cloud drives...), not the plain "shell\verb" entries; add them if asked.

use crate::sys::subkeys;
use windows_sys::Win32::System::Registry::HKEY_CLASSES_ROOT;
use winrust_common::winapi::{self as wapi, RegRoot};

const BLOCKED: &str = r"Software\Microsoft\Windows\CurrentVersion\Shell Extensions\Blocked";
const ROOTS: [&str; 6] = [
    "*",
    "AllFilesystemObjects",
    "Directory",
    r"Directory\Background",
    "Folder",
    "Drive",
];

#[derive(Clone)]
pub struct Entry {
    pub name: String,
    pub clsid: String,
    pub on: bool,
}

/// A handler's CLSID: the key's default value, or the key's own name.
fn clsid_of(key: &str, value: Option<&str>) -> Option<String> {
    [value.unwrap_or(""), key]
        .into_iter()
        .map(str::trim)
        .find(|s| s.len() == 38 && s.starts_with('{') && s.ends_with('}'))
        .map(str::to_ascii_uppercase)
}

fn blocked(root: RegRoot, clsid: &str) -> bool {
    wapi::reg_get_sz(root, BLOCKED, clsid)
        .ok()
        .flatten()
        .is_some()
}

/// The default value of `HKCR\key` — the merged view (HKCU wins over HKLM), read through common::winapi.
fn class_default(key: &str) -> Option<String> {
    let path = format!(r"Software\Classes\{key}");
    wapi::reg_get_sz(RegRoot::Hkcu, &path, "")
        .ok()
        .flatten()
        .or_else(|| wapi::reg_get_sz(RegRoot::Hklm, &path, "").ok().flatten())
}

/// Every handler once, by name. The ones blocked for all users (HKLM) are left out: they can't be turned on from here.
pub fn entries() -> Vec<Entry> {
    let mut out: Vec<Entry> = vec![];
    for r in ROOTS {
        let base = format!(r"{r}\shellex\ContextMenuHandlers");
        for key in subkeys(HKEY_CLASSES_ROOT, &base) {
            let value = class_default(&format!(r"{base}\{key}"));
            let Some(clsid) = clsid_of(&key, value.as_deref()) else {
                continue;
            };
            if out.iter().any(|e| e.clsid == clsid) || blocked(RegRoot::Hklm, &clsid) {
                continue;
            }
            // the key name says more than the class name ("7-Zip" vs "7-Zip Shell Extension"); a bare CLSID needs the class name
            let name = if key.starts_with('{') {
                class_default(&format!(r"CLSID\{clsid}"))
                    .filter(|s| !s.is_empty())
                    .unwrap_or(key)
            } else {
                key
            };
            let on = !blocked(RegRoot::Hkcu, &clsid);
            out.push(Entry { name, clsid, on });
        }
    }
    out.sort_by_key(|e| e.name.to_lowercase());
    out
}

pub fn set(clsid: &str, on: bool) {
    if on {
        let _ = wapi::reg_delete_value(RegRoot::Hkcu, BLOCKED, clsid);
    } else {
        let _ = wapi::reg_set_sz(RegRoot::Hkcu, BLOCKED, clsid, "WinRust");
    }
}

#[cfg(test)]
mod tests {
    use super::clsid_of;

    #[test]
    fn the_clsid_is_the_value_or_the_key_name() {
        let id = "{23170F69-40C1-278A-1000-000100020000}";
        assert_eq!(clsid_of("7-Zip", Some(id)).as_deref(), Some(id));
        assert_eq!(clsid_of(&id.to_lowercase(), None).as_deref(), Some(id));
        assert_eq!(clsid_of("Broken", Some("not a clsid")), None);
    }
}
