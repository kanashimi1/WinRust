//! Страница «Ускорение»: профили «Игра»/«Работа», кэш памяти и декларативные твики из
//! winrust_common::tweaks::SPEED_TWEAKS (журнал с бэкапом исходных значений). Отрисовку
//! вкладки делает ImUi (crate::speed); долгие действия профилей идут в фоновом потоке,
//! результат забирает такт окна (take_done).
use crate::sys;
use std::{fs, path::PathBuf, sync::Mutex};
use winrust_common::tweaks;

/// Императивные элементы вкладки: то, что не выражается реестровыми действиями таблицы твиков.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Id {
    Game,
    Work,
    MemNow,
    MemAuto,
}

impl Id {
    pub fn title(self) -> &'static str {
        match self {
            Id::Game => {
                t!("Профиль «Игра»", "'Game' profile", ja: "「ゲーム」プロファイル", pt: "Perfil 'Jogo'", zh: "「游戏」配置", es: "Perfil «Juego»", de: "Profil „Spiel“", fr: "Profil « Jeu »", tr: "'Oyun' profili", tw: "「遊戲」設定檔")
            }
            Id::Work => {
                t!("Профиль «Работа»", "'Work' profile", ja: "「作業」プロファイル", pt: "Perfil 'Trabalho'", zh: "「工作」配置", es: "Perfil «Trabajo»", de: "Profil „Arbeit“", fr: "Profil « Travail »", tr: "'İş' profili", tw: "「工作」設定檔")
            }
            Id::MemNow => {
                t!("Очистить кэш памяти сейчас", "Clear memory cache now", ja: "メモリ キャッシュを今すぐクリア", pt: "Limpar o cache de memória agora", zh: "立即清理内存缓存", es: "Vaciar la caché de memoria ahora", de: "Arbeitsspeicher-Cache jetzt leeren", fr: "Vider le cache mémoire maintenant", tr: "Bellek önbelleğini şimdi temizle", tw: "立即清除記憶體快取")
            }
            Id::MemAuto => {
                t!("Очищать кэш памяти при нехватке", "Clear memory cache when it runs short", ja: "メモリ不足時にメモリ キャッシュをクリア", pt: "Limpar o cache de memória quando ele ficar escasso", zh: "内存不足时清理内存缓存", es: "Vaciar la caché de memoria cuando falte", de: "Arbeitsspeicher-Cache leeren, wenn der Speicher knapp wird", fr: "Vider le cache mémoire lorsque la mémoire disponible devient insuffisante", tr: "Bellek azalınca önbelleği temizle", tw: "記憶體不足時自動清除快取")
            }
        }
    }
    pub fn desc(self) -> &'static str {
        match self {
            Id::Game => {
                t!("Останавливает Windows Update, BITS, оптимизацию доставки, печать, телеметрию; закрывает OneDrive, Teams, Dropbox, Google Drive, Phone Link, виджеты; пока профиль включён, фоновые программы, занявшие больше половины ядра, переходят в режим эффективности (нужна панель topbar). «Выключить» всё запускает обратно.", "Stops Windows Update, BITS, Delivery Optimization, printing, telemetry; closes OneDrive, Teams, Dropbox, Google Drive, Phone Link, widgets; while it is on, background programs that use over half a core get efficiency mode (needs the topbar). 'Disable' starts everything again.", ja: "Windows Update、BITS、配信の最適化、印刷、テレメトリを停止し、OneDrive、Teams、Dropbox、Google Drive、スマートフォン連携、ウィジェットを終了します。有効な間、コアの半分以上を使うバックグラウンドのプログラムは効率モードになります (topbar が必要)。「無効にする」とすべて再開します。", pt: "Para o Windows Update, o BITS, a Otimização de Entrega, a impressão e a telemetria; fecha OneDrive, Teams, Dropbox, Google Drive, Phone Link e widgets; enquanto ativo, programas em segundo plano que usam mais de meio núcleo entram no modo de eficiência (requer a topbar). 'Desativar' inicia tudo de novo.", zh: "停止 Windows Update、BITS、传递优化、打印、遥测；关闭 OneDrive、Teams、Dropbox、Google Drive、手机连接、小组件；开启期间，占用超过半个核心的后台程序会进入效率模式（需要 topbar）。「禁用」会重新启动所有项目。", es: "Detiene Windows Update, BITS, Optimización de distribución, la impresión y la telemetría; cierra OneDrive, Teams, Dropbox, Google Drive, Vínculo móvil y los widgets; mientras está activo, los programas en segundo plano que usan más de medio núcleo pasan al modo de eficiencia (necesita topbar). «Deshabilitar» lo vuelve a iniciar todo.", de: "Beendet Windows Update, BITS, Übermittlungsoptimierung, Drucken und Telemetrie; schließt OneDrive, Teams, Dropbox, Google Drive, Phone Link und Widgets; solange das Profil aktiv ist, erhalten Hintergrundprogramme, die mehr als einen halben Kern nutzen, den Effizienzmodus (erfordert topbar). „Deaktivieren“ startet alles wieder.", fr: "Arrête Windows Update, BITS, Delivery Optimization, l’impression et la télémétrie ; ferme OneDrive, Teams, Dropbox, Google Drive, Phone Link et les widgets. Tant que cette option est activée, les programmes en arrière-plan qui utilisent plus d’un demi-cœur passent en mode efficacité (nécessite la topbar). « Désactiver » redémarre tous les services et programmes.", tr: "Windows Update, BITS, Teslim İyileştirme, yazdırma ve telemetriyi durdurur; OneDrive, Teams, Dropbox, Google Drive, Telefon Bağlantısı ve widget'ları kapatır. Açıkken yarım çekirdekten fazla kullanan arka plan programları verimlilik moduna alınır (topbar gerekir). 'Devre dışı bırak' her şeyi yeniden başlatır.", tw: "停止 Windows Update、BITS、傳遞最佳化、列印與遙測；關閉 OneDrive、Teams、Dropbox、Google Drive、手機連結與小工具；開啟期間，使用超過半個核心的背景程式會套用效率模式（需搭配 topbar）。點選「停用」會重新啟動所有項目。")
            }
            Id::Work => {
                t!("Закрывает Steam, Epic, Battle.net, EA, Ubisoft, GOG, Overwolf, Xbox и Game Bar, останавливает их службы. «Выключить» запускает лаунчеры обратно.", "Closes Steam, Epic, Battle.net, EA, Ubisoft, GOG, Overwolf, Xbox and Game Bar, stops their services. 'Disable' starts the launchers again.", ja: "Steam、Epic、Battle.net、EA、Ubisoft、GOG、Overwolf、Xbox、Game Bar を終了し、それらのサービスを停止します。「無効にする」とランチャーを再び起動します。", pt: "Fecha Steam, Epic, Battle.net, EA, Ubisoft, GOG, Overwolf, Xbox e Game Bar e para os serviços deles. 'Desativar' inicia os lançadores de novo.", zh: "关闭 Steam、Epic、Battle.net、EA、Ubisoft、GOG、Overwolf、Xbox 和 Game Bar，并停止其服务。「禁用」会重新启动这些启动器。", es: "Cierra Steam, Epic, Battle.net, EA, Ubisoft, GOG, Overwolf, Xbox y Game Bar, y detiene sus servicios. «Deshabilitar» vuelve a abrir los lanzadores.", de: "Schließt Steam, Epic, Battle.net, EA, Ubisoft, GOG, Overwolf, Xbox und Game Bar und beendet deren Dienste. „Deaktivieren“ startet die Launcher wieder.", fr: "Ferme Steam, Epic, Battle.net, EA, Ubisoft, GOG, Overwolf, Xbox et Game Bar, et arrête leurs services. « Désactiver » relance les lanceurs.", tr: "Steam, Epic, Battle.net, EA, Ubisoft, GOG, Overwolf, Xbox ve Game Bar'ı kapatıp hizmetlerini durdurur. 'Devre dışı bırak' başlatıcıları geri açar.", tw: "關閉 Steam、Epic、Battle.net、EA、Ubisoft、GOG、Overwolf、Xbox 與 Game Bar，並停止其相關服務。點選「停用」會重新啟動這些啟動器。")
            }
            Id::MemNow => {
                t!("Сбрасывает список standby (кэш файлов, который никто не держит), как ISLC. Помогает от рывков в играх, когда свободной памяти нет.", "Drops the standby list (cached file data nobody holds), like ISLC. Helps against stutter in games when no memory is free.", ja: "ISLC のように、スタンバイ リスト (誰も使っていないキャッシュ済みのファイル データ) を破棄します。空きメモリがないときのゲームのカクつきに効果があります。", pt: "Descarta a lista de espera (dados de arquivos em cache que ninguém usa), como o ISLC. Ajuda contra engasgos em jogos quando não há memória livre.", zh: "清空备用列表（无人持有的缓存文件数据），类似 ISLC。在没有可用内存时有助于缓解游戏卡顿。", es: "Vacía la lista en espera (datos de archivos en caché que nadie usa), como ISLC. Ayuda contra los tirones en juegos cuando no queda memoria libre.", de: "Leert die Standby-Liste (zwischengespeicherte Dateidaten, die niemand hält), wie ISLC. Hilft gegen Ruckeln in Spielen, wenn kein Speicher frei ist.", fr: "Vide la liste d’attente (données de fichiers en cache non utilisées), comme ISLC. Réduit les saccades dans les jeux lorsque la mémoire libre est épuisée.", tr: "ISLC gibi standby listesini (kimsenin kullanmadığı önbellek verisi) temizler. Boş bellek azaldığında oyun takılmalarını azaltabilir.", tw: "清空待命清單（無人持有的快取檔案資料），類似 ISLC。當可用記憶體不足時，有助於減少遊戲卡頓。")
            }
            Id::MemAuto => {
                t!("Панель topbar каждые 10 с проверяет память и сбрасывает кэш, если свободно меньше 5% (не меньше 512 МБ), а кэш больше 1 ГБ; не чаще раза в минуту.", "The topbar checks memory every 10 s and drops the cache when less than 5% (at least 512 MB) is free and the cache holds over 1 GB; at most once a minute.", ja: "topbar は 10 秒ごとにメモリを確認し、空きが 5% (最低 512 MB) 未満でキャッシュが 1 GB を超えているときにキャッシュを破棄します。最大で 1 分に 1 回です。", pt: "A topbar verifica a memória a cada 10 s e descarta o cache quando há menos de 5% livre (no mínimo 512 MB) e o cache passa de 1 GB; no máximo uma vez por minuto.", zh: "topbar 每 10 秒检查一次内存，当可用内存低于 5%（至少 512 MB）且缓存超过 1 GB 时清理缓存；每分钟最多一次。", es: "La topbar revisa la memoria cada 10 s y vacía la caché cuando queda libre menos del 5% (al menos 512 MB) y la caché ocupa más de 1 GB; como mucho una vez por minuto.", de: "topbar prüft alle 10 s den Speicher und leert den Cache, wenn weniger als 5 % (mindestens 512 MB) frei sind und der Cache über 1 GB groß ist; höchstens einmal pro Minute.", fr: "La topbar vérifie la mémoire toutes les 10 s et vide le cache lorsqu’il reste moins de 5 % de mémoire libre (au moins 512 Mo) et que le cache dépasse 1 Go ; au maximum une fois par minute.", tr: "topbar belleği 10 saniyede bir kontrol eder; boş alan %5'in (en az 512 MB) altındaysa ve önbellek 1 GB'ı aşıyorsa en fazla dakikada bir temizler.", tw: "topbar 每 10 秒檢查一次記憶體，當可用記憶體低於 5%（至少 512 MB）且快取超過 1 GB 時自動清除快取；每分鐘最多執行一次。")
            }
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum State {
    On,
    Off,
    Busy,
    Info(String),        // разовое действие: что сейчас
    Unavailable(String), // почему нельзя
}

static BUSY: Mutex<Vec<Id>> = Mutex::new(vec![]);
static DONE: Mutex<Vec<String>> = Mutex::new(vec![]);

pub fn take_done() -> Vec<String> {
    std::mem::take(&mut *DONE.lock().unwrap())
}

/// Действие ещё выполняется: переключатель вкладки на это время не реагирует.
pub fn is_busy(id: Id) -> bool {
    BUSY.lock().unwrap().contains(&id)
}

fn program_files() -> PathBuf {
    PathBuf::from(std::env::var_os("ProgramFiles").unwrap_or_else(|| r"C:\Program Files".into()))
}

fn program_data() -> PathBuf {
    PathBuf::from(std::env::var_os("ProgramData").unwrap_or_else(|| r"C:\ProgramData".into()))
}

fn topbar_installed() -> bool {
    program_files().join(r"topbar\topbar.exe").is_file()
}

pub fn state(id: Id, is_admin: bool) -> State {
    if BUSY.lock().unwrap().contains(&id) {
        return State::Busy;
    }
    if !is_admin {
        return State::Unavailable(t!("нужен администратор", "administrator needed", ja: "管理者権限が必要です", pt: "requer administrador", zh: "需要管理员权限", es: "se necesita administrador", de: "Administrator erforderlich", fr: "droits d’administrateur requis", tr: "yönetici izni gerekiyor", tw: "需要系統管理員權限").into());
    }
    let on = |b: bool| if b { State::On } else { State::Off };
    match id {
        Id::Game | Id::Work => on(active_profile() == Some(id)),
        Id::MemNow => match winrust_common::mem::lists() {
            Some(l) => State::Info(tf!("свободно {}, кэш {}", "free {}, cache {}", ja: "空き {}、キャッシュ {}", pt: "livre {}, cache {}", zh: "可用 {}，缓存 {}", es: "libre {}, caché {}", de: "frei {}, Cache {}", fr: "libre {}, cache {}", tr: "boş {}, önbellek {}", tw: "可用 {}，快取 {}", crate::ui::fmt_mem(l.free), crate::ui::fmt_mem(l.standby))),
            None => State::Unavailable(t!("нет права SeProfileSingleProcess", "no SeProfileSingleProcess right", ja: "SeProfileSingleProcess 権限がありません", pt: "sem o direito SeProfileSingleProcess", zh: "缺少 SeProfileSingleProcess 权限", es: "falta el privilegio SeProfileSingleProcess", de: "Recht SeProfileSingleProcess fehlt", fr: "droit SeProfileSingleProcess manquant", tr: "SeProfileSingleProcess yetkisi yok", tw: "缺少 SeProfileSingleProcess 權限").into()),
        },
        Id::MemAuto if !topbar_installed() => State::Unavailable(t!("нужна панель topbar", "needs the topbar", ja: "topbar が必要です", pt: "requer a topbar", zh: "需要 topbar", es: "necesita la topbar", de: "erfordert topbar", fr: "nécessite la topbar", tr: "topbar gerekiyor", tw: "需要 topbar").into()),
        Id::MemAuto => on(winrust_common::mem::auto_on()),
    }
}

/// Запускает включение/выключение в фоне. Err — сразу понятно, что нельзя (текст для подсказки).
pub fn start(id: Id, on: bool, donors: Vec<u32>) -> Result<(), String> {
    match state(id, true) {
        State::Busy => return Err(t!("уже выполняется", "already running", ja: "すでに実行中", pt: "já em execução", zh: "已在运行", es: "ya está en marcha", de: "läuft bereits", fr: "déjà en cours d’exécution", tr: "zaten çalışıyor", tw: "已在執行中").into()),
        State::Unavailable(why) => return Err(why),
        _ => {}
    }
    if id == Id::MemNow && !on {
        return Err(t!("это разовое действие: выключать нечего", "a one-time action: nothing to disable", ja: "一度きりの操作です: 無効にするものはありません", pt: "uma ação única: nada a desativar", zh: "一次性操作：没有可禁用的项目", es: "es una acción única: no hay nada que deshabilitar", de: "eine einmalige Aktion: nichts zu deaktivieren", fr: "action ponctuelle : rien à désactiver", tr: "tek seferlik işlem: devre dışı bırakılacak bir şey yok", tw: "一次性動作：無可停用的項目").into());
    }
    BUSY.lock().unwrap().push(id);
    std::thread::spawn(move || {
        let r = run(id, on, &donors);
        BUSY.lock().unwrap().retain(|&x| x != id);
        let head = id.title();
        DONE.lock().unwrap().push(match r {
            Ok(msg) => format!("{head}: {msg}"),
            Err(e) => tf!("{head}: ошибка — {e}", "{head}: error - {e}", ja: "{head}: エラー - {e}", pt: "{head}: erro - {e}", zh: "{head}：错误——{e}", es: "{head}: error: {e}", de: "{head}: Fehler - {e}", fr: "{head} : erreur — {e}", tr: "{head}: hata - {e}", tw: "{head}：錯誤——{e}"),
        });
    });
    Ok(())
}

fn run(id: Id, on: bool, donors: &[u32]) -> Result<String, String> {
    match id {
        Id::Game | Id::Work if on => profile_on(id, donors),
        Id::Game | Id::Work => profile_off(donors),
        Id::MemNow => {
            let before = winrust_common::mem::lists();
            winrust_common::mem::purge_standby().map_err(|st| tf!("NTSTATUS 0x{:08X}", "NTSTATUS 0x{:08X}", ja: "NTSTATUS 0x{:08X}", pt: "NTSTATUS 0x{:08X}", zh: "NTSTATUS 0x{:08X}", fr: "NTSTATUS 0x{ :08X}", st as u32))?;
            let freed = match (before, winrust_common::mem::lists()) {
                (Some(a), Some(b)) => b.free.saturating_sub(a.free),
                _ => 0,
            };
            Ok(
                tf!("освобождено {}", "{} freed", ja: "{} 解放", pt: "{} liberados", zh: "已释放 {}", es: "{} liberados", de: "{} freigegeben", fr: "{} libérés", tr: "{} boşaltıldı", tw: "已釋放 {}", crate::ui::fmt_mem(freed)),
            )
        }
        Id::MemAuto => {
            let f = winrust_common::mem::auto_file().ok_or("ProgramData?")?;
            if on {
                fs::create_dir_all(f.parent().unwrap())
                    .and_then(|_| fs::write(&f, "1"))
                    .map_err(|e| e.to_string())?;
                Ok(t!("включено (работает, пока запущена панель)", "on (works while the bar runs)", ja: "オン (バーの実行中に動作)", pt: "ligado (funciona enquanto a barra estiver em execução)", zh: "开（仅在 topbar 运行时有效）", es: "activado (funciona mientras la barra esté en marcha)", de: "an (wirkt, solange die Leiste läuft)", fr: "activé (fonctionne tant que la barre est active)", tr: "açık (çubuk çalışırken etkili)", tw: "開啟（於 topbar 執行期間生效）").into())
            } else {
                let _ = fs::remove_file(&f);
                Ok(t!("выключено", "off", ja: "オフ", pt: "desligado", zh: "关", es: "desactivado", de: "aus", fr: "désactivé", tr: "kapalı", tw: "關閉").into())
            }
        }
    }
}

/// Журнал декларативных твиков рядом с состоянием установщика (%ProgramData%\WinRust\backup.json).
/// Недоступный ProgramData — не повод терять вкладку: резервный путь во временном каталоге.
pub fn open_journal() -> tweaks::Journal<tweaks::Win32Backend> {
    tweaks::Journal::open_default().unwrap_or_else(|_| {
        tweaks::Journal::open(
            tweaks::Win32Backend,
            std::env::temp_dir().join("WinRust-backup.json"),
        )
        .expect("журнал твиков недоступен")
    })
}

/// Возвращает всё включённое здесь (удаление диспетчера). Синхронно; список ошибок.
pub fn undo_all() -> Vec<String> {
    let mut errs = vec![];
    if active_profile().is_some()
        && let Err(e) = profile_off(&[])
    {
        errs.push(format!("{}: {e}", Id::Game.title()));
    }
    if winrust_common::mem::auto_on()
        && let Err(e) = run(Id::MemAuto, false, &[])
    {
        errs.push(format!("{}: {e}", Id::MemAuto.title()));
    }
    // декларативные твики: журнал возвращает исходные значения (или удаляет те, которых не было)
    match tweaks::Journal::open_default() {
        Ok(mut journal) => {
            for spec in tweaks::SPEED_TWEAKS {
                if let Err(e) = journal.revert(spec.id) {
                    errs.push(format!("{}: {e}", winrust_i18n::tr(spec.i18n_title)));
                }
            }
        }
        Err(e) => errs.push(format!(
            "{}: {e}",
            t!("журнал твиков", "tweak journal", ja: "ツイーク ジャーナル", pt: "diário de tweaks", zh: "调整日志", es: "registro de tweaks", de: "Tweak-Journal", fr: "journal des tweaks", tr: "ayarlama günlüğü", tw: "調整日誌")
        )),
    }
    errs
}

// ---------- профили ----------

/// (имя процесса, аргументы для запуска обратно; None — не запускать: помощник или пакетное приложение, оно встанет само)
type ProcSpec = (&'static str, Option<&'static str>);

const GAME_SVCS: &[&str] = &[
    "wuauserv",
    "BITS",
    "DoSvc",
    "UsoSvc",
    "Spooler",
    "WSearch",
    "DiagTrack",
    "MapsBroker",
    "WerSvc",
];
const GAME_PROCS: &[ProcSpec] = &[
    ("onedrive.exe", Some("/background")),
    ("teams.exe", None),
    ("ms-teams.exe", None),
    ("dropbox.exe", Some("/systemstartup")),
    ("googledrivefs.exe", Some("")),
    ("phoneexperiencehost.exe", None),
    ("widgets.exe", None),
    ("adobecollabsync.exe", None),
    ("creative cloud.exe", None),
];
const WORK_SVCS: &[&str] = &[
    "Steam Client Service",
    "XblAuthManager",
    "XblGameSave",
    "XboxNetApiSvc",
    "EABackgroundService",
    "EpicOnlineServices",
];
const WORK_PROCS: &[ProcSpec] = &[
    ("steam.exe", Some("-silent")),
    ("steamwebhelper.exe", None),
    ("epicgameslauncher.exe", Some("-silent")),
    ("epicwebhelper.exe", None),
    ("battle.net.exe", Some("")),
    ("eadesktop.exe", Some("")),
    ("upc.exe", Some("")),
    ("galaxyclient.exe", Some("")),
    ("overwolf.exe", None),
    ("xboxpcapp.exe", None),
    ("gamebar.exe", None),
    ("gamebarftserver.exe", None),
];

fn profile_file() -> PathBuf {
    program_data().join(r"WinRust\profile.txt")
}

/// Файл профиля: первая строка game/work, дальше `svc|<имя>` (остановлено нами) и `run|<команда>` (закрыто нами).
pub fn parse_profile(text: &str) -> Option<(Id, Vec<String>, Vec<String>)> {
    let mut lines = text.lines();
    let id = match lines.next()?.trim() {
        "game" => Id::Game,
        "work" => Id::Work,
        _ => return None,
    };
    let (mut svcs, mut runs) = (vec![], vec![]);
    for l in lines {
        if let Some(s) = l.strip_prefix("svc|") {
            svcs.push(s.to_string());
        } else if let Some(r) = l.strip_prefix("run|") {
            runs.push(r.to_string());
        }
    }
    Some((id, svcs, runs))
}

fn active_profile() -> Option<Id> {
    fs::read_to_string(profile_file())
        .ok()
        .and_then(|t| parse_profile(&t))
        .map(|p| p.0)
}

/// Все процессы: (PID, имя в нижнем регистре, путь к exe).
fn processes() -> Vec<(u32, String, Option<String>)> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let Ok(mut s) = System::new() else {
        return vec![];
    };
    s.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
    );
    s.processes()
        .iter()
        .map(|(pid, p)| {
            (
                pid.as_u32(),
                p.name().to_string_lossy().to_lowercase(),
                p.exe().map(|e| e.display().to_string()),
            )
        })
        .collect()
}

fn profile_on(id: Id, donors: &[u32]) -> Result<String, String> {
    if active_profile().is_some() {
        profile_off(donors)?;
    }
    let (svcs, procs) = if id == Id::Game {
        (GAME_SVCS, GAME_PROCS)
    } else {
        (WORK_SVCS, WORK_PROCS)
    };
    let mut text = format!("{}\n", if id == Id::Game { "game" } else { "work" });
    let running: Vec<String> = sys::services()
        .into_iter()
        .filter(|s| s.running)
        .map(|s| s.name)
        .collect();
    let mut stopped = 0;
    for s in svcs {
        if running.iter().any(|r| r.eq_ignore_ascii_case(s)) && sys::service_ctl(s, false).is_ok() {
            text += &format!("svc|{s}\n");
            stopped += 1;
        }
    }
    let mut closed = 0;
    let mut runs: Vec<String> = vec![];
    for (pid, name, exe) in processes() {
        let Some((_, again)) = procs.iter().find(|p| p.0 == name) else {
            continue;
        };
        if !sys::kill(pid) {
            continue;
        }
        closed += 1;
        if let (Some(args), Some(exe)) = (again, exe) {
            let cmd = if args.is_empty() {
                format!("\"{exe}\"")
            } else {
                format!("\"{exe}\" {args}")
            };
            if !runs.contains(&cmd) {
                runs.push(cmd);
            }
        }
    }
    for r in &runs {
        text += &format!("run|{r}\n");
    }
    let f = profile_file();
    fs::create_dir_all(f.parent().unwrap())
        .and_then(|_| fs::write(&f, text))
        .map_err(|e| e.to_string())?;
    Ok(
        tf!("остановлено служб: {stopped}, закрыто процессов: {closed}", "{stopped} services stopped, {closed} processes closed", ja: "{stopped} 個のサービスを停止、{closed} 個のプロセスを終了しました", pt: "{stopped} serviços parados, {closed} processos fechados", zh: "已停止 {stopped} 个服务，关闭 {closed} 个进程", es: "{stopped} servicios detenidos, {closed} procesos cerrados", de: "{stopped} Dienste beendet, {closed} Prozesse geschlossen", fr: "{stopped} services arrêtés, {closed} processus fermés", tr: "{stopped} hizmet durduruldu, {closed} işlem kapatıldı", tw: "已停止 {stopped} 項服務，關閉 {closed} 個處理程序"),
    )
}

fn profile_off(donors: &[u32]) -> Result<String, String> {
    let f = profile_file();
    let Some((_, svcs, runs)) = fs::read_to_string(&f).ok().and_then(|t| parse_profile(&t)) else {
        return Ok(t!("профиль не был включён", "no profile was on", ja: "オンのプロファイルはありませんでした", pt: "nenhum perfil estava ligado", zh: "当时没有启用任何配置", es: "no había ningún perfil activo", de: "kein Profil war aktiv", fr: "aucun profil n’était activé", tr: "açık profil yoktu", tw: "目前未啟用任何設定檔").into());
    };
    let started = svcs
        .iter()
        .filter(|s| sys::service_ctl(s, true).is_ok())
        .count();
    let mut launched = 0;
    for r in &runs {
        if sys::run_unelevated(donors, r) {
            launched += 1;
        } else if let Some(exe) = r.strip_prefix('"').and_then(|x| x.split('"').next()) {
            // без донора: программа запускается с обычными правами, но без аргументов
            launched += winrust_common::launch::program(exe) as usize;
        }
    }
    fs::remove_file(&f).map_err(|e| e.to_string())?;
    Ok(
        tf!("запущено служб: {started}, программ: {launched}", "{started} services and {launched} programs started again", ja: "{started} 個のサービスと {launched} 個のプログラムを再び起動しました", pt: "{started} serviços e {launched} programas iniciados de novo", zh: "已重新启动 {started} 个服务和 {launched} 个程序", es: "{started} servicios y {launched} programas iniciados de nuevo", de: "{started} Dienste und {launched} Programme wieder gestartet", fr: "{started} services et {launched} programmes redémarrés", tr: "{started} hizmet ve {launched} program yeniden başlatıldı", tw: "已重新啟動 {started} 項服務與 {launched} 個程式"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::io;
    use winrust_common::tweaks::{Journal, SystemBackend};
    use winrust_common::winapi::RegRoot;

    #[test]
    fn profile_file_round_trip() {
        let t = "game\nsvc|wuauserv\nrun|\"C:\\Users\\a\\OneDrive.exe\" /background\nsvc|BITS\n";
        let (id, svcs, runs) = parse_profile(t).unwrap();
        assert_eq!(id, Id::Game);
        assert_eq!(svcs, ["wuauserv", "BITS"]);
        assert_eq!(runs, ["\"C:\\Users\\a\\OneDrive.exe\" /background"]);
        assert_eq!(parse_profile("junk\n"), None);
        assert_eq!(parse_profile(""), None);
    }

    #[test]
    fn profile_process_lists_are_lower_case() {
        for (p, _) in GAME_PROCS.iter().chain(WORK_PROCS) {
            assert_eq!(
                *p,
                p.to_lowercase(),
                "имена процессов сравниваются в нижнем регистре"
            );
        }
    }

    #[test]
    fn needs_admin_without_it() {
        assert!(matches!(state(Id::Game, false), State::Unavailable(_)));
    }

    /// Память вместо реестра: тесты не трогают настоящие службы и реестр Windows.
    #[derive(Default)]
    struct MemBackend {
        dword: std::cell::RefCell<HashMap<String, u32>>,
        sz: std::cell::RefCell<HashMap<String, String>>,
        hosts: std::cell::RefCell<HashMap<String, Vec<String>>>,
    }

    fn key(root: RegRoot, subkey: &str, name: &str) -> String {
        let r = match root {
            RegRoot::Hklm => "HKLM",
            RegRoot::Hkcu => "HKCU",
        };
        format!("{r}\\{subkey}\\{name}")
    }

    impl SystemBackend for MemBackend {
        fn reg_get_dword(
            &self,
            root: RegRoot,
            subkey: &str,
            name: &str,
        ) -> io::Result<Option<u32>> {
            Ok(self.dword.borrow().get(&key(root, subkey, name)).copied())
        }
        fn reg_set_dword(
            &mut self,
            root: RegRoot,
            subkey: &str,
            name: &str,
            val: u32,
        ) -> io::Result<()> {
            self.dword.borrow_mut().insert(key(root, subkey, name), val);
            Ok(())
        }
        fn reg_get_sz(
            &self,
            root: RegRoot,
            subkey: &str,
            name: &str,
        ) -> io::Result<Option<String>> {
            Ok(self.sz.borrow().get(&key(root, subkey, name)).cloned())
        }
        fn reg_set_sz(
            &mut self,
            root: RegRoot,
            subkey: &str,
            name: &str,
            val: &str,
        ) -> io::Result<()> {
            self.sz
                .borrow_mut()
                .insert(key(root, subkey, name), val.to_string());
            Ok(())
        }
        fn reg_delete_value(&mut self, root: RegRoot, subkey: &str, name: &str) -> io::Result<()> {
            let k = key(root, subkey, name);
            self.sz.borrow_mut().remove(&k);
            self.dword.borrow_mut().remove(&k);
            Ok(())
        }
        fn service_get_start(&self, _name: &str) -> io::Result<Option<u32>> {
            Ok(None)
        }
        fn service_set_start(&mut self, _name: &str, _start_type: u32) -> io::Result<()> {
            Ok(())
        }
        fn task_is_enabled(&self, _name: &str) -> io::Result<Option<bool>> {
            Ok(None)
        }
        fn task_set_enabled(&mut self, _name: &str, _enabled: bool) -> io::Result<()> {
            Ok(())
        }
        fn hosts_get_block(&self, marker: &str) -> io::Result<Option<Vec<String>>> {
            Ok(self.hosts.borrow().get(marker).cloned())
        }
        fn hosts_set_block(&mut self, marker: &str, lines: Option<&[&str]>) -> io::Result<()> {
            match lines {
                Some(l) => {
                    self.hosts.borrow_mut().insert(
                        marker.to_string(),
                        l.iter().map(|s| s.to_string()).collect(),
                    );
                }
                None => {
                    self.hosts.borrow_mut().remove(marker);
                }
            }
            Ok(())
        }
    }

    #[test]
    fn journal_round_trip_without_real_registry() {
        let spec = tweaks::SPEED_TWEAKS.first().expect("SPEED_TWEAKS не пуста");
        let dir = std::env::temp_dir().join(format!("rtaskmgr-journal-{}", std::process::id()));
        let backup = dir.join("backup.json");
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::remove_file(&backup);
        let mut journal = Journal::open(MemBackend::default(), backup.clone()).unwrap();
        assert!(!journal.is_applied(spec).unwrap());
        journal.apply(spec).unwrap();
        assert!(
            journal.is_applied(spec).unwrap(),
            "после apply все действия держатся"
        );
        assert!(backup.exists(), "бэкап исходных значений сохраняется рядом");
        assert!(journal.revert(spec.id).unwrap());
        assert!(
            !journal.is_applied(spec).unwrap(),
            "после revert система как была"
        );
        let _ = std::fs::remove_file(&backup);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn speed_table_needs_confirm_for_dangerous_specs() {
        // опасные твики (VBS / Memory Integrity) обязаны требовать подтверждения
        let vbs = tweaks::SPEED_TWEAKS
            .iter()
            .find(|s| s.id == "disable_vbs")
            .expect("disable_vbs в таблице");
        assert!(vbs.requires_confirm);
        assert_eq!(
            tweaks::SPEED_TWEAKS
                .iter()
                .filter(|s| s.requires_confirm)
                .count(),
            1
        );
        let mut ids: Vec<_> = tweaks::SPEED_TWEAKS.iter().map(|s| s.id).collect();
        ids.sort_unstable();
        assert!(
            !ids.windows(2).any(|w| w[0] == w[1]),
            "идентификаторы твиков уникальны: {ids:?}"
        );
        for spec in tweaks::SPEED_TWEAKS {
            assert!(!spec.i18n_title.is_empty() && !spec.i18n_desc.is_empty());
        }
    }
}
