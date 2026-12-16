//! Reversible system changes through `common::tweaks`: TweakSpec tables applied by a backup.json Journal
//! (Win32Backend), plus the bridge for journals written by pre-tweaks launchers (the old plugin txt files).
//!
//! Specs whose values are known only at runtime (Program Files paths) are built once and leaked: TweakSpec
//! values are `&'static str`, and a leaked handful of paths per process is cheaper than changing the shared table.
use crate::*;
use std::{
    collections::BTreeMap,
    sync::{Mutex, OnceLock},
};
use winrust_common::tweaks::{
    INSTALL_TWEAKS, Journal, SERVICE_START_AUTO, SERVICE_START_DEMAND, SERVICE_START_DISABLED,
    SystemAction, TweakSpec, Win32Backend, find_tweak,
};
use winrust_common::winapi::{self, RegRoot};

/// Windows Search: the shared install table already carries it (id `install_disable_wsearch`).
pub(crate) fn wsearch_spec() -> &'static TweakSpec {
    find_tweak(INSTALL_TWEAKS, "install_disable_wsearch")
        .expect("INSTALL_TWEAKS carries install_disable_wsearch")
}

/// A spec built from runtime values, memoized by `id`.
pub(crate) fn leaked_spec(
    id: &'static str,
    title: &'static str,
    desc: &'static str,
    build: impl FnOnce() -> Vec<SystemAction>,
) -> &'static TweakSpec {
    static LEAKED: OnceLock<Mutex<BTreeMap<&'static str, &'static TweakSpec>>> = OnceLock::new();
    let memo = LEAKED.get_or_init(|| Mutex::new(BTreeMap::new()));
    let mut memo = memo.lock().unwrap();
    if let Some(spec) = memo.get(id) {
        return spec;
    }
    let actions: &'static [SystemAction] = Box::leak(build().into_boxed_slice());
    let spec: &'static TweakSpec = Box::leak(Box::new(TweakSpec {
        id,
        i18n_title: title,
        i18n_desc: desc,
        requires_confirm: false,
        actions,
    }));
    memo.insert(id, spec);
    spec
}

fn open() -> Result<Journal<Win32Backend>, String> {
    Journal::open_default().map_err(|e| {
        format!(
            "{}: {e}",
            Journal::<Win32Backend>::default_backup_path().display()
        )
    })
}

/// Records the previous values and applies the spec (a no-op repeat only re-executes the actions).
pub(crate) fn journal_apply(spec: &'static TweakSpec) -> Result<(), String> {
    open()?.apply(spec).map_err(|e| format!("{}: {e}", spec.id))
}

/// Restores the values a previous apply recorded. `Ok(false)` = the id was never applied here.
pub(crate) fn journal_revert(id: &str) -> Result<bool, String> {
    open()?.revert(id).map_err(|e| format!("{id}: {e}"))
}

fn split_root(key: &str) -> Option<(RegRoot, &str)> {
    match key.strip_prefix("HKLM\\") {
        Some(subkey) => Some((RegRoot::Hklm, subkey)),
        None => key
            .strip_prefix("HKCU\\")
            .map(|subkey| (RegRoot::Hkcu, subkey)),
    }
}

/// One old journal entry. HKLM and SCM go through common::winapi; HKCU keeps reg.exe so the
/// signed-in user's hive is addressed (the installer may run under a different account).
fn restore_reg(key: &str, name: &str, old: Option<&(String, String)>) -> Result<(), String> {
    let delete = || -> Result<(), String> {
        if let Some((RegRoot::Hklm, subkey)) = split_root(key) {
            return winapi::reg_delete_value(RegRoot::Hklm, subkey, name)
                .or_else(|e| {
                    if e.kind() == std::io::ErrorKind::NotFound {
                        Ok(())
                    } else {
                        Err(e)
                    }
                })
                .map_err(|e| format!("{key}\\{name}: {e}"));
        }
        let _ = run("reg", &["delete", key, "/v", name, "/f"]);
        Ok(())
    };
    match old {
        None => delete(),
        Some((ty, data)) => {
            let set =
                |result: std::io::Result<()>| result.map_err(|e| format!("{key}\\{name}: {e}"));
            if let Some((RegRoot::Hklm, subkey)) = split_root(key) {
                if ty.eq_ignore_ascii_case("REG_DWORD") {
                    let value = data
                        .trim()
                        .parse::<u32>()
                        .map_err(|e| format!("{key}\\{name}: {e}"))?;
                    return set(winapi::reg_set_dword(RegRoot::Hklm, subkey, name, value));
                }
                return set(winapi::reg_set_sz(RegRoot::Hklm, subkey, name, data));
            }
            out("reg", &["add", key, "/v", name, "/t", ty, "/d", data, "/f"]).map(|_| ())
        }
    }
}

fn restore_svc(name: &str, mode: &str) -> Result<(), String> {
    let start = match mode {
        "auto" | "delayed-auto" => SERVICE_START_AUTO, // the delayed flag itself is a service key value the backend does not track
        "demand" => SERVICE_START_DEMAND,
        "disabled" => SERVICE_START_DISABLED,
        other => {
            return Err(
                tf!("служба {name}: неизвестный режим {other}", "service {name}: unknown mode {other}", ja: "サービス {name}: 不明なモード {other}", pt: "serviço {name}: modo desconhecido {other}", zh: "服务 {name}：未知模式 {other}"),
            );
        }
    };
    winapi::service_set_start(name, start).map_err(|e| format!("service {name}: {e}"))
}

/// Restores what a pre-tweaks launcher recorded for `plugin` in the old journal file
/// (Program Files\WinRust\journal\<plugin>.txt) and deletes the file. `Ok(false)` = no file.
pub(crate) fn undo_legacy(plugin: &str) -> Result<bool, String> {
    let file = program_files()
        .join("WinRust")
        .join("journal")
        .join(format!("{plugin}.txt"));
    let text = match fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("{}: {e}", file.display())),
    };
    let shown = file.display().to_string();
    let entries = i18n::journal::parse_all(&text).map_err(|line| {
        tf!(
            "{shown}: строка {line}",
            "{shown}: line {line}",
            ja: "{shown}: {line} 行目",
            pt: "{shown}: linha {line}",
            zh: "{shown}：第 {line} 行"
        )
    })?;
    let mut errors = Vec::new();
    for entry in entries.iter().rev() {
        match entry {
            i18n::journal::Entry::Reg { key, name, old } => {
                if let Err(e) = restore_reg(key, name, old.as_ref()) {
                    errors.push(e);
                }
            }
            i18n::journal::Entry::Svc { name, mode } => {
                if let Err(e) = restore_svc(name, mode) {
                    errors.push(e);
                }
            }
        }
    }
    if errors.is_empty() {
        fs::remove_file(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        Ok(true)
    } else {
        Err(errors.join("; ")) // the file stays for a retry
    }
}
