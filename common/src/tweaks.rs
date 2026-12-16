//! Declarative, reversible system changes: `TweakSpec` tables plus a JSON-backed `Journal`.
//!
//! Every mutation goes through a [`SystemBackend`]; [`Win32Backend`] talks to [`crate::winapi`],
//! [`MockBackend`](tests) keeps unit tests away from the real registry. The journal captures the
//! previous value *before* the first apply, stores it atomically in `backup.json`, and restores
//! it on `revert` — including deleting values that did not exist before.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::winapi::{self, RegRoot};

pub const SERVICE_START_AUTO: u32 = 2;
pub const SERVICE_START_DEMAND: u32 = 3;
pub const SERVICE_START_DISABLED: u32 = 4;

const IFEO_BASE: &str =
    r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options";
const HOSTS_PATH: &str = r"C:\Windows\System32\drivers\etc\hosts";

/// One reversible mutation of the system, expressed as data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemAction {
    RegDword {
        root: RegRoot,
        subkey: &'static str,
        name: &'static str,
        value: u32,
    },
    RegSz {
        root: RegRoot,
        subkey: &'static str,
        name: &'static str,
        value: &'static str,
    },
    RegDeleteValue {
        root: RegRoot,
        subkey: &'static str,
        name: &'static str,
    },
    ServiceStart {
        name: &'static str,
        start_type: u32,
    },
    IfeoDebugger {
        exe: &'static str,
        debugger: &'static str,
    },
    ScheduledTask {
        name: &'static str,
        enabled: bool,
    },
    HostsBlock {
        marker: &'static str,
        entries: &'static [&'static str],
    },
}

/// A named group of [`SystemAction`]s with i18n keys for UI.
#[derive(Debug, Clone, Copy)]
pub struct TweakSpec {
    pub id: &'static str,
    pub i18n_title: &'static str,
    pub i18n_desc: &'static str,
    pub requires_confirm: bool,
    pub actions: &'static [SystemAction],
}

/// Snapshot of one action's previous state, stored in `backup.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SavedAction {
    RegDword {
        root: RegRoot,
        subkey: String,
        name: String,
        prev: Option<u32>,
    },
    RegSz {
        root: RegRoot,
        subkey: String,
        name: String,
        prev: Option<String>,
    },
    ServiceStart {
        name: String,
        prev: Option<u32>,
    },
    ScheduledTask {
        name: String,
        prev_enabled: Option<bool>,
    },
    HostsBlock {
        marker: String,
        prev_lines: Option<Vec<String>>,
    },
}

/// System operations behind the journal, so tests never touch the real machine.
pub trait SystemBackend {
    fn reg_get_dword(&self, root: RegRoot, subkey: &str, name: &str) -> io::Result<Option<u32>>;
    fn reg_set_dword(
        &mut self,
        root: RegRoot,
        subkey: &str,
        name: &str,
        val: u32,
    ) -> io::Result<()>;
    fn reg_get_sz(&self, root: RegRoot, subkey: &str, name: &str) -> io::Result<Option<String>>;
    fn reg_set_sz(&mut self, root: RegRoot, subkey: &str, name: &str, val: &str) -> io::Result<()>;
    fn reg_delete_value(&mut self, root: RegRoot, subkey: &str, name: &str) -> io::Result<()>;

    fn service_get_start(&self, name: &str) -> io::Result<Option<u32>>;
    fn service_set_start(&mut self, name: &str, start_type: u32) -> io::Result<()>;

    fn task_is_enabled(&self, name: &str) -> io::Result<Option<bool>>;
    fn task_set_enabled(&mut self, name: &str, enabled: bool) -> io::Result<()>;

    fn hosts_get_block(&self, marker: &str) -> io::Result<Option<Vec<String>>>;
    fn hosts_set_block(&mut self, marker: &str, lines: Option<&[&str]>) -> io::Result<()>;
}

/// Production backend over [`crate::winapi`].
#[derive(Default)]
pub struct Win32Backend;

impl SystemBackend for Win32Backend {
    fn reg_get_dword(&self, root: RegRoot, subkey: &str, name: &str) -> io::Result<Option<u32>> {
        winapi::reg_get_dword(root, subkey, name)
    }
    fn reg_set_dword(
        &mut self,
        root: RegRoot,
        subkey: &str,
        name: &str,
        val: u32,
    ) -> io::Result<()> {
        winapi::reg_set_dword(root, subkey, name, val)
    }
    fn reg_get_sz(&self, root: RegRoot, subkey: &str, name: &str) -> io::Result<Option<String>> {
        winapi::reg_get_sz(root, subkey, name)
    }
    fn reg_set_sz(&mut self, root: RegRoot, subkey: &str, name: &str, val: &str) -> io::Result<()> {
        winapi::reg_set_sz(root, subkey, name, val)
    }
    fn reg_delete_value(&mut self, root: RegRoot, subkey: &str, name: &str) -> io::Result<()> {
        winapi::reg_delete_value(root, subkey, name)
    }
    fn service_get_start(&self, name: &str) -> io::Result<Option<u32>> {
        winapi::service_get_start(name)
    }
    fn service_set_start(&mut self, name: &str, start_type: u32) -> io::Result<()> {
        winapi::service_set_start(name, start_type)
    }
    fn task_is_enabled(&self, name: &str) -> io::Result<Option<bool>> {
        let (code, stdout) =
            winapi::run_silent_cmd("schtasks.exe", &["/Query", "/TN", name, "/FO", "LIST"])?;
        if code != 0 {
            return Ok(None);
        }
        let disabled = stdout
            .lines()
            .any(|line| line.to_ascii_lowercase().contains("disabled"));
        Ok(Some(!disabled))
    }
    fn task_set_enabled(&mut self, name: &str, enabled: bool) -> io::Result<()> {
        let flag = if enabled { "/ENABLE" } else { "/DISABLE" };
        let (code, _) = winapi::run_silent_cmd("schtasks.exe", &["/Change", "/TN", name, flag])?;
        if code == 0 {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "schtasks failed with exit code {code}"
            )))
        }
    }
    fn hosts_get_block(&self, marker: &str) -> io::Result<Option<Vec<String>>> {
        let content = match fs::read_to_string(HOSTS_PATH) {
            Ok(c) => c,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        Ok(extract_hosts_block(&content, marker))
    }
    fn hosts_set_block(&mut self, marker: &str, lines: Option<&[&str]>) -> io::Result<()> {
        let content = fs::read_to_string(HOSTS_PATH).unwrap_or_default();
        let updated = replace_hosts_block(&content, marker, lines);
        fs::write(HOSTS_PATH, updated)
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct JournalFile {
    version: u32,
    entries: BTreeMap<String, Vec<SavedAction>>,
}

/// Undo log for applied tweaks, persisted next to the installer state.
pub struct Journal<B: SystemBackend> {
    backend: B,
    backup_path: PathBuf,
    file: JournalFile,
}

impl Journal<Win32Backend> {
    /// `%ProgramData%\WinRust\backup.json`.
    pub fn default_backup_path() -> PathBuf {
        let base = std::env::var_os("ProgramData")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
        base.join("WinRust").join("backup.json")
    }

    pub fn open_default() -> io::Result<Self> {
        Self::open(Win32Backend, Self::default_backup_path())
    }
}

impl<B: SystemBackend> Journal<B> {
    pub fn open(backend: B, backup_path: PathBuf) -> io::Result<Self> {
        let file = if backup_path.exists() {
            let raw = fs::read_to_string(&backup_path)?;
            serde_json::from_str::<JournalFile>(&raw).unwrap_or_else(|_| JournalFile {
                version: 1,
                entries: BTreeMap::new(),
            })
        } else {
            JournalFile {
                version: 1,
                entries: BTreeMap::new(),
            }
        };
        Ok(Self {
            backend,
            backup_path,
            file,
        })
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    /// True when every action of `spec` currently holds on the live system.
    pub fn is_applied(&self, spec: &TweakSpec) -> io::Result<bool> {
        if spec.actions.is_empty() {
            return Ok(false);
        }
        for action in spec.actions {
            let matched = match *action {
                SystemAction::RegDword {
                    root,
                    subkey,
                    name,
                    value,
                } => self.backend.reg_get_dword(root, subkey, name)? == Some(value),
                SystemAction::RegSz {
                    root,
                    subkey,
                    name,
                    value,
                } => self.backend.reg_get_sz(root, subkey, name)?.as_deref() == Some(value),
                SystemAction::RegDeleteValue { root, subkey, name } => {
                    self.backend.reg_get_sz(root, subkey, name)?.is_none()
                        && self.backend.reg_get_dword(root, subkey, name)?.is_none()
                }
                SystemAction::ServiceStart { name, start_type } => {
                    // A missing service (LTSC) counts as satisfied only for the disabled state.
                    match self.backend.service_get_start(name)? {
                        Some(cur) => cur == start_type,
                        None => start_type == SERVICE_START_DISABLED,
                    }
                }
                SystemAction::IfeoDebugger { exe, debugger } => {
                    let subkey = format!(r"{IFEO_BASE}\{exe}");
                    self.backend
                        .reg_get_sz(RegRoot::Hklm, &subkey, "Debugger")?
                        .as_deref()
                        == Some(debugger)
                }
                SystemAction::ScheduledTask { name, enabled } => {
                    self.backend.task_is_enabled(name)? == Some(enabled)
                }
                SystemAction::HostsBlock { marker, .. } => {
                    self.backend.hosts_get_block(marker)?.is_some()
                }
            };
            if !matched {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Applies `spec`; the original values are captured only on the first apply.
    pub fn apply(&mut self, spec: &TweakSpec) -> io::Result<()> {
        if !self.file.entries.contains_key(spec.id) {
            let mut snapshot = Vec::with_capacity(spec.actions.len());
            for action in spec.actions {
                snapshot.push(self.capture_before(*action)?);
            }
            self.file.entries.insert(spec.id.to_owned(), snapshot);
            self.save()?;
        }

        for action in spec.actions {
            self.execute_action(*action)?;
        }
        Ok(())
    }

    /// Restores the original values of one tweak (in reverse order) and drops the entry.
    pub fn revert(&mut self, id: &str) -> io::Result<bool> {
        let Some(saved) = self.file.entries.get(id).cloned() else {
            return Ok(false);
        };
        for item in saved.iter().rev() {
            self.restore_saved(item)?;
        }
        self.file.entries.remove(id);
        self.save()?;
        Ok(true)
    }

    /// Reverts everything in the journal (used by "Remove WinRust").
    pub fn revert_all(&mut self) -> io::Result<usize> {
        let ids: Vec<String> = self.file.entries.keys().cloned().collect();
        let mut reverted = 0;
        for id in ids.iter().rev() {
            if self.revert(id)? {
                reverted += 1;
            }
        }
        Ok(reverted)
    }

    fn capture_before(&self, action: SystemAction) -> io::Result<SavedAction> {
        Ok(match action {
            SystemAction::RegDword {
                root, subkey, name, ..
            } => SavedAction::RegDword {
                root,
                subkey: subkey.to_owned(),
                name: name.to_owned(),
                prev: self.backend.reg_get_dword(root, subkey, name)?,
            },
            SystemAction::RegSz {
                root, subkey, name, ..
            }
            | SystemAction::RegDeleteValue { root, subkey, name } => SavedAction::RegSz {
                root,
                subkey: subkey.to_owned(),
                name: name.to_owned(),
                prev: self.backend.reg_get_sz(root, subkey, name)?,
            },
            SystemAction::ServiceStart { name, .. } => SavedAction::ServiceStart {
                name: name.to_owned(),
                prev: self.backend.service_get_start(name)?,
            },
            SystemAction::IfeoDebugger { exe, .. } => {
                let subkey = format!(r"{IFEO_BASE}\{exe}");
                let prev = self
                    .backend
                    .reg_get_sz(RegRoot::Hklm, &subkey, "Debugger")?;
                SavedAction::RegSz {
                    root: RegRoot::Hklm,
                    subkey,
                    name: "Debugger".to_owned(),
                    prev,
                }
            }
            SystemAction::ScheduledTask { name, .. } => SavedAction::ScheduledTask {
                name: name.to_owned(),
                prev_enabled: self.backend.task_is_enabled(name)?,
            },
            SystemAction::HostsBlock { marker, .. } => SavedAction::HostsBlock {
                marker: marker.to_owned(),
                prev_lines: self.backend.hosts_get_block(marker)?,
            },
        })
    }

    fn execute_action(&mut self, action: SystemAction) -> io::Result<()> {
        match action {
            SystemAction::RegDword {
                root,
                subkey,
                name,
                value,
            } => self.backend.reg_set_dword(root, subkey, name, value),
            SystemAction::RegSz {
                root,
                subkey,
                name,
                value,
            } => self.backend.reg_set_sz(root, subkey, name, value),
            SystemAction::RegDeleteValue { root, subkey, name } => {
                self.backend.reg_delete_value(root, subkey, name)
            }
            SystemAction::ServiceStart { name, start_type } => {
                self.backend.service_set_start(name, start_type)
            }
            SystemAction::IfeoDebugger { exe, debugger } => {
                let subkey = format!(r"{IFEO_BASE}\{exe}");
                self.backend
                    .reg_set_sz(RegRoot::Hklm, &subkey, "Debugger", debugger)
            }
            SystemAction::ScheduledTask { name, enabled } => {
                self.backend.task_set_enabled(name, enabled)
            }
            SystemAction::HostsBlock { marker, entries } => {
                self.backend.hosts_set_block(marker, Some(entries))
            }
        }
    }

    fn restore_saved(&mut self, saved: &SavedAction) -> io::Result<()> {
        match saved {
            SavedAction::RegDword {
                root,
                subkey,
                name,
                prev,
            } => match prev {
                Some(v) => self.backend.reg_set_dword(*root, subkey, name, *v),
                None => self.backend.reg_delete_value(*root, subkey, name),
            },
            SavedAction::RegSz {
                root,
                subkey,
                name,
                prev,
            } => match prev {
                Some(s) => self.backend.reg_set_sz(*root, subkey, name, s),
                None => self.backend.reg_delete_value(*root, subkey, name),
            },
            SavedAction::ServiceStart { name, prev } => match prev {
                Some(st) => self.backend.service_set_start(name, *st),
                None => Ok(()),
            },
            SavedAction::ScheduledTask { name, prev_enabled } => match prev_enabled {
                Some(en) => self.backend.task_set_enabled(name, *en),
                None => Ok(()),
            },
            SavedAction::HostsBlock { marker, prev_lines } => match prev_lines {
                Some(lines) => {
                    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
                    self.backend.hosts_set_block(marker, Some(&refs))
                }
                None => self.backend.hosts_set_block(marker, None),
            },
        }
    }

    fn save(&self) -> io::Result<()> {
        if let Some(parent) = self.backup_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(&self.file)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let tmp = self.backup_path.with_extension("json.tmp");
        fs::write(&tmp, json)?;
        // On Windows fs::rename does not replace an existing file; remove first.
        if self.backup_path.exists() {
            fs::remove_file(&self.backup_path)?;
        }
        fs::rename(&tmp, &self.backup_path)
    }
}

// --- Pure helpers for managed hosts-file sections (no byte slicing) ---

fn hosts_markers(marker: &str) -> (String, String) {
    (
        format!("# BEGIN WINRUST:{marker}"),
        format!("# END WINRUST:{marker}"),
    )
}

/// Returns the lines currently inside the managed block, if present.
pub fn extract_hosts_block(content: &str, marker: &str) -> Option<Vec<String>> {
    let (begin, end) = hosts_markers(marker);
    let mut inside = false;
    let mut lines = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed == begin {
            inside = true;
            continue;
        }
        if trimmed == end && inside {
            return Some(lines);
        }
        if inside {
            lines.push(line.to_owned());
        }
    }
    None
}

/// Rewrites (or removes, when `entries` is `None`) the managed block.
pub fn replace_hosts_block(content: &str, marker: &str, entries: Option<&[&str]>) -> String {
    let (begin, end) = hosts_markers(marker);
    let mut out = String::with_capacity(content.len() + 128);
    let mut skipping = false;

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed == begin {
            skipping = true;
            continue;
        }
        if trimmed == end && skipping {
            skipping = false;
            continue;
        }
        if !skipping {
            out.push_str(line);
            out.push('\n');
        }
    }

    if let Some(list) = entries {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&begin);
        out.push('\n');
        for item in list {
            out.push_str(item);
            out.push('\n');
        }
        out.push_str(&end);
        out.push('\n');
    }
    out
}

// --- Declarative tweak tables (mirror the keys used by the installer / Speed tab / debloat) ---

/// The "Speed" page of the task manager drives its toggles from this table.
pub const SPEED_TWEAKS: &[TweakSpec] = &[
    TweakSpec {
        id: "ntfs_fast",
        i18n_title: "speed.ntfs_fast.title",
        i18n_desc: "speed.ntfs_fast.desc",
        requires_confirm: false,
        actions: &[
            SystemAction::RegDword {
                root: RegRoot::Hklm,
                subkey: r"SYSTEM\CurrentControlSet\Control\FileSystem",
                name: "NtfsDisableLastAccessUpdate",
                value: 1,
            },
            SystemAction::RegDword {
                root: RegRoot::Hklm,
                subkey: r"SYSTEM\CurrentControlSet\Control\FileSystem",
                name: "NtfsDisable8dot3NameCreation",
                value: 1,
            },
        ],
    },
    TweakSpec {
        id: "no_startup_delay",
        i18n_title: "speed.no_startup_delay.title",
        i18n_desc: "speed.no_startup_delay.desc",
        requires_confirm: false,
        actions: &[SystemAction::RegDword {
            root: RegRoot::Hkcu,
            subkey: r"Software\Microsoft\Windows\CurrentVersion\Explorer\Serialize",
            name: "StartupDelayInMSec",
            value: 0,
        }],
    },
    TweakSpec {
        id: "disable_p2p_updates",
        i18n_title: "speed.disable_p2p.title",
        i18n_desc: "speed.disable_p2p.desc",
        requires_confirm: false,
        actions: &[SystemAction::RegDword {
            root: RegRoot::Hklm,
            subkey: r"SOFTWARE\Policies\Microsoft\Windows\DeliveryOptimization",
            name: "DODownloadMode",
            value: 0,
        }],
    },
    TweakSpec {
        id: "disable_background_apps",
        i18n_title: "speed.disable_bg_apps.title",
        i18n_desc: "speed.disable_bg_apps.desc",
        requires_confirm: false,
        actions: &[SystemAction::RegDword {
            root: RegRoot::Hkcu,
            subkey: r"Software\Microsoft\Windows\CurrentVersion\BackgroundAccessApplications",
            name: "GlobalUserDisabled",
            value: 1,
        }],
    },
    TweakSpec {
        id: "disable_vbs",
        i18n_title: "speed.disable_vbs.title",
        i18n_desc: "speed.disable_vbs.desc",
        requires_confirm: true,
        actions: &[
            SystemAction::RegDword {
                root: RegRoot::Hklm,
                subkey: r"SYSTEM\CurrentControlSet\Control\DeviceGuard",
                name: "EnableVirtualizationBasedSecurity",
                value: 0,
            },
            SystemAction::RegDword {
                root: RegRoot::Hklm,
                subkey: r"SYSTEM\CurrentControlSet\Control\DeviceGuard\Scenarios\HypervisorEnforcedCodeIntegrity",
                name: "Enabled",
                value: 0,
            },
        ],
    },
];

/// The installer / "Remove WinRust" path drives reversible install-time changes from this table.
pub const INSTALL_TWEAKS: &[TweakSpec] = &[
    TweakSpec {
        id: "install_disable_wsearch",
        i18n_title: "install.wsearch.title",
        i18n_desc: "install.wsearch.desc",
        requires_confirm: false,
        actions: &[SystemAction::ServiceStart {
            name: "WSearch",
            start_type: SERVICE_START_DISABLED,
        }],
    },
    TweakSpec {
        id: "install_ifeo_taskmgr",
        i18n_title: "install.taskmgr.title",
        i18n_desc: "install.taskmgr.desc",
        requires_confirm: false,
        actions: &[SystemAction::IfeoDebugger {
            exe: "taskmgr.exe",
            debugger: r"C:\Program Files\WinRust\rtaskmgr-win32.exe",
        }],
    },
];

/// Finds a spec by id inside a declarative table.
pub fn find_tweak(table: &'static [TweakSpec], id: &str) -> Option<&'static TweakSpec> {
    table.iter().find(|spec| spec.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEST_ID: AtomicU64 = AtomicU64::new(1);

    #[derive(Default)]
    struct MockBackend {
        dwords: HashMap<(RegRoot, String, String), u32>,
        strings: HashMap<(RegRoot, String, String), String>,
        services: HashMap<String, u32>,
        tasks: HashMap<String, bool>,
        hosts_content: String,
    }

    impl SystemBackend for MockBackend {
        fn reg_get_dword(
            &self,
            root: RegRoot,
            subkey: &str,
            name: &str,
        ) -> io::Result<Option<u32>> {
            Ok(self
                .dwords
                .get(&(root, subkey.to_owned(), name.to_owned()))
                .copied())
        }
        fn reg_set_dword(
            &mut self,
            root: RegRoot,
            subkey: &str,
            name: &str,
            val: u32,
        ) -> io::Result<()> {
            self.dwords
                .insert((root, subkey.to_owned(), name.to_owned()), val);
            Ok(())
        }
        fn reg_get_sz(
            &self,
            root: RegRoot,
            subkey: &str,
            name: &str,
        ) -> io::Result<Option<String>> {
            Ok(self
                .strings
                .get(&(root, subkey.to_owned(), name.to_owned()))
                .cloned())
        }
        fn reg_set_sz(
            &mut self,
            root: RegRoot,
            subkey: &str,
            name: &str,
            val: &str,
        ) -> io::Result<()> {
            self.strings
                .insert((root, subkey.to_owned(), name.to_owned()), val.to_owned());
            Ok(())
        }
        fn reg_delete_value(&mut self, root: RegRoot, subkey: &str, name: &str) -> io::Result<()> {
            let key = (root, subkey.to_owned(), name.to_owned());
            self.dwords.remove(&key);
            self.strings.remove(&key);
            Ok(())
        }
        fn service_get_start(&self, name: &str) -> io::Result<Option<u32>> {
            Ok(self.services.get(name).copied())
        }
        fn service_set_start(&mut self, name: &str, start_type: u32) -> io::Result<()> {
            self.services.insert(name.to_owned(), start_type);
            Ok(())
        }
        fn task_is_enabled(&self, name: &str) -> io::Result<Option<bool>> {
            Ok(self.tasks.get(name).copied())
        }
        fn task_set_enabled(&mut self, name: &str, enabled: bool) -> io::Result<()> {
            self.tasks.insert(name.to_owned(), enabled);
            Ok(())
        }
        fn hosts_get_block(&self, marker: &str) -> io::Result<Option<Vec<String>>> {
            Ok(extract_hosts_block(&self.hosts_content, marker))
        }
        fn hosts_set_block(&mut self, marker: &str, lines: Option<&[&str]>) -> io::Result<()> {
            self.hosts_content = replace_hosts_block(&self.hosts_content, marker, lines);
            Ok(())
        }
    }

    fn temp_backup_path(tag: &str) -> PathBuf {
        let id = NEXT_TEST_ID.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "winrust-tweaks-{tag}-{}-{id}.json",
            std::process::id()
        ))
    }

    #[test]
    fn apply_and_revert_restores_existing_and_deletes_new_keys() {
        let path = temp_backup_path("restore");
        let _ = fs::remove_file(&path);

        let mut mock = MockBackend::default();
        // One key already existed with value 0; the second key never existed.
        mock.reg_set_dword(
            RegRoot::Hklm,
            r"SYSTEM\CurrentControlSet\Control\FileSystem",
            "NtfsDisableLastAccessUpdate",
            0,
        )
        .unwrap();

        let ntfs = &SPEED_TWEAKS[0];
        let mut journal = Journal::open(mock, path.clone()).unwrap();
        assert!(!journal.is_applied(ntfs).unwrap());

        journal.apply(ntfs).unwrap();
        assert!(journal.is_applied(ntfs).unwrap());
        assert_eq!(
            journal
                .backend()
                .reg_get_dword(
                    RegRoot::Hklm,
                    r"SYSTEM\CurrentControlSet\Control\FileSystem",
                    "NtfsDisable8dot3NameCreation"
                )
                .unwrap(),
            Some(1)
        );

        assert!(journal.revert(ntfs.id).unwrap());
        assert!(!journal.is_applied(ntfs).unwrap());
        assert_eq!(
            journal
                .backend()
                .reg_get_dword(
                    RegRoot::Hklm,
                    r"SYSTEM\CurrentControlSet\Control\FileSystem",
                    "NtfsDisableLastAccessUpdate"
                )
                .unwrap(),
            Some(0)
        );
        // The key that did not exist before apply must be deleted again.
        assert_eq!(
            journal
                .backend()
                .reg_get_dword(
                    RegRoot::Hklm,
                    r"SYSTEM\CurrentControlSet\Control\FileSystem",
                    "NtfsDisable8dot3NameCreation"
                )
                .unwrap(),
            None
        );

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn repeated_apply_is_idempotent_and_preserves_original_backup() {
        let path = temp_backup_path("idempotent");
        let _ = fs::remove_file(&path);

        let mut mock = MockBackend::default();
        mock.services
            .insert("WSearch".to_owned(), SERVICE_START_AUTO);

        let wsearch = &INSTALL_TWEAKS[0];
        let mut journal = Journal::open(mock, path.clone()).unwrap();

        journal.apply(wsearch).unwrap();
        // The repeat must not overwrite the saved SERVICE_START_AUTO with DISABLED.
        journal.apply(wsearch).unwrap();
        assert_eq!(
            journal.backend().service_get_start("WSearch").unwrap(),
            Some(SERVICE_START_DISABLED)
        );

        journal.revert(wsearch.id).unwrap();
        assert_eq!(
            journal.backend().service_get_start("WSearch").unwrap(),
            Some(SERVICE_START_AUTO)
        );

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn journal_persists_to_disk_and_reverts_all_action_kinds() {
        let path = temp_backup_path("persist");
        let _ = fs::remove_file(&path);

        const CUSTOM_SPEC: TweakSpec = TweakSpec {
            id: "combo_test",
            i18n_title: "t",
            i18n_desc: "d",
            requires_confirm: false,
            actions: &[
                SystemAction::IfeoDebugger {
                    exe: "taskmgr.exe",
                    debugger: r"C:\WinRust\winrust.exe --taskmgr",
                },
                SystemAction::ScheduledTask {
                    name: r"\Microsoft\Windows\Telemetry",
                    enabled: false,
                },
                SystemAction::HostsBlock {
                    marker: "ADBLOCK",
                    entries: &["0.0.0.0 ads.example.com"],
                },
            ],
        };

        let mut mock = MockBackend::default();
        mock.tasks
            .insert(r"\Microsoft\Windows\Telemetry".to_owned(), true);
        mock.hosts_content = "127.0.0.1 localhost\n".to_owned();

        let mut journal = Journal::open(mock, path.clone()).unwrap();
        journal.apply(&CUSTOM_SPEC).unwrap();
        assert!(journal.is_applied(&CUSTOM_SPEC).unwrap());

        // Simulate a process restart: re-read backup.json from disk.
        let state_after_apply = journal.backend;
        let mut reopened = Journal::open(state_after_apply, path.clone()).unwrap();
        assert_eq!(reopened.revert_all().unwrap(), 1);
        assert!(!reopened.is_applied(&CUSTOM_SPEC).unwrap());
        assert_eq!(
            reopened
                .backend()
                .task_is_enabled(r"\Microsoft\Windows\Telemetry")
                .unwrap(),
            Some(true)
        );
        assert_eq!(reopened.backend().hosts_content, "127.0.0.1 localhost\n");

        let _ = fs::remove_file(&path);
    }
}
