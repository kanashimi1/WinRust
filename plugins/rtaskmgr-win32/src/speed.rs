//! Вкладка «Ускорение» (Speed): декларативный рендер на ImUi.
//!
//! Переключатели твиков рисуются циклом по winrust_common::tweaks::SPEED_TWEAKS, строки —
//! winrust_i18n::tr(spec.i18n_title) / tr(spec.i18n_desc), состояние — Journal::is_applied,
//! переключение — Journal::apply / revert (Journal::open_default()). Профили «Игра»/«Работа»
//! и кэш памяти остаются императивными (процессы и службы, не реестр) и требуют подтверждения.
//! Кадр собирается в DoubleBufferedDc; накопленные за кадр действия исполняются после
//! EndPaint, чтобы модальный диалог подтверждения не вложился в обработку WM_PAINT.
use crate::{
    app::{App, Lay, Ui},
    boost::{self, Id, State},
    data::Data,
    model::Page,
    ui::{G, Theme},
};
use winapi::um::winuser::{GetKeyState, VK_SHIFT, WM_KEYDOWN};
use winrust_common::tweaks::{SPEED_TWEAKS, TweakSpec};
use winrust_i18n::tr;
use winrust_ui::{
    dpi::DpiScale, imui::ImUi, render::gdi::DoubleBufferedDc, theme::ThemeTokens, widgets::RectP,
};

/// Действие, накопленное кадром ImUi: исполняется после отрисовки.
#[derive(Clone, Copy, Debug)]
pub enum SpeedAction {
    /// Профиль «Игра»/«Работа» или авточистка памяти — фоновый поток, как раньше.
    Boost(Id, bool),
    /// Разовая очистка кэша памяти.
    MemNow,
    /// SPEED_TWEAKS[index]: включить (apply) или вернуть (revert) через журнал.
    Tweak(usize, bool),
}

/// Токены ImUi из живой темы окна: вкладка остаётся в палитре приложения (тёмной или светлой),
/// а не в одной из встроенных тем winrust-ui, рассчитанных на цельное окно.
fn theme_tokens(th: Theme) -> ThemeTokens {
    ThemeTokens {
        bg: th.bg.c(),
        line: th.border.c(),
        hover: th.hover.c(),
        active: th.sel.c(),
        accent: th.accent.c(),
        on_accent: 0x00FF_FFFF,
        text: th.text.c(),
        dim: th.dim.c(),
    }
}

fn unpack_xy(lparam: isize) -> (i32, i32) {
    (
        (lparam & 0xFFFF) as u16 as i16 as i32,
        ((lparam >> 16) & 0xFFFF) as u16 as i16 as i32,
    )
}

fn pack_xy(x: i32, y: i32) -> isize {
    (((y as u16 as usize) << 16) | (x as u16 as usize)) as isize
}

impl App {
    /// Сырые сообщения окна → ImState вкладки; координаты пересчитываются в систему тела страницы.
    pub fn im_message(&self, msg: u32, wparam: usize, lparam: isize) {
        if self.ui.borrow().page != Page::Boost {
            return;
        }
        if msg == WM_KEYDOWN {
            // Shift для обратного Tab; клавиши идут без координат
            let shift = unsafe { GetKeyState(VK_SHIFT) } < 0;
            let mut im = self.im.borrow_mut();
            im.set_shift(shift);
            im.on_message(msg, wparam, 0);
            return;
        }
        let (dx, dy) = match self.ui.borrow().lay.as_ref() {
            Some(lay) => (lay.body.l, lay.body.t),
            None => return,
        };
        let (x, y) = unpack_xy(lparam);
        self.im
            .borrow_mut()
            .on_message(msg, wparam, pack_xy(x - dx, y - dy));
    }
}

fn running_text() -> &'static str {
    t!("выполняется…", "running…", ja: "実行中…", pt: "executando…", zh: "正在运行…", es: "en ejecución…", de: "wird ausgeführt …", fr: "en cours d’exécution…", tr: "çalışıyor…", tw: "執行中…")
}

fn running_toast(id: Id) -> String {
    tf!("{}: выполняется…", "{}: running…", ja: "{}: 実行中…", pt: "{}: executando…", zh: "{}：正在运行…", es: "{}: en curso…", de: "{}: wird ausgeführt …", fr: "{} : en cours d’exécution…", tr: "{}: çalışıyor…", tw: "{}：正在執行…", id.title())
}

/// Профили «Игра»/«Работа» включаются только после подтверждения.
fn profile_confirm_text(id: Id) -> String {
    match id {
        Id::Game => t!("Профиль «Игра» остановит службы обновления, печати и поиска и закроет фоновые программы (OneDrive, Teams и другие). Включить?", "The 'Game' profile will stop the update, printing and search services and close background programs (OneDrive, Teams, etc.). Enable?", ja: "「ゲーム」プロファイルは更新・印刷・検索のサービスを停止し、バックグラウンド プログラム (OneDrive、Teams など) を終了します。有効にしますか?", pt: "O perfil 'Jogo' parará os serviços de atualização, impressão e pesquisa e fechará programas em segundo plano (OneDrive, Teams etc.). Ativar?", zh: "「游戏」配置将停止更新、打印和搜索服务，并关闭后台程序（OneDrive、Teams 等）。要启用吗？", es: "El perfil «Juego» detendrá los servicios de actualización, impresión y búsqueda, y cerrará programas en segundo plano (OneDrive, Teams, etc.). ¿Activar?", de: "Das Profil „Spiel“ beendet die Dienste für Updates, Drucken und Suche sowie Hintergrundprogramme (OneDrive, Teams u. a.). Aktivieren?", fr: "Le profil « Jeu » arrêtera les services de mise à jour, d’impression et de recherche et fermera les programmes en arrière-plan (OneDrive, Teams, etc.). Activer ?", tr: "'Oyun' profili güncelleme, yazdırma ve arama hizmetlerini durduracak ve arka plan programlarını (OneDrive, Teams vb.) kapatacak. Etkinleştirilsin mi?", tw: "「遊戲」設定檔將停止更新、列印與搜尋服務，並關閉背景程式（OneDrive、Teams 等）。要啟用嗎？").to_string(),
        Id::Work => t!("Профиль «Работа» закроет игровые лаунчеры (Steam, Epic и другие) и остановит их службы. Включить?", "The 'Work' profile will close game launchers (Steam, Epic, etc.) and stop their services. Enable?", ja: "「作業」プロファイルはゲーム ランチャー (Steam、Epic など) を終了し、それらのサービスを停止します。有効にしますか?", pt: "O perfil 'Trabalho' fechará os iniciadores de jogos (Steam, Epic etc.) e parará os serviços deles. Ativar?", zh: "「工作」配置将关闭游戏启动器（Steam、Epic 等）并停止其服务。要启用吗？", es: "El perfil «Trabajo» cerrará los iniciadores de juegos (Steam, Epic, etc.) y detendrá sus servicios. ¿Activar?", de: "Das Profil „Arbeit“ schließt Spiel-Launcher (Steam, Epic u. a.) und stoppt deren Dienste. Aktivieren?", fr: "Le profil « Travail » fermera les lanceurs de jeux (Steam, Epic, etc.) et arrêtera leurs services. Activer ?", tr: "'İş' profili oyun başlatıcılarını (Steam, Epic vb.) kapatacak ve hizmetlerini durduracak. Etkinleştirilsin mi?", tw: "「工作」設定檔將關閉遊戲啟動器（Steam、Epic 等）並停止其服務。要啟用嗎？").to_string(),
        _ => tf!("Включить «{}»?", "Enable '{}'?", ja: "「{}」を有効にしますか?", pt: "Ativar '{}'?", zh: "要启用「{}」吗？", es: "¿Activar '{}'?", de: "'{}' aktivieren?", fr: "Activer « {} » ?", tr: "'{}' etkinleştirilsin mi?", tw: "要啟用「{}」嗎？", id.title()),
    }
}

/// Опасные твики (spec.requires_confirm) включаются только после подтверждения.
fn tweak_confirm_text(spec: &TweakSpec) -> String {
    if spec.id == "disable_vbs" {
        // прежний текст подтверждения VBS / целостности памяти (из старого act_boost)
        t!("Безопасность на основе виртуализации и целостность памяти выключатся после перезагрузки: вредоносному драйверу будет проще попасть в ядро. Включить?", "Virtualization-based security and memory integrity turn off after a reboot: a malicious driver gets into the kernel more easily. Turn on?", ja: "再起動後に仮想化ベースのセキュリティとメモリ整合性がオフになり、悪意のあるドライバーがカーネルに入り込みやすくなります。有効にしますか?", pt: "A segurança baseada em virtualização e a integridade de memória serão desligadas após reiniciar: um driver malicioso entra no kernel com mais facilidade. Ativar?", zh: "重启后将关闭基于虚拟化的安全性和内存完整性：恶意驱动更容易进入内核。要开启吗？", es: "La seguridad basada en virtualización y la integridad de memoria se desactivan tras reiniciar: un controlador malicioso entra en el kernel con más facilidad. ¿Activar?", de: "Die virtualisierungsbasierte Sicherheit und die Speicherintegrität werden nach einem Neustart ausgeschaltet: Ein schädlicher Treiber gelangt leichter in den Kernel. Einschalten?", fr: "La sécurité basée sur la virtualisation et l’intégrité de la mémoire seront désactivées après un redémarrage : un pilote malveillant pourra plus facilement accéder au noyau. Activer ?", tr: "Sanallaştırma tabanlı güvenlik ve bellek bütünlüğü yeniden başlatınca kapanır; kötü amaçlı sürücülerin çekirdeğe erişmesi kolaylaşır. Etkinleştirilsin mi?", tw: "重新啟動後將關閉虛擬化型安全性與記憶體完整性：惡意驅動程式將更容易進入核心。確定要開啟嗎？").to_string()
    } else {
        tf!("Применить «{}»? Исходные значения сохраняются в журнале, действие обратимо.", "Apply '{}'? The previous values are kept in the journal; the action is reversible.", ja: "「{}」を適用しますか?元の値はジャーナルに保存され、操作は元に戻せます。", pt: "Aplicar '{}'? Os valores anteriores ficam guardados no diário; a ação é reversível.", zh: "应用「{}」？原始值会保存在日志中，操作可撤销。", es: "¿Aplicar '{}'? Los valores anteriores se guardan en el registro; la acción es reversible.", de: "'{}' anwenden? Die vorherigen Werte liegen im Journal, die Aktion ist umkehrbar.", fr: "Appliquer « {} » ? Les valeurs précédentes sont conservées dans le journal ; l’action est réversible.", tr: "'{}' uygulansın mı? Önceki değerler günlükte saklanır, işlem geri alınabilir.", tw: "套用「{}」？原始值會保存在日誌中，動作可復原。", tr(spec.i18n_title))
    }
}

/// Один кадр вкладки: заголовок страницы рисует band, здесь только переключатели и карточка.
pub fn draw_speed(app: &App, g: &G, ui: &Ui, d: &Data, lay: &Lay) {
    let body = lay.body;
    if body.w() <= 0 || body.h() <= 0 {
        return;
    }
    let tokens = theme_tokens(ui.th);
    // раскладка уже в физических пикселях; ImUi считает в логических
    let scale = DpiScale::new((app.scale * 96.0).round() as u32);
    // состояние до кадра: журнал (реестр) и живые статусы профилей/памяти
    let applied: Vec<bool> = SPEED_TWEAKS
        .iter()
        .map(|spec| app.journal.borrow().is_applied(spec).unwrap_or(false))
        .collect();
    let mut buf = DoubleBufferedDc::new(
        g.dc.cast(),
        RectP {
            left: body.l,
            top: body.t,
            right: body.r,
            bottom: body.b,
        },
        ui.th.bg.c(),
    );
    let mut acts: Vec<SpeedAction> = Vec::new();
    {
        let mut im = app.im.borrow_mut();
        let mut fonts = app.im_fonts.borrow_mut();
        let mut frame = ImUi::begin(
            &mut im,
            &buf,
            RectP {
                left: 0,
                top: 0,
                right: body.w(),
                bottom: body.h(),
            },
            &tokens,
            &mut fonts,
            scale,
        );
        // профили: включение требует подтверждения (проверяется в run_actions)
        for id in [Id::Game, Id::Work] {
            let mut on = matches!(boost::state(id, d.is_admin), State::On);
            if frame.toggle(id.title(), id.desc(), &mut on) && !boost::is_busy(id) {
                acts.push(SpeedAction::Boost(id, on));
            }
        }
        frame.spacer(6.0);
        // разовая очистка кэша: карточка, в подзаголовке живой счётчик памяти
        let sub = match boost::state(Id::MemNow, d.is_admin) {
            State::Info(s) => s,
            State::Unavailable(s) => {
                tf!("Недоступно: {}", "Unavailable: {}", ja: "利用できません: {}", pt: "Indisponível: {}", zh: "不可用：{}", es: "No disponible: {}", de: "Nicht verfügbar: {}", fr: "Indisponible : {}", tr: "Kullanılamıyor: {}", tw: "無法使用：{}", s)
            }
            _ => running_text().to_string(),
        };
        if frame.card(Id::MemNow.title(), &sub, false, false) && !boost::is_busy(Id::MemNow) {
            acts.push(SpeedAction::MemNow);
        }
        // авточистка: без topbar недоступна — причина в подзаголовке
        let (mut on, desc, available) = match boost::state(Id::MemAuto, d.is_admin) {
            State::On => (true, Id::MemAuto.desc().to_string(), true),
            State::Off => (false, Id::MemAuto.desc().to_string(), true),
            State::Unavailable(s) => (false, s, false),
            State::Busy => (false, running_text().to_string(), false),
            State::Info(s) => (false, s, false),
        };
        if frame.toggle(Id::MemAuto.title(), &desc, &mut on)
            && available
            && !boost::is_busy(Id::MemAuto)
        {
            acts.push(SpeedAction::Boost(Id::MemAuto, on));
        }
        frame.spacer(6.0);
        // декларативные твики: один цикл по общей таблице, строки из каталога i18n
        for (i, spec) in SPEED_TWEAKS.iter().enumerate() {
            let mut on = applied.get(i).copied().unwrap_or(false);
            if frame.toggle(&tr(spec.i18n_title), &tr(spec.i18n_desc), &mut on) {
                acts.push(SpeedAction::Tweak(i, on));
            }
        }
        frame.end();
    }
    buf.commit();
    *app.speed_actions.borrow_mut() = acts;
}

/// Исполняет действия, накопленные кадром (вызывается из paint после EndPaint).
pub fn run_actions(app: &App) {
    let acts = std::mem::take(&mut *app.speed_actions.borrow_mut());
    let mut dirty = false;
    for act in acts {
        dirty = true;
        match act {
            SpeedAction::Boost(id, on) => {
                if on
                    && matches!(id, Id::Game | Id::Work)
                    && !app.confirm(&profile_confirm_text(id))
                {
                    continue;
                }
                // донор токена для программ, которые профиль запустит обратно: sihost.exe работает
                // в каждом сеансе без повышения
                let donors = app
                    .data
                    .borrow()
                    .procs
                    .iter()
                    .filter(|p| p.name.eq_ignore_ascii_case("sihost.exe"))
                    .map(|p| p.pid)
                    .collect();
                match boost::start(id, on, donors) {
                    Ok(()) => app.toast(&running_toast(id)),
                    Err(e) => app.toast(&format!("{}: {e}", id.title())),
                }
            }
            SpeedAction::MemNow => match boost::start(Id::MemNow, true, vec![]) {
                Ok(()) => app.toast(&running_toast(Id::MemNow)),
                Err(e) => app.toast(&format!("{}: {e}", Id::MemNow.title())),
            },
            SpeedAction::Tweak(i, on) => {
                let Some(spec) = SPEED_TWEAKS.get(i) else {
                    continue;
                };
                if on && spec.requires_confirm && !app.confirm(&tweak_confirm_text(spec)) {
                    continue;
                }
                let title = tr(spec.i18n_title);
                let res = {
                    let mut journal = app.journal.borrow_mut();
                    if on {
                        journal.apply(spec).map(|_| {
                            t!("включено", "on", ja: "オン", pt: "ligado", zh: "开", es: "activado", de: "an", fr: "activé", tr: "açık", tw: "開啟").to_string()
                        })
                    } else {
                        journal.revert(spec.id).map(|changed| {
                            if changed {
                                t!("возвращено как было", "restored", ja: "復元しました", pt: "restaurado", zh: "已恢复", es: "restaurado", de: "wiederhergestellt", fr: "restauré", tr: "geri yüklendi", tw: "已還原").to_string()
                            } else {
                                t!("и так было выключено", "was already off", ja: "すでにオフでした", pt: "já estava desligado", zh: "本来就是关闭的", es: "ya estaba desactivado", de: "war bereits aus", fr: "était déjà désactivé", tr: "zaten kapalıydı", tw: "本來就是關閉的").to_string()
                            }
                        })
                    }
                };
                match res {
                    Ok(msg) => app.toast(&format!("{title}: {msg}")),
                    Err(e) => app.toast(&format!("{title}: {e}")),
                }
            }
        }
    }
    if dirty {
        app.invalidate();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mouse_coords_round_trip() {
        for &(x, y) in &[(0, 0), (10, 20), (1920, 1080), (32767, 32767)] {
            assert_eq!(unpack_xy(pack_xy(x, y)), (x, y));
        }
    }

    #[test]
    fn theme_tokens_follow_the_app_palette() {
        let th = crate::ui::theme(true);
        let t = theme_tokens(th);
        assert_eq!(t.bg, th.bg.c());
        assert_eq!(t.accent, th.accent.c());
        assert_eq!(t.dim, th.dim.c());
    }
}
