//! rust-search: NTFS search service + Alt+Space launcher; disables Windows Search (reversibly) through
//! common::tweaks: the shared `install_disable_wsearch` entry and an IFEO Debugger for SearchHost.exe.
use crate::*;
use winrust_common::tweaks::{SERVICE_START_AUTO, SystemAction, TweakSpec};
use winrust_common::winapi::{self, RegRoot};

/// Where launchers before the change journal kept the originals; deleted after the values move to the journal.
const STATE_SUB: &str = r"SOFTWARE\plugin-launcher\rust-search";
const SB_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Search";
const WSEARCH_SVC: &str = r"SYSTEM\CurrentControlSet\Services\WSearch";

pub(crate) fn prog_dir() -> PathBuf {
    program_files().join("rs-search")
}

/// SearchHost.exe (the Start/Win+S search UI) is not a service, so it gets the same IFEO trick as taskmgr:
/// Windows runs `cmd /c exit` instead. The shared table has no entry for it, so this one is local.
fn searchhost_spec() -> &'static TweakSpec {
    leaked_spec(
        "install_ifeo_searchhost",
        "install.searchhost.title",
        "install.searchhost.desc",
        || {
            vec![SystemAction::IfeoDebugger {
                exe: "SearchHost.exe",
                debugger: "cmd.exe /c exit",
            }]
        },
    )
}

/// Stripped Windows builds (LTSC ISOs run through a debloater) have no WSearch service: nothing to switch off, not an error.
pub(crate) fn has_wsearch() -> bool {
    winapi::service_get_start("WSearch").is_ok_and(|start| start.is_some())
}

pub(crate) fn install() -> Result<(), String> {
    with_payload(&["rs.exe", "rs-launcher.exe"], |src| {
        run(src.join("rs.exe").to_str().unwrap(), &["--install"])?; // copies itself to Program Files, registers boot tasks
        let dst = prog_dir().join("rs-launcher.exe"); // must live somewhere stable: --autostart registers its own path
        let _ = run("taskkill", &["/f", "/im", "rs-launcher.exe"]);
        put(&src.join("rs-launcher.exe"), &dst)?;
        if logon_task("rs-launcher", &dst) {
            let _ = run(
                "reg",
                &[
                    "delete",
                    r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                    "/v",
                    "rs-launcher",
                    "/f",
                ],
            );
        } else {
            run(dst.to_str().unwrap(), &["--autostart"])?; // fallback: Run key
        }
        // with the desktop user's normal token (launch::program): started from here it would inherit admin rights, and
        // every file opened from search would run elevated too.
        let _ = winrust_common::launch::program(&dst.to_string_lossy());
        if has_wsearch() {
            journal_apply(wsearch_spec())?;
            let _ = run("sc.exe", &["stop", "WSearch"]);
        } else {
            WARN.lock().unwrap().push(t!("службы Windows Search (WSearch) нет в этой системе: шаг пропущен", "the Windows Search service (WSearch) does not exist on this system: step skipped", ja: "Windows Search サービス (WSearch) がこのシステムに存在しません: 手順をスキップしました", pt: "o serviço Pesquisa do Windows (WSearch) não existe neste sistema: etapa ignorada", zh: "此系统上不存在 Windows Search 服务（WSearch）：已跳过该步骤", es: "el servicio Búsqueda de Windows (WSearch) no existe en este sistema: paso omitido", de: "Der Windows-Suchdienst (WSearch) existiert auf diesem System nicht: Schritt übersprungen", fr: "le service Windows Search (WSearch) n’existe pas sur ce système : étape ignorée", tr: "Bu sistemde Windows Arama hizmeti (WSearch) mevcut değil: adım atlandı", tw: "此系統上不存在 Windows Search 服務（WSearch）：已略過此步驟").into());
        }
        journal_apply(searchhost_spec())?;
        let _ = run("taskkill", &["/f", "/im", "SearchHost.exe"]);
        // cosmetic, and UCPD may deny it (#299)
        soft(
            "SearchboxTaskbarMode",
            run(
                "reg",
                &[
                    "add",
                    SB_KEY,
                    "/v",
                    "SearchboxTaskbarMode",
                    "/t",
                    "REG_DWORD",
                    "/d",
                    "0",
                    "/f",
                ],
            ),
        );
        Ok(())
    })
}

pub(crate) fn uninstall() -> Result<(), String> {
    // Restore Windows Search before removing the launcher. Journals of pre-tweaks launchers (the old txt
    // file, then the STATE key) are honored first; an error leaves the plugin available for a retry.
    if !undo_legacy("rust-search")? {
        undo_state()?;
    }
    let restored = journal_revert("install_disable_wsearch")?;
    journal_revert("install_ifeo_searchhost")?;
    let _ = run("taskkill", &["/f", "/im", "rs-launcher.exe"]);
    let _ = run(
        "reg",
        &[
            "delete",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
            "/v",
            "rs-launcher",
            "/f",
        ],
    );
    let _ = run("schtasks", &["/delete", "/tn", "rs-launcher", "/f"]);
    if restored && winapi::service_get_start("WSearch").is_ok_and(|m| m == Some(SERVICE_START_AUTO))
    {
        let _ = run("sc.exe", &["start", "WSearch"]);
    }
    // run the unpacked copy: an exe cannot delete itself, so the installed one would leave its folder behind
    let files = with_payload(&["rs.exe"], |src| {
        run(src.join("rs.exe").to_str().unwrap(), &["--uninstall"])
    });
    let _ = fs::remove_dir_all(prog_dir());
    files
}

/// The very first launchers kept the undo values in the STATE key instead of a journal file: the Windows
/// defaults where nothing was saved.
fn undo_state() -> Result<(), String> {
    if run(
        "reg",
        &["query", r"HKLM\SOFTWARE\plugin-launcher\rust-search"],
    )
    .is_err()
        && !prog_dir().join("rs.exe").is_file()
    {
        return Ok(()); // never installed
    }
    let saved = |name: &str| {
        winapi::reg_get_dword(RegRoot::Hklm, STATE_SUB, name)
            .map_err(|e| format!("{STATE_SUB}\\{name}: {e}"))
    };
    let start = saved("WSearchStart")?.unwrap_or(SERVICE_START_AUTO);
    winapi::service_set_start("WSearch", start).map_err(|e| format!("WSearch: {e}"))?;
    if let Some(delayed) = saved("WSearchDelayed")? {
        winapi::reg_set_dword(RegRoot::Hklm, WSEARCH_SVC, "DelayedAutostart", delayed)
            .map_err(|e| format!("{WSEARCH_SVC}: {e}"))?;
    }
    let sb = saved("SearchboxMode")?.unwrap_or(2);
    soft(
        "SearchboxTaskbarMode",
        run(
            "reg",
            &[
                "add",
                SB_KEY,
                "/v",
                "SearchboxTaskbarMode",
                "/t",
                "REG_DWORD",
                "/d",
                &sb.to_string(),
                "/f",
            ],
        ),
    );
    let _ = run(
        "reg",
        &["delete", r"HKLM\SOFTWARE\plugin-launcher\rust-search", "/f"],
    );
    Ok(())
}
