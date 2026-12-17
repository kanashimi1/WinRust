// rust-settings [page]   A small Settings window that does not need Explorer or the Store Settings app.
// Pages: Display (resolution, refresh rate, scale, orientation, HDR, night light, arrangement of several displays by dragging), Sound (output/input
// device, volume, mute, volume per app), Power & storage (battery, power plan, drives, disk cleanup), Network (adapters, Wi-Fi on every adapter:
// radio, connect with a password or 802.1X user name/password, hidden networks, disconnect/forget on right click; mobile hotspot; VPN; proxy), Bluetooth (radio,
// airplane mode, paired and nearby devices), Apps (installed programs, uninstall), Windows Update (check, install), Personalization, System tweaks, Right-click menu, About.
// `page` is a name or an ms-settings: address; anything unknown opens the first page. Esc closes, Up/Down change the page.
// A new resolution or refresh rate is temporary until confirmed: Enter keeps it, Esc or 15 s without a key goes back.
// Rendering: one-pass ImUI (winrust-ui). Every frame is a function of the state: the page frame goes through ImUi (heading, spacer,
// pin_bottom, remaining_rect), the rows live in a VirtualList inside that remaining rect and paint through the SDF Gfx with ImState
// queries for hover/click/focus — no manual RECT layout, no hit-testing of our own, no GDI/GDI+ helpers, no retained widgets, no manual focus.
// Themes: winrust-ui's TOML themes (ThemeId::ALL, ThemeTokens::load) — the hard-coded palettes are gone.
// Language: winrust_i18n::{discover_locales, set_language} plus the shared lang.txt (current behaviour kept).
// Registry goes through common::winapi; the System page's reversible tweaks go through common::tweaks::Journal (Win32Backend) with the
// existing SPEED_TWEAKS / INSTALL_TWEAKS tables. Safety otherwise unchanged: only documented Win32/WinRT calls; written are the HKCU
// values in `pages()`, the proxy values, the display mode and layout, the audio volume/mute/default device, Wi-Fi profiles through the
// WLAN API (a password typed here goes only into the profile Windows stores), the night-light setting, the journal;
// started: a program's own uninstaller after a second click, and this exe again for the night-light filter. No shell, no strings run as commands.
#[macro_use]
extern crate winrust_common;
mod audio;
mod bt;
mod display;
mod ext;
mod hotspot;
mod menu;
mod net;
mod power;
mod sys;
mod wifi;
mod wu;
use std::{cell::RefCell, ptr::null};
use sys::wide;
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::{
        ClientToScreen, DT_END_ELLIPSIS, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HDC,
        InvalidateRect,
    },
    NetworkManagement::WiFi::wlan_notification_acm_connection_complete,
    System::SystemInformation::*,
    UI::{
        HiDpi::GetDpiForSystem,
        Input::KeyboardAndMouse::{
            ReleaseCapture, SetCapture, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_UP,
        },
        WindowsAndMessaging::{
            AppendMenuW, CreatePopupMenu, DestroyMenu, DestroyWindow, HWND_BROADCAST, KillTimer,
            MF_STRING, PostMessageW, SW_HIDE, SetProcessDPIAware, SetTimer, TPM_RETURNCMD,
            TPM_RIGHTBUTTON, TrackPopupMenu,
        },
    },
};
use winrust_common::style;
use winrust_common::tweaks::{Journal, Win32Backend};
use winrust_common::winapi::{self as wapi, RegRoot};
use winrust_i18n::{discover_locales, set_language};
use winrust_ui::dpi::{DpiScale, PhysicalPx};
use winrust_ui::imui::{ImState, ImUi, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE};
use winrust_ui::render::gdi::{DoubleBufferedDc, DpiFontCache, FontRole, Gfx};
use winrust_ui::theme::{ALL_THEMES, BAD, GOOD, ThemeId, ThemeTokens, WARN, rgb, rgb_parts};
use winrust_ui::widgets::text_input::EditAction;
use winrust_ui::widgets::{
    MouseEv, PtP, RectP, TEXT_CENTER_ELLIPSIS, TEXT_LEFT_ELLIPSIS, TextInput, VirtualList,
    draw_text_rect,
};
use winrust_ui::window::{
    MouseInfo, WindowConfig, WindowEvent, WindowHandler, create_window, invalidate,
    run_message_loop, set_timer,
};

const RIGHT_TEXT: u32 = DT_RIGHT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS;
const WM_RBUTTONUP: u32 = 0x0205;

const PERSONALIZE: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
const STORAGE_SENSE: &str =
    r"Software\Microsoft\Windows\CurrentVersion\StorageSense\Parameters\StoragePolicy";
const NT: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
const WINRUST_ARP: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\WinRust";

#[derive(Clone)]
enum Row {
    /// On when the DWORD equals `on_when`; a missing value counts as `default`.
    Toggle {
        label: String,
        key: &'static str,
        name: &'static str,
        on_when: u32,
        default: u32,
    },
    Info(String, String),
    /// A click does `Op`; the value shown is read live.
    Cycle(String, fn() -> String, Op),
    /// The volume of the speakers, the microphone or one app.
    Slider(String, audio::Src),
    /// A row that does `Cmd` on a click; the value is shown dim on the right.
    Item(String, String, Cmd),
    /// One of the four slots of the display-arrangement picture; every slot draws its own quarter of it.
    Arrange(u8),
    /// A network adapter; a click shows or hides its details (the Info rows after it) when `bool` is set.
    Adapter(net::Adapter, bool),
    /// A section title above a group of rows (not clickable).
    Header(String),
    /// A switch whose state is read live (None: no such device, drawn disabled); a click does `Op`.
    Switch(String, fn() -> Option<bool>, Op),
    /// A visible Wi-Fi network and its status text: a click connects (asking for a password when it has no profile),
    /// a right click disconnects or forgets a saved one.
    Wifi(wifi::Net, String),
    /// A right-click menu extension: its switch blocks or unblocks the CLSID.
    Menu(menu::Entry),
    /// An optional Windows update (id, title, picked): its switch picks it for "Install selected".
    Optional(String, String, bool),
    /// A reversible system tweak (SPEED_TWEAKS / INSTALL_TWEAKS): the switch goes through the journal.
    Tweak(Option<bool>, &'static winrust_common::tweaks::TweakSpec),
}

#[derive(Clone, Copy)]
enum Op {
    Res,
    Hz,
    Mute,
    MicMute,
    Orient,
    Scale,
    Hdr,
    Monitor,  // which display the rows below act on
    Topology, // extend / duplicate / one screen only
    Primary,  // make the selected display the main one
    Screen,
    Sleep,
    Plan,
    Radio,             // Wi-Fi on/off
    Hidden,            // asks for the name of a hidden network
    Nop,               // a live value that does nothing when clicked
    OutDev,            // playback device
    InDev,             // recording device
    Night,             // night-light strength
    Proxy,             // asks for the proxy address
    Pac,               // asks for the proxy script address
    Bt,                // Bluetooth radio
    Air,               // airplane mode
    Hot,               // mobile hotspot on/off
    HotName,           // asks for the hotspot's network name
    HotPass,           // asks for the hotspot's password
    UiLang,            // the language of every WinRust program
    WinRustAutoUpdate, // turns WinRust's scheduled auto-update on/off
    AppTheme,          // the theme this program draws in (winrust-ui's TOML themes)
}

// __CONT__

/// The language code every WinRust program currently follows (`lang.txt`, the system language as a fallback).
fn current_lang_code() -> String {
    winrust_i18n::detect_language()
}

fn lang_text() -> String {
    let cur = current_lang_code();
    discover_locales()
        .into_iter()
        .find(|m| m.code == cur)
        .map(|m| m.native)
        .unwrap_or_else(|| lang!().name().to_string())
}

/// The drop-down values: every installed locale's native name, the current one selected.
fn locale_choices() -> Option<(Vec<String>, Option<usize>)> {
    let locs = discover_locales();
    let cur = current_lang_code();
    let names: Vec<String> = locs.iter().map(|m| m.native.clone()).collect();
    let pos = locs.iter().position(|m| m.code == cur);
    (!names.is_empty()).then_some((names, pos))
}

/// Switches the interface language of every WinRust program: `lang.txt` for all of them, the
/// catalog (winrust_i18n) and the inline strings for this one, then the broadcast the others follow.
fn set_ui_language(code: &str) -> bool {
    let written = winrust_i18n::language_file()
        .map(|f| std::fs::write(&f, format!("{code}\n")).is_ok())
        .unwrap_or(false);
    set_language(code); // the locale catalog of this process
    winrust_common::reload_lang(); // this window's inline strings follow lang.txt again
    let m = style::msg();
    unsafe {
        PostMessageW(HWND_BROADCAST, m, 0, 0); // posted: cannot hang on a busy window
    }
    written
}

const SETTINGS_KEY: &str = r"Software\WinRust\Settings";

/// The theme stored for this program, if the value names one of winrust-ui's TOML themes.
fn stored_theme() -> Option<ThemeId> {
    wapi::reg_get_sz(RegRoot::Hkcu, SETTINGS_KEY, "Theme")
        .ok()
        .flatten()
        .and_then(|s| ThemeId::parse(&s))
}

/// The theme this window draws in right now.
fn active_theme() -> ThemeId {
    APP.with_borrow(|a| a.theme_id)
}

fn theme_text() -> String {
    active_theme().name().to_string()
}

/// Stores and applies one of the built-in themes (the list of ThemeId::ALL).
unsafe fn set_theme(hwnd: HWND, id: ThemeId) {
    let _ = wapi::reg_set_sz(RegRoot::Hkcu, SETTINGS_KEY, "Theme", id.name());
    APP.with_borrow_mut(|a| a.theme_id = id);
    unsafe { frame(hwnd) };
    invalidate(hwnd);
}

#[derive(Clone)]
enum Cmd {
    Vpn(ext::Vpn),
    CleanTemp,
    EmptyBin,
    Uninstall(String),
    BtPair(String),
    BtUnpair(String),
    BtScan,
    AppsSort,
    BtFiles(&'static str), // fsquirt.exe -send / -receive
    Check,
    Install,
    InstallPicked,
    PickUpdate(String),
    Wallpaper,
}

const CONFIRM_SECS: u32 = 15;

struct Page {
    title: String,
    rows: Vec<Row>,
}

/// The row's title in the interface language (the tables carry i18n keys of another crate).
fn tweak_title(spec: &winrust_common::tweaks::TweakSpec) -> String {
    match spec.id {
        "ntfs_fast" => t!("Быстрый NTFS (без журнала доступа)", "Fast NTFS (no access-time journal)", ja: "高速 NTFS (アクセス時刻を記録しない)", pt: "NTFS rápido (sem registro de acesso)", zh: "高速 NTFS（不记录访问时间）", es: "NTFS rápido (sin registro de acceso)", de: "Schnelles NTFS (ohne Zugriffszeiten)", fr: "NTFS rapide (sans heures d’accès)", tr: "Hızlı NTFS (erişim zamanı yok)", tw: "快速 NTFS（不記錄存取時間）", ko: "빠른 NTFS(액세스 시간 없음)").into(),
        "no_startup_delay" => t!("Запуск программ без задержки", "Programs start without the startup delay", ja: "プログラムを遅延なく起動", pt: "Programas iniciam sem atraso", zh: "程序启动无延迟", es: "Los programas arrancan sin retardo", de: "Programme starten ohne Verzögerung", fr: "Lancement des programmes sans délai", tr: "Programlar gecikmesiz başlar", tw: "程式啟動無延遲", ko: "프로그램 지연 없이 시작").into(),
        "disable_p2p_updates" => t!("Обновления без P2P-раздачи", "Updates without P2P sharing", ja: "P2P 配信なしで更新", pt: "Atualizações sem compartilhamento P2P", zh: "更新不走 P2P 分发", es: "Actualizaciones sin P2P", de: "Updates ohne P2P-Verteilung", fr: "Mises à jour sans P2P", tr: "Güncellemeler P2P olmadan", tw: "更新不經 P2P 分送", ko: "P2P 공유 없이 업데이트").into(),
        "disable_background_apps" => t!("Фоновые приложения выключены", "Background apps are off", ja: "バックグラウンド アプリを無効化", pt: "Apps em segundo plano desligados", zh: "关闭后台应用", es: "Las aplicaciones en segundo plano están apagadas", de: "Hintergrund-Apps sind aus", fr: "Applications en arrière-plan désactivées", tr: "Arka plan uygulamaları kapalı", tw: "背景應用程式已關閉", ko: "백그라운드 앱 꺼짐").into(),
        "disable_vbs" => t!("Отключить VBS / HVCI", "Turn off VBS / HVCI", ja: "VBS / HVCI を無効化", pt: "Desativar VBS / HVCI", zh: "关闭 VBS / HVCI", es: "Desactivar VBS / HVCI", de: "VBS / HVCI ausschalten", fr: "Désactiver VBS / HVCI", tr: "VBS / HVCI kapat", tw: "停用 VBS / HVCI", ko: "VBS/HVCI 끄기").into(),
        "install_disable_wsearch" => t!("Выключить службу поиска Windows", "Turn the Windows search service off", ja: "Windows 検索サービスを無効化", pt: "Desligar o serviço de pesquisa do Windows", zh: "关闭 Windows 搜索服务", es: "Apagar el servicio de búsqueda de Windows", de: "Den Windows-Suchdienst abschalten", fr: "Couper le service de recherche Windows", tr: "Windows arama hizmetini kapat", tw: "關閉 Windows 搜尋服務", ko: "Windows 검색 서비스 끄기").into(),
        "install_ifeo_taskmgr" => t!("Диспетчер задач — WinRust", "Task Manager is WinRust", ja: "タスク マネージャーを WinRust に", pt: "Gerenciador de tarefas é o WinRust", zh: "任务管理器使用 WinRust", es: "El administrador de tareas es WinRust", de: "Der Task-Manager ist WinRust", fr: "Le Gestionnaire des tâches est WinRust", tr: "Görev Yöneticisi WinRust olur", tw: "工作管理員使用 WinRust", ko: "작업 관리자를 WinRust로").into(),
        other => other.into(),
    }
}

/// The row's description in the interface language (the tables carry i18n keys of another crate).
fn tweak_desc(spec: &winrust_common::tweaks::TweakSpec) -> String {
    match spec.id {
        "ntfs_fast" => t!("Файлы перестают запоминать время последнего доступа", "Files stop remembering when they were last read", ja: "ファイルが最終アクセス時刻を記憶しなくなる", pt: "Os arquivos param de lembrar o último acesso", zh: "文件不再记录最后访问时间", es: "Los archivos dejan de recordar el último acceso", de: "Dateien merken sich den letzten Zugriff nicht mehr", fr: "Les fichiers ne retiennent plus leur dernier accès", tr: "Dosyalar son erişimi artık kaydetmez", tw: "檔案不再記住最後存取時間", ko: "파일이 마지막 읽은 시간을 기록하지 않음").into(),
        "no_startup_delay" => t!("Windows не ждёт после входа в систему", "Windows does not wait after signing in", ja: "サインイン後の待ち時間をなくす", pt: "O Windows não espera depois do login", zh: "登录后 Windows 不再等待", es: "Windows no espera tras iniciar sesión", de: "Windows wartet nach der Anmeldung nicht", fr: "Windows n’attend plus après la connexion", tr: "Windows, oturum açtıktan sonra beklemez", tw: "登入後 Windows 不再等待", ko: "로그인 후 Windows가 기다리지 않음").into(),
        "disable_p2p_updates" => t!("Обновления приходят только с Microsoft", "Updates come from Microsoft only", ja: "更新は Microsoft からのみ受ける", pt: "Atualizações vêm só da Microsoft", zh: "更新只从微软获取", es: "Las actualizaciones llegan solo de Microsoft", de: "Updates kommen nur von Microsoft", fr: "Les mises à jour viennent uniquement de Microsoft", tr: "Güncellemeler yalnızca Microsoft’tan gelir", tw: "更新只從 Microsoft 取得", ko: "업데이트를 Microsoft에서만 받음").into(),
        "disable_background_apps" => t!("Программы не работают в фоне сами по себе", "Programs stop working in the background on their own", ja: "プログラムが勝手にバックグラウンドで動かない", pt: "Os programas param de rodar em segundo plano por conta própria", zh: "程序不再自行在后台运行", es: "Los programas dejan de funcionar en segundo plano por su cuenta", de: "Programme laufen nicht mehr von selbst im Hintergrund", fr: "Les programmes ne tournent plus en arrière-plan d’eux-mêmes", tr: "Programlar kendiliğinden arka planda çalışmaz", tw: "程式不再自行在背景執行", ko: "프로그램이 스스로 백그라운드에서 작동하지 않음").into(),
        "disable_vbs" => t!("Память и игры без накладных расходов виртуализации", "Memory and games without the virtualization overhead", ja: "メモリとゲームから仮想化の負荷をなくす", pt: "Memória e jogos sem o custo da virtualização", zh: "内存和游戏不再承担虚拟化开销", es: "Memoria y juegos sin el sobrecoste de la virtualización", de: "Speicher und Spiele ohne Virtualisierungs-Overhead", fr: "Mémoire et jeux sans le coût de la virtualisation", tr: "Bellek ve oyunlar sanallaştırma yükü olmadan", tw: "記憶體與遊戲不再負擔虛擬化成本", ko: "가상화 부담 없이 메모리와 게임 사용").into(),
        "install_disable_wsearch" => t!("Диск больше не индексируется непрерывно", "The disk stops being indexed continuously", ja: "ディスクの常時インデックス化をやめる", pt: "O disco para de ser indexado continuamente", zh: "磁盘不再被持续索引", es: "El disco deja de indexarse continuamente", de: "Die Festplatte wird nicht mehr laufend indiziert", fr: "Le disque cesse d’être indexé en continu", tr: "Disk sürekli dizinlenmez", tw: "磁碟不再被持續建立索引", ko: "디스크가 계속 색인되지 않음").into(),
        "install_ifeo_taskmgr" => t!("Ctrl+Shift+Esc открывает WinRust", "Ctrl+Shift+Esc opens WinRust", ja: "Ctrl+Shift+Esc で WinRust を開く", pt: "Ctrl+Shift+Esc abre o WinRust", zh: "Ctrl+Shift+Esc 打开 WinRust", es: "Ctrl+Shift+Esc abre WinRust", de: "Strg+Umschalt+Esc öffnet WinRust", fr: "Ctrl+Maj+Échap ouvre WinRust", tr: "Ctrl+Shift+Esc WinRust’ı açar", tw: "Ctrl+Shift+Esc 開啟 WinRust", ko: "Ctrl+Shift+Esc가 WinRust를 엶").into(),
        other => other.into(),
    }
}

fn again_text() -> &'static str {
    t!("Нажмите ещё раз…", "Click once more…", ja: "もう一度クリック…", pt: "Clique mais uma vez…", zh: "请再点击一次…", es: "Haz clic otra vez…", de: "Noch einmal klicken …", fr: "Cliquez à nouveau…", tr: "Bir kez daha tıkla…", tw: "請再點一次…", ko: "한 번 더 클릭…")
}

struct App {
    pages: Vec<Page>,
    page: usize,
    dpi: i32,
    pending: u32, // seconds left to confirm a display change; 0 = nothing to confirm
    drag: Option<audio::Src>, // a volume slider is being dragged
    prompt: Option<Prompt>, // the bottom bar asks for a Wi-Fi password or a hidden network's name
    edit: TextInput, // the field of the open prompt (its text is wiped when it closes)
    msg: Option<String>, // a Wi-Fi status shown in the bottom bar
    connecting: Option<(String, String, bool)>, // (SSID, profile, profile made just now): waiting for the result
    ticks: u32,                  // network refreshes since start: every 8th also scans
    pick: Option<Pick>,          // an open drop-down list of values
    arr: Option<ArrDrag>,        // a display of the arrangement picture is being dragged
    layout: Vec<display::Mon>,   // the displays as the picture shows them
    armed: Option<String>, // the row (by label) whose destructive action waits for a second click
    apps: Option<Vec<ext::App>>, // the installed programs, read when the page opens
    theme_id: ThemeId,     // the TOML theme this window draws in
    im: ImState,           // hover, pressed, click release, keyboard focus (the one-pass UI state)
    nav: VirtualList,      // the sidebar list of pages
    list: VirtualList,     // the rows of the open page (O(1): only the visible ones are painted)
    fonts: DpiFontCache,   // body/heads/mono fonts, resolved per scale
    journal: Option<Journal<Win32Backend>>, // the undo log of the System page's tweaks
    acts: Vec<Act>, // clicks found while painting, applied after the frame (they re-enter the state)
    list_rc: RectP, // where the rows painted this frame (hit tests, the drop-down's anchor)
}

impl Default for App {
    fn default() -> Self {
        App {
            pages: Vec::new(),
            page: 0,
            dpi: 96,
            pending: 0,
            drag: None,
            prompt: None,
            edit: TextInput::new(),
            msg: None,
            connecting: None,
            ticks: 0,
            pick: None,
            arr: None,
            layout: Vec::new(),
            armed: None,
            apps: None,
            theme_id: stored_theme()
                .or_else(|| ThemeId::from_legacy_style(style::style().name()))
                .unwrap_or(ThemeId::Ruby),
            im: ImState::default(),
            nav: VirtualList::new(0, NAV_H as f32).with_gap(2.0),
            list: VirtualList::new(0, ROW_H as f32),
            fonts: DpiFontCache::new(),
            journal: None,
            acts: Vec::new(),
            list_rc: RectP::EMPTY,
        }
    }
}

struct ArrDrag {
    idx: usize,
    grab: (i32, i32), // pointer minus the display's corner
    cur: (i32, i32),  // where the corner is now
    moved: bool,
}

/// A drop-down list under a row: the values to choose from, the current one, and its animation.
struct Pick {
    op: Op,
    row: usize,
    items: Vec<String>,
    cur: Option<usize>,
    hover: Option<usize>,
    top: usize, // first visible item when the list is longer than PICK_MAX
}

const PICK_ROW: i32 = 36;
const PICK_MAX: usize = 8;

enum Prompt {
    Ssid,
    /// The proxy address (false) or the proxy script address (true).
    Proxy(bool),
    /// An 802.1X network: first the user name, then the password.
    EapUser(wifi::Net),
    EapPass(wifi::Net, String),
    /// The network and whether it is a hidden one (then an empty password means an open network).
    Key(wifi::Net, bool),
    /// The mobile hotspot's network name / password.
    HotName,
    HotPass,
}
thread_local! { static APP: RefCell<App> = RefCell::new(App::default()) }
fn is_on(val: Option<u32>, on_when: u32, default: u32) -> bool {
    val.unwrap_or(default) == on_when
}

fn os_name(product: &str, build: u32) -> String {
    // the registry still says "Windows 10" on Windows 11
    if build >= 22000 {
        product.replace("Windows 10", "Windows 11")
    } else {
        product.to_string()
    }
}

fn gb(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / (1u64 << 30) as f64)
}

/// Words that select each page, in the order of `pages()`.
const PAGE_KEYS: [&[&str]; 11] = [
    &["display"],
    &["sound"],
    &["power", "battery", "storage"],
    &["network", "wifi", "ethernet"],
    &["bluetooth", "airplane"],
    &["apps"],
    &["update"],
    &["personal", "color", "theme"],
    &["contextmenu", "rightclick"],
    &["tweaks", "speed", "system"],
    &["about"],
];

fn page_for(arg: &str) -> usize {
    let a = arg.to_ascii_lowercase();
    if a == "about" || a == "ms-settings:about" {
        return ABOUT_PAGE;
    }
    PAGE_KEYS
        .iter()
        .position(|ks| ks.iter().any(|k| a.contains(k)))
        .unwrap_or(0)
}

fn res_text() -> String {
    display::current().map_or("?".into(), |m| format!("{} x {}", m.w, m.h))
}

fn hz_text() -> String {
    display::current().map_or("?".into(), |m| format!("{} Hz", m.hz))
}

fn monitor_text() -> String {
    match display::monitor_info() {
        Some((n, total, name, _)) if total > 1 => format!("{n}/{total} · {name}"),
        Some((_, _, name, _)) => name,
        None => "?".into(),
    }
}

fn topo_text() -> String {
    if display::connected() < 2 {
        return t!("Один экран", "Single display", ja: "単一ディスプレイ", pt: "Tela única", zh: "单显示器", es: "Una sola pantalla", de: "Einzelner Bildschirm", fr: "Écran unique", tr: "Tek ekran", tw: "單一顯示器").into();
    }
    display::topology().map_or("?".into(), |t| topo_name(t).into())
}

fn topo_name(t: display::Topo) -> &'static str {
    use display::Topo::*;
    match t {
        Extend => {
            t!("Расширить", "Extend", ja: "拡張", pt: "Estender", zh: "扩展", es: "Extender", de: "Erweitern", fr: "Étendre", tr: "Genişlet", tw: "延伸")
        }
        Duplicate => {
            t!("Повторять", "Duplicate", ja: "複製", pt: "Duplicar", zh: "复制", es: "Duplicar", de: "Duplizieren", fr: "Dupliquer", tr: "Çoğalt", tw: "同步顯示")
        }
        PcOnly => {
            t!("Только этот ПК", "PC screen only", ja: "PC 画面のみ", pt: "Somente a tela do PC", zh: "仅电脑屏幕", es: "Solo la pantalla del PC", de: "Nur PC-Bildschirm", fr: "Écran du PC uniquement", tr: "Yalnızca bilgisayar ekranı", tw: "僅限電腦螢幕")
        }
        SecondOnly => {
            t!("Только второй экран", "Second screen only", ja: "2 番目の画面のみ", pt: "Somente a segunda tela", zh: "仅第二屏幕", es: "Solo la segunda pantalla", de: "Nur zweiter Bildschirm", fr: "Second écran uniquement", tr: "Yalnızca ikinci ekran", tw: "僅限第二個螢幕")
        }
    }
}

fn primary_text() -> String {
    match display::monitor_info() {
        Some((_, _, _, true)) => t!("Этот дисплей основной", "This is the main display", ja: "これがメイン ディスプレイです", pt: "Esta é a tela principal", zh: "这是主显示器", es: "Esta es la pantalla principal", de: "Das ist der Hauptbildschirm", fr: "Ceci est l’écran principal", tr: "Bu ana ekran", tw: "這是主顯示器").into(),
        Some(_) => t!("Сделать основным", "Make main", ja: "メインにする", pt: "Tornar principal", zh: "设为主显示器", es: "Convertir en principal", de: "Zum Hauptbildschirm machen", fr: "Définir comme écran principal", tr: "Ana ekran yap", tw: "設為主顯示器").into(),
        None => "?".into(),
    }
}

fn scale_text() -> String {
    display::scale().map_or("?".into(), |p| format!("{p}%"))
}

/// The HDR switch: None (drawn disabled) when the display cannot do HDR.
fn hdr_on() -> Option<bool> {
    display::hdr()
}

fn orient_text() -> String {
    display::orientation()
        .and_then(|o| orient_names().get(o as usize).copied())
        .unwrap_or("?")
        .into()
}

fn orient_names() -> [&'static str; 4] {
    [
        t!("Альбомная", "Landscape", ja: "横", pt: "Paisagem", zh: "横向", es: "Horizontal", de: "Querformat", fr: "Paysage", tr: "Yatay", tw: "橫向"),
        t!("Книжная", "Portrait", ja: "縦", pt: "Retrato", zh: "纵向", es: "Vertical", de: "Hochformat", tr: "Dikey", tw: "直向"),
        t!("Альбомная (перевёрнутая)", "Landscape (flipped)", ja: "横 (反転)", pt: "Paisagem (invertida)", zh: "横向（翻转）", es: "Horizontal (volteada)", de: "Querformat (umgedreht)", fr: "Paysage (retourné)", tr: "Yatay (ters)", tw: "橫向（翻轉）"),
        t!("Книжная (перевёрнутая)", "Portrait (flipped)", ja: "縦 (反転)", pt: "Retrato (invertido)", zh: "纵向（翻转）", es: "Vertical (volteada)", de: "Hochformat (umgedreht)", fr: "Portrait (retourné)", tr: "Dikey (ters)", tw: "直向（翻轉）"),
    ]
}

/// Rows whose value is picked from a list (the others act on a click). Screen modes need a second screen.
fn listed(op: Op) -> bool {
    matches!(
        op,
        Op::Res
            | Op::Hz
            | Op::Orient
            | Op::Scale
            | Op::Monitor
            | Op::Plan
            | Op::Screen
            | Op::Sleep
            | Op::OutDev
            | Op::InDev
            | Op::Night
            | Op::UiLang
            | Op::AppTheme
    ) || (matches!(op, Op::Topology) && display::connected() > 1)
}

/// The values a list offers and the index of the current one. None when there is nothing to choose.
fn choices(op: Op) -> Option<(Vec<String>, Option<usize>)> {
    let list = match op {
        Op::UiLang => locale_choices().unwrap_or((Vec::new(), None)),
        Op::AppTheme => (
            ALL_THEMES.iter().map(|t| t.name().to_string()).collect(),
            ALL_THEMES.iter().position(|&t| t == active_theme()),
        ),
        Op::Res => {
            let (modes, c) = (display::modes(), display::current()?);
            let r = display::resolutions(&modes);
            (
                r.iter().map(|(w, h)| format!("{w} x {h}")).collect(),
                r.iter().position(|&x| x == (c.w, c.h)),
            )
        }
        Op::Hz => {
            let (modes, c) = (display::modes(), display::current()?);
            let r = display::rates_at(&modes, c);
            (
                r.iter().map(|h| format!("{h} Hz")).collect(),
                r.iter().position(|&h| h == c.hz),
            )
        }
        Op::Orient => (
            orient_names().iter().map(|s| s.to_string()).collect(),
            display::orientation().map(|o| o as usize),
        ),
        Op::Scale => {
            let (v, i) = display::scales()?;
            (v.iter().map(|p| format!("{p}%")).collect(), Some(i))
        }
        Op::Monitor => (display::monitor_names(), Some(display::selected_index())),
        Op::Topology if display::connected() > 1 => {
            let cur = display::topology();
            (
                display::Topo::ALL
                    .iter()
                    .map(|&t| topo_name(t).to_string())
                    .collect(),
                display::Topo::ALL.iter().position(|&t| Some(t) == cur),
            )
        }
        Op::OutDev | Op::InDev => {
            let d = audio::devices(matches!(op, Op::InDev));
            (
                d.iter().map(|d| d.name.clone()).collect(),
                d.iter().position(|d| d.default),
            )
        }
        Op::Night => (
            night_labels(),
            ext::NIGHT_STEPS
                .iter()
                .position(|&k| k == ext::night_kelvin()),
        ),
        Op::Plan => power::plans(),
        Op::Screen => power::timeouts(power::Timeout::Screen),
        Op::Sleep => power::timeouts(power::Timeout::Sleep),
        _ => return None,
    };
    (!list.0.is_empty()).then_some(list)
}

unsafe fn choose(hwnd: HWND, op: Op, i: usize) {
    let confirm = || unsafe {
        APP.with_borrow_mut(|a| a.pending = CONFIRM_SECS);
        SetTimer(hwnd, 1, 1000, None);
    };
    let (modes, cur) = (display::modes(), display::current());
    match (op, cur) {
        (Op::Res, Some(c)) => {
            if let Some(&(w, h)) = display::resolutions(&modes).get(i) {
                let m = display::with_res(&modes, c, w, h);
                if m != c && display::apply(m, false) {
                    confirm();
                }
            }
        }
        (Op::Hz, Some(c)) => {
            if let Some(&hz) = display::rates_at(&modes, c).get(i)
                && hz != c.hz
                && display::apply(display::Mode { hz, ..c }, false)
            {
                confirm();
            }
        }
        (Op::Orient, _)
            if display::orientation() != Some(i as u32)
                && display::set_orientation(i as u32, false) =>
        {
            confirm()
        }
        (Op::Scale, _) => drop(display::set_scale_index(i)),
        (Op::Monitor, _) => display::select_monitor(i),
        (Op::UiLang, _) => {
            if let Some(m) = discover_locales().get(i)
                && m.code != current_lang_code()
            {
                let code = m.code.clone();
                let written = set_ui_language(&code);
                // the titles and rows of this window are read again right away; the other programs follow the broadcast
                APP.with_borrow_mut(|a| a.pages = pages());
                unsafe { refresh_page(hwnd) };
                note(if written {
                        t!(
                            "Язык изменён во всех программах WinRust.",
                            "Language changed in every WinRust program.",
                            ja: "すべての WinRust プログラムの言語を変更しました。",
                            pt: "Idioma alterado em todos os programas da WinRust.",
                            zh: "所有 WinRust 程序的语言都已切换。", es: "Idioma cambiado en todos los programas de WinRust.", de: "Die Sprache wurde in allen WinRust-Programmen geändert.", fr: "La langue a été changée dans tous les programmes WinRust.", tr: "Dil bütün WinRust programlarında değiştirildi.", tw: "所有 WinRust 程式的語言均已切換。", ko: "모든 WinRust 프로그램의 언어가 변경되었습니다."
                        )
                    } else {
                        t!(
                            "Язык переключён только в этом окне: %ProgramData%\\WinRust\\lang.txt защищён от записи. Запустите установщик от имени администратора, чтобы он применился везде.",
                            "Only this window switched: %ProgramData%\\WinRust\\lang.txt could not be written. Run the installer as administrator to apply the language everywhere.",
                            ja: "このウィンドウだけが切り替わりました: %ProgramData%\\WinRust\\lang.txt に書き込めません。すべてに反映するにはインストーラーを管理者として実行してください。",
                            pt: "Somente esta janela mudou: não foi possível gravar %ProgramData%\\WinRust\\lang.txt. Execute o instalador como administrador para aplicar o idioma em todos.",
                            zh: "只有这个窗口切换了：无法写入 %ProgramData%\\WinRust\\lang.txt。请以管理员身份运行安装程序，才能让所有程序都生效。", es: "Solo cambió esta ventana: no se pudo escribir %ProgramData%\\WinRust\\lang.txt. Ejecuta el instalador como administrador para aplicar el idioma en todas.", de: "Nur dieses Fenster wurde umgestellt: %ProgramData%\\WinRust\\lang.txt konnte nicht geschrieben werden. Führen Sie das Setup als Administrator aus, um die Sprache überall zu übernehmen.", fr: "La langue n’a changé que dans cette fenêtre : impossible d’écrire %ProgramData%\\WinRust\\lang.txt. Relancez l’installeur en tant qu’administrateur pour appliquer la langue partout.", tr: "Yalnızca bu pencerenin dili değişti: %ProgramData%\\WinRust\\lang.txt yazılamadı. Her yerde uygulamak için kurucuyu yönetici olarak aç.", tw: "僅切換此視窗：無法寫入 %ProgramData%\\WinRust\\lang.txt。請以系統管理員身分執行安裝程式，以套用至所有程式。", ko: "이 창에만 언어가 적용되었습니다. %ProgramData%\\WinRust\\lang.txt에 쓸 수 없습니다. 모든 프로그램에 적용하려면 설치 프로그램을 관리자 권한으로 실행하세요."
                        )
                    }.to_string());
            }
        }
        (Op::AppTheme, _) => {
            if let Some(&id) = ALL_THEMES.get(i) {
                unsafe { set_theme(hwnd, id) };
            }
        }
        (Op::Topology, _) => {
            if display::Topo::ALL
                .get(i)
                .is_some_and(|&t| display::set_topology_to(t))
            {
                confirm();
            }
        }
        (Op::OutDev | Op::InDev, _) => {
            if let Some(d) = audio::devices(matches!(op, Op::InDev)).get(i) {
                audio::set_default(&d.id);
            }
        }
        (Op::Night, _) => ext::set_night(ext::NIGHT_STEPS.get(i).copied().unwrap_or(0)),
        (Op::Plan, _) => power::set_plan(i),
        (Op::Screen, _) => power::set_timeout(power::Timeout::Screen, i),
        (Op::Sleep, _) => power::set_timeout(power::Timeout::Sleep, i),
        _ => {}
    }
}

unsafe fn open_pick(hwnd: HWND, op: Op, row: usize) {
    let Some((items, cur)) = choices(op) else {
        return;
    };
    let top = cur
        .unwrap_or(0)
        .saturating_sub(PICK_MAX / 2)
        .min(items.len().saturating_sub(PICK_MAX));
    APP.with_borrow_mut(|a| {
        a.pick = Some(Pick {
            op,
            row,
            items,
            cur,
            hover: cur,
            top,
        })
    });
    invalidate(hwnd);
}

fn night_labels() -> Vec<String> {
    ext::NIGHT_STEPS
        .iter()
        .map(|&k| match k {
            0 => t!("Выкл.", "Off", ja: "オフ", pt: "Desligado", zh: "关", es: "Desactivado", de: "Aus", fr: "Désactivé", tr: "Kapalı", tw: "關閉").to_string(),
            5500 => tf!("Слабый · {} K", "Low · {} K", ja: "弱 · {} K", pt: "Fraco · {} K", zh: "弱 · {} K", es: "Baja · {} K", de: "Schwach · {} K", fr: "Faible · {} K", tr: "Düşük · {} K", tw: "低 · {} K", k),
            4800 => tf!("Средний · {} K", "Medium · {} K", ja: "中 · {} K", pt: "Médio · {} K", zh: "中 · {} K", es: "Media · {} K", de: "Mittel · {} K", fr: "Moyen · {} K", tr: "Orta · {} K", tw: "中 · {} K", k),
            4200 => tf!("Сильный · {} K", "Strong · {} K", ja: "強 · {} K", pt: "Forte · {} K", zh: "强 · {} K", es: "Fuerte · {} K", de: "Stark · {} K", fr: "Fort · {} K", tr: "Güçlü · {} K", tw: "強 · {} K", k),
            _ => tf!("Максимальный · {} K", "Maximum · {} K", ja: "最大 · {} K", pt: "Máximo · {} K", zh: "最高 · {} K", es: "Máxima · {} K", de: "Maximal · {} K", fr: "Maximal · {} K", tr: "En yüksek · {} K", tw: "最高 · {} K", k),
        })
        .collect()
}

fn out_dev_text() -> String {
    audio::default_name(false)
}

fn in_dev_text() -> String {
    audio::default_name(true)
}

fn bt_on() -> Option<bool> {
    bt::state().bt
}

fn air_on() -> Option<bool> {
    bt::state().air
}

fn hot_on() -> Option<bool> {
    hotspot::state().on
}

fn hot_name() -> String {
    hotspot::state().ssid
}

fn hot_pass() -> String {
    hotspot::state().pass
}

fn screen_text() -> String {
    power::timeout_text(power::Timeout::Screen)
}

fn sleep_text() -> String {
    power::timeout_text(power::Timeout::Sleep)
}

const NET_PAGE: usize = 3;
const BT_PAGE: usize = 4;
const APPS_PAGE: usize = 5;
const WU_PAGE: usize = 6;
const MENU_PAGE: usize = 8;
const TWEAKS_PAGE: usize = 9;
const ABOUT_PAGE: usize = 10;

thread_local! { static EXPANDED: RefCell<Option<String>> = const { RefCell::new(None) } } // the adapter whose details show
thread_local! { static RADIO: std::cell::Cell<Option<(bool, bool)>> = const { std::cell::Cell::new(None) } }

/// The Wi-Fi switch: None (drawn disabled) without an adapter or with the hardware switch off.
fn radio_on() -> Option<bool> {
    RADIO.get().filter(|r| r.1).map(|r| r.0)
}

fn sound_muted() -> Option<bool> {
    audio::muted(false)
}

fn mic_muted() -> Option<bool> {
    audio::muted(true)
}

fn wifi_note(n: &wifi::Net) -> String {
    use wifi::Sec::*;
    match (n.connected, &n.profile, n.sec) {
        (true, ..) => t!("Подключено  ·  правый клик: отключить, забыть", "Connected  ·  right click: disconnect, forget", ja: "接続済み  ·  右クリック: 切断、削除", pt: "Conectado  ·  botão direito: desconectar, esquecer", zh: "已连接  ·  右键：断开、忘记", es: "Conectado  ·  clic derecho: desconectar, olvidar", de: "Verbunden  ·  Rechtsklick: trennen, entfernen", fr: "Connecté  ·  clic droit : déconnecter ou oublier", tr: "Bağlı · sağ tık: bağlantıyı kes, unut", tw: "已連線  ·  按右鍵：中斷連線、忘記網路").into(),
        (_, Some(_), _) => t!("Сохранена", "Saved", ja: "保存済み", pt: "Salva", zh: "已保存", es: "Guardada", de: "Gespeichert", fr: "Enregistré", tr: "Kaydedildi", tw: "已儲存").into(),
        (_, _, None) if n.eap.is_some() => t!("Корпоративная (802.1X)  ·  имя и пароль", "Enterprise (802.1X)  ·  user name and password", ja: "エンタープライズ (802.1X)  ·  ユーザー名とパスワード", pt: "Empresarial (802.1X)  ·  nome de usuário e senha", zh: "企业级 (802.1X)  ·  用户名和密码", es: "Empresarial (802.1X)  ·  nombre de usuario y contraseña", de: "Unternehmen (802.1X)  ·  Benutzername und Kennwort", fr: "Entreprise (802.1X)  ·  nom d’utilisateur et mot de passe", tr: "Kurumsal (802.1X) · kullanıcı adı ve parola", tw: "企業版 (802.1X)  ·  使用者名稱與密碼").into(),
        (_, _, None) => t!("Корпоративная, сертификатом: не поддерживается", "Enterprise with certificates: not supported", ja: "証明書を使うエンタープライズ: 非対応", pt: "Empresarial com certificados: sem suporte", zh: "证书认证的企业级网络：不支持", es: "Empresarial con certificados: no compatible", de: "Unternehmen mit Zertifikaten: nicht unterstützt", fr: "Entreprise avec certificats : non pris en charge", tr: "Sertifikalı kurumsal ağ: desteklenmiyor", tw: "不支援使用憑證的企業網路").into(),
        (_, _, Some(Open | Owe)) => t!("Открытая сеть", "Open network", ja: "オープン ネットワーク", pt: "Rede aberta", zh: "开放网络", es: "Red abierta", de: "Offenes Netzwerk", fr: "Réseau ouvert", tr: "Açık ağ", tw: "開放式網路").into(),
        (_, _, Some(s)) => {
            let kind = match s {
                Wep { .. } => "WEP",
                Wpa { .. } => "WPA",
                Wpa3 => "WPA3",
                _ => "WPA2",
            };
            tf!("Защищена  ·  {}", "Secured  ·  {}", ja: "セキュリティ保護あり  ·  {}", pt: "Protegida  ·  {}", zh: "已加密  ·  {}", es: "Protegida  ·  {}", de: "Gesichert  ·  {}", fr: "Sécurisé  ·  {}", tr: "Güvenli · {}", tw: "已加密  ·  {}", kind)
        }
    }
}

/// Adapters with their addresses, Wi-Fi on/off, the visible networks, then the system pages for VPN and proxy.
fn network_rows() -> Vec<Row> {
    let mut rows = vec![];
    let adapters = net::adapters();
    if !adapters.is_empty() {
        rows.push(Row::Header(t!("Подключения", "Connections", ja: "接続", pt: "Conexões", zh: "连接", es: "Conexiones", de: "Verbindungen", fr: "Connexions", tr: "Bağlantılar", tw: "連線").into()));
    }
    for a in adapters {
        let open = EXPANDED.with_borrow(|e| e.as_deref() == Some(a.name.as_str()));
        let details = if open { a.details() } else { vec![] };
        rows.push(Row::Adapter(a, open));
        rows.extend(details.into_iter().map(|(l, v)| Row::Info(l, v)));
    }
    let radio = wifi::radio();
    RADIO.set(radio);
    if let Some((_, hw)) = radio {
        rows.push(Row::Header("Wi-Fi".into()));
        let label = if hw {
            "Wi-Fi".into()
        } else {
            t!("Wi-Fi выключен кнопкой на устройстве", "Wi-Fi is off by the hardware switch", ja: "Wi-Fi がハードウェア スイッチでオフになっています", pt: "O Wi-Fi está desligado pela chave de hardware", zh: "Wi-Fi 已被硬件开关关闭", es: "El Wi-Fi está apagado con el interruptor físico", de: "Wi-Fi ist über den Hardwareschalter ausgeschaltet", fr: "Le Wi-Fi est désactivé par le commutateur matériel", tr: "Wi-Fi donanım anahtarıyla kapalı", tw: "Wi-Fi 已被硬體開關關閉").into()
        };
        rows.push(Row::Switch(label, radio_on, Op::Radio));
        for n in wifi::list().into_iter().take(12) {
            let note = wifi_note(&n);
            rows.push(Row::Wifi(n, note));
        }
        if wifi::DENIED.load(std::sync::atomic::Ordering::Relaxed) {
            rows.push(Row::Info(t!("Список сетей скрыт Windows", "Windows hides the networks", ja: "Windows がネットワークを非表示にしています", pt: "O Windows oculta as redes", zh: "Windows 隐藏了网络列表", es: "Windows oculta las redes", de: "Windows blendet die Netzwerke aus", fr: "Windows masque les réseaux", tr: "Windows ağları gizliyor", tw: "Windows 已隱藏網路清單").into(), t!("включите геолокацию для приложений", "turn on location for desktop apps", ja: "アプリの位置情報を有効にしてください", pt: "ative a localização para aplicativos", zh: "请为桌面应用开启定位", es: "activa la ubicación para las aplicaciones de escritorio", de: "Standort für Desktop-Apps aktivieren", fr: "activez la localisation pour les applications de bureau", tr: "masaüstü uygulamaları için konumu aç", tw: "請為桌面應用程式開啟位置權限").into()));
        }
        if radio.is_some_and(|r| r.0 && r.1) {
            rows.push(Row::Cycle(t!("Другая сеть…", "Other network…", ja: "その他のネットワーク…", pt: "Outra rede…", zh: "其他网络…", es: "Otra red…", de: "Anderes Netzwerk …", fr: "Autre réseau…", tr: "Diğer ağ…", tw: "其他網路…").into(), String::new, Op::Hidden));
        }
    }
    rows.push(Row::Header(t!("Мобильная точка доступа", "Mobile hotspot", ja: "モバイル ホットスポット", pt: "Hotspot móvel", zh: "移动热点", es: "Punto de acceso móvil", de: "Mobiler Hotspot", fr: "Point d’accès mobile", tr: "Mobil erişim noktası", tw: "行動熱點").into()));
    let hs = hotspot::state();
    let label = if hs.on.is_some() {
        t!("Раздавать интернет по Wi-Fi", "Share the internet over Wi-Fi", ja: "Wi-Fi でインターネットを共有", pt: "Compartilhar a internet por Wi-Fi", zh: "通过 Wi-Fi 共享网络", es: "Compartir internet por Wi-Fi", de: "Internet über Wi-Fi teilen", fr: "Partager la connexion Internet via le Wi-Fi", tr: "İnterneti Wi-Fi üzerinden paylaş", tw: "透過 Wi-Fi 分享網路")
    } else {
        t!("Точка доступа: нет подключения к интернету для раздачи", "Hotspot: no internet connection to share", ja: "ホットスポット: 共有できるインターネット接続がありません", pt: "Hotspot: sem conexão com a internet para compartilhar", zh: "移动热点：没有可共享的互联网连接", es: "Punto de acceso: no hay conexión a internet para compartir", de: "Hotspot: keine Internetverbindung zum Teilen", fr: "Point d’accès : aucune connexion Internet à partager", tr: "Erişim noktası: paylaşılacak internet bağlantısı yok", tw: "行動熱點：沒有可分享的網際網路連線")
    };
    rows.push(Row::Switch(label.into(), hot_on, Op::Hot));
    if hs.on.is_some() {
        rows.push(Row::Cycle(t!("Имя сети", "Network name", ja: "ネットワーク名", pt: "Nome da rede", zh: "网络名称", es: "Nombre de red", de: "Netzwerkname", fr: "Nom du réseau", tr: "Ağ adı", tw: "網路名稱").into(), hot_name, Op::HotName));
        rows.push(Row::Cycle(t!("Пароль сети", "Network password", ja: "ネットワーク パスワード", pt: "Senha da rede", zh: "网络密码", es: "Contraseña de red", de: "Netzwerkkennwort", fr: "Mot de passe du réseau", tr: "Ağ parolası", tw: "網路密碼").into(), hot_pass, Op::HotPass));
    }
    if !hs.note.is_empty() {
        rows.push(Row::Info(t!("Последняя ошибка", "Last error", ja: "最後のエラー", pt: "Último erro", zh: "上次错误", es: "Último error", de: "Letzter Fehler", fr: "Dernière erreur", tr: "Son hata", tw: "上次錯誤").into(), hs.note));
    }
    rows.push(Row::Header("VPN".into()));
    let vpns = ext::vpns();
    if vpns.is_empty() {
        rows.push(Row::Info(t!("VPN-подключения", "VPN connections", ja: "VPN 接続", pt: "Conexões VPN", zh: "VPN 连接", es: "Conexiones VPN", de: "VPN-Verbindungen", fr: "Connexions VPN", tr: "VPN bağlantıları", tw: "VPN 連線").into(), t!("не настроены", "none set up", ja: "未設定", pt: "nenhuma configurada", zh: "尚未设置", es: "ninguna configurada", de: "keine eingerichtet", fr: "aucune configuration", tr: "henüz ayarlanmamış", tw: "尚未設定").into()));
    }
    for v in vpns {
        let state = if v.on {
            t!("Подключено", "Connected", ja: "接続済み", pt: "Conectado", zh: "已连接", es: "Conectado", de: "Verbunden", fr: "Connecté", tr: "Bağlı", tw: "已連線")
        } else {
            t!("Отключено", "Disconnected", ja: "切断", pt: "Desconectado", zh: "已断开", es: "Desconectado", de: "Getrennt", fr: "Déconnecté", tr: "Bağlı değil", tw: "已中斷連線")
        };
        rows.push(Row::Item(v.name.clone(), state.into(), Cmd::Vpn(v)));
    }
    rows.push(Row::Header(
        t!("Прокси-сервер", "Proxy", ja: "プロキシ", pt: "Proxy", zh: "代理").into(),
    ));
    rows.push(toggle_row(t!("Использовать прокси-сервер", "Use a proxy server", ja: "プロキシ サーバーを使う", pt: "Usar um servidor proxy", zh: "使用代理服务器", es: "Usar un servidor proxy", de: "Proxyserver verwenden", fr: "Utiliser un serveur proxy", tr: "Proxy sunucusu kullan", tw: "使用 Proxy 伺服器"), ext::INET, "ProxyEnable", 1, 0));
    rows.push(Row::Cycle(t!("Адрес прокси-сервера", "Proxy address", ja: "プロキシ アドレス", pt: "Endereço do proxy", zh: "代理地址", es: "Dirección del proxy", de: "Proxyadresse", fr: "Adresse du proxy", tr: "Proxy adresi", tw: "Proxy 位址").into(), ext::proxy_text, Op::Proxy));
    rows.push(Row::Cycle(t!("Скрипт настройки (PAC)", "Setup script (PAC)", ja: "セットアップ スクリプト (PAC)", pt: "Script de configuração (PAC)", zh: "设置脚本 (PAC)", es: "Script de configuración (PAC)", de: "Konfigurationsskript (PAC)", fr: "Script de configuration (PAC)", tr: "Kurulum betiği (PAC)", tw: "設定指令碼 (PAC)").into(), ext::pac_text, Op::Pac));
    rows
}

fn toggle_row(
    label: &str,
    key: &'static str,
    name: &'static str,
    on_when: u32,
    default: u32,
) -> Row {
    Row::Toggle {
        label: label.into(),
        key,
        name,
        on_when,
        default,
    }
}

fn display_rows() -> Vec<Row> {
    let head = |s: &str| Row::Header(s.into());
    let mut rows = vec![head(
        t!("Дисплеи", "Displays", ja: "ディスプレイ", pt: "Telas", zh: "显示器", es: "Pantallas", de: "Bildschirme", fr: "Écrans", tr: "Ekranlar", tw: "顯示器", ko: "디스플레이"),
    )];
    if display::layout().len() > 1 {
        rows.extend((0..4).map(Row::Arrange));
    }
    rows.extend([
        Row::Cycle(t!("Дисплей", "Display", ja: "ディスプレイ", pt: "Tela", zh: "显示器", es: "Pantalla", de: "Bildschirm", fr: "Écran", tr: "Ekran", tw: "顯示器", ko: "디스플레이").into(), monitor_text, Op::Monitor),
        Row::Cycle(t!("Несколько экранов", "Multiple displays", ja: "複数のディスプレイ", pt: "Várias telas", zh: "多显示器", es: "Varias pantallas", de: "Mehrere Bildschirme", fr: "Écrans multiples", tr: "Birden çok ekran", tw: "多個顯示器", ko: "다중 디스플레이").into(), topo_text, Op::Topology),
        Row::Cycle(t!("Основной дисплей", "Main display", ja: "メイン ディスプレイ", pt: "Tela principal", zh: "主显示器", es: "Pantalla principal", de: "Hauptbildschirm", fr: "Écran principal", tr: "Ana ekran", tw: "主顯示器", ko: "기본 디스플레이").into(), primary_text, Op::Primary),
        head(t!("Выбранный дисплей", "Selected display", ja: "選択したディスプレイ", pt: "Tela selecionada", zh: "所选显示器", es: "Pantalla seleccionada", de: "Ausgewählter Bildschirm", fr: "Écran sélectionné", tr: "Seçili ekran", tw: "選取的顯示器", ko: "선택한 디스플레이")),
        Row::Cycle(t!("Разрешение", "Resolution", ja: "解像度", pt: "Resolução", zh: "分辨率", es: "Resolución", de: "Auflösung", fr: "Résolution", tr: "Çözünürlük", tw: "解析度", ko: "해상도").into(), res_text, Op::Res),
        Row::Cycle(t!("Частота обновления", "Refresh rate", ja: "リフレッシュ レート", pt: "Taxa de atualização", zh: "刷新率", es: "Frecuencia de actualización", de: "Bildwiederholrate", fr: "Fréquence de rafraîchissement", tr: "Yenileme hızı", tw: "重新整理率", ko: "새로 고침 빈도").into(), hz_text, Op::Hz),
        Row::Cycle(t!("Масштаб", "Scale", ja: "拡大縮小", pt: "Escala", zh: "缩放", es: "Escala", de: "Skalierung", fr: "Échelle", tr: "Ölçek", tw: "縮放比例", ko: "배율").into(), scale_text, Op::Scale),
        Row::Cycle(t!("Ориентация", "Orientation", ja: "向き", pt: "Orientação", zh: "方向", es: "Orientación", de: "Ausrichtung", tr: "Yön", tw: "顯示方向", ko: "화면 방향").into(), orient_text, Op::Orient),
        Row::Switch(t!("HDR", "HDR", ja: "HDR", pt: "HDR", zh: "HDR").into(), hdr_on, Op::Hdr),
        head(t!("Цвет", "Colour", ja: "色", pt: "Cor", zh: "颜色", es: "Color", de: "Farbe", fr: "Couleur", tr: "Renk", tw: "色彩", ko: "색상")),
        Row::Cycle(t!("Ночной свет", "Night light", ja: "夜間モード", pt: "Luz noturna", zh: "夜间模式", es: "Luz nocturna", de: "Nachtlicht", fr: "Éclairage nocturne", tr: "Gece ışığı", tw: "夜間光線", ko: "야간 모드").into(), ext::night_text, Op::Night),
    ]);
    rows
}

fn sound_rows() -> Vec<Row> {
    let head = |s: &str| Row::Header(s.into());
    let mut rows = vec![
        head(t!("Вывод", "Output", ja: "出力", pt: "Saída", zh: "输出", es: "Salida", de: "Ausgabe", fr: "Sortie", tr: "Çıkış", tw: "輸出", ko: "출력")),
        Row::Cycle(t!("Устройство вывода", "Output device", ja: "出力デバイス", pt: "Dispositivo de saída", zh: "输出设备", es: "Dispositivo de salida", de: "Ausgabegerät", fr: "Périphérique de sortie", tr: "Çıkış aygıtı", tw: "輸出裝置", ko: "출력 장치").into(), out_dev_text, Op::OutDev),
        Row::Slider(t!("Громкость", "Volume", ja: "音量", pt: "Volume", zh: "音量", es: "Volumen", de: "Lautstärke", tr: "Ses düzeyi", tw: "音量", ko: "볼륨").into(), audio::Src::Out),
        Row::Switch(t!("Без звука", "Mute", ja: "ミュート", pt: "Silenciar", zh: "静音", es: "Silenciar", de: "Stumm", fr: "Muet", tr: "Sessize al", tw: "靜音", ko: "음소거").into(), sound_muted, Op::Mute),
        head(t!("Ввод", "Input", ja: "入力", pt: "Entrada", zh: "输入", es: "Entrada", de: "Eingabe", fr: "Entrée", tr: "Giriş", tw: "輸入", ko: "입력")),
        Row::Cycle(t!("Устройство ввода", "Input device", ja: "入力デバイス", pt: "Dispositivo de entrada", zh: "输入设备", es: "Dispositivo de entrada", de: "Eingabegerät", fr: "Périphérique d’entrée", tr: "Giriş aygıtı", tw: "輸入裝置", ko: "입력 장치").into(), in_dev_text, Op::InDev),
        Row::Slider(t!("Микрофон", "Microphone", ja: "マイク", pt: "Microfone", zh: "麦克风", es: "Micrófono", de: "Mikrofon", tr: "Mikrofon", tw: "麥克風", ko: "마이크").into(), audio::Src::Mic),
        Row::Switch(t!("Микрофон выключен", "Microphone muted", ja: "マイクをミュート中", pt: "Microfone silenciado", zh: "麦克风已静音", es: "Micrófono silenciado", de: "Mikrofon stummgeschaltet", fr: "Microphone coupé", tr: "Mikrofon sessizde", tw: "麥克風已靜音", ko: "마이크 음소거").into(), mic_muted, Op::MicMute),
        head(t!("Громкость приложений", "Volume per app", ja: "アプリごとの音量", pt: "Volume por app", zh: "应用音量", es: "Volumen por aplicación", de: "Lautstärke pro App", fr: "Volume par application", tr: "Uygulama başına ses düzeyi", tw: "應用程式音量", ko: "앱별 볼륨")),
    ];
    let apps = audio::apps();
    if apps.is_empty() {
        rows.push(Row::Info(t!("Приложения со звуком", "Apps with sound", ja: "音を出しているアプリ", pt: "Apps com som", zh: "正在发声的应用", es: "Aplicaciones con sonido", de: "Apps mit Ton", fr: "Applications avec du son", tr: "Ses kullanan uygulamalar", tw: "正在播放音效的應用程式").into(), t!("сейчас нет", "none right now", ja: "現在なし", pt: "nenhum no momento", zh: "当前没有", es: "ninguna por ahora", de: "derzeit keine", fr: "aucune pour le moment", tr: "şu anda yok", tw: "目前無項目").into()));
    }
    rows.extend(
        apps.into_iter()
            .map(|(pid, name)| Row::Slider(name, audio::Src::App(pid))),
    );
    rows
}

fn power_rows() -> Vec<Row> {
    let head = |s: &str| Row::Header(s.into());
    let bin = ext::bin_bytes();
    [
        vec![
            head(t!("Питание", "Power", ja: "電源", pt: "Energia", zh: "电源", es: "Energía", de: "Energie", fr: "Alimentation", tr: "Güç", tw: "電源", ko: "전원")),
            Row::Cycle(t!("Батарея", "Battery", ja: "バッテリー", pt: "Bateria", zh: "电池", es: "Batería", de: "Akku", fr: "Batterie", tr: "Pil", tw: "電池", ko: "배터리").into(), power::battery_text, Op::Nop),
            Row::Cycle(t!("Схема питания", "Power plan", ja: "電源プラン", pt: "Plano de energia", zh: "电源计划", es: "Plan de energía", de: "Energiesparplan", fr: "Mode de gestion de l’alimentation", tr: "Güç planı", tw: "電源計畫", ko: "전원 관리 옵션").into(), power::plan_text, Op::Plan),
            Row::Cycle(t!("Отключать экран через", "Turn screen off after", ja: "ディスプレイの電源を切るまでの時間", pt: "Desligar a tela após", zh: "在此时间后关闭屏幕", es: "Apagar la pantalla después de", de: "Bildschirm ausschalten nach", fr: "Éteindre l’écran après", tr: "Ekranı şu süre sonra kapat", tw: "關閉螢幕時間", ko: "화면 끄기").into(), screen_text, Op::Screen),
            Row::Cycle(t!("Переходить в сон через", "Sleep after", ja: "スリープするまでの時間", pt: "Suspender após", zh: "在此时间后进入睡眠", es: "Suspender después de", de: "Energiesparmodus nach", fr: "Mise en veille après", tr: "Şu süre sonra uykuya geç", tw: "進入睡眠時間", ko: "절전 모드 전환").into(), sleep_text, Op::Sleep),
            head(t!("Хранилище", "Storage", ja: "ストレージ", pt: "Armazenamento", zh: "存储", es: "Almacenamiento", de: "Speicher", fr: "Stockage", tr: "Depolama", tw: "儲存空間")),
            toggle_row(t!("Контроль памяти (автоочистка)", "Storage Sense (auto cleanup)", ja: "ストレージ センサー (自動クリーンアップ)", pt: "Sensor de Armazenamento (limpeza automática)", zh: "存储感知（自动清理）", es: "Sensor de almacenamiento (limpieza automática)", de: "Speicheroptimierung (automatische Bereinigung)", fr: "Storage Sense (nettoyage automatique)", tr: "Akıllı Depolama (otomatik temizlik)", tw: "儲存空間感知器（自動清理）"), STORAGE_SENSE, "01", 1, 0),
        ],
        power::drives().into_iter().map(|(l, free, total)| Row::Info(tf!("Диск {}:", "Drive {}:", ja: "ドライブ {}:", pt: "Unidade {}:", zh: "驱动器 {}:", es: "Unidad {}:", de: "Laufwerk {}:", fr: "Lecteur {} :", tr: "Sürücü {}:", tw: "磁碟機 {}:", l), tf!("{} свободно из {}", "{} free of {}", ja: "{} 空き / {}", pt: "{} livres de {}", zh: "{} 可用，共 {}", es: "{} libres de {}", de: "{} frei von {}", fr: "{} libres sur {}", tr: "{} boş / {} toplam", tw: "可用 {}，共 {}", power::size(free), power::size(total)))).collect(),
        vec![
            head(t!("Очистка диска", "Disk cleanup", ja: "ディスク クリーンアップ", pt: "Limpeza de disco", zh: "磁盘清理", es: "Limpieza de disco", de: "Datenträgerbereinigung", fr: "Nettoyage de disque", tr: "Disk temizleme", tw: "磁碟清理")),
            Row::Item(t!("Временные файлы (старше суток)", "Temporary files (older than a day)", ja: "一時ファイル (1 日以上前)", pt: "Arquivos temporários (com mais de um dia)", zh: "临时文件（超过一天）", es: "Archivos temporales (de más de un día)", de: "Temporäre Dateien (älter als ein Tag)", fr: "Fichiers temporaires (de plus d’un jour)", tr: "Geçici dosyalar (bir günden eski)", tw: "暫存檔案（超過一天）").into(), ext::temp_text(), Cmd::CleanTemp),
            Row::Item(t!("Корзина", "Recycle Bin", ja: "ごみ箱", pt: "Lixeira", zh: "回收站", es: "Papelera de reciclaje", de: "Papierkorb", fr: "Corbeille", tr: "Geri Dönüşüm Kutusu", tw: "資源回收筒", ko: "휴지통").into(), if bin == 0 { t!("пуста", "empty", ja: "空", pt: "vazia", zh: "空", es: "vacía", de: "leer", fr: "vide", tr: "boş", tw: "空白").into() } else { power::size(bin) }, Cmd::EmptyBin),
        ],
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn bt_rows() -> Vec<Row> {
    let s = bt::state();
    let head = |x: &str| Row::Header(x.into());
    let label = if s.bt.is_some() {
        "Bluetooth".into()
    } else {
        t!("Bluetooth: адаптера нет", "Bluetooth: no adapter", ja: "Bluetooth: アダプターなし", pt: "Bluetooth: sem adaptador", zh: "蓝牙：没有适配器", es: "Bluetooth: no hay adaptador", de: "Bluetooth: kein Adapter", fr: "Bluetooth : aucun adaptateur", tr: "Bluetooth: bağdaştırıcı yok", tw: "藍牙：找不到介面卡").into()
    };
    let mut rows = vec![head("Bluetooth"), Row::Switch(label, bt_on, Op::Bt), Row::Switch(t!("Режим «в самолёте»", "Airplane mode", ja: "機内モード", pt: "Modo avião", zh: "飞行模式", es: "Modo avión", de: "Flugzeugmodus", fr: "Mode avion", tr: "Uçak modu", tw: "飛航模式").into(), air_on, Op::Air)];
    if s.bt == Some(true) {
        rows.push(head(t!("Сопряжённые устройства", "Paired devices", ja: "ペアリング済みデバイス", pt: "Dispositivos pareados", zh: "已配对设备", es: "Dispositivos emparejados", de: "Gekoppelte Geräte", fr: "Appareils associés", tr: "Eşleştirilmiş aygıtlar", tw: "已配對裝置")));
        if s.paired.is_empty() {
            rows.push(Row::Info(t!("Устройства", "Devices", ja: "デバイス", pt: "Dispositivos", zh: "设备", es: "Dispositivos", de: "Geräte", fr: "Appareils", tr: "Aygıtlar", tw: "裝置").into(), t!("нет", "none", ja: "なし", pt: "nenhum", zh: "无", es: "ninguno", de: "keine", fr: "aucun", tr: "yok", tw: "無").into()));
        }
        for d in &s.paired {
            let st = if d.connected {
                t!("Подключено", "Connected", ja: "接続済み", pt: "Conectado", zh: "已连接", es: "Conectado", de: "Verbunden", fr: "Connecté", tr: "Bağlı", tw: "已連線")
            } else {
                t!("Сопряжено", "Paired", ja: "ペアリング済み", pt: "Pareado", zh: "已配对", es: "Emparejado", de: "Gekoppelt", fr: "Associé", tr: "Eşleştirildi", tw: "已配對")
            };
            rows.push(Row::Item(
                d.name.clone(),
                st.into(),
                Cmd::BtUnpair(d.id.clone()),
            ));
        }
        rows.push(head(t!("Устройства поблизости", "Nearby devices", ja: "近くのデバイス", pt: "Dispositivos próximos", zh: "附近的设备", es: "Dispositivos cercanos", de: "Geräte in der Nähe", fr: "Appareils à proximité", tr: "Yakındaki aygıtlar", tw: "附近的裝置")));
        rows.push(Row::Item(t!("Найти устройства", "Find devices", ja: "デバイスを検索", pt: "Procurar dispositivos", zh: "查找设备", es: "Buscar dispositivos", de: "Geräte suchen", fr: "Rechercher des appareils", tr: "Aygıtları bul", tw: "尋找裝置").into(), if s.scanning { t!("поиск…", "searching…", ja: "検索中…", pt: "procurando…", zh: "正在搜索…", es: "buscando…", de: "Suche läuft …", fr: "recherche…", tr: "aranıyor…", tw: "正在搜尋…").into() } else { String::new() }, Cmd::BtScan));
        for d in s
            .nearby
            .iter()
            .filter(|d| !s.paired.iter().any(|p| p.id == d.id))
        {
            rows.push(Row::Item(d.name.clone(), t!("Сопрячь", "Pair", ja: "ペアリング", pt: "Parear", zh: "配对", es: "Emparejar", de: "Koppeln", fr: "Associer", tr: "Eşleştir", tw: "配對").into(), Cmd::BtPair(d.id.clone())));
        }
        // Explorer's tray icon for this is gone without Explorer (#341)
        rows.push(head(t!("Передача файлов", "File transfer", ja: "ファイル転送", pt: "Transferência de arquivos", zh: "文件传输", es: "Transferencia de archivos", de: "Dateiübertragung", fr: "Transfert de fichiers", tr: "Dosya aktarımı", tw: "檔案傳輸")));
        rows.push(Row::Item(t!("Отправить файлы", "Send files", ja: "ファイルを送信", pt: "Enviar arquivos", zh: "发送文件", es: "Enviar archivos", de: "Dateien senden", fr: "Envoyer des fichiers", tr: "Dosya gönder", tw: "傳送檔案").into(), String::new(), Cmd::BtFiles("-send")));
        rows.push(Row::Item(t!("Получить файлы", "Receive files", ja: "ファイルを受信", pt: "Receber arquivos", zh: "接收文件", es: "Recibir archivos", de: "Dateien empfangen", fr: "Recevoir des fichiers", tr: "Dosya al", tw: "接收檔案").into(), String::new(), Cmd::BtFiles("-receive")));
    }
    rows
}

static BY_DATE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Version, size and install date, whatever of them the program registered (#357).
fn app_info(a: &ext::App) -> String {
    let size = if a.kb == 0 {
        String::new()
    } else {
        format!("{:.1} MB", a.kb as f64 / 1024.0)
    };
    let d = &a.date;
    let date = if d.len() == 8 && d.bytes().all(|c| c.is_ascii_digit()) {
        format!(
            "{}-{}-{}",
            d.get(..4).unwrap_or(""),
            d.get(4..6).unwrap_or(""),
            d.get(6..).unwrap_or("")
        )
    } else {
        String::new()
    };
    [a.version.clone(), size, date]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

fn apps_rows(list: &[ext::App]) -> Vec<Row> {
    let mut rows = vec![Row::Header(
        tf!("Установленные программы: {}", "Installed programs: {}", ja: "インストール済みのプログラム: {}", pt: "Programas instalados: {}", zh: "已安装程序：{}", es: "Programas instalados: {}", de: "Installierte Programme: {}", fr: "Programmes installés : {}", tr: "Kurulu programlar: {}", tw: "已安裝程式：{}", list.len()),
    )];
    let by_date = BY_DATE.load(std::sync::atomic::Ordering::Relaxed);
    let order = if by_date {
        t!("по дате установки", "install date", ja: "インストール日", pt: "data de instalação", zh: "安装日期", es: "fecha de instalación", de: "nach Installationsdatum", fr: "date d’installation", tr: "kurulum tarihi", tw: "安裝日期")
    } else {
        t!("по имени", "name", ja: "名前", pt: "nome", zh: "名称", es: "nombre", de: "nach Name", fr: "nom", tr: "ad", tw: "名稱")
    };
    rows.push(Row::Item(t!("Сортировка", "Sort by", ja: "並べ替え", pt: "Classificar por", zh: "排序方式", es: "Ordenar por", de: "Sortieren nach", fr: "Trier par", tr: "Sırala", tw: "排序方式").into(), order.into(), Cmd::AppsSort));
    let mut list: Vec<&ext::App> = list.iter().collect();
    if by_date {
        list.sort_by(|a, b| b.date.cmp(&a.date)); // newest first, undated last
    }
    rows.extend(list.into_iter().take(400).map(|a| {
        Row::Item(
            a.name.clone(),
            app_info(a),
            Cmd::Uninstall(a.uninstall.clone()),
        )
    }));
    rows
}

fn wu_rows() -> Vec<Row> {
    let s = wu::state();
    let found = s.found.clone().unwrap_or_default();
    let status = match (&s.busy, &s.found) {
        (Some(b), _) => b.clone(),
        (_, None) => t!("Ещё не проверялось", "Not checked yet", ja: "まだ確認していません", pt: "Ainda não verificado", zh: "尚未检查", es: "Aún sin comprobar", de: "Noch nicht geprüft", fr: "Pas encore vérifié", tr: "Henüz kontrol edilmedi", tw: "尚未檢查").into(),
        (_, Some(_)) if wu::available(&found) == 0 => t!("Всё установлено", "Up to date", ja: "最新の状態です", pt: "Atualizado", zh: "已是最新", es: "Al día", de: "Auf dem neuesten Stand", fr: "À jour", tr: "Güncel", tw: "已是最新狀態").into(),
        (_, Some(_)) => tf!("Доступно обновлений: {}", "Updates available: {}", ja: "利用可能な更新プログラム: {}", pt: "Atualizações disponíveis: {}", zh: "可用更新：{}", es: "Actualizaciones disponibles: {}", de: "Verfügbare Updates: {}", fr: "Mises à jour disponibles : {}", tr: "Mevcut güncellemeler: {}", tw: "有可用更新：{}", wu::available(&found)),
    };
    let mut rows = vec![Row::Header(t!("Центр обновления Windows", "Windows Update", ja: "Windows Update", pt: "Windows Update", zh: "Windows 更新").into()), Row::Info(t!("Состояние", "Status", ja: "状態", pt: "Status", zh: "状态", es: "Estado", fr: "État", tr: "Durum", tw: "狀態").into(), status)];
    if !s.note.is_empty() {
        rows.push(Row::Info(t!("Результат", "Result", ja: "結果", pt: "Resultado", zh: "结果", es: "Resultado", de: "Ergebnis", fr: "Résultat", tr: "Sonuç", tw: "結果").into(), s.note.clone()));
    }
    for f in found.iter().filter(|f| !f.optional).take(30) {
        rows.push(Row::Info(t!("Обновление", "Update", ja: "更新", pt: "Atualizar", zh: "更新", es: "Actualizar", fr: "Mettre à jour", tr: "Güncelle", tw: "更新").into(), f.title.clone()));
    }
    let idle = s.busy.is_none();
    if idle {
        rows.push(Row::Item(t!("Проверить наличие обновлений", "Check for updates", ja: "更新プログラムのチェック", pt: "Verificar atualizações", zh: "检查更新", es: "Buscar actualizaciones", de: "Nach Updates suchen", fr: "Rechercher des mises à jour", tr: "Güncellemeleri denetle", tw: "檢查更新").into(), String::new(), Cmd::Check));
        if wu::available(&found) > 0 {
            rows.push(Row::Item(t!("Скачать и установить", "Download and install", ja: "ダウンロードしてインストール", pt: "Baixar e instalar", zh: "下载并安装", es: "Descargar e instalar", de: "Herunterladen und installieren", fr: "Télécharger et installer", tr: "İndir ve yükle", tw: "下載並安裝").into(), t!("нужны права администратора", "needs administrator rights", ja: "管理者権限が必要です", pt: "requer direitos de administrador", zh: "需要管理员权限", es: "necesita permisos de administrador", de: "erfordert Administratorrechte", fr: "droits d’administrateur requis", tr: "yönetici izni gerekiyor", tw: "需要系統管理員權限").into(), Cmd::Install));
        }
    }
    // the optional ones, as the Settings app's "Optional updates": nothing is picked until the user picks it
    let group = |driver: bool| {
        found
            .iter()
            .filter(move |f| f.optional && f.driver == driver)
    };
    for (driver, name) in [
        (
            true,
            t!("Обновления драйверов", "Driver updates", ja: "ドライバー更新プログラム", pt: "Atualizações de driver", zh: "驱动程序更新"),
        ),
        (
            false,
            t!("Другие обновления", "Other updates", ja: "その他の更新プログラム", pt: "Outras atualizações", zh: "其他更新"),
        ),
    ] {
        let n = group(driver).count();
        if n > 0 {
            rows.push(Row::Header(format!("{name} ({n})")));
            rows.extend(
                group(driver).take(30).map(|f| {
                    Row::Optional(f.id.clone(), f.title.clone(), s.picked.contains(&f.id))
                }),
            );
        }
    }
    if idle && found.iter().any(|f| f.optional) {
        let picked = s.picked.len();
        let label = t!("Установить выбранные", "Install selected", ja: "選択した項目をインストール", pt: "Instalar selecionadas", zh: "安装所选更新");
        rows.push(if picked == 0 {
            Row::Info(label.into(), t!("отметьте нужные обновления", "select the updates you want", ja: "インストールする更新プログラムを選択してください", pt: "selecione as atualizações desejadas", zh: "选择要安装的更新").into())
        } else {
            Row::Item(label.into(), tf!("выбрано: {}", "selected: {}", ja: "選択: {}", pt: "selecionadas: {}", zh: "已选择：{}", picked), Cmd::InstallPicked)
        });
    }
    rows
}

fn menu_rows() -> Vec<Row> {
    let list = menu::entries();
    let mut rows = vec![
        Row::Header(t!("Пункты программ в меню правой кнопки", "What programs add to the right-click menu", ja: "プログラムが右クリック メニューに追加する項目", pt: "O que os programas adicionam ao menu do botão direito", zh: "程序添加到右键菜单的项目", es: "Lo que los programas añaden al menú contextual", de: "Was Programme zum Rechtsklick-Menü hinzufügen", fr: "Quels programmes ajoutent des éléments au menu contextuel", tr: "Programların sağ tık menüsüne ekledikleri", tw: "程式新增至右鍵選單的項目").into()),
        Row::Info(t!("Когда подействует", "Takes effect", ja: "反映されるタイミング", pt: "Quando vale", zh: "生效时间", es: "Se aplica", de: "Wirksam", fr: "Prise en compte", tr: "Şu zaman uygulanır", tw: "生效時機").into(), t!("после перезапуска проводника или входа", "after the file manager restarts or you sign in again", ja: "ファイル マネージャーの再起動か再サインイン後", pt: "após reiniciar o gerenciador de arquivos ou entrar de novo", zh: "重启文件管理器或重新登录后", es: "cuando se reinicia el administrador de archivos o vuelves a iniciar sesión", de: "nach einem Neustart des Dateimanagers oder erneuter Anmeldung", fr: "après le redémarrage du gestionnaire de fichiers ou une nouvelle ouverture de session", tr: "dosya yöneticisi yeniden başlayınca veya tekrar oturum açınca", tw: "重新啟動檔案管理器或重新登入後").into()),
    ];
    rows.extend(list.into_iter().map(Row::Menu));
    rows
}

/// The rows of the pages that change by themselves; the others are built once.
fn dynamic(
    page: usize,
    apps: &mut Option<Vec<ext::App>>,
    journal: Option<&Journal<Win32Backend>>,
) -> Option<Vec<Row>> {
    use winrust_common::tweaks::{INSTALL_TWEAKS, SPEED_TWEAKS};
    match page {
        0 => Some(display_rows()),
        1 => Some(sound_rows()),
        2 => Some(power_rows()),
        NET_PAGE => Some(network_rows()),
        BT_PAGE => Some(bt_rows()),
        APPS_PAGE => Some(apps_rows(apps.get_or_insert_with(ext::programs))),
        WU_PAGE => Some(wu_rows()),
        MENU_PAGE => Some(menu_rows()),
        TWEAKS_PAGE => {
            let head = |s: &str| Row::Header(s.into());
            let mut rows = vec![head(
                t!("Быстродействие", "Speed", ja: "速さ", pt: "Desempenho", zh: "性能", es: "Rendimiento", de: "Geschwindigkeit", fr: "Performance", tr: "Hız", tw: "效能", ko: "속도"),
            )];
            rows.extend(
                SPEED_TWEAKS
                    .iter()
                    .map(|spec| Row::Tweak(state_of(journal, spec), spec)),
            );
            rows.push(head(t!("Установка", "Installation", ja: "インストール", pt: "Instalação", zh: "安装", es: "Instalación", de: "Installation", fr: "Installation", tr: "Kurulum", tw: "安裝", ko: "설치")));
            rows.extend(
                INSTALL_TWEAKS
                    .iter()
                    .map(|spec| Row::Tweak(state_of(journal, spec), spec)),
            );
            if journal.is_none() {
                rows.push(Row::Info(
                    t!("Журнал твиков недоступен", "The tweaks journal is unavailable", ja: "調整ジャーナルを利用できません", pt: "O diário de ajustes está indisponível", zh: "调整日志不可用", es: "El diario de ajustes no está disponible", de: "Das Optimierungs-Journal ist nicht verfügbar", fr: "Le journal des réglages est indisponible", tr: "Ayarlama günlüğü kullanılamıyor", tw: "調整日誌無法使用", ko: "조정 저널을 사용할 수 없음").into(),
                    String::new(),
                ));
            }
            Some(rows)
        }
        _ => None,
    }
}

/// The tweak's switch state (None: the journal is unavailable, the row draws disabled).
fn state_of(
    journal: Option<&Journal<Win32Backend>>,
    spec: &winrust_common::tweaks::TweakSpec,
) -> Option<bool> {
    journal.and_then(|j| j.is_applied(spec).ok())
}

fn pages() -> Vec<Page> {
    let reg = |n: &str| {
        wapi::reg_get_sz(RegRoot::Hklm, NT, n)
            .ok()
            .flatten()
            .unwrap_or_default()
    };
    let build: u32 = reg("CurrentBuild").parse().unwrap_or(0);
    let mut mem: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    mem.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    let ram = if unsafe { GlobalMemoryStatusEx(&mut mem) } != 0 {
        gb(mem.ullTotalPhys)
    } else {
        "?".into()
    };
    let head = |s: &str| Row::Header(s.into());
    vec![
        Page { title: t!("Экран", "Display", ja: "ディスプレイ", pt: "Tela", zh: "显示器", es: "Pantalla", de: "Bildschirm", fr: "Écran", tr: "Ekran", tw: "顯示器", ko: "디스플레이").into(), rows: display_rows() },
        Page { title: t!("Звук", "Sound", ja: "サウンド", pt: "Som", zh: "声音", es: "Sonido", fr: "Son", tr: "Ses", tw: "音效", ko: "소리").into(), rows: sound_rows() },
        Page { title: t!("Питание и диски", "Power & storage", ja: "電源とストレージ", pt: "Energia e armazenamento", zh: "电源和存储", es: "Energía y almacenamiento", de: "Energie und Speicher", fr: "Alimentation et stockage", tr: "Güç ve depolama", tw: "電源與儲存空間", ko: "전원 및 저장소").into(), rows: power_rows() },
        Page { title: t!("Сеть", "Network", ja: "ネットワーク", pt: "Rede", zh: "网络", es: "Red", de: "Netzwerk", fr: "Réseau", tr: "Ağ", tw: "網路", ko: "네트워크").into(), rows: network_rows() },
        Page { title: "Bluetooth".into(), rows: bt_rows() },
        Page { title: t!("Приложения", "Apps", ja: "アプリ", pt: "Apps", zh: "应用", es: "Aplicaciones", fr: "Applications", tr: "Uygulamalar", tw: "應用程式", ko: "앱").into(), rows: vec![] }, // read when the page opens
        Page { title: t!("Центр обновления", "Windows Update", ja: "Windows Update", pt: "Windows Update", zh: "Windows 更新", ko: "Windows 업데이트").into(), rows: wu_rows() },
        Page {
            title: t!("Персонализация", "Personalization", ja: "個人用設定", pt: "Personalização", zh: "个性化", es: "Personalización", de: "Personalisierung", fr: "Personnalisation", tr: "Kişiselleştirme", tw: "個人化", ko: "개인 설정").into(),
            rows: vec![
                Row::Cycle(t!("Язык интерфейса", "Interface language", ja: "表示言語", pt: "Idioma da interface", zh: "界面语言", es: "Idioma de la interfaz", de: "Sprache der Oberfläche", fr: "Langue de l’interface", tr: "Arayüz dili", tw: "介面語言", ko: "인터페이스 언어").into(), lang_text, Op::UiLang),
                Row::Cycle(t!("Тема оформления", "App theme", ja: "アプリのテーマ", pt: "Tema do aplicativo", zh: "应用主题", es: "Tema de la aplicación", de: "Design der App", fr: "Thème de l’application", tr: "Uygulama teması", tw: "應用程式主題", ko: "앱 테마").into(), theme_text, Op::AppTheme),
                head(t!("Фон рабочего стола", "Desktop background", ja: "デスクトップの背景", pt: "Plano de fundo", zh: "桌面背景", es: "Fondo de escritorio", de: "Desktophintergrund", fr: "Arrière-plan du bureau", tr: "Masaüstü arka planı", tw: "桌面背景", ko: "바탕 화면 배경")),
                Row::Item(t!("Выбрать картинку…", "Choose a picture…", ja: "画像を選択…", pt: "Escolher imagem…", zh: "选择图片…", es: "Elegir una imagen…", de: "Bild auswählen …", fr: "Choisir une image…", tr: "Bir resim seç…", tw: "選擇圖片…", ko: "사진 선택…").into(), sys::wallpaper_name(), Cmd::Wallpaper),
                head(t!("Оформление", "Appearance", ja: "外観", pt: "Aparência", zh: "外观", es: "Apariencia", de: "Darstellung", fr: "Apparence", tr: "Görünüm", tw: "外觀", ko: "모양")),
                toggle_row(t!("Тёмная тема для приложений", "Dark theme for apps", ja: "アプリのダーク テーマ", pt: "Tema escuro para apps", zh: "应用深色主题", es: "Tema oscuro para las aplicaciones", de: "Dunkles Design für Apps", fr: "Thème sombre pour les applications", tr: "Uygulamalar için koyu tema", tw: "應用程式深色主題", ko: "앱에 어두운 테마 사용"), PERSONALIZE, "AppsUseLightTheme", 0, 1),
                toggle_row(t!("Тёмная тема для системы", "Dark theme for the system", ja: "システムのダーク テーマ", pt: "Tema escuro para o sistema", zh: "系统深色主题", es: "Tema oscuro para el sistema", de: "Dunkles Design für das System", fr: "Thème sombre pour le système", tr: "Sistem için koyu tema", tw: "系統深色主題", ko: "시스템에 어두운 테마 사용"), PERSONALIZE, "SystemUsesLightTheme", 0, 1),
                toggle_row(t!("Эффекты прозрачности", "Transparency effects", ja: "透明効果", pt: "Efeitos de transparência", zh: "透明效果", es: "Efectos de transparencia", de: "Transparenzeffekte", fr: "Effets de transparence", tr: "Saydamlık efektleri", tw: "透明效果", ko: "투명 효과"), PERSONALIZE, "EnableTransparency", 1, 1),
                toggle_row(t!("Акцентный цвет на заголовках окон", "Accent color on title bars", ja: "タイトル バーにアクセント カラーを表示", pt: "Cor de destaque nas barras de título", zh: "标题栏上的强调色", es: "Color de énfasis en las barras de título", de: "Akzentfarbe auf Titelleisten", fr: "Couleur d’accentuation des barres de titre", tr: "Başlık çubuklarında vurgu rengi", tw: "標題列上的輔色"), r"Software\Microsoft\Windows\DWM", "ColorPrevalence", 1, 0),
            ],
        },
        Page { title: t!("Меню правой кнопки", "Right-click menu", ja: "右クリック メニュー", pt: "Menu do botão direito", zh: "右键菜单", es: "Menú contextual", de: "Kontextmenü", fr: "Menu contextuel", tr: "Sağ tık menüsü", tw: "右鍵選單", ko: "마우스 오른쪽 버튼 메뉴").into(), rows: menu_rows() },
        Page {
            title: t!("Система", "System", ja: "システム", pt: "Sistema", zh: "系统", es: "Sistema", de: "System", fr: "Système", tr: "Sistem", tw: "系統", ko: "시스템").into(),
            rows: vec![], // read when the page opens
        },
        Page {
            title: t!("О системе", "About", ja: "バージョン情報", pt: "Sobre", zh: "关于", es: "Acerca de", de: "Info", fr: "À propos", tr: "Hakkında", tw: "關於", ko: "정보").into(),
            rows: vec![
                head(t!("Устройство", "Device", ja: "デバイス", pt: "Dispositivo", zh: "设备", es: "Dispositivo", de: "Gerät", fr: "Appareil", tr: "Aygıt", tw: "裝置")),
                Row::Info(t!("Имя компьютера", "Computer name", ja: "コンピューター名", pt: "Nome do computador", zh: "计算机名", es: "Nombre del equipo", de: "Computername", fr: "Nom de l’ordinateur", tr: "Bilgisayar adı", tw: "電腦名稱").into(), std::env::var("COMPUTERNAME").unwrap_or_default()),
                Row::Info(t!("Оперативная память", "Memory", ja: "メモリ", pt: "Memória", zh: "内存", es: "Memoria", de: "Arbeitsspeicher", fr: "Mémoire", tr: "Bellek", tw: "記憶體").into(), ram),
                head("Windows"),
                Row::Info(t!("Выпуск", "Edition", ja: "エディション", pt: "Edição", zh: "发行版", es: "Edición", fr: "Édition", tr: "Sürüm", tw: "發行版本").into(), os_name(&reg("ProductName"), build)),
                Row::Info(t!("Версия", "Version", ja: "バージョン", pt: "Versão", zh: "版本", es: "Versión", tr: "Versiyon", tw: "版本").into(), reg("DisplayVersion")),
                Row::Info(t!("Сборка", "Build", ja: "ビルド", pt: "Compilação", zh: "内部版本", es: "Compilación", fr: "Numéro de build", tr: "Derleme", tw: "組建").into(), reg("CurrentBuild")),
                head("WinRust"),
                Row::Info(t!("Версия", "Version", ja: "バージョン", pt: "Versão", zh: "版本", es: "Versión", tr: "Versiyon", tw: "版本").into(), winrust_version()),
                Row::Switch(t!("Автообновление", "Auto-update", ja: "自動更新", pt: "Atualização automática", zh: "自动更新").into(), winrust_autoupdate_on, Op::WinRustAutoUpdate),
            ],
        },
    ]
}

fn winrust_home() -> std::path::PathBuf {
    std::path::PathBuf::from(
        std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into()),
    )
    .join("WinRust")
}

fn winrust_version() -> String {
    if let Ok(v) = std::fs::read_to_string(winrust_home().join("version.txt")) {
        let v = v.trim();
        if !v.is_empty() {
            return v.to_string();
        }
    }
    if let Some(v) = wapi::reg_get_sz(RegRoot::Hklm, WINRUST_ARP, "DisplayVersion")
        .ok()
        .flatten()
    {
        let v = v.trim();
        if !v.is_empty() {
            return if v.starts_with('v') {
                v.to_string()
            } else {
                format!("v{v}")
            };
        }
    }
    "-".into()
}

fn winrust_autoupdate_on() -> Option<bool> {
    winrust_home().join("WinRust.exe").is_file().then(|| {
        wapi::reg_get_dword(RegRoot::Hklm, WINRUST_ARP, "AutoUpdate")
            .ok()
            .flatten()
            != Some(0)
    })
}

fn set_winrust_autoupdate(on: bool) {
    let exe = winrust_home().join("WinRust.exe");
    if !exe.is_file() {
        return;
    }
    std::thread::spawn(move || {
        use windows_sys::Win32::{
            System::Threading::{INFINITE, WaitForSingleObject},
            UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW},
        };
        let verb = wide("runas");
        let file = wide(&exe.to_string_lossy());
        let args = wide(if on {
            "autoupdate on"
        } else {
            "autoupdate off"
        });
        let mut sei: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
        sei.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        sei.fMask = SEE_MASK_NOCLOSEPROCESS;
        sei.lpVerb = verb.as_ptr();
        sei.lpFile = file.as_ptr();
        sei.lpParameters = args.as_ptr();
        sei.nShow = SW_HIDE;
        if unsafe { ShellExecuteExW(&mut sei) } != 0 && !sei.hProcess.is_null() {
            unsafe {
                WaitForSingleObject(sei.hProcess, INFINITE);
                CloseHandle(sei.hProcess);
            }
        }
        ping();
    });
}

// __PART2__
unsafe fn finish_confirm(hwnd: HWND, keep: bool) {
    unsafe {
        KillTimer(hwnd, 1);
        APP.with_borrow_mut(|a| a.pending = 0);
        match (keep, display::current()) {
            (true, Some(m)) => {
                display::apply(m, true);
            }
            _ => display::revert(),
        }
        InvalidateRect(hwnd, null(), 0);
    }
}

/// The rows that act on a click (the others open a list, see `choose`).
unsafe fn display_or_mute(_hwnd: HWND, op: Op) {
    match op {
        Op::Mute => audio::set_mute(false, !audio::muted(false).unwrap_or(false)),
        Op::MicMute => audio::set_mute(true, !audio::muted(true).unwrap_or(false)),
        Op::Primary => drop(display::make_primary()),
        Op::Hdr => {
            if let Some(on) = display::hdr() {
                display::set_hdr(!on);
            }
        }
        Op::Bt => {
            if let Some(on) = bt::state().bt {
                bt::set_bluetooth(!on, ping);
            }
        }
        Op::Air => {
            if let Some(on) = bt::state().air {
                bt::set_airplane(!on, ping);
            }
        }
        Op::Hot => {
            if let Some(on) = hotspot::state().on {
                hotspot::set(!on, ping);
            }
        }
        Op::HotName => unsafe { open_prompt(_hwnd, Prompt::HotName) },
        Op::HotPass => unsafe { open_prompt(_hwnd, Prompt::HotPass) },
        Op::Proxy => unsafe { open_prompt(_hwnd, Prompt::Proxy(false)) },
        Op::Pac => unsafe { open_prompt(_hwnd, Prompt::Proxy(true)) },
        Op::WinRustAutoUpdate => {
            if let Some(on) = winrust_autoupdate_on() {
                set_winrust_autoupdate(!on);
            }
        }
        _ => {}
    }
}
static MAIN: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
const WM_NOTE: u32 = 0x8000 + 3; // WM_APP + 3: lParam is a Box<String> for the bottom bar
const WM_REFRESH: u32 = 0x8000 + 4; // WM_APP + 4: a thread finished, read the page again

/// Asks the window (from any thread) to read the page again.
fn ping() {
    unsafe {
        PostMessageW(
            MAIN.load(std::sync::atomic::Ordering::Relaxed) as HWND,
            WM_REFRESH,
            0,
            0,
        )
    };
}

/// Shows `s` in the bottom bar and reads the page again (from any thread).
fn note(s: String) {
    let b = Box::into_raw(Box::new(s));
    if unsafe {
        PostMessageW(
            MAIN.load(std::sync::atomic::Ordering::Relaxed) as HWND,
            WM_NOTE,
            0,
            b as isize,
        )
    } == 0
    {
        drop(unsafe { Box::from_raw(b) });
    }
}

/// Reads the rows of the page on screen again (not while a list is open or something is being dragged). The rows are read
/// outside the borrow of the state: the Win32/COM calls that read them can run the window procedure (STA message pumping).
unsafe fn refresh_page(hwnd: HWND) {
    let (page, busy, mut apps, journal) = APP.with_borrow_mut(|a| {
        if a.journal.is_none() {
            a.journal = Journal::open_default().ok(); // retried whenever a page refreshes
        }
        (
            a.page,
            a.pick.is_some() || a.drag.is_some() || a.arr.is_some(),
            a.apps.take(),
            a.journal.take(),
        )
    });
    let (rows, layout) = if busy {
        (None, None)
    } else {
        (
            dynamic(page, &mut apps, journal.as_ref()),
            (page == 0).then(display::layout),
        )
    };
    APP.with_borrow_mut(|a| {
        a.journal = journal;
        a.apps = apps;
        if let Some(l) = layout {
            a.layout = l;
        }
        if let Some(rows) = rows {
            if let Some(p) = a.pages.get_mut(page) {
                p.rows = rows;
            }
            a.list
                .set_count(a.pages.get(page).map_or(0, |p| p.rows.len()));
        }
    });
    invalidate(hwnd);
}

/// Opens page `i` (the pages that change by themselves are read fresh).
unsafe fn goto(hwnd: HWND, i: usize) {
    unsafe {
        APP.with_borrow_mut(|a| {
            a.close_prompt();
            (a.pick, a.armed) = (None, None);
            a.page = i;
            if i == APPS_PAGE {
                a.apps = None; // read the programs again
            }
        });
        match i {
            NET_PAGE => {
                wifi::scan();
                hotspot::refresh(ping);
            }
            BT_PAGE => bt::refresh(ping),
            2 if ext::TEMP_BYTES.load(std::sync::atomic::Ordering::Relaxed) == u64::MAX => {
                ext::measure_temp(ping);
            }
            _ => {}
        }
        refresh_page(hwnd);
    }
}

fn once_more(label: &str) -> bool {
    APP.with_borrow_mut(|a| {
        let again = a.armed.as_deref() == Some(label);
        a.armed = if again { None } else { Some(label.to_string()) };
        again
    })
}

/// What a click on an `Item` row does.
unsafe fn run_cmd(hwnd: HWND, label: &str, cmd: Cmd) {
    unsafe {
        let say = |m: String| APP.with_borrow_mut(|a| a.msg = Some(m));
        match cmd {
            // destructive ones need a second click on the same row
            Cmd::Uninstall(c) => {
                if once_more(label) {
                    say(if ext::uninstall(&c) {
                        tf!("Запущено удаление «{}»", "Uninstalling \"{}\"", ja: "「{}」をアンインストールしています", pt: "Desinstalando \"{}\"", zh: "正在卸载“{}”", es: "Desinstalando «{}»", de: "„{}“ wird deinstalliert", fr: "Désinstallation de « {} »", tr: "\"{}\" kaldırılıyor", tw: "正在解除安裝「{}」", label)
                    } else {
                        tf!("Не удалось запустить удаление «{}»", "Could not start uninstalling \"{}\"", ja: "「{}」のアンインストールを開始できませんでした", pt: "Não foi possível iniciar a desinstalação de \"{}\"", zh: "无法开始卸载“{}”", es: "No se pudo iniciar la desinstalación de «{}»", de: "Deinstallation von „{}“ konnte nicht gestartet werden", fr: "Impossible de démarrer la désinstallation de « {} »", tr: "\"{}\" kaldırma işlemi başlatılamadı", tw: "無法開始解除安裝「{}」", label)
                    });
                }
            }
            Cmd::BtUnpair(id) => {
                if once_more(label) {
                    bt::unpair(id, ping);
                }
            }
            c => {
                APP.with_borrow_mut(|a| a.armed = None);
                match c {
                    Cmd::Vpn(v) => {
                        let name = v.name.clone();
                        if v.on {
                            std::thread::spawn(move || {
                                ext::hang_up(&name);
                                note(
                                    tf!("VPN «{}» отключён", "VPN \"{}\" disconnected", ja: "VPN「{}」を切断しました", pt: "VPN \"{}\" desconectada", zh: "VPN“{}”已断开", es: "VPN «{}» desconectada", de: "VPN „{}“ getrennt", fr: "VPN « {} » déconnecté", tr: "VPN \"{}\" bağlantısı kesildi", tw: "VPN「{}」已中斷連線", name),
                                );
                            });
                        } else {
                            say(
                                tf!("Подключение к «{}»…", "Connecting to \"{}\"…", ja: "「{}」に接続中…", pt: "Conectando a \"{}\"…", zh: "正在连接“{}”…", es: "Conectando a «{}»…", de: "Verbindung mit „{}“ wird hergestellt …", fr: "Connexion à « {} »…", tr: "\"{}\" ağına bağlanılıyor…", tw: "正在連線至「{}”…", name),
                            );
                            std::thread::spawn(move || {
                                note(ext::dial(&name, v.pbk.as_deref()).map_or_else(|e| e, |_| tf!("VPN «{}» подключён", "VPN \"{}\" connected", ja: "VPN「{}」に接続しました", pt: "VPN \"{}\" conectada", zh: "VPN“{}”已连接", es: "VPN «{}» conectada", de: "VPN „{}“ verbunden", fr: "VPN « {} » connecté", tr: "VPN \"{}\" bağlandı", tw: "VPN「{}」已連線", name)))
                            });
                        }
                    }
                    Cmd::CleanTemp => {
                        say(t!("Очистка…", "Cleaning…", ja: "クリーンアップ中…", pt: "Limpando…", zh: "正在清理…", es: "Limpiando…", de: "Bereinigung läuft …", fr: "Nettoyage…", tr: "Temizleniyor…", tw: "正在清理…").into());
                        ext::clean_temp(note);
                    }
                    Cmd::Wallpaper => {
                        if sys::pick_wallpaper(hwnd).is_ok() {
                            say(t!("Обои изменены", "Wallpaper changed", ja: "壁紙を変更しました", pt: "Plano de fundo alterado", es: "Fondo de pantalla cambiado", de: "Hintergrundbild geändert", fr: "Fond d’écran modifié", tr: "Duvar kâğıdı değiştirildi", tw: "桌布已變更").into());
                        }
                    }
                    Cmd::EmptyBin => {
                        if ext::empty_bin(hwnd) {
                            say(t!("Корзина очищена", "Recycle Bin emptied", ja: "ごみ箱を空にしました", pt: "Lixeira esvaziada", zh: "回收站已清空", es: "Papelera de reciclaje vaciada", de: "Papierkorb geleert", fr: "Corbeille vidée", tr: "Geri Dönüşüm Kutusu boşaltıldı", tw: "資源回收筒已清空").into());
                        }
                    }
                    Cmd::BtPair(id) => {
                        say(t!("Сопряжение…", "Pairing…", ja: "ペアリング中…", pt: "Pareando…", zh: "正在配对…", es: "Emparejando…", de: "Koppeln …", fr: "Association…", tr: "Eşleştiriliyor…", tw: "正在配對…").into());
                        bt::pair(id, ping);
                    }
                    Cmd::BtScan => {
                        bt::scan(ping);
                        ping();
                    }
                    Cmd::BtFiles(arg) => {
                        if std::process::Command::new("fsquirt.exe")
                            .arg(arg)
                            .spawn()
                            .is_err()
                        {
                            say(t!("Мастер передачи файлов Bluetooth (fsquirt.exe) не найден", "The Bluetooth file transfer wizard (fsquirt.exe) was not found", ja: "Bluetooth ファイル転送ウィザード (fsquirt.exe) が見つかりません", pt: "O assistente de transferência de arquivos Bluetooth (fsquirt.exe) não foi encontrado", zh: "找不到蓝牙文件传输向导（fsquirt.exe）", es: "No se encontró el asistente de transferencia de archivos Bluetooth (fsquirt.exe)", de: "Der Bluetooth-Dateiübertragungs-Assistent (fsquirt.exe) wurde nicht gefunden", fr: "L’assistant de transfert de fichiers Bluetooth (fsquirt.exe) est introuvable", tr: "Bluetooth dosya aktarım sihirbazı (fsquirt.exe) bulunamadı", tw: "找不到藍牙檔案傳輸精靈（fsquirt.exe）").into());
                        }
                    }
                    Cmd::Check => {
                        wu::check(ping);
                        ping();
                    }
                    Cmd::AppsSort => {
                        BY_DATE.fetch_xor(true, std::sync::atomic::Ordering::Relaxed);
                        ping();
                    }
                    Cmd::Install | Cmd::InstallPicked => {
                        wu::install(matches!(c, Cmd::InstallPicked), ping);
                        ping();
                    }
                    Cmd::PickUpdate(id) => wu::pick(&id),
                    Cmd::Uninstall(_) | Cmd::BtUnpair(_) => {}
                }
            }
        }
        refresh_page(hwnd);
    }
}

/// Shows the prompt with an empty text field (the field hides the characters of a password).
unsafe fn open_prompt(hwnd: HWND, pr: Prompt) {
    APP.with_borrow_mut(|a| {
        a.prompt = Some(pr);
        a.edit.set_text("");
        a.edit.clear_selection();
        a.msg = None;
    });
    invalidate(hwnd);
}

unsafe fn start_wait(hwnd: HWND, ssid: String, profile: String, new: bool) {
    unsafe {
        APP.with_borrow_mut(|a| {
            a.msg = Some(tf!("Подключение к «{}»…", "Connecting to \"{}\"…", ja: "「{}」に接続中…", pt: "Conectando a \"{}\"…", zh: "正在连接“{}”…", es: "Conectando a «{}»…", de: "Verbindung mit „{}“ wird hergestellt …", fr: "Connexion à « {} »…", tr: "\"{}\" ağına bağlanılıyor…", tw: "正在連線至「{}”…", ssid));
            a.connecting = Some((ssid, profile, new));
        });
        SetTimer(hwnd, 3, 30_000, None);
    }
}

/// A new network: saves its profile and connects, or shows why not.
unsafe fn add_network(hwnd: HWND, n: &wifi::Net, sec: wifi::Sec, key: &str, hidden: bool) -> bool {
    unsafe {
        match wifi::add_and_connect(&n.ssid, &n.raw, sec, key, hidden, Some(&n.iface)) {
            Ok(p) => {
                APP.with_borrow_mut(|a| a.close_prompt());
                start_wait(hwnd, n.ssid.clone(), p, true);
                true
            }
            Err(e) => {
                APP.with_borrow_mut(|a| a.msg = Some(e));
                false
            }
        }
    }
}

/// Enter in the prompt: the hidden network's name leads to its password; a password saves the network and connects.
unsafe fn submit_prompt(hwnd: HWND) {
    unsafe {
        let mut s = APP.with_borrow(|a| a.edit.text());
        match APP.with_borrow_mut(|a| a.prompt.take()) {
            Some(Prompt::Ssid) if s.trim().is_empty() || s.len() > 32 => {
                APP.with_borrow_mut(|a| (a.prompt, a.msg) = (Some(Prompt::Ssid), Some(t!("Имя сети: от 1 до 32 байт", "Network name: 1 to 32 bytes", ja: "ネットワーク名: 1 ～ 32 バイト", pt: "Nome da rede: de 1 a 32 bytes", zh: "网络名称：1 到 32 字节", es: "Nombre de red: de 1 a 32 bytes", de: "Netzwerkname: 1 bis 32 Byte", fr: "Nom du réseau : 1 à 32 octets", tr: "Ağ adı: 1-32 bayt", tw: "網路名稱：1 至 32 位元組").into())));
            }
            Some(Prompt::Ssid) => {
                let n = wifi::Net { raw: s.as_bytes().to_vec(), ssid: s.clone(), quality: 0, connected: false, profile: None, sec: Some(wifi::Sec::Wpa2 { tkip: false }), eap: None, iface: std::mem::zeroed() };
                open_prompt(hwnd, Prompt::Key(n, true));

            }
            Some(Prompt::Proxy(pac)) => {
                let v = s.trim().to_string();
                if if pac { ext::valid_pac(&v) } else { ext::valid_proxy(&v) } {
                    ext::set_proxy(pac, &v);
                    APP.with_borrow_mut(|a| a.close_prompt());
                    refresh_page(hwnd);
                } else {
                    APP.with_borrow_mut(|a| (a.prompt, a.msg) = (Some(Prompt::Proxy(pac)), Some(t!("Неверный адрес", "Not a valid address", ja: "無効なアドレスです", pt: "Endereço inválido", zh: "地址无效", es: "No es una dirección válida", de: "Keine gültige Adresse", fr: "Adresse non valide", tr: "Geçerli bir adres değil", tw: "位址無效").into())));
                }
            }
            Some(Prompt::HotName) if !hotspot::valid_ssid(&s) => {
                APP.with_borrow_mut(|a| (a.prompt, a.msg) = (Some(Prompt::HotName), Some(t!("Имя сети: от 1 до 32 байт", "Network name: 1 to 32 bytes", ja: "ネットワーク名: 1 ～ 32 バイト", pt: "Nome da rede: de 1 a 32 bytes", zh: "网络名称：1 到 32 字节", es: "Nombre de red: de 1 a 32 bytes", de: "Netzwerkname: 1 bis 32 Byte", fr: "Nom du réseau : 1 à 32 octets", tr: "Ağ adı: 1-32 bayt", tw: "網路名稱：1 至 32 位元組").into())));
            }
            Some(Prompt::HotPass) if !hotspot::valid_pass(&s) => {
                APP.with_borrow_mut(|a| {
                    (a.prompt, a.msg) = (Some(Prompt::HotPass), Some(t!("Пароль: от 8 до 63 символов латиницей", "Password: 8 to 63 ASCII characters", ja: "パスワード: ASCII 8 ～ 63 文字", pt: "Senha: de 8 a 63 caracteres ASCII", zh: "密码：8 到 63 个 ASCII 字符", es: "Contraseña: de 8 a 63 caracteres ASCII", de: "Kennwort: 8 bis 63 ASCII-Zeichen", fr: "Mot de passe : 8 à 63 caractères ASCII", tr: "Parola: 8-63 ASCII karakter", tw: "密碼：8 至 63 個 ASCII 字元").into()));
                    a.edit.select_all();
                });
            }
            Some(Prompt::HotName) => {
                APP.with_borrow_mut(|a| a.close_prompt());
                hotspot::configure(Some(s.trim().to_string()), None, ping);
            }
            Some(Prompt::HotPass) => {
                APP.with_borrow_mut(|a| a.close_prompt());
                hotspot::configure(None, Some(s.clone()), ping);
            }
            Some(Prompt::EapUser(n)) if s.trim().is_empty() => APP.with_borrow_mut(|a| (a.prompt, a.msg) = (Some(Prompt::EapUser(n)), Some(t!("Введите имя пользователя", "Enter the user name", ja: "ユーザー名を入力してください", pt: "Digite o nome de usuário", zh: "输入用户名", es: "Escribe el nombre de usuario", de: "Benutzernamen eingeben", fr: "Saisissez le nom d’utilisateur", tr: "Kullanıcı adını gir", tw: "請輸入使用者名稱").into()))),
            Some(Prompt::EapUser(n)) => open_prompt(hwnd, Prompt::EapPass(n, s.trim().to_string())),
            Some(Prompt::EapPass(n, user)) => match wifi::add_eap_and_connect(&n.ssid, &n.raw, n.eap.unwrap_or("WPA2"), &user, &s, false, Some(&n.iface)) {
                Ok(profile) => {
                    APP.with_borrow_mut(|a| a.close_prompt());
                    start_wait(hwnd, n.ssid.clone(), profile, true);
                }
                Err(e) => {
                    APP.with_borrow_mut(|a| {
                        (a.prompt, a.msg) = (Some(Prompt::EapPass(n, user)), Some(e));
                        a.edit.select_all();
                    });
                }
            },
            Some(Prompt::Key(n, hidden)) => {
                let sec = if hidden && s.is_empty() { wifi::Sec::Open } else { n.sec.unwrap_or(wifi::Sec::Wpa2 { tkip: false }) };
                if !add_network(hwnd, &n, sec, &s, hidden) {
                    APP.with_borrow_mut(|a| {
                        a.prompt = Some(Prompt::Key(n, hidden));
                        a.edit.select_all();
                    });
                }
            }
            None => {}
        }
        s.as_bytes_mut().fill(0);
        invalidate(hwnd);
    }
}

/// A click on a Wi-Fi network.
unsafe fn wifi_click(hwnd: HWND, n: wifi::Net) {
    unsafe {
        APP.with_borrow_mut(|a| a.close_prompt());
        match (&n.profile, n.sec) {
            _ if n.connected => APP.with_borrow_mut(|a| a.msg = Some(t!("Отключить или забыть: правая кнопка мыши", "Disconnect or forget: right click", ja: "切断または削除: 右クリック", pt: "Desconectar ou esquecer: botão direito", zh: "断开或忘记：右键", es: "Desconectar u olvidar: clic derecho", de: "Trennen oder entfernen: Rechtsklick", fr: "Déconnecter ou oublier : clic droit", tr: "Bağlantıyı kesmek veya unutmak için sağ tıkla", tw: "中斷連線或忘記網路：按右鍵").into())),
            (Some(p), _) => {
                if wifi::connect(p, &n.iface) {
                    start_wait(hwnd, n.ssid.clone(), p.clone(), false);
                }
            }
            (None, Some(s)) if !s.needs_key() => drop(add_network(hwnd, &n, s, "", false)),
            (None, Some(_)) => open_prompt(hwnd, Prompt::Key(n, false)),
            (None, None) if n.eap.is_some() => open_prompt(hwnd, Prompt::EapUser(n)),
            (None, None) => APP.with_borrow_mut(|a| a.msg = Some(t!("Эта сеть входит сертификатом: такие сети не поддерживаются", "This network signs in with a certificate: not supported", ja: "このネットワークは証明書でサインインします: 非対応です", pt: "Esta rede entra com um certificado: sem suporte", zh: "此网络使用证书登录：不支持", es: "Esta red inicia sesión con un certificado: no compatible", de: "Dieses Netzwerk meldet sich mit einem Zertifikat an: nicht unterstützt", fr: "La connexion à ce réseau utilise un certificat : non pris en charge", tr: "Bu ağ sertifikayla oturum açıyor: desteklenmiyor", tw: "此網路使用憑證登入：不支援").into())),
        }
        SetTimer(hwnd, 2, 1500, None); // look again soon: the list changes as the connection goes
    }
}

/// Right click on a saved network (the hit was found in the state): disconnect / connect, forget.
unsafe fn wifi_menu_pick(hwnd: HWND, n: wifi::Net, x: i32, y: i32) {
    unsafe {
        let Some(profile) = n.profile.clone() else {
            return;
        };
        let (on, off, forget) = (
            wide(
                t!("Подключить", "Connect", ja: "接続", pt: "Conectar", zh: "连接", es: "Conectar", de: "Verbinden", fr: "Connecter", tr: "Bağlan", tw: "連線"),
            ),
            wide(
                t!("Отключить", "Disconnect", ja: "切断", pt: "Desconectar", zh: "断开连接", es: "Desconectar", de: "Trennen", fr: "Déconnecter", tr: "Bağlantıyı kes", tw: "中斷連線"),
            ),
            wide(
                t!("Забыть сеть", "Forget network", ja: "ネットワークを削除", pt: "Esquecer rede", zh: "忘记网络", es: "Olvidar red", de: "Netzwerk entfernen", fr: "Oublier le réseau", tr: "Ağı unut", tw: "忘記網路"),
            ),
        );
        let m = CreatePopupMenu();
        AppendMenuW(
            m,
            MF_STRING,
            1,
            if n.connected {
                off.as_ptr()
            } else {
                on.as_ptr()
            },
        );
        AppendMenuW(m, MF_STRING, 2, forget.as_ptr());
        let mut pt = POINT { x, y };
        ClientToScreen(hwnd, &mut pt);
        let cmd = TrackPopupMenu(
            m,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            0,
            hwnd,
            null(),
        );
        DestroyMenu(m);
        match cmd {
            1 if n.connected => drop(wifi::disconnect()),
            1 => wifi_click(hwnd, n),
            2 => drop(wifi::forget(&profile)),
            _ => return,
        }
        set_timer(hwnd, 2, 1500);
        invalidate(hwnd);
    }
}

/// A dragged display was let go: flush it against the nearest edge of another display (Windows refuses gaps and
/// overlaps), or, if it never moved, a click just picks the display the rows below act on.
unsafe fn drop_arr(hwnd: HWND, d: ArrDrag, mons: Vec<display::Mon>) {
    unsafe {
        let m = mons[d.idx];
        if d.moved {
            let others: Vec<_> = mons
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != d.idx)
                .map(|(_, m)| *m)
                .collect();
            let (x, y) = display::snap(d.cur.0, d.cur.1, m.w, m.h, &others);
            if (x, y) != (m.x, m.y) && !display::move_monitor(d.idx, x, y) {
                APP.with_borrow_mut(|a| a.msg = Some(t!("Windows не приняла такое расположение", "Windows did not accept that arrangement", ja: "Windows がその配置を受け付けませんでした", pt: "O Windows não aceitou essa disposição", zh: "Windows 未接受该排列", es: "Windows no aceptó esa disposición", de: "Windows hat diese Anordnung nicht akzeptiert", fr: "Windows n’a pas accepté cette disposition", tr: "Windows bu ekran düzenini kabul etmedi", tw: "Windows 未接受該排列").into()));
            }
        } else {
            display::select_monitor(d.idx);
        }
        refresh_page(hwnd);
        invalidate(hwnd);
    }
}

/// A row was clicked (or activated with the keyboard): the same table the old click() had.
unsafe fn row_act(hwnd: HWND, i: usize) {
    unsafe {
        let act = APP.with_borrow(|a| {
            let row = a.pages.get(a.page)?.rows.get(i)?;
            Some(match row {
                Row::Cycle(_, _, op) if listed(*op) => Act2::Pick(*op),
                Row::Cycle(_, _, op) => Act2::Do(*op),
                Row::Slider(..) | Row::Arrange(_) => return None, // they act on the press (see mouse)
                Row::Item(_, _, cmd) => Act2::Cmd(cmd.clone()),
                Row::Toggle {
                    key,
                    name,
                    on_when,
                    default,
                    ..
                } => {
                    let on = is_on(
                        wapi::reg_get_dword(RegRoot::Hkcu, key, name).ok().flatten(),
                        *on_when,
                        *default,
                    );
                    Act2::Flip(key, name, if on { 1 - on_when } else { *on_when })
                }
                Row::Wifi(n, _) => Act2::Wifi(n.clone()),
                Row::Menu(e) => Act2::Menu(e.clsid.clone(), !e.on),
                Row::Optional(id, ..) => Act2::Cmd(Cmd::PickUpdate(id.clone())),
                Row::Adapter(ad, _) => Act2::Adapter(ad.name.clone()),
                Row::Switch(_, _, op) => Act2::Do(*op),
                Row::Tweak(_, spec) => Act2::Tweak(spec),
                Row::Info(..) | Row::Header(_) => return None,
            })
        });
        let Some(act) = act else { return };
        match act {
            Act2::Do(Op::Radio) => {
                wifi::set_radio(!RADIO.get().is_some_and(|r| r.0));
                set_timer(hwnd, 2, 1500);
            }
            Act2::Do(Op::Hidden) => open_prompt(hwnd, Prompt::Ssid),
            Act2::Do(op) => display_or_mute(hwnd, op),
            Act2::Pick(op) => open_pick(hwnd, op, i),
            Act2::Cmd(cmd) => {
                let label = APP.with_borrow(|a| {
                    a.pages.get(a.page)?.rows.get(i).and_then(|r| match r {
                        Row::Item(l, ..) => Some(l.clone()),
                        _ => None,
                    })
                });
                run_cmd(hwnd, &label.unwrap_or_default(), cmd);
            }
            Act2::Flip(key, name, v) => {
                if wapi::reg_set_dword(RegRoot::Hkcu, key, name, v).is_ok() {
                    if key == PERSONALIZE {
                        sys::announce_theme();
                    } else if key == ext::INET {
                        ext::proxy_changed();
                    }
                } else {
                    APP.with_borrow_mut(|a| a.msg = Some(t!("Не удалось записать значение в реестр", "Could not write the registry value", ja: "レジストリ値を書き込めませんでした", pt: "Não foi possível gravar o valor no registro", zh: "无法写入注册表值", es: "No se pudo escribir el valor del registro", de: "Der Registrierungswert ließ sich nicht schreiben", fr: "Impossible d’écrire la valeur du registre", tr: "Kayıt defteri değeri yazılamadı", tw: "無法寫入登錄值", ko: "레지스트리 값을 쓰지 못했습니다").into()));
                }
            }
            Act2::Menu(clsid, on) => {
                menu::set(&clsid, on);
                refresh_page(hwnd);
            }
            Act2::Wifi(n) => wifi_click(hwnd, n),
            Act2::Adapter(name) => {
                EXPANDED.with_borrow_mut(|e| {
                    *e = if e.as_deref() == Some(name.as_str()) {
                        None
                    } else {
                        Some(name)
                    }
                });
                refresh_page(hwnd);
            }
            Act2::Tweak(spec) => tweak_act(hwnd, spec),
        }
        invalidate(hwnd);
    }
}

/// A switch of the System page: the journal applies the tweak (keeping a backup) or reverts it.
unsafe fn tweak_act(hwnd: HWND, spec: &'static winrust_common::tweaks::TweakSpec) {
    unsafe {
        let mut j = APP.with_borrow_mut(|a| a.journal.take());
        if j.is_none() {
            j = Journal::open_default().ok();
        }
        let msg = if let Some(jr) = j.as_mut() {
            let applied = jr.is_applied(spec).unwrap_or(false);
            // a careful tweak waits for a second click on the same row
            if spec.requires_confirm && !applied && !once_more(spec.id) {
                None
            } else {
                let r = if applied {
                    jr.revert(spec.id).map(|_| ())
                } else {
                    jr.apply(spec)
                };
                Some(match r {
                    Ok(()) => {
                        if applied {
                            tf!("«{}» возвращено как было", "\"{}\" reverted", ja: "「{}」を元に戻しました", pt: "\"{}\" revertido", zh: "已将“{}”恢复原状", es: "«{}» se revirtió", de: "„{}“ wurde zurückgesetzt", fr: "« {} » a été annulé", tr: "\"{}\" geri alındı", tw: "「{}」已還原", tweak_title(spec))
                        } else {
                            tf!("«{}» применено", "\"{}\" applied", ja: "「{}」を適用しました", pt: "\"{}\" aplicado", zh: "已应用“{}”", es: "«{}» se aplicó", de: "„{}“ wurde angewendet", fr: "« {} » a été appliqué", tr: "\"{}\" uygulandı", tw: "「{}」已套用", tweak_title(spec))
                        }
                    }
                    Err(e) => e.to_string(),
                })
            }
        } else {
            Some(t!("Журнал твиков недоступен", "The tweaks journal is unavailable", ja: "調整ジャーナルを利用できません", pt: "O diário de ajustes está indisponível", zh: "调整日志不可用", es: "El diario de ajustes no está disponible", de: "Das Optimierungs-Journal ist nicht verfügbar", fr: "Le journal des réglages est indisponible", tr: "Ayarlama günlüğü kullanılamıyor", tw: "調整日誌無法使用", ko: "조정 저널을 사용할 수 없음").into())
        };
        APP.with_borrow_mut(|a| {
            a.journal = j;
            if let Some(m) = msg {
                a.msg = Some(m);
            }
        });
        refresh_page(hwnd);
        invalidate(hwnd);
    }
}

/// Shared entry: the standalone binary's `main` and the multi-call `winrust.exe` both land here.
pub fn run(args: &[std::ffi::OsString]) -> i32 {
    winrust_common::dispatch::init_args(args);
    main_impl();
    0
}

fn main_impl() {
    if winrust_common::dispatch::argv().nth(1).as_deref() == Some("--nightlight") {
        return ext::night_helper(); // the colour filter's background process, see ext.rs
    }
    // the bar's quick settings tile switches the same filter as the Display page
    if let [_, cmd, k] = &winrust_common::dispatch::argv().collect::<Vec<_>>()[..]
        && cmd == "--nightset"
    {
        return ext::set_night(k.parse().unwrap_or(0));
    }
    audio::init();
    unsafe {
        SetProcessDPIAware();
        let dpi = GetDpiForSystem() as i32;
        let start = winrust_common::dispatch::argv()
            .nth(1)
            .map_or(0, |a| page_for(&a));
        // the stored theme wins; without one the shared WinRust style decides (once, then it is stored)
        if stored_theme().is_none() {
            let id = ThemeId::from_legacy_style(style::style().name()).unwrap_or(ThemeId::Ruby);
            let _ = wapi::reg_set_sz(RegRoot::Hkcu, SETTINGS_KEY, "Theme", id.name());
        }
        let (pg, lay) = (pages(), display::layout()); // read before the window: COM calls inside can pump messages
        APP.with_borrow_mut(|a| {
            a.pages = pg;
            a.page = start;
            a.dpi = dpi;
            a.layout = lay;
            a.nav.set_count(a.pages.len());
        });
        let title = t!("Параметры", "Settings", ja: "設定", pt: "Configurações", zh: "设置", es: "Configuración", de: "Einstellungen", fr: "Paramètres", tr: "Ayarlar", tw: "設定").to_string();
        let cfg = WindowConfig {
            width: 940 * dpi / 96,
            height: 620 * dpi / 96,
            ..WindowConfig::new("WinRustSettings", &title)
        };
        let hwnd = create_window(cfg, Ui).expect("settings window");
        frame(hwnd);
        MAIN.store(hwnd as isize, std::sync::atomic::Ordering::Relaxed);
        wifi::watch(hwnd);
        goto(hwnd, start); // reads the page fresh and starts what it needs (a Wi-Fi scan, the Bluetooth lists)
        set_timer(hwnd, 2, 4000);
        run_message_loop();
    }
}

const SIDE: i32 = 248;
const ROW_H: i32 = 52;
const NAV_H: i32 = 40;
const BAR_H: i32 = 64;
const COL_MAX: i32 = 760;

/// Left and right edge of the content column (device px): at most `COL_MAX` wide, centred in the space beside the sidebar.
fn col(cw: i32, dpi: i32) -> (i32, i32) {
    let p = |v: i32| v * dpi / 96;
    let avail = cw - p(SIDE);
    let w = (avail - p(64)).min(p(COL_MAX)).max(p(200));
    let l = p(SIDE) + ((avail - w) / 2).max(p(16));
    (l, l + w)
}

/// Left and right end of the volume slider's bar for a client width `cw`.
fn track(cw: i32, dpi: i32) -> (i32, i32) {
    let p = |v: i32| v * dpi / 96;
    let (_, r) = col(cw, dpi);
    (r - p(18 + 220), r - p(18))
}

/// The volume (0..=1) a click or drag at `x` means.
fn slider_value(x: i32, l: i32, r: i32) -> f32 {
    (((x - l) as f32 / (r - l).max(1) as f32).clamp(0.0, 1.0) * 100.0).round() / 100.0
}

struct Map {
    s: f32,
    cx: f32,
    cy: f32,
    ox: f32,
    oy: f32,
}

impl Map {
    fn dev(&self, x: i32, y: i32) -> (i32, i32) {
        (
            (self.ox + (x as f32 - self.cx) * self.s) as i32,
            (self.oy + (y as f32 - self.cy) * self.s) as i32,
        )
    }
    fn desk(&self, x: i32, y: i32) -> (i32, i32) {
        (
            ((x as f32 - self.ox) / self.s + self.cx) as i32,
            ((y as f32 - self.oy) / self.s + self.cy) as i32,
        )
    }
}

/// Fits the displays into `bx`, with room around them to drag a display to the other side.
fn arr_map(mons: &[display::Mon], bx: RECT) -> Map {
    let l = mons.iter().map(|m| m.x).min().unwrap_or(0);
    let t = mons.iter().map(|m| m.y).min().unwrap_or(0);
    let r = mons.iter().map(|m| m.x + m.w).max().unwrap_or(1);
    let b = mons.iter().map(|m| m.y + m.h).max().unwrap_or(1);
    let (w, h) = (
        ((r - l) as f32 * 1.8).max(1.0),
        ((b - t) as f32 * 1.8).max(1.0),
    );
    let s = ((bx.right - bx.left) as f32 / w)
        .min((bx.bottom - bx.top) as f32 / h)
        .max(0.0001);
    Map {
        s,
        cx: (l + r) as f32 / 2.0,
        cy: (t + b) as f32 / 2.0,
        ox: (bx.left + bx.right) as f32 / 2.0,
        oy: (bx.top + bx.bottom) as f32 / 2.0,
    }
}

/// Title bar in the theme's colours: dark caption buttons on dark themes, square corners for Win98.
unsafe fn frame(hwnd: HWND) {
    let (id, square) = APP.with_borrow(|a| (a.theme_id, a.theme_id == ThemeId::Win98));
    let t = ThemeTokens::load(id);
    let lum = |c: u32| {
        let (r, g, b) = rgb_parts(c);
        r as u32 * 299 + g as u32 * 587 + b as u32 * 114
    };
    let set = |attr: u32, v: u32| unsafe {
        windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            hwnd,
            attr,
            &v as *const u32 as _,
            4,
        )
    };
    set(20, (lum(t.bg) < lum(t.text)) as u32); // dark caption buttons, except on light themes
    set(35, t.bg); // caption colour: one surface with the page
    set(36, t.text); // caption text
    set(34, t.line); // border
    set(33, if square { 1 } else { 2 }); // corners: square / round
}

/// A click found in the state while a frame painted, applied after it (the handlers re-enter the state).
enum Act {
    Page(usize),
    Row(usize),
    Pick(usize), // an item of the open drop-down
    ClosePick,
    Confirm(bool), // keep / revert the temporary display mode
    SubmitPrompt,
    Refresh,                             // read the page again (a thread or a timer finished)
    DropArr(ArrDrag, Vec<display::Mon>), // a dragged display was let go
    WifiMenu(wifi::Net, i32, i32),       // right click on a saved network
}

/// The row's own action table (from the state, outside the paint).
enum Act2 {
    Do(Op),
    Pick(Op),
    Cmd(Cmd),
    Flip(&'static str, &'static str, u32),
    Menu(String, bool),
    Wifi(wifi::Net),
    Adapter(String),
    Tweak(&'static winrust_common::tweaks::TweakSpec),
}

/// The window's behaviour; the machinery of winrust-ui drives it, the state lives in APP.
struct Ui;

impl WindowHandler for Ui {
    fn handle(&mut self, event: WindowEvent<'_>, hwnd: HWND) -> Option<LRESULT> {
        APP.with_borrow_mut(|a| a.event(event, hwnd));
        // the clicks found while painting act now, outside the borrow of the state
        while let Some(a) = APP.with_borrow_mut(|a| (!a.acts.is_empty()).then(|| a.acts.remove(0)))
        {
            unsafe { apply_act(hwnd, a) };
        }
        Some(0)
    }
}

unsafe fn apply_act(hwnd: HWND, a: Act) {
    unsafe {
        match a {
            Act::Page(i) => goto(hwnd, i),
            Act::Row(i) => row_act(hwnd, i),
            Act::Pick(item) => {
                let Some(pk) = APP.with_borrow_mut(|a| a.pick.take()) else {
                    return;
                };
                choose(hwnd, pk.op, item);
            }
            Act::ClosePick => APP.with_borrow_mut(|a| a.pick = None),
            Act::Confirm(keep) => finish_confirm(hwnd, keep),
            Act::SubmitPrompt => submit_prompt(hwnd),
            Act::Refresh => refresh_page(hwnd),
            Act::DropArr(d, mons) => drop_arr(hwnd, d, mons),
            Act::WifiMenu(n, x, y) => wifi_menu_pick(hwnd, n, x, y),
        }
    }
}

impl App {
    fn event(&mut self, event: WindowEvent<'_>, hwnd: HWND) -> Option<LRESULT> {
        match event {
            WindowEvent::Paint {
                dc, scale, client, ..
            } => {
                self.dpi = (scale.factor() * 96.0) as i32;
                self.paint(dc, scale, client);
                Some(0)
            }
            WindowEvent::DpiChanged { scale, .. } => {
                self.dpi = (scale.factor() * 96.0) as i32;
                invalidate(hwnd);
                Some(0)
            }
            WindowEvent::Mouse {
                ev, info, scale, ..
            } => {
                self.dpi = (scale.factor() * 96.0) as i32;
                self.mouse(ev, info, hwnd)
            }
            WindowEvent::KeyDown { vk, ctrl, shift } => self.key(vk, ctrl, shift, hwnd),
            WindowEvent::Char { unit } => self.char_input(unit, hwnd),
            WindowEvent::Timer { id } => self.timer(id, hwnd),
            WindowEvent::Destroy => {
                self.prompt = None;
                self.msg = None;
                None
            }
            WindowEvent::Other {
                msg,
                wparam,
                lparam,
            } => self.other(msg, wparam, lparam, hwnd),
            _ => None,
        }
    }

    fn mouse(&mut self, ev: MouseEv, info: MouseInfo, hwnd: HWND) -> Option<LRESULT> {
        let lp = ((info.pos.y as isize & 0xFFFF) << 16) | (info.pos.x as isize & 0xFFFF);
        match ev {
            MouseEv::Move => {
                self.im.on_message(WM_MOUSEMOVE, 0, lp);
                if let Some(src) = self.drag {
                    // the volume follows the pointer while the button is held (SetCapture keeps the moves)
                    let (tl, tr) = self.track_x();
                    audio::set_volume(src, slider_value(info.pos.x, tl, tr));
                    invalidate(hwnd);
                }
                // the picture follows the pointer while the button is held
                let bx = self
                    .arr
                    .as_ref()
                    .map(|_| self.arr_box())
                    .filter(|b| b.right > 0);
                if let Some(bx) = bx {
                    let (px, py) = arr_map(&self.layout, bx).desk(info.pos.x, info.pos.y);
                    if let Some(d) = self.arr.as_mut() {
                        d.cur = (px - d.grab.0, py - d.grab.1);
                        d.moved = true;
                    }
                    invalidate(hwnd);
                }
            }
            MouseEv::LeftDown => {
                self.im.on_message(WM_LBUTTONDOWN, 0, lp);
            }
            MouseEv::LeftUp => {
                self.im.on_message(WM_LBUTTONUP, 0, lp);
            }
            MouseEv::Leave => {
                self.im.on_message(WM_MOUSEMOVE, 0, -1); // off the window: nothing hovers
            }
            _ => {}
        }
        match ev {
            MouseEv::Wheel { delta } => {
                if let Some(pk) = self.pick.as_mut() {
                    let max = pk.items.len().saturating_sub(PICK_MAX);
                    pk.top = (pk.top as i64 - (delta / 120) as i64).clamp(0, max as i64) as usize;
                } else {
                    self.list.on_wheel(delta);
                }
                invalidate(hwnd);
            }
            MouseEv::LeftDown => {
                // a finished Wi-Fi message goes with the next click; a prompt or a running connection keeps its own
                if self.prompt.is_none() && self.connecting.is_none() {
                    self.msg = None;
                }
                // the sliders and the arrangement picture act on the press (they drag)
                if self.pick.is_none()
                    && let Some(i) = self.row_at(info.pos)
                    && let Some(row) = self.pages.get(self.page).and_then(|pg| pg.rows.get(i))
                {
                    match row {
                        Row::Slider(_, src) => {
                            let (tl, tr) = self.track_x();
                            audio::set_volume(*src, slider_value(info.pos.x, tl, tr));
                            self.drag = Some(*src);
                            unsafe { SetCapture(hwnd) };
                        }
                        Row::Arrange(k) => self.arr_start(hwnd, *k, info.pos),
                        _ => {}
                    }
                }
                invalidate(hwnd);
            }
            MouseEv::LeftUp => {
                unsafe { ReleaseCapture() };
                self.drag = None;
                if let Some(d) = self.arr.take() {
                    self.acts.push(Act::DropArr(d, self.layout.clone()));
                }
                invalidate(hwnd);
            }
            _ => {}
        }
        Some(0)
    }

    fn key(&mut self, vk: u16, ctrl: bool, shift: bool, hwnd: HWND) -> Option<LRESULT> {
        // keys in an open list: arrows move, Enter chooses, Esc closes
        if self.pick.is_some() && matches!(vk, VK_UP | VK_DOWN | VK_RETURN | VK_ESCAPE) {
            match vk {
                VK_UP | VK_DOWN => {
                    if let Some(pk) = self.pick.as_mut() {
                        let n = pk.items.len();
                        match pk.hover {
                            Some(h) => {
                                pk.hover = Some(if vk == VK_UP {
                                    h.saturating_sub(1)
                                } else {
                                    (h + 1).min(n - 1)
                                });
                            }
                            None => pk.hover = Some(0),
                        }
                        if let Some(h) = pk.hover {
                            pk.top = pk.top.min(h).max((h + 1).saturating_sub(PICK_MAX));
                        }
                    }
                }
                VK_RETURN => {
                    let picked = self.pick.take().and_then(|pk| pk.hover.map(|h| (pk.op, h)));
                    if let Some((_, h)) = picked {
                        self.acts.push(Act::Pick(h));
                    }
                }
                _ => self.pick = None,
            }
            invalidate(hwnd);
            return Some(0);
        }
        if vk == VK_ESCAPE {
            if self.pending > 0 {
                self.acts.push(Act::Confirm(false));
            } else if self.prompt.is_some() {
                self.close_prompt();
                self.msg = None;
                invalidate(hwnd);
            } else {
                unsafe { DestroyWindow(hwnd) };
            }
            return Some(0);
        }
        if vk == VK_RETURN && self.pending > 0 {
            self.acts.push(Act::Confirm(true));
            return Some(0);
        }
        if self.prompt.is_some() {
            // the prompt's field: editing keys; Enter submits (Act::SubmitPrompt)
            match self.edit.handle_key(vk, ctrl, shift) {
                EditAction::Paste => {
                    self.edit.paste_from_clipboard();
                }
                EditAction::Copy(text) | EditAction::Cut(text) => {
                    TextInput::copy_to_clipboard(&text);
                }
                _ => {}
            }
            if vk == VK_RETURN {
                self.acts.push(Act::SubmitPrompt);
            }
            invalidate(hwnd);
            return Some(0);
        }
        // focus and activation (Tab, Enter, Space) live in the one-pass state
        self.im.set_shift(shift);
        if self.im.on_message(WM_KEYDOWN, vk as usize, 0) {
            invalidate(hwnd);
        }
        if vk == VK_UP || vk == VK_DOWN {
            let to = if vk == VK_UP {
                self.page.saturating_sub(1)
            } else {
                (self.page + 1).min(self.pages.len().saturating_sub(1))
            };
            if to != self.page {
                self.acts.push(Act::Page(to));
            }
            return Some(0);
        }
        None
    }

    fn char_input(&mut self, unit: u16, hwnd: HWND) -> Option<LRESULT> {
        if self.prompt.is_some() {
            match self.edit.handle_char(unit) {
                EditAction::Paste => {
                    self.edit.paste_from_clipboard();
                }
                EditAction::Copy(text) | EditAction::Cut(text) => {
                    TextInput::copy_to_clipboard(&text);
                }
                _ => {}
            }
            invalidate(hwnd);
            return Some(0);
        }
        None
    }

    fn timer(&mut self, id: usize, hwnd: HWND) -> Option<LRESULT> {
        match id {
            3 => {
                unsafe { KillTimer(hwnd, 3) };
                if let Some((ssid, ..)) = self.connecting.take() {
                    self.msg = Some(
                        tf!("«{}» не ответила за 30 с", "\"{}\" did not answer in 30 s", ja: "「{}」が 30 秒以内に応答しませんでした", pt: "\"{}\" não respondeu em 30 s", zh: "“{}”在 30 s 内未响应", es: "«{}» no respondió en 30 s", de: "„{}“ hat nicht innerhalb von 30 s geantwortet", fr: "« {} » n’a pas répondu en 30 s", tr: "\"{}\" 30 saniyede yanıt vermedi", tw: "「{}」在 30 秒內未回應", ssid),
                    );
                    invalidate(hwnd);
                }
            }
            2 => {
                self.ticks += 1;
                if self.page == NET_PAGE && self.ticks.is_multiple_of(8) {
                    wifi::scan(); // about every 30 s; the result arrives as an event
                }
                if self.page == BT_PAGE {
                    bt::refresh(ping);
                }
                if self.page != APPS_PAGE {
                    self.acts.push(Act::Refresh); // the pages whose values change by themselves
                }
                set_timer(hwnd, 2, 4000);
            }
            _ => {
                // the countdown of an unconfirmed display change: at 0 it goes back by itself
                if self.pending > 0 {
                    self.pending -= 1;
                    if self.pending == 0 {
                        self.acts.push(Act::Confirm(false));
                    } else {
                        invalidate(hwnd);
                    }
                }
            }
        }
        Some(0)
    }

    fn other(&mut self, msg: u32, wp: WPARAM, lp: LPARAM, hwnd: HWND) -> Option<LRESULT> {
        if msg == style::msg() {
            style::reload(); // the style changed in the topbar menu: repaint in it
            if stored_theme().is_none() {
                // the user has not picked a theme here: follow the shared one
                self.theme_id =
                    ThemeId::from_legacy_style(style::style().name()).unwrap_or(ThemeId::Ruby);
            }
            unsafe { frame(hwnd) };
            invalidate(hwnd);
            return Some(0);
        }
        if msg == wifi::WM_WIFI {
            if wp as i32 == wlan_notification_acm_connection_complete && lp != 0 {
                let (reason, profile) = unsafe { *Box::from_raw(lp as *mut (u32, String)) };
                // only the connection this window started: Windows also reports its own automatic ones
                if let Some((ssid, prof, new)) = self.connecting.take_if(|c| c.1 == profile) {
                    unsafe { KillTimer(hwnd, 3) };
                    let m = (reason != 0).then(|| {
                        if new {
                            wifi::forget(&prof); // a wrong password is not kept: the next click asks again
                        }
                        tf!("Не удалось подключиться к «{}»: {}", "Could not connect to \"{}\": {}", ja: "「{}」に接続できませんでした: {}", pt: "Não foi possível conectar a \"{}\": {}", zh: "无法连接到“{}”：{}", es: "No se pudo conectar a «{}»: {}", de: "Verbindung mit „{}“ nicht möglich: {}", fr: "Impossible de se connecter à « {} » : {}", tr: "\"{}\" ağına bağlanılamadı: {}", tw: "無法連線至「{}」：{}", ssid, wifi::reason_text(reason))
                    });
                    self.msg = m;
                }
            }
            if self.page == NET_PAGE {
                self.acts.push(Act::Refresh);
            }
            return Some(0);
        }
        if msg == WM_NOTE {
            let m = unsafe { *Box::from_raw(lp as *mut String) };
            self.msg = Some(m);
            self.acts.push(Act::Refresh);
            return Some(0);
        }
        if msg == WM_REFRESH {
            if let Some(m) = bt::take_note() {
                self.msg = Some(m);
            }
            self.acts.push(Act::Refresh);
            return Some(0);
        }
        if msg == WM_RBUTTONUP {
            // a saved network gets a system menu (connect / disconnect, forget)
            let x = ((lp & 0xFFFF) as u16 as i16) as i32;
            let y = ((lp >> 16) as u16 as i16) as i32;
            if let Some(n) = self.wifi_hit(x, y) {
                self.acts.push(Act::WifiMenu(n, x, y));
            }
            return Some(0);
        }
        None
    }

    /// The saved network under a client point (the rows' own VirtualList does the arithmetic).
    fn wifi_hit(&self, x: i32, y: i32) -> Option<wifi::Net> {
        if x < self.dpi * SIDE / 96 {
            return None;
        }
        let i = self
            .list
            .index_at_y(PhysicalPx(y), PhysicalPx(self.list_rc.top))?;
        match self.pages.get(self.page)?.rows.get(i)? {
            Row::Wifi(n, _) if n.profile.is_some() => Some(n.clone()),
            _ => None,
        }
    }

    /// The row under a client point, if the rows area is where the pointer is.
    fn row_at(&self, pt: PtP) -> Option<usize> {
        if pt.x < self.list_rc.left
            || pt.x > self.list_rc.right
            || pt.y < self.list_rc.top
            || pt.y > self.list_rc.bottom
        {
            return None;
        }
        self.list
            .index_at_y(PhysicalPx(pt.y), PhysicalPx(self.list_rc.top))
    }

    /// Left and right end of the volume sliders (device px), as the rows show them.
    fn track_x(&self) -> (i32, i32) {
        let (a, b) = track(self.list_rc.right - self.list_rc.left, self.dpi);
        (a + self.list_rc.left, b + self.list_rc.left)
    }

    /// The rectangle of the arrangement picture: the four consecutive Arrange rows of the open page.
    /// The picture's rectangle on screen (device px), from the page's first arrangement slot.
    fn arr_box(&self) -> RECT {
        let p = |v: i32| v * self.dpi / 96;
        let pitch = p(ROW_H);
        let Some(i0) = self
            .pages
            .get(self.page)
            .and_then(|pg| pg.rows.iter().position(|r| matches!(r, Row::Arrange(_))))
        else {
            return RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
        };
        let vr = self.list.visible_range();
        if !vr.contains(&i0) {
            return RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
        }
        let top = self.list_rc.top + (i0 - vr.start) as i32 * pitch;
        RECT {
            left: self.list_rc.left + p(16),
            top: top + p(10),
            right: self.list_rc.right - p(16),
            bottom: top + p(ROW_H * 4) - p(10),
        }
    }

    /// Starts dragging the display of the arrangement picture under `pt`.
    fn arr_start(&mut self, hwnd: HWND, _k: u8, pt: PtP) {
        let bx = self.arr_box();
        if bx.right == 0 {
            return;
        }
        let (px, py) = arr_map(&self.layout, bx).desk(pt.x, pt.y);
        let Some(idx) = self
            .layout
            .iter()
            .position(|m| px >= m.x && px < m.x + m.w && py >= m.y && py < m.y + m.h)
        else {
            return;
        };
        let m = self.layout[idx];
        self.arr = Some(ArrDrag {
            idx,
            grab: (px - m.x, py - m.y),
            cur: (m.x, m.y),
            moved: false,
        });
        unsafe { SetCapture(hwnd) };
    }

    /// Hides the prompt and wipes its field (it may hold a password).
    fn close_prompt(&mut self) {
        if self.prompt.take().is_some() {
            self.edit.set_text("");
            self.edit.clear_selection();
        }
    }

    fn paint(&mut self, dc: HDC, scale: DpiScale, client: RectP) {
        let tokens = ThemeTokens::load(self.theme_id);
        let rad = if self.theme_id == ThemeId::Win98 {
            0.0
        } else {
            12.0
        };
        let p = |v: i32| v * self.dpi / 96; // logical -> device
        let mut buf = DoubleBufferedDc::new(dc, client, tokens.bg);
        let hdc = buf.dc();
        let Some(gfx) = Gfx::from_dc(hdc) else {
            self.im.end_frame();
            return;
        };
        let side_w = p(SIDE);
        let content = RectP {
            left: side_w + p(1),
            top: client.top,
            right: client.right,
            bottom: client.bottom,
        };
        let (cl, cr) = {
            let (a, b) = col(content.right - content.left, self.dpi);
            (a + content.left, b + content.left)
        };
        let bar_rc = RectP {
            left: cl,
            top: client.bottom - p(BAR_H) - p(6),
            right: cr,
            bottom: client.bottom - p(6),
        };

        // the frame of the page: head, then the rows area; the bottom bar is pinned
        {
            let title = self
                .pages
                .get(self.page)
                .map(|pg| pg.title.as_str())
                .unwrap_or("");
            let mut ui = ImUi::begin(&mut self.im, &buf, content, &tokens, &mut self.fonts, scale);
            ui.heading(title);
            ui.spacer(4.0);
            self.list_rc = ui.remaining_rect();
            ui.pin_bottom(p(BAR_H) as f32 + 12.0);
        }

        // ---- sidebar: the pages
        let nav_top = p(52);
        self.nav.set_count(self.pages.len());
        self.nav
            .set_viewport(PhysicalPx((client.bottom - nav_top).max(1)), scale);
        self.nav.paint(
            PtP {
                x: p(12),
                y: nav_top,
            },
            side_w - p(24),
            |i, rc| {
                nav_row(
                    &mut self.im,
                    &mut self.fonts,
                    &gfx,
                    hdc,
                    &self.pages,
                    self.page,
                    &tokens,
                    rad,
                    scale,
                    self.dpi,
                    &mut self.acts,
                    i,
                    rc,
                );
            },
        );
        gfx.fill(
            RectP {
                left: side_w,
                top: client.top,
                right: side_w + p(1),
                bottom: client.bottom,
            },
            tokens.line,
        );

        // ---- the rows of the open page
        let rows: &[Row] = self
            .pages
            .get(self.page)
            .map(|pg| pg.rows.as_slice())
            .unwrap_or(&[]);
        self.list.set_count(rows.len());
        self.list.set_viewport(
            PhysicalPx((self.list_rc.bottom - self.list_rc.top).max(1)),
            scale,
        );
        let pitch = p(ROW_H);
        let mut ctx = RowCtx {
            im: &mut self.im,
            fonts: &mut self.fonts,
            gfx: &gfx,
            hdc,
            rows,
            armed: self.armed.as_deref(),
            layout: &self.layout,
            arr: self.arr.as_ref(),
            tokens: &tokens,
            scale,
            dpi: self.dpi,
            rad,
            cl,
            cr,
            acts: &mut self.acts,
        };
        let list_rc = self.list_rc;
        self.list.paint(
            PtP {
                x: cl,
                y: list_rc.top,
            },
            cr - cl,
            |i, rc| {
                ctx.row(i, rc, pitch);
            },
        );

        // ---- the bottom bar (status, prompt, confirm)
        draw_bar(
            &mut self.im,
            &mut self.fonts,
            &gfx,
            hdc,
            bar_rc,
            &tokens,
            rad,
            scale,
            self.dpi,
            self.prompt.as_ref(),
            self.pending,
            self.msg.as_deref(),
            self.connecting.is_some(),
            &self.edit,
            &mut self.acts,
        );

        // ---- the open drop-down above everything
        if let Some(pk) = self.pick.as_ref() {
            let vr = self.list.visible_range();
            if vr.contains(&pk.row) {
                let row_top = list_rc.top + (pk.row - vr.start) as i32 * pitch;
                draw_pick(
                    &mut self.im,
                    &mut self.fonts,
                    &gfx,
                    hdc,
                    pk,
                    RectP {
                        left: cl,
                        top: row_top,
                        right: cr,
                        bottom: row_top + pitch,
                    },
                    client,
                    &tokens,
                    rad,
                    scale,
                    self.dpi,
                    &mut self.acts,
                );
            } else {
                self.acts.push(Act::ClosePick); // its row scrolled away
            }
        }

        buf.commit(); // the back buffer goes to the screen
        self.im.end_frame();
    }
}

/// What one row's paint needs; assembled once per frame from disjoint fields of the state.
struct RowCtx<'a> {
    im: &'a mut ImState,
    fonts: &'a mut DpiFontCache,
    gfx: &'a Gfx,
    hdc: HDC,
    rows: &'a [Row],
    armed: Option<&'a str>,
    layout: &'a [display::Mon],
    arr: Option<&'a ArrDrag>,
    tokens: &'a ThemeTokens,
    scale: DpiScale,
    dpi: i32,
    rad: f32,
    cl: i32,
    cr: i32,
    acts: &'a mut Vec<Act>,
}

impl RowCtx<'_> {
    fn p(&self, v: i32) -> i32 {
        v * self.dpi / 96
    }

    /// Hover/click/focus of a row in the one-pass state; a click is applied after the frame.
    fn hit(&mut self, i: usize, rc: RectP, enabled: bool) -> (bool, bool, bool) {
        let ord = self.im.ordinal(); // consumed in paint order: stable from frame to frame
        let hov = self.im.hovered(rc);
        let clk = enabled && (self.im.clicked(rc) || self.im.activated(ord));
        if clk {
            self.im.steal_focus(ord);
            self.acts.push(Act::Row(i));
        }
        (hov, clk, enabled && self.im.focused(ord))
    }

    /// A rounded card end (`top` rounds the top corners, otherwise the bottom ones).
    fn cap(&mut self, rc: RectP, fill: u32, top: bool) {
        let mid = (rc.top + rc.bottom) / 2;
        let half = RectP {
            left: rc.left,
            top: if top { rc.top } else { mid },
            right: rc.right,
            bottom: if top { mid + 1 } else { rc.bottom },
        };
        self.gfx.round_box(half, self.rad, fill, fill);
        let cover = RectP {
            left: rc.left,
            top: if top {
                half.top + self.rad as i32
            } else {
                half.top
            },
            right: rc.right,
            bottom: if top {
                half.bottom + 1
            } else {
                half.bottom - self.rad as i32
            },
        };
        self.gfx.fill(cover, fill);
    }

    fn label_w(&mut self, rc: RectP, s: &str, color: u32, w: i32) {
        let r = RectP {
            left: rc.left + self.p(16),
            top: rc.top,
            right: rc.left + self.p(16) + w.max(1),
            bottom: rc.bottom,
        };
        let _f = self.fonts.font_for(self.hdc, FontRole::Ui, self.scale);
        draw_text_rect(self.hdc, r, s, color, TEXT_LEFT_ELLIPSIS);
    }

    fn label(&mut self, rc: RectP, s: &str, color: u32) {
        let w = rc.right - rc.left - self.p(32);
        self.label_w(rc, s, color, w);
    }

    /// Two stacked lines (title + description), like the switches of the System page.
    fn label2(&mut self, rc: RectP, top: &str, bottom: &str, top_color: u32, bottom_color: u32) {
        let mid = (rc.top + rc.bottom) / 2;
        let w = rc.right - rc.left - self.p(90);
        self.label_w(
            RectP {
                left: rc.left,
                top: rc.top + self.p(8),
                right: rc.right,
                bottom: mid + self.p(2),
            },
            top,
            top_color,
            w,
        );
        self.label_w(
            RectP {
                left: rc.left,
                top: mid + self.p(2),
                right: rc.right,
                bottom: rc.bottom - self.p(6),
            },
            bottom,
            bottom_color,
            w,
        );
    }

    fn value(&mut self, rc: RectP, s: &str, color: u32, width: i32) {
        let r = RectP {
            left: rc.right - self.p(16) - width.max(1),
            top: rc.top,
            right: rc.right - self.p(16),
            bottom: rc.bottom,
        };
        let _f = self.fonts.font_for(self.hdc, FontRole::Ui, self.scale);
        draw_text_rect(self.hdc, r, s, color, RIGHT_TEXT);
    }

    fn chevron(&mut self, rc: RectP, s: &str, color: u32) {
        self.value(rc, s, color, self.p(30));
    }

    fn focus_line(&mut self, rc: RectP) {
        let r = RectP {
            left: rc.left,
            top: rc.top + 2,
            right: rc.left + 3,
            bottom: rc.bottom - 2,
        };
        self.gfx.fill(r, self.tokens.accent);
    }

    /// The little switch on the right (None: no such device, drawn disabled).
    fn switch(&mut self, rc: RectP, on: Option<bool>, hov: bool) {
        let tk = self.tokens;
        let (w, h) = (self.p(40), self.p(20));
        let cy = (rc.top + rc.bottom) / 2;
        let r = RectP {
            left: rc.right - self.p(16) - w,
            top: cy - h / 2,
            right: rc.right - self.p(16),
            bottom: cy + h / 2,
        };
        let (fill, knob) = match on {
            Some(true) => (tk.accent, rgb(255, 255, 255)),
            Some(false) => (
                if hov {
                    ThemeTokens::mix(tk.dim, tk.text, 0.5)
                } else {
                    tk.dim
                },
                rgb(255, 255, 255),
            ),
            None => (
                ThemeTokens::mix(tk.line, tk.bg, 0.6),
                ThemeTokens::mix(tk.dim, tk.bg, 0.55),
            ),
        };
        self.gfx.round_box(r, h as f32 / 2.0, fill, fill);
        let cx = if on == Some(true) {
            r.right - h / 2 - self.p(2)
        } else {
            r.left + h / 2 + self.p(2)
        };
        self.gfx.fill_circle_argb(
            cx as f32,
            cy as f32,
            (h / 2 - self.p(2)) as f32,
            Gfx::argb(knob, 255),
        );
    }

    fn slider(&mut self, rc: RectP, src: audio::Src, hov: bool) {
        let tk = self.tokens;
        let (tl, tr) = {
            let (a, b) = track(self.cr - self.cl, self.dpi);
            (a + self.cl, b + self.cl)
        };
        let v = audio::volume(src);
        let cy = (rc.top + rc.bottom) / 2;
        let h = self.p(4);
        let groove = ThemeTokens::mix(tk.dim, tk.bg, 0.6);
        self.gfx.round_box(
            RectP {
                left: tl,
                top: cy - h / 2,
                right: tr,
                bottom: cy + h / 2,
            },
            h as f32 / 2.0,
            groove,
            groove,
        );
        let x = tl + ((tr - tl) as f32 * v.unwrap_or(0.0)) as i32;
        self.gfx.round_box(
            RectP {
                left: tl,
                top: cy - h / 2,
                right: x.max(tl + 1),
                bottom: cy + h / 2,
            },
            h as f32 / 2.0,
            tk.accent,
            tk.accent,
        );
        if v.is_some() {
            let rr = self.p(11);
            self.gfx.fill_circle_argb(
                x as f32,
                cy as f32,
                rr as f32,
                Gfx::argb(ThemeTokens::mix(tk.line, tk.bg, 0.3), 255),
            );
            self.gfx.fill_circle_argb(
                x as f32,
                cy as f32,
                (rr - 1) as f32,
                Gfx::argb(rgb(255, 255, 255), 255),
            );
        }
        let pct = v.map_or("—".into(), |v| format!("{}%", (v * 100.0).round() as u32));
        let _f = self.fonts.font_for(self.hdc, FontRole::Ui, self.scale);
        draw_text_rect(
            self.hdc,
            RectP {
                left: rc.left + self.p(16),
                top: rc.top,
                right: tl - self.p(16),
                bottom: rc.bottom,
            },
            &pct,
            if hov { tk.text } else { tk.dim },
            RIGHT_TEXT,
        );
    }

    fn wifi_row(&mut self, n: &wifi::Net, note: &str, rc: RectP, hov: bool, foc: bool) {
        let tk = self.tokens;
        if foc {
            self.focus_line(rc);
        }
        let mid = (rc.top + rc.bottom) / 2;
        let top_line = RectP {
            left: rc.left + self.p(16),
            top: rc.top + self.p(6),
            right: rc.right - self.p(120),
            bottom: mid + self.p(2),
        };
        let ssid = format!("{}  ·  {}%", n.ssid, n.quality);
        let _f = self.fonts.font_for(self.hdc, FontRole::Ui, self.scale);
        draw_text_rect(
            self.hdc,
            top_line,
            &ssid,
            if hov { tk.accent } else { tk.text },
            TEXT_LEFT_ELLIPSIS,
        );
        if !note.is_empty() {
            draw_text_rect(
                self.hdc,
                RectP {
                    left: top_line.left,
                    top: mid + self.p(2),
                    right: rc.right - self.p(120),
                    bottom: rc.bottom - self.p(4),
                },
                note,
                tk.dim,
                TEXT_LEFT_ELLIPSIS,
            );
        }
        if n.connected {
            draw_text_rect(
                self.hdc,
                RectP {
                    left: rc.right - self.p(60),
                    top: rc.top,
                    right: rc.right - self.p(16),
                    bottom: rc.bottom,
                },
                "\u{2713}",
                tk.accent,
                RIGHT_TEXT,
            );
        }
    }

    fn adapter(&mut self, ad: &net::Adapter, open: &bool, rc: RectP, hov: bool, foc: bool) {
        let tk = self.tokens;
        if foc {
            self.focus_line(rc);
        }
        let mid = (rc.top + rc.bottom) / 2;
        let top_line = RectP {
            left: rc.left + self.p(16),
            top: rc.top + self.p(6),
            right: rc.right - self.p(120),
            bottom: mid + self.p(2),
        };
        {
            let _f = self.fonts.font_for(self.hdc, FontRole::Ui, self.scale);
            draw_text_rect(
                self.hdc,
                top_line,
                &ad.name,
                if hov { tk.accent } else { tk.text },
                TEXT_LEFT_ELLIPSIS,
            );
            draw_text_rect(
                self.hdc,
                RectP {
                    left: top_line.left,
                    top: mid + self.p(2),
                    right: rc.right - self.p(120),
                    bottom: rc.bottom - self.p(4),
                },
                &ad.summary(),
                tk.dim,
                TEXT_LEFT_ELLIPSIS,
            );
        }
        // the state dot: green (online), amber (up, no internet), red (down)
        let dot = match (ad.up, ad.internet) {
            (true, Some(false)) => WARN,
            (true, _) => GOOD,
            (false, _) => BAD,
        };
        let cx = (rc.right - self.p(44) + rc.right - self.p(32)) as f32 / 2.0;
        let cy = (rc.top + rc.bottom) as f32 / 2.0;
        self.gfx
            .fill_circle_argb(cx, cy, self.p(5) as f32, Gfx::argb(dot, 255));
        if !*open {
            let r = RectP {
                left: rc.right - self.p(56) - self.p(210),
                top: rc.top,
                right: rc.right - self.p(56),
                bottom: rc.bottom,
            };
            let _f = self.fonts.font_for(self.hdc, FontRole::Ui, self.scale);
            draw_text_rect(self.hdc, r, &ad.status(), tk.dim, RIGHT_TEXT);
        }
        let mark = if *open { "\u{25B4}" } else { "\u{25BE}" };
        self.value(rc, mark, tk.dim, self.p(28));
    }

    fn arrange(&mut self, k: u8, rc: RectP) {
        let tk = self.tokens;
        let pitch = self.p(ROW_H);
        let top = rc.top - (k as i32) * pitch;
        let bx = RECT {
            left: rc.left + self.p(16),
            top: top + self.p(10),
            right: rc.right - self.p(16),
            bottom: top + self.p(ROW_H * 4) - self.p(10),
        };
        let m = arr_map(self.layout, bx);
        for (idx, mon) in self.layout.iter().enumerate() {
            let dragging = self.arr.is_some_and(|d| d.idx == idx);
            let (x, y) = if dragging {
                let d = self.arr.unwrap();
                m.dev(d.cur.0, d.cur.1)
            } else {
                m.dev(mon.x, mon.y)
            };
            let r = RectP {
                left: x,
                top: y,
                right: x + (mon.w as f32 * m.s) as i32,
                bottom: y + (mon.h as f32 * m.s) as i32,
            };
            let selected = !dragging && display::selected_index() == idx;
            let fill = if dragging || selected {
                tk.active
            } else {
                ThemeTokens::mix(tk.hover, tk.bg, 0.5)
            };
            let line = if dragging || selected {
                tk.accent
            } else {
                tk.line
            };
            self.gfx.round_box(r, self.rad, fill, line);
            let _f = self.fonts.font_for(self.hdc, FontRole::Ui, self.scale);
            draw_text_rect(
                self.hdc,
                r,
                &format!("{}", idx + 1),
                if dragging { tk.accent } else { tk.text },
                TEXT_CENTER_ELLIPSIS,
            );
        }
    }

    fn row(&mut self, i: usize, rc: RectP, pitch: i32) {
        let tk = self.tokens;
        let card = ThemeTokens::mix(tk.bg, tk.text, 0.04);
        let standalone = matches!(&self.rows[i], Row::Header(_) | Row::Info(..));
        let (first, last) = if standalone {
            (true, true)
        } else {
            let mut a = i;
            while a > 0 && !matches!(&self.rows[a - 1], Row::Header(_) | Row::Info(..)) {
                a -= 1;
            }
            let mut b = i;
            while b + 1 < self.rows.len()
                && !matches!(&self.rows[b + 1], Row::Header(_) | Row::Info(..))
            {
                b += 1;
            }
            (a == i, b == i)
        };
        if !matches!(&self.rows[i], Row::Header(_)) {
            if first {
                self.cap(rc, card, true);
            }
            if last {
                self.cap(rc, card, false);
            }
            if !first && !last {
                self.gfx.fill(rc, card);
            }
            if !last {
                // the hairline between the rows of one group
                let sep = RectP {
                    left: rc.left + self.p(16),
                    top: rc.bottom - 1,
                    right: rc.right - self.p(16),
                    bottom: rc.bottom,
                };
                self.gfx.fill(sep, ThemeTokens::mix(tk.line, tk.bg, 0.55));
            }
        }
        match self.rows[i].clone() {
            Row::Header(s) => {
                let r = RectP {
                    left: rc.left + self.p(16),
                    top: rc.top + self.p(14),
                    right: rc.right - self.p(16),
                    bottom: rc.bottom,
                };
                let _f = self.fonts.font_for(self.hdc, FontRole::Ui, self.scale);
                draw_text_rect(self.hdc, r, &s, tk.dim, TEXT_LEFT_ELLIPSIS);
            }
            Row::Info(l, v) => {
                self.label(rc, &l, tk.text);
                self.value(rc, &v, tk.dim, self.p(300));
            }
            Row::Cycle(l, f, op) => {
                let (hov, _clk, foc) = self.hit(i, rc, true);
                if foc {
                    self.focus_line(rc);
                }
                self.label(rc, &l, tk.text);
                let mark = if listed(op) { "  \u{25BE}" } else { "" };
                self.value(
                    rc,
                    &format!("{}{}", f(), mark),
                    if hov { tk.text } else { tk.dim },
                    self.p(300),
                );
            }
            Row::Toggle {
                label,
                key,
                name,
                on_when,
                default,
            } => {
                let (hov, _clk, foc) = self.hit(i, rc, true);
                if foc {
                    self.focus_line(rc);
                }
                self.label(rc, &label, tk.text);
                let v = wapi::reg_get_dword(RegRoot::Hkcu, key, name).ok().flatten();
                self.switch(rc, Some(is_on(v, on_when, default)), hov);
            }
            Row::Switch(l, f, _) => {
                let v = f();
                let (hov, _clk, foc) = self.hit(i, rc, v.is_some());
                if foc {
                    self.focus_line(rc);
                }
                self.label(rc, &l, if v.is_some() { tk.text } else { tk.dim });
                self.switch(rc, v, hov);
            }
            Row::Tweak(state, spec) => {
                let (hov, _clk, foc) = self.hit(i, rc, state.is_some());
                if foc {
                    self.focus_line(rc);
                }
                self.label2(rc, &tweak_title(spec), &tweak_desc(spec), tk.text, tk.dim);
                if state == Some(false) && spec.requires_confirm && self.armed == Some(spec.id) {
                    self.value(rc, again_text(), BAD, self.p(170));
                } else {
                    self.switch(rc, state, hov);
                }
            }
            Row::Item(l, v, _) => {
                let (hov, _clk, foc) = self.hit(i, rc, true);
                if foc {
                    self.focus_line(rc);
                }
                self.label(rc, &l, if hov { tk.accent } else { tk.text });
                if self.armed == Some(l.as_str()) {
                    self.value(rc, again_text(), BAD, self.p(200));
                } else if !v.is_empty() {
                    self.value(rc, &v, tk.dim, self.p(260));
                }
                self.chevron(rc, "\u{203A}", tk.dim);
            }
            Row::Slider(l, src) => {
                let (hov, _clk, foc) = self.hit(i, rc, true);
                if foc {
                    self.focus_line(rc);
                }
                self.label_w(rc, &l, tk.text, self.p(150));
                self.slider(rc, src, hov);
            }
            Row::Arrange(k) => self.arrange(k, rc),
            Row::Wifi(n, note) => {
                let (hov, _clk, foc) = self.hit(i, rc, true);
                self.wifi_row(&n, &note, rc, hov, foc);
            }
            Row::Adapter(ad, open) => {
                let (hov, _clk, foc) = self.hit(i, rc, true);
                self.adapter(&ad, &open, rc, hov, foc);
            }
            Row::Menu(e) => {
                let (hov, _clk, foc) = self.hit(i, rc, true);
                if foc {
                    self.focus_line(rc);
                }
                self.label(rc, &e.name, tk.text);
                self.switch(rc, Some(e.on), hov);
            }
            Row::Optional(_, title, picked) => {
                let (hov, _clk, foc) = self.hit(i, rc, true);
                if foc {
                    self.focus_line(rc);
                }
                self.label(rc, &title, tk.text);
                self.switch(rc, Some(picked), hov);
            }
        }
        let _ = pitch;
    }
}

/// One sidebar entry: the page's name, accent when it is the open one.
#[allow(clippy::too_many_arguments)]
fn nav_row(
    im: &mut ImState,
    fonts: &mut DpiFontCache,
    gfx: &Gfx,
    hdc: HDC,
    pages: &[Page],
    page: usize,
    tokens: &ThemeTokens,
    rad: f32,
    scale: DpiScale,
    dpi: i32,
    acts: &mut Vec<Act>,
    i: usize,
    rc: RectP,
) {
    let sel = i == page;
    let ord = im.ordinal();
    let hov = im.hovered(rc);
    let fill = if sel {
        tokens.active
    } else if hov {
        tokens.hover
    } else {
        tokens.bg
    };
    gfx.fill_round_argb(rc, rad, Gfx::argb(fill, 255));
    let color = if sel { tokens.accent } else { tokens.dim };
    let _f = fonts.font_for(hdc, FontRole::Ui, scale);
    draw_text_rect(
        hdc,
        RectP {
            left: rc.left + dpi * 14 / 96,
            top: rc.top,
            right: rc.right - dpi * 10 / 96,
            bottom: rc.bottom,
        },
        &pages[i].title,
        color,
        TEXT_CENTER_ELLIPSIS,
    );
    if im.clicked(rc) || im.activated(ord) {
        im.steal_focus(ord);
        acts.push(Act::Page(i));
    }
}

/// The floating bar at the bottom: a display change to confirm, a prompt, or a status message.
#[allow(clippy::too_many_arguments)]
fn draw_bar(
    im: &mut ImState,
    fonts: &mut DpiFontCache,
    gfx: &Gfx,
    hdc: HDC,
    rc: RectP,
    tokens: &ThemeTokens,
    rad: f32,
    scale: DpiScale,
    dpi: i32,
    prompt: Option<&Prompt>,
    pending: u32,
    msg: Option<&str>,
    busy: bool,
    edit: &TextInput,
    acts: &mut Vec<Act>,
) {
    let p = |v: i32| v * dpi / 96;
    let card = ThemeTokens::mix(tokens.bg, tokens.text, 0.05);
    if let Some(pr) = prompt {
        gfx.round_box(rc, rad, card, tokens.line);
        draw_text_rect(
            hdc,
            RectP {
                left: rc.left + p(16),
                top: rc.top,
                right: rc.left + p(232),
                bottom: rc.bottom,
            },
            &prompt_label(pr),
            tokens.text,
            TEXT_LEFT_ELLIPSIS,
        );
        let w = rc.right - rc.left;
        let field = RectP {
            left: rc.left + w * 11 / 20,
            top: rc.top + p(10),
            right: rc.right - p(12),
            bottom: rc.bottom - p(10),
        };
        gfx.round_box(field, p(6) as f32, tokens.bg, tokens.line);
        let masked = matches!(pr, Prompt::Key(..) | Prompt::EapPass(..) | Prompt::HotPass);
        let text = edit.text();
        let shown = if masked {
            "\u{2022}".repeat(text.chars().count())
        } else {
            text.clone()
        };
        draw_text_rect(
            hdc,
            RectP {
                left: field.left + p(8),
                top: field.top,
                right: field.right - p(8),
                bottom: field.bottom,
            },
            &shown,
            tokens.text,
            TEXT_LEFT_ELLIPSIS,
        );
        let cx = field.left + p(8) + edit.caret_x_px(hdc) - edit.scroll_px();
        let cy = (field.top + field.bottom) / 2;
        gfx.fill(
            RectP {
                left: cx,
                top: cy - p(9),
                right: cx + 1,
                bottom: cy + p(9),
            },
            tokens.accent,
        );
        drop(text); // the field's text (it may be a password) does not linger
    } else if pending > 0 {
        gfx.round_box(rc, rad, tokens.accent, tokens.accent);
        let msg = tf!("Оставить этот режим? Enter: оставить, Esc или {} с: вернуть", "Keep this mode? Enter keeps it, Esc or {} s goes back", ja: "このモードを維持しますか? Enter で維持、Esc または {} 秒後に元に戻ります", pt: "Manter este modo? Enter mantém, Esc ou {} s volta ao anterior", zh: "保留此模式？按 Enter 保留，按 Esc 或 {} s 后还原", es: "¿Mantener este modo? Enter lo mantiene; Esc o {} s lo revierten", de: "Diesen Modus beibehalten? Enter behält ihn, Esc oder {} s kehrt zurück", fr: "Conserver ce mode ? Entrée pour le garder, Échap ou {} s pour revenir en arrière", tr: "Bu mod kalsın mı? Enter ile onayla; Esc veya {} sn sonra geri döner", tw: "要保留此模式嗎？按 Enter 保留，按 Esc 或等待 {} 秒後還原", pending);
        draw_text_rect(
            hdc,
            RectP {
                left: rc.left + p(18),
                top: rc.top,
                right: rc.right - p(18),
                bottom: rc.bottom,
            },
            &msg,
            tokens.on_accent,
            TEXT_LEFT_ELLIPSIS,
        );
        let (bw, bh) = (p(104), p(32));
        let y = (rc.top + rc.bottom - bh) / 2;
        let cancel = RectP {
            left: rc.right - p(14) - bw * 2 - p(8),
            top: y,
            right: rc.right - p(14) - bw - p(8),
            bottom: y + bh,
        };
        let ok = RectP {
            left: cancel.right + p(8),
            top: y,
            right: cancel.right + p(8) + bw,
            bottom: y + bh,
        };
        chip(
            im,
            gfx,
            fonts,
            hdc,
            cancel,
            t!("Вернуть", "Revert", ja: "元に戻す", pt: "Reverter", zh: "还原", es: "Revertir", de: "Zurück", fr: "Revenir", tr: "Geri al", tw: "還原", ko: "되돌리기"),
            false,
            tokens,
            rad,
            scale,
            dpi,
            acts,
            Act::Confirm(false),
        );
        chip(
            im,
            gfx,
            fonts,
            hdc,
            ok,
            t!("Оставить", "Keep", ja: "維持", pt: "Manter", zh: "保留", es: "Mantener", de: "Behalten", fr: "Conserver", tr: "Koru", tw: "保留", ko: "유지"),
            true,
            tokens,
            rad,
            scale,
            dpi,
            acts,
            Act::Confirm(true),
        );
    } else if let Some(m) = msg.filter(|_| !busy) {
        gfx.round_box(rc, rad, card, tokens.line);
        let _f = fonts.font_for(hdc, FontRole::Ui, scale);
        draw_text_rect(
            hdc,
            RectP {
                left: rc.left + p(16),
                top: rc.top,
                right: rc.right - p(16),
                bottom: rc.bottom,
            },
            m,
            tokens.text,
            TEXT_LEFT_ELLIPSIS,
        );
    }
}

/// One button of the confirm bar.
#[allow(clippy::too_many_arguments)]
fn chip(
    im: &mut ImState,
    gfx: &Gfx,
    fonts: &mut DpiFontCache,
    hdc: HDC,
    rc: RectP,
    label: &str,
    primary: bool,
    tokens: &ThemeTokens,
    rad: f32,
    scale: DpiScale,
    dpi: i32,
    acts: &mut Vec<Act>,
    act: Act,
) {
    let _ = dpi;
    let ord = im.ordinal();
    let hov = im.hovered(rc);
    let fill = if primary {
        tokens.accent
    } else if hov {
        tokens.hover
    } else {
        ThemeTokens::mix(tokens.bg, tokens.text, 0.12)
    };
    let text = if primary {
        tokens.on_accent
    } else {
        tokens.text
    };
    gfx.fill_round_argb(
        rc,
        rad.min((rc.bottom - rc.top) as f32 / 2.0),
        Gfx::argb(fill, 255),
    );
    let _f = fonts.font_for(hdc, FontRole::Ui, scale);
    draw_text_rect(hdc, rc, label, text, TEXT_CENTER_ELLIPSIS);
    if im.clicked(rc) || im.activated(ord) {
        im.steal_focus(ord);
        acts.push(act);
    }
}

/// The open drop-down under its row: items, the current one marked, a click outside closes it.
#[allow(clippy::too_many_arguments)]
fn draw_pick(
    im: &mut ImState,
    fonts: &mut DpiFontCache,
    gfx: &Gfx,
    hdc: HDC,
    pk: &Pick,
    row_rc: RectP,
    client: RectP,
    tokens: &ThemeTokens,
    rad: f32,
    scale: DpiScale,
    dpi: i32,
    acts: &mut Vec<Act>,
) {
    let p = |v: i32| v * dpi / 96;
    let n = pk.items.len().min(PICK_MAX);
    let w = p(280).min(row_rc.right - row_rc.left);
    let h = p(12 + PICK_ROW * n as i32);
    let down = row_rc.bottom + h + p(12) <= client.bottom || row_rc.top - h < p(12);
    let top = if down {
        row_rc.bottom - p(2)
    } else {
        row_rc.top - h + p(2)
    };
    let left = row_rc.right - w - p(6);
    let popup = RectP {
        left,
        top,
        right: left + w,
        bottom: top + h,
    };
    gfx.round_box(
        popup,
        rad,
        ThemeTokens::mix(tokens.bg, tokens.text, 0.06),
        tokens.line,
    );
    let _f = fonts.font_for(hdc, FontRole::Ui, scale);
    let mut chosen = None;
    for j in 0..n {
        let idx = pk.top + j;
        let Some(it) = pk.items.get(idx) else { break };
        let ir = RectP {
            left: popup.left + p(6),
            top: popup.top + p(6 + (j as i32) * PICK_ROW),
            right: popup.right - p(6),
            bottom: popup.top + p(6 + (j as i32 + 1) * PICK_ROW),
        };
        if im.hovered(ir) {
            gfx.fill_round_argb(ir, p(6) as f32, Gfx::argb(tokens.hover, 255));
        }
        let mark = if pk.cur == Some(idx) {
            "\u{2713}  "
        } else {
            ""
        };
        let color = if pk.cur == Some(idx) {
            tokens.accent
        } else {
            tokens.text
        };
        draw_text_rect(
            hdc,
            RectP {
                left: ir.left + p(10),
                top: ir.top,
                right: ir.right - p(10),
                bottom: ir.bottom,
            },
            &format!("{mark}{it}"),
            color,
            TEXT_LEFT_ELLIPSIS,
        );
        let ord = im.ordinal();
        if im.clicked(ir) {
            im.steal_focus(ord);
            chosen = Some(idx);
        }
    }
    if let Some(idx) = chosen {
        acts.push(Act::Pick(idx));
    } else if im.clicked(client) {
        acts.push(Act::ClosePick); // a click anywhere else only closes the list
    }
}

/// What the prompt asks for, in the bar next to its field.
fn prompt_label(pr: &Prompt) -> String {
    match pr {
        Prompt::HotName => t!("Имя сети точки доступа (до 32 байт)", "Hotspot network name (up to 32 bytes)", ja: "ホットスポットのネットワーク名 (32 バイトまで)", pt: "Nome da rede do hotspot (até 32 bytes)", zh: "热点网络名称（最多 32 字节）", es: "Nombre de red del punto de acceso (hasta 32 bytes)", de: "Netzwerkname des Hotspots (bis zu 32 Byte)", fr: "Nom du réseau du point d’accès (32 octets maximum)", tr: "Erişim noktası ağ adı (en fazla 32 bayt)", tw: "熱點網路名稱（最多 32 位元組）").into(),
        Prompt::HotPass => t!("Новый пароль точки доступа (8–63 символа, латиница)", "New hotspot password (8–63 ASCII characters)", ja: "ホットスポットの新しいパスワード (ASCII 8 ～ 63 文字)", pt: "Nova senha do hotspot (8–63 caracteres ASCII)", zh: "新的热点密码（8–63 个 ASCII 字符）", es: "Nueva contraseña del punto de acceso (8–63 caracteres ASCII)", de: "Neues Hotspot-Kennwort (8–63 ASCII-Zeichen)", fr: "Nouveau mot de passe du point d’accès (8 à 63 caractères ASCII)", tr: "Yeni erişim noktası parolası (8-63 ASCII karakter)", tw: "新熱點密碼（8–63 個 ASCII 字元）").into(),
        Prompt::Ssid => t!("Имя скрытой сети", "Hidden network name", ja: "非表示のネットワーク名", pt: "Nome da rede oculta", zh: "隐藏网络名称", es: "Nombre de la red oculta", de: "Name des ausgeblendeten Netzwerks", fr: "Nom du réseau masqué", tr: "Gizli ağ adı", tw: "隱藏網路名稱").into(),
        Prompt::Proxy(false) => t!("Прокси: адрес:порт (пусто: убрать)", "Proxy: host:port (empty: remove)", ja: "プロキシ: ホスト:ポート (空欄で削除)", pt: "Proxy: host:porta (vazio: remover)", zh: "代理：主机:端口（留空：移除）", es: "Proxy: host:puerto (vacío: quitar)", de: "Proxy: Host:Port (leer: entfernen)", fr: "Proxy : hôte :port (vide : supprimer)", tr: "Proxy: sunucu:port (boş bırak: kaldır)", tw: "Proxy：主機:連接埠（留空：移除）").into(),
        Prompt::Proxy(true) => t!("Адрес скрипта PAC (пусто: убрать)", "PAC script address (empty: remove)", ja: "PAC スクリプトのアドレス (空欄で削除)", pt: "Endereço do script PAC (vazio: remover)", zh: "PAC 脚本地址（留空：移除）", es: "Dirección del script PAC (vacío: quitar)", de: "Adresse des PAC-Skripts (leer: entfernen)", fr: "Adresse du script PAC (vide : supprimer)", tr: "PAC betiği adresi (boş bırak: kaldır)", tw: "PAC 指令碼位址（留空：移除）").into(),
        Prompt::EapUser(n) => tf!("Имя пользователя для «{}» (домен\\имя)", "User name for \"{}\" (domain\\name)", ja: "「{}」のユーザー名 (ドメイン\\名前)", pt: "Nome de usuário para \"{}\" (domínio\\nome)", zh: "“{}”的用户名（域\\用户名）", es: "Nombre de usuario para «{}» (dominio\\nombre)", de: "Benutzername für „{}“ (Domäne\\Name)", fr: "Nom d’utilisateur pour « {} » (domain\\name)", tr: "\"{}\" için kullanıcı adı (etki alanı\\ad)", tw: "「{}」的使用者名稱（網域\\名稱）", n.ssid),
        Prompt::EapPass(n, _) => tf!("Пароль «{}»", "Password for \"{}\"", ja: "「{}」のパスワード", pt: "Senha de \"{}\"", zh: "“{}”的密码", es: "Contraseña para «{}»", de: "Kennwort für „{}“", fr: "Mot de passe pour « {} »", tr: "\"{}\" için parola", tw: "「{}」的密碼", n.ssid),
        Prompt::Key(n, true) => tf!("Пароль «{}» (пусто: открытая)", "Password for \"{}\" (empty: open)", ja: "「{}」のパスワード (空欄: オープン)", pt: "Senha de \"{}\" (vazio: aberta)", zh: "“{}”的密码（留空：开放网络）", es: "Contraseña para «{}» (vacía: red abierta)", de: "Kennwort für „{}“ (leer: offen)", fr: "Mot de passe pour « {} » (vide : réseau ouvert)", tr: "\"{}\" için parola (boş bırak: açık ağ)", tw: "「{}」的密碼（留空：開放式網路）", n.ssid),
        Prompt::Key(n, false) => tf!("Пароль «{}»", "Password for \"{}\"", ja: "「{}」のパスワード", pt: "Senha de \"{}\"", zh: "“{}”的密码", es: "Contraseña para «{}»", de: "Kennwort für „{}“", fr: "Mot de passe pour « {} »", tr: "\"{}\" için parola", tw: "「{}」的密碼", n.ssid),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use winrust_common::tweaks::{SPEED_TWEAKS, SystemBackend, TweakSpec};
    use winrust_common::winapi::RegRoot as RR;

    #[test]
    fn toggle_state_follows_value_and_default() {
        assert!(is_on(Some(0), 0, 1)); // dark theme: value 0 is "on"
        assert!(!is_on(Some(1), 0, 1));
        assert!(!is_on(None, 0, 1)); // no value: light theme
        assert!(!is_on(None, 1, 0)); // accent on title bars is off by default
    }

    #[test]
    fn every_page_has_its_keys() {
        assert_eq!(pages().len(), PAGE_KEYS.len());
        assert_eq!(page_for("ms-settings:network-status"), NET_PAGE);
        assert_eq!(page_for("ms-settings:about"), ABOUT_PAGE);
        assert_eq!(page_for("tweaks"), TWEAKS_PAGE);
        assert_eq!(page_for("speed"), TWEAKS_PAGE);
    }

    #[test]
    fn the_system_page_lists_both_tweak_tables() {
        let rows = dynamic(TWEAKS_PAGE, &mut None, None).expect("system page rows");
        let (speed, install, other) = (
            rows.iter().filter(|r| matches!(r, Row::Header(_))).count(),
            SPEED_TWEAKS.len() + winrust_common::tweaks::INSTALL_TWEAKS.len(),
            rows.iter().filter(|r| matches!(r, Row::Tweak(..))).count(),
        );
        assert_eq!(other, install); // every tweak of both tables has a row
        assert_eq!(speed, 2); // two section headers
        // without the journal the switches draw disabled
        assert!(rows.iter().all(|r| match r {
            Row::Tweak(state, _) => state.is_none(),
            _ => true,
        }));
    }

    #[test]
    fn the_theme_list_is_the_built_in_toml_themes() {
        assert_eq!(ALL_THEMES.len(), 4);
        assert_eq!(ThemeId::parse("floating dock"), Some(ThemeId::FloatingDock));
        assert_eq!(
            ThemeId::from_legacy_style("Terminal"),
            Some(ThemeId::Terminal)
        );
        assert_eq!(ThemeId::parse("no such theme"), None);
    }

    /// A system backend in memory: the journal round trip never touches the real machine.
    fn rr(r: RR) -> &'static str {
        match r {
            RR::Hklm => "HKLM",
            RR::Hkcu => "HKCU",
        }
    }

    #[derive(Default)]
    struct MockBackend {
        dword: HashMap<(&'static str, String, String), u32>,
        sz: HashMap<(&'static str, String, String), String>,
        svc: HashMap<String, u32>,
    }

    impl SystemBackend for MockBackend {
        fn reg_get_dword(&self, r: RR, k: &str, n: &str) -> std::io::Result<Option<u32>> {
            Ok(self.dword.get(&(rr(r), k.into(), n.into())).copied())
        }
        fn reg_set_dword(&mut self, r: RR, k: &str, n: &str, v: u32) -> std::io::Result<()> {
            self.dword.insert((rr(r), k.into(), n.into()), v);
            Ok(())
        }
        fn reg_get_sz(&self, r: RR, k: &str, n: &str) -> std::io::Result<Option<String>> {
            Ok(self.sz.get(&(rr(r), k.into(), n.into())).cloned())
        }
        fn reg_set_sz(&mut self, r: RR, k: &str, n: &str, v: &str) -> std::io::Result<()> {
            self.sz.insert((rr(r), k.into(), n.into()), v.into());
            Ok(())
        }
        fn reg_delete_value(&mut self, r: RR, k: &str, n: &str) -> std::io::Result<()> {
            self.sz.remove(&(rr(r), k.into(), n.into()));
            self.dword.remove(&(rr(r), k.into(), n.into()));
            Ok(())
        }
        fn service_get_start(&self, n: &str) -> std::io::Result<Option<u32>> {
            Ok(self.svc.get(n).copied())
        }
        fn service_set_start(&mut self, n: &str, t: u32) -> std::io::Result<()> {
            self.svc.insert(n.into(), t);
            Ok(())
        }
        fn task_is_enabled(&self, _n: &str) -> std::io::Result<Option<bool>> {
            Ok(None)
        }
        fn task_set_enabled(&mut self, _n: &str, _on: bool) -> std::io::Result<()> {
            Ok(())
        }
        fn hosts_get_block(&self, _m: &str) -> std::io::Result<Option<Vec<String>>> {
            Ok(None)
        }
        fn hosts_set_block(&mut self, _m: &str, _l: Option<&[&str]>) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn the_journal_applies_and_reverts_a_tweak_without_the_real_registry() {
        let dir =
            std::env::temp_dir().join(format!("winrust-settings-journal-{}", std::process::id()));
        let _ = std::fs::remove_file(&dir);
        let mut j = Journal::open(MockBackend::default(), dir.clone()).expect("journal");
        let spec: &TweakSpec = &SPEED_TWEAKS[0];
        assert!(!j.is_applied(spec).unwrap());
        j.apply(spec).expect("apply");
        assert!(j.is_applied(spec).unwrap());
        j.revert(spec.id).expect("revert");
        assert!(!j.is_applied(spec).unwrap());
        let _ = std::fs::remove_file(&dir);
    }

    #[test]
    fn the_arrangement_picture_maps_both_ways_and_keeps_displays_inside() {
        let mons = [
            display::Mon {
                x: 0,
                y: 0,
                w: 1920,
                h: 1080,
                primary: true,
            },
            display::Mon {
                x: 1920,
                y: 0,
                w: 1280,
                h: 1024,
                primary: false,
            },
        ];
        let bx = RECT {
            left: 100,
            top: 20,
            right: 500,
            bottom: 180,
        };
        let m = arr_map(&mons, bx);
        let (x0, y0) = m.dev(0, 0);
        let (x1, y1) = m.dev(3200, 1080);
        assert!(x0 >= bx.left && y0 >= bx.top && x1 <= bx.right && y1 <= bx.bottom);
        let (bx2, by2) = m.dev(1920, 500);
        assert!((m.desk(bx2, by2).0 - 1920).abs() <= 8 && (m.desk(bx2, by2).1 - 500).abs() <= 8);
    }

    #[test]
    fn slider_maps_position_to_whole_percent() {
        assert_eq!(slider_value(100, 100, 300), 0.0);
        assert_eq!(slider_value(200, 100, 300), 0.5);
        assert_eq!(slider_value(900, 100, 300), 1.0); // dragged past the end
        assert_eq!(slider_value(-5, 100, 300), 0.0);
    }

    #[test]
    fn names_and_pages() {
        assert_eq!(os_name("Windows 10 Pro", 26100), "Windows 11 Pro");
        assert_eq!(os_name("Windows 10 Pro", 19045), "Windows 10 Pro");
        assert_eq!(gb(16 << 30), "16.0 GB");
        assert_eq!(
            (
                page_for("ms-settings:about"),
                page_for("more"),
                page_for("ms-settings:display"),
                page_for("")
            ),
            (ABOUT_PAGE, 0, 0, 0)
        );
        assert_eq!(
            (
                page_for("ms-settings:sound"),
                page_for("ms-settings:personalization-colors")
            ),
            (1, 7)
        );
        assert_eq!(
            (
                page_for("bluetooth"),
                page_for("apps"),
                page_for("update"),
                page_for("network")
            ),
            (BT_PAGE, APPS_PAGE, WU_PAGE, NET_PAGE)
        );
        assert_eq!(
            (
                page_for("ms-settings:powersleep"),
                page_for("ms-settings:storagesense")
            ),
            (2, 2)
        );
    }
}
