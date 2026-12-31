//! Интерфейс RAM Pilot: компактное окно-утилита с вкладками
//! «Память», «Процессы», «Настройки» и «О программе».

use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Color32, CornerRadius, Layout, RichText, Stroke};

use crate::autostart;
use crate::cleaner::{self, CleanReport};
use crate::hotkey::{self, Hotkey, HotkeyManager};
use crate::i18n::{self, Language, tr};
use crate::memory::{self, MemoryStats};
use crate::processes::{self, ProcessInfo};
use crate::settings::{self, Settings};
use crate::single_instance::{self, SingleInstance};
use crate::theme;
use crate::tray::{Tray, TrayAction};
use crate::update::{self, UpdateEvent};

// ── Палитра: нейтральные серые + один настраиваемый акцент ─────────────
const BG: Color32 = Color32::from_rgb(21, 22, 24);
const SURFACE: Color32 = Color32::from_rgb(32, 34, 38);
const SURFACE_HOVER: Color32 = Color32::from_rgb(41, 44, 49);
const SURFACE_ACTIVE: Color32 = Color32::from_rgb(49, 52, 58);
const BORDER: Color32 = Color32::from_rgb(49, 52, 57);
const BORDER_STRONG: Color32 = Color32::from_rgb(75, 79, 88);
const TRACK: Color32 = Color32::from_rgb(50, 53, 58);
const TEXT: Color32 = Color32::from_rgb(230, 233, 237);
const MUTED: Color32 = Color32::from_rgb(154, 160, 168);
const DIM: Color32 = Color32::from_rgb(110, 116, 125);
/// Фон окна с включённой прозрачностью.
const BG_TRANSPARENT: Color32 = Color32::from_rgba_premultiplied(18, 19, 20, 214);

const RADIUS: u8 = 4;
/// Сторона квадратика готового цвета в настройках.
const SWATCH_SIZE: f32 = 20.0;

// Окно: одна ширина и высота для всех вкладок, чтобы оно не прыгало.
pub const WINDOW_WIDTH: f32 = 320.0;
pub const WINDOW_HEIGHT: f32 = 400.0;
const PANEL_MARGIN_X: i8 = 10;
const PANEL_MARGIN_TOP: i8 = 8;
const PANEL_MARGIN_BOTTOM: i8 = 10;
/// Иконка слева от вкладок.
const HEADER_HEIGHT: f32 = 16.0;
const TAB_HEIGHT: f32 = 23.0;
const BLOCK_HEADER_HEIGHT: f32 = 18.0;
const BLOCK_ROW_HEIGHT: f32 = 19.0;
const BLOCK_GAP: f32 = 12.0;
const COLUMN_GAP: f32 = 8.0;
const ROW_HEIGHT: f32 = 19.0;

const REFRESH_STATS: Duration = Duration::from_millis(900);
const REFRESH_PROCESSES: Duration = Duration::from_secs(2);
/// Не чаще раза в столько времени автоочистка может запускаться сама.
const AUTO_CLEAN_COOLDOWN: Duration = Duration::from_secs(90);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Memory,
    Processes,
    Settings,
    About,
}

impl Page {
    const ALL: [Self; 4] = [Self::Memory, Self::Processes, Self::Settings, Self::About];

    fn title(self) -> &'static str {
        match self {
            Self::Memory => tr("Память", "Memory"),
            Self::Processes => tr("Процессы", "Processes"),
            Self::Settings => tr("Настройки", "Settings"),
            Self::About => tr("О программе", "About"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum SettingsPage {
    #[default]
    General,
    Interface,
    Tray,
    Cleaning,
}

impl SettingsPage {
    const ALL: [Self; 4] = [Self::General, Self::Interface, Self::Tray, Self::Cleaning];

    fn title(self) -> &'static str {
        match self {
            Self::General => tr("Основные", "General"),
            Self::Interface => tr("Интерфейс", "Interface"),
            Self::Tray => tr("Трей", "Tray"),
            Self::Cleaning => tr("Очистка памяти", "Memory cleaning"),
        }
    }
}

#[derive(Clone, Debug, Default)]
enum UpdateState {
    #[default]
    Idle,
    Checking,
    NoUpdates,
    Downloading {
        version: String,
        downloaded: u64,
        total: Option<u64>,
    },
    Installing {
        version: String,
    },
    Failed {
        title: String,
        detail: String,
    },
}

impl UpdateState {
    fn busy(&self) -> bool {
        matches!(
            self,
            Self::Checking | Self::Downloading { .. } | Self::Installing { .. }
        )
    }
}

pub struct RamPilotApp {
    icon: Option<egui::TextureHandle>,
    page: Page,
    settings_page: SettingsPage,
    stats: MemoryStats,
    last_stats_at: Instant,
    processes: Vec<ProcessInfo>,
    last_processes_at: Option<Instant>,
    process_query: String,
    cleaning: bool,
    last_clean: Option<CleanReport>,
    last_clean_auto: bool,
    clean_is_auto: bool,
    clean_rx: Option<Receiver<CleanReport>>,
    tray: Option<Tray>,
    exit_requested: bool,
    tray_state: Option<u32>,
    /// Держит мьютекс единственного экземпляра, пока программа жива.
    /// На время запуска новой версии при обновлении отпускается.
    single: Option<SingleInstance>,
    /// Сигналы от повторного запуска: показать окно.
    single_rx: Receiver<()>,
    settings: Settings,
    /// Цвет меняют перетаскиванием в палитре — сохраняем файл, когда мышь отпущена.
    accent_unsaved: bool,
    last_auto_clean_at: Option<Instant>,
    autostart_enabled: bool,
    autostart_error: bool,
    applied_on_top: bool,
    /// Окно не спрятано в трей (свёрнутость проверяем отдельно по viewport).
    shown: bool,
    confirm_clean_open: bool,
    process_error: Option<(String, String)>,
    hotkeys: Option<HotkeyManager>,
    hotkey_pending: Option<Hotkey>,
    hotkey_applied: Hotkey,
    hotkey_recording: bool,
    hotkey_record_hint: bool,
    hotkey_error: bool,
    /// Физическое состояние клавиш для рекордера (см. `hotkey::newly_pressed`).
    hotkey_keys_down: [bool; 256],
    update_rx: Option<Receiver<UpdateEvent>>,
    update: UpdateState,
    update_modal: bool,
}

impl RamPilotApp {
    pub fn new(cc: &eframe::CreationContext<'_>, mut single: SingleInstance) -> Self {
        let ctx = &cc.egui_ctx;
        update::cleanup_leftovers();

        let settings = settings::load();
        theme::set_accent(settings.accent);
        i18n::set(settings.language);
        setup_style(ctx);
        // Автозапуск (--autostart) или «Запускать свёрнутой» — окно сразу живёт в трее.
        let hidden = autostart::started_hidden() || settings.start_minimized;
        if hidden {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }

        let hotkeys = HotkeyManager::new(ctx.clone());
        let mut hotkey_pending = None;
        if !settings.clean_hotkey.is_off() {
            if let Some(manager) = &hotkeys {
                manager.set(settings.clean_hotkey);
                hotkey_pending = Some(settings.clean_hotkey);
            }
        }
        let applied_on_top = settings.always_on_top;
        if applied_on_top {
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                egui::WindowLevel::AlwaysOnTop,
            ));
        }
        let stats = memory::collect();
        let tray_percent = stats.used_percent().round().clamp(0.0, 100.0) as u32;
        let wake_ctx = ctx.clone();
        let single_rx = single.listen(move || wake_ctx.request_repaint());

        Self {
            icon: load_icon_texture(ctx),
            page: Page::Memory,
            settings_page: SettingsPage::General,
            stats,
            last_stats_at: Instant::now(),
            processes: Vec::new(),
            last_processes_at: None,
            process_query: String::new(),
            cleaning: false,
            last_clean: None,
            last_clean_auto: false,
            clean_is_auto: false,
            clean_rx: None,
            tray: Tray::new(
                ctx.clone(),
                settings.language,
                tray_percent,
                settings.accent,
            ),
            exit_requested: false,
            tray_state: None,
            single: Some(single),
            single_rx,
            settings,
            accent_unsaved: false,
            last_auto_clean_at: None,
            autostart_enabled: autostart::is_enabled(),
            autostart_error: false,
            applied_on_top,
            shown: !hidden,
            confirm_clean_open: false,
            process_error: None,
            hotkeys,
            hotkey_pending,
            hotkey_applied: Hotkey::OFF,
            hotkey_recording: false,
            hotkey_record_hint: false,
            hotkey_error: false,
            hotkey_keys_down: [false; 256],
            update_rx: None,
            update: UpdateState::Idle,
            update_modal: false,
        }
    }

    /// Перейти на вкладку; список процессов держим только пока он нужен.
    fn open_page(&mut self, ctx: &egui::Context, page: Page) {
        if self.page == page {
            return;
        }
        self.page = page;
        if page == Page::Processes {
            self.refresh_processes();
        } else {
            self.processes.clear();
        }
        ctx.request_repaint();
    }

    fn reset_process_view(&mut self) {
        self.processes.clear();
        self.process_query.clear();
    }

    fn refresh_processes(&mut self) {
        self.processes = processes::all_sorted();
        self.last_processes_at = Some(Instant::now());
    }

    fn save_settings(&mut self) {
        self.settings.clamp();
        settings::save(&self.settings);
        self.accent_unsaved = false;
    }

    /// Сменить язык на лету: интерфейс, меню трея, подсказка и файл настроек.
    fn set_language(&mut self, ctx: &egui::Context, language: Language) {
        if self.settings.language == language {
            return;
        }
        self.settings.language = language;
        i18n::set(language);
        if let Some(tray) = &self.tray {
            tray.set_language(language);
        }
        self.tray_state = None;
        self.save_settings();
        self.sync_tray();
        ctx.request_repaint();
    }

    /// Сменить основной цвет на лету: интерфейс, иконка трея и настройки.
    fn set_accent(&mut self, ctx: &egui::Context, accent: [u8; 3]) {
        if self.settings.accent == accent {
            return;
        }
        self.settings.accent = accent;
        theme::set_accent(accent);
        apply_visuals(ctx);
        if let Some(tray) = &mut self.tray {
            tray.set_accent(accent);
        }
        if ctx.input(|i| i.pointer.any_down()) {
            self.accent_unsaved = true;
        } else {
            self.save_settings();
        }
        ctx.request_repaint();
    }

    fn reveal_window(&mut self, ctx: &egui::Context) {
        self.shown = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    /// Показать главную (из трея).
    fn show_window(&mut self, ctx: &egui::Context) {
        self.page = Page::Memory;
        self.reset_process_view();
        ctx.request_repaint();
        self.reveal_window(ctx);
    }

    /// Повторный запуск программы: показать уже работающее окно.
    fn handle_second_launch(&mut self, ctx: &egui::Context) {
        let mut asked = false;
        while self.single_rx.try_recv().is_ok() {
            asked = true;
        }
        if asked {
            self.show_window(ctx);
        }
    }

    /// После неудачного обновления снова занять место единственного экземпляра.
    fn reclaim_single_instance(&mut self, ctx: &egui::Context) {
        if self.single.is_some() {
            return;
        }
        let Some(mut single) = single_instance::acquire() else {
            // Мьютекс уже занял другой запущенный экземпляр — уступаем ему.
            self.exit_requested = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        };
        let wake_ctx = ctx.clone();
        self.single_rx = single.listen(move || wake_ctx.request_repaint());
        self.single = Some(single);
    }

    /// Обработать команды из трея и закрытие окна.
    fn handle_tray(&mut self, ctx: &egui::Context) {
        let actions = self.tray.as_ref().map(Tray::poll).unwrap_or_default();
        for action in actions {
            match action {
                TrayAction::Open => self.show_window(ctx),
                TrayAction::Clean => self.request_clean(ctx),
                TrayAction::Quit => {
                    self.exit_requested = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }

        // Крестик в окне не выходит из программы, а прячет её в трей.
        if ctx.input(|i| i.viewport().close_requested())
            && self.tray.is_some()
            && !self.exit_requested
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            self.shown = false;
            self.page = Page::Memory;
            self.reset_process_view();
        }
    }

    /// Обновить иконку с процентом и подсказку трея, только если процент изменился.
    fn sync_tray(&mut self) {
        if self.tray.is_none() {
            return;
        }
        let percent = self.stats.used_percent().round().clamp(0.0, 100.0) as u32;
        if self.tray_state == Some(percent) {
            return;
        }
        self.tray_state = Some(percent);
        let Some(tray) = &mut self.tray else {
            return;
        };
        tray.set_percent(percent);
        let text = match i18n::current() {
            Language::Ru => format!("RAM Pilot — занято {percent}% ОЗУ"),
            Language::En => format!("RAM Pilot — {percent}% RAM used"),
        };
        tray.set_tooltip(&text);
    }

    /// Ручная очистка: через подтверждение, если оно включено в настройках.
    fn request_clean(&mut self, ctx: &egui::Context) {
        if self.cleaning || self.confirm_clean_open {
            return;
        }
        if self.settings.confirm_clean {
            self.confirm_clean_open = true;
            self.reveal_window(ctx);
            ctx.request_repaint();
        } else {
            self.start_clean(ctx, false);
        }
    }

    fn start_clean(&mut self, ctx: &egui::Context, auto: bool) {
        if self.cleaning {
            return;
        }
        self.cleaning = true;
        self.clean_is_auto = auto;
        self.last_clean = None;
        if auto {
            self.last_auto_clean_at = Some(Instant::now());
        }

        let (tx, rx) = mpsc::channel();
        self.clean_rx = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let report = cleaner::clean();
            let _ = tx.send(report);
            ctx.request_repaint();
        });
    }

    /// Автоочистка: когда занятой памяти больше порога и с прошлой попытки
    /// прошёл cooldown.
    fn maybe_auto_clean(&mut self, ctx: &egui::Context, now: Instant) {
        if !self.settings.auto_clean || self.cleaning {
            return;
        }
        if self
            .last_auto_clean_at
            .is_some_and(|t| now.duration_since(t) < AUTO_CLEAN_COOLDOWN)
        {
            return;
        }
        if !should_auto_clean(&self.stats, self.settings.auto_clean_above_percent) {
            return;
        }
        self.start_clean(ctx, true);
    }

    fn poll_cleaner(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.clean_rx else {
            return;
        };
        match rx.try_recv() {
            Ok(report) => {
                if let Some(after) = report.after {
                    self.stats = after;
                    self.last_stats_at = Instant::now();
                }
                self.last_clean_auto = self.clean_is_auto;
                self.last_clean = Some(report);
                self.cleaning = false;
                self.clean_rx = None;
                self.last_processes_at = None;
                ctx.request_repaint();
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                self.cleaning = false;
                self.clean_rx = None;
            }
        }
    }

    fn handle_hotkeys(&mut self, ctx: &egui::Context) {
        let Some(manager) = &self.hotkeys else {
            return;
        };
        let triggered = manager.triggered();
        let results = manager.take_results();
        for (hotkey, ok) in results {
            if self.hotkey_pending != Some(hotkey) {
                // Устаревший ответ (например, снятие старого сочетания при записи).
                continue;
            }
            self.hotkey_pending = None;
            if ok {
                self.hotkey_applied = hotkey;
                self.hotkey_error = false;
                self.settings.clean_hotkey = hotkey;
            } else {
                // Не вышло — сочетания нет, показываем ошибку и предлагаем другое.
                self.hotkey_applied = Hotkey::OFF;
                self.hotkey_error = true;
                self.settings.clean_hotkey = Hotkey::OFF;
            }
            settings::save(&self.settings);
        }
        if triggered {
            self.request_clean(ctx);
        }
    }

    /// Начать запись нового сочетания: старое на время записи снимаем,
    /// чтобы его же нажатие дошло до окна, а не сработало как горячая клавиша.
    fn start_hotkey_record(&mut self) {
        if self.hotkey_recording || self.hotkeys.is_none() || self.hotkey_pending.is_some() {
            return;
        }
        self.hotkey_recording = true;
        self.hotkey_record_hint = false;
        self.hotkey_error = false;
        hotkey::snapshot_keys(&mut self.hotkey_keys_down);
        if !self.hotkey_applied.is_off() {
            if let Some(manager) = &self.hotkeys {
                manager.set(Hotkey::OFF);
            }
        }
    }

    fn cancel_hotkey_record(&mut self) {
        if !self.hotkey_recording {
            return;
        }
        self.hotkey_recording = false;
        self.hotkey_record_hint = false;
        if !self.hotkey_applied.is_off() && self.hotkey_pending.is_none() {
            if let Some(manager) = &self.hotkeys {
                self.hotkey_pending = Some(self.hotkey_applied);
                manager.set(self.hotkey_applied);
            }
        }
    }

    /// Пока идёт запись — ловим первое нажатие: Esc отменяет, подходящее
    /// сочетание сразу назначается. Голые модификаторы игнорируем.
    fn handle_hotkey_recorder(&mut self, ctx: &egui::Context) {
        if !self.hotkey_recording {
            return;
        }
        // Пишем сочетание, только пока окно на виду, в фокусе и открыта вкладка
        // «Настройки»: иначе нажатия в других программах (Alt-Tab, Ctrl+C)
        // стали бы глобальным хоткеем, а запись висела бы невидимой.
        if !self.shown || self.page != Page::Settings || !ctx.input(|i| i.focused) {
            self.cancel_hotkey_record();
            return;
        }
        let mut cancel = false;
        let mut chosen = None;
        let mut plain_key = false;
        ctx.input(|i| {
            for event in &i.events {
                let egui::Event::Key {
                    key,
                    physical_key,
                    pressed: true,
                    repeat: false,
                    modifiers,
                    ..
                } = event
                else {
                    continue;
                };
                // Физическая клавиша не зависит от раскладки и AltGr-сочетаний.
                let key = physical_key.unwrap_or(*key);
                if key == egui::Key::Escape {
                    cancel = true;
                    break;
                }
                if let Some(hotkey) = Hotkey::from_egui(key, modifiers) {
                    chosen = Some(hotkey);
                    break;
                }
                if hotkey::is_mappable(key) {
                    plain_key = true;
                }
            }
        });
        // Запасной путь: сочетание, занятое другой программой, не приходит
        // в окно событиями клавиатуры — смотрим физическое состояние клавиш.
        if !cancel && chosen.is_none() && !plain_key {
            let (esc, fresh) = hotkey::newly_pressed(&mut self.hotkey_keys_down);
            if esc {
                cancel = true;
            } else if !fresh.is_empty() {
                let mods = hotkey::held_modifiers();
                for vk in fresh {
                    if let Some(hotkey) = hotkey::from_vk(vk, mods) {
                        chosen = Some(hotkey);
                        break;
                    }
                    plain_key = true;
                }
            }
        }
        if cancel {
            self.cancel_hotkey_record();
        } else if let Some(hotkey) = chosen {
            self.hotkey_recording = false;
            self.hotkey_record_hint = false;
            self.choose_hotkey(hotkey);
        } else if plain_key {
            self.hotkey_record_hint = true;
        }
        if self.hotkey_recording {
            // Пока идёт запись — опрашиваем клавиатуру каждый кадр.
            ctx.request_repaint_after(Duration::from_millis(16));
        }
    }

    fn choose_hotkey(&mut self, hotkey: Hotkey) {
        if self.hotkeys.is_none() || self.hotkey_pending.is_some() {
            return;
        }
        let Some(manager) = &self.hotkeys else {
            return;
        };
        self.hotkey_error = false;
        self.hotkey_record_hint = false;
        self.hotkey_pending = Some(hotkey);
        manager.set(hotkey);
    }

    fn start_update_check(&mut self, ctx: &egui::Context) {
        if self.update_rx.is_some() || self.update.busy() {
            return;
        }
        self.update = UpdateState::Checking;
        self.update_modal = false;
        self.update_rx = Some(update::spawn_update(ctx.clone()));
        ctx.request_repaint();
    }

    fn poll_update(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.update_rx.take() else {
            return;
        };
        let mut events = Vec::new();
        let mut disconnected = false;
        loop {
            match rx.try_recv() {
                Ok(event) => events.push(event),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
        for event in events {
            match event {
                UpdateEvent::NoUpdates => {
                    self.update = UpdateState::NoUpdates;
                    self.update_modal = true;
                }
                UpdateEvent::Downloading { version, total } => {
                    self.update = UpdateState::Downloading {
                        version,
                        downloaded: 0,
                        total,
                    };
                    self.update_modal = true;
                }
                UpdateEvent::Progress { downloaded } => {
                    if let UpdateState::Downloading {
                        downloaded: current,
                        ..
                    } = &mut self.update
                    {
                        *current = downloaded;
                    }
                }
                UpdateEvent::Installing { version } => {
                    self.update = UpdateState::Installing { version };
                    self.update_modal = true;
                }
                UpdateEvent::Ready { version, exe } => {
                    // Новая версия запускается, пока эта копия ещё жива: отпускаем
                    // мьютекс, чтобы она смогла стать единственным экземпляром.
                    self.single = None;
                    match update::install_update(&exe) {
                        Ok(_) => {
                            // Новая версия уже запущена — эта копия закрывается.
                            self.update = UpdateState::Idle;
                            self.update_modal = false;
                            self.update_rx = None;
                            self.exit_requested = true;
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                            return;
                        }
                        Err(detail) => {
                            self.reclaim_single_instance(ctx);
                            if self.exit_requested {
                                return;
                            }
                            let title = match self.settings.language {
                                Language::Ru => {
                                    format!("Не удалось установить обновление {version}")
                                }
                                Language::En => format!("Could not install update {version}"),
                            };
                            self.update = UpdateState::Failed { title, detail };
                            self.update_modal = true;
                        }
                    }
                }
                UpdateEvent::Failed { title, detail } => {
                    self.update = UpdateState::Failed { title, detail };
                    self.update_modal = true;
                }
            }
        }
        if self.update_rx.is_none() && self.update.busy() {
            if disconnected {
                let title = match self.update {
                    UpdateState::Checking => tr(
                        "Не удалось проверить обновления",
                        "Could not check for updates",
                    ),
                    UpdateState::Installing { .. } => tr(
                        "Не удалось установить обновление",
                        "Could not install the update",
                    ),
                    _ => tr(
                        "Не удалось скачать обновление",
                        "Could not download the update",
                    ),
                };
                self.update = UpdateState::Failed {
                    title: title.to_owned(),
                    detail: tr(
                        "Фоновая задача неожиданно завершилась.",
                        "The background task ended unexpectedly.",
                    )
                    .to_owned(),
                };
                self.update_modal = true;
            } else {
                self.update_rx = Some(rx);
                // События сами будят интерфейс; редкий таймер — только страховка
                // на случай, если фоновый поток завершится молча.
                ctx.request_repaint_after(Duration::from_millis(250));
            }
        }
    }

    // ── Верхняя строка: иконка и вкладки ─────────────────────────────

    fn ui_top(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 7.0;
            if let Some(icon) = &self.icon {
                let (rect, _) = ui.allocate_exact_size(
                    egui::vec2(HEADER_HEIGHT, HEADER_HEIGHT),
                    egui::Sense::hover(),
                );
                ui.painter().image(
                    icon.id(),
                    rect,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
            let gap = 2.0;
            let available = ui.available_width();
            let widths = tab_widths(ui, available, gap);
            ui.spacing_mut().item_spacing.x = gap;
            for (page, width) in Page::ALL.into_iter().zip(widths) {
                if tab_button(ui, page.title(), page == self.page, width).clicked()
                    && page != self.page
                {
                    self.open_page(ctx, page);
                }
            }
        });
        hline(ui, BORDER);
    }

    // ── Вкладка «Память» ──────────────────────────────────────────────

    fn ui_main(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.spacing_mut().item_spacing.y = 0.0;
        let stats = self.stats;

        usage_block(
            ui,
            self.settings.language,
            tr("Физическая память", "Physical memory"),
            stats.total,
            stats.used,
            stats.used_percent(),
        );
        ui.add_space(BLOCK_GAP);
        usage_block(
            ui,
            self.settings.language,
            tr("Файл подкачки", "Page file"),
            stats.pagefile_total,
            stats.pagefile_used,
            stats.pagefile_percent(),
        );
        ui.add_space(BLOCK_GAP);
        usage_block(
            ui,
            self.settings.language,
            tr("Системный кэш", "System cache"),
            stats.cache_total,
            stats.cache_used,
            stats.cache_percent(),
        );

        ui.add_space(20.0);
        let label = if self.cleaning {
            tr("Чищу…", "Cleaning…")
        } else {
            tr("Быстрая очистка", "Quick clean")
        };
        let width = ui.available_width();
        if primary_button_wide(ui, label, !self.cleaning, width, 30.0).clicked() {
            self.request_clean(ctx);
        }

        ui.add_space(7.0);
        if self.cleaning {
            ui.label(text(
                tr(
                    "Очищаю рабочие наборы и standby-кэш…",
                    "Trimming working sets and clearing the standby cache…",
                ),
                10.5,
                MUTED,
            ));
        } else if let Some(report) = &self.last_clean {
            let (message, color) =
                clean_message(self.settings.language, report, self.last_clean_auto);
            ui.add(egui::Label::new(text(message, 10.5, color)).wrap());
        }
    }

    // ── Вкладка «Процессы» ────────────────────────────────────────────

    fn ui_processes(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.spacing_mut().item_spacing.y = 0.0;

        let search_id = egui::Id::unique("process_search");
        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::F)) {
            ctx.memory_mut(|m| m.request_focus(search_id));
        }

        let width = ui.available_width();
        self.ui_search(ui, width, search_id);
        ui.add_space(7.0);

        let raw_query = self.process_query.trim();
        let query = if raw_query.is_empty() {
            String::new()
        } else {
            raw_query.to_lowercase()
        };
        let total = self.processes.len();
        let visible_count = if query.is_empty() {
            total
        } else {
            self.processes
                .iter()
                .filter(|process| process_matches(process, &query))
                .count()
        };

        // Таблица: колонки не заезжают под полосу прокрутки.
        let table_w = (ui.available_width() - 9.0).max(200.0);
        let (mem_w, col_gap) = (70.0, 8.0);
        let name_w = (table_w - mem_w - col_gap).max(100.0);

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = col_gap;
            cell(ui, name_w, 17.0, Align::LEFT, |ui| {
                ui.label(semi(tr("Процесс", "Process"), 10.0, MUTED));
            });
            cell(ui, mem_w, 17.0, Align::RIGHT, |ui| {
                ui.label(semi(tr("Память", "Memory"), 10.0, MUTED));
            });
        });
        ui.add_space(2.0);
        hline(ui, BORDER);
        ui.add_space(2.0);

        let list_h = ui.available_height().max(60.0);
        let mut terminate: Option<(u32, String)> = None;

        if total == 0 {
            // Пустое состояние: снимок процессов не получился.
            ui.add_space(14.0);
            ui.label(semi(
                tr(
                    "Не удалось получить список процессов",
                    "Could not get the process list",
                ),
                11.5,
                TEXT,
            ));
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(text(
                    tr(
                        "Windows не вернул данные о процессах. Список обновится автоматически.",
                        "Windows did not return process data. The list will refresh automatically.",
                    ),
                    10.5,
                    MUTED,
                ))
                .wrap(),
            );
        } else if visible_count == 0 {
            // Пустое состояние: поиск ничего не нашёл.
            ui.add_space(14.0);
            ui.label(semi(tr("Ничего не найдено", "Nothing found"), 11.5, TEXT));
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(text(
                    match i18n::current() {
                        Language::Ru => {
                            format!("По названию «{raw_query}» среди процессов ничего нет.")
                        }
                        Language::En => {
                            format!("No processes match “{raw_query}”.")
                        }
                    },
                    10.5,
                    MUTED,
                ))
                .wrap(),
            );
            ui.add_space(10.0);
            if ghost_button(ui, tr("Сбросить поиск", "Clear search"), 22.0).clicked() {
                self.process_query.clear();
            }
        } else {
            let language = self.settings.language;
            egui::ScrollArea::vertical()
                .id_salt("processes_scroll")
                .auto_shrink([false, false])
                .max_height(list_h)
                .show_rows(ui, ROW_HEIGHT, visible_count, |ui, range| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let rows = self
                        .processes
                        .iter()
                        .filter(|process| process_matches(process, &query))
                        .skip(range.start)
                        .take(range.len());
                    for process in rows {
                        // ID строки привязан к PID, а не к позиции в списке:
                        // иначе после пересортировки/прокрутки открытое контекстное
                        // меню «Завершить процесс» указывало бы на чужой процесс.
                        ui.push_id(process.pid, |ui| {
                            let (rect, resp) = ui.allocate_exact_size(
                                egui::vec2(table_w, ROW_HEIGHT),
                                egui::Sense::click(),
                            );
                            if resp.hovered() {
                                ui.painter()
                                    .rect_filled(rect, CornerRadius::same(3), SURFACE);
                            }
                            resp.context_menu(|ui| {
                                if ui.button(tr("Завершить процесс", "End process")).clicked()
                                {
                                    terminate = Some((process.pid, process.name.clone()));
                                    ui.close();
                                }
                            });
                            let mut row = ui.new_child(
                                egui::UiBuilder::new()
                                    .max_rect(rect)
                                    .layout(Layout::left_to_right(Align::Center)),
                            );
                            row.spacing_mut().item_spacing.x = col_gap;
                            cell(&mut row, name_w, ROW_HEIGHT, Align::LEFT, |ui| {
                                ui.add(
                                    egui::Label::new(text(&process.name, 11.5, TEXT)).truncate(),
                                );
                            });
                            cell(&mut row, mem_w, ROW_HEIGHT, Align::RIGHT, |ui| {
                                ui.label(semi(
                                    fmt_bytes(language, process.working_set),
                                    11.0,
                                    TEXT,
                                ));
                            });
                        });
                    }
                });
        }

        if let Some((pid, name)) = terminate {
            match processes::terminate(pid) {
                Ok(()) => self.refresh_processes(),
                Err(reason) => self.process_error = Some((name, reason)),
            }
            ctx.request_repaint();
        }
    }

    fn ui_search(&mut self, ui: &mut egui::Ui, width: f32, search_id: egui::Id) {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 26.0), egui::Sense::hover());
        let focused = ui.memory(|m| m.has_focus(search_id));
        let radius = CornerRadius::same(RADIUS);

        ui.painter().rect_filled(rect, radius, SURFACE);
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, if focused { theme::accent() } else { BORDER }),
            egui::StrokeKind::Inside,
        );

        let has_query = !self.process_query.is_empty();
        let clear_w = if has_query { 24.0 } else { 0.0 };
        let edit_rect = egui::Rect::from_min_max(
            egui::pos2(rect.left() + 9.0, rect.top() + 3.0),
            egui::pos2(rect.right() - 4.0 - clear_w, rect.bottom() - 3.0),
        );
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(edit_rect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        child.add(
            egui::TextEdit::singleline(&mut self.process_query)
                .id(search_id)
                .hint_text(
                    RichText::new(tr("Поиск по названию", "Search by name"))
                        .size(11.0)
                        .color(DIM),
                )
                .font(egui::TextStyle::Body)
                .text_color(TEXT)
                .frame(egui::Frame::NONE)
                .margin(egui::Margin::ZERO)
                .desired_width(edit_rect.width()),
        );

        if has_query {
            let center = egui::pos2(rect.right() - 13.0, rect.center().y);
            let hit = egui::Rect::from_center_size(center, egui::vec2(20.0, 20.0));
            let resp = ui
                .interact(
                    hit,
                    ui.make_persistent_id("clear_search"),
                    egui::Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            let color = if resp.hovered() { TEXT } else { MUTED };
            let s = 3.2;
            ui.painter().line_segment(
                [
                    egui::pos2(center.x - s, center.y - s),
                    egui::pos2(center.x + s, center.y + s),
                ],
                Stroke::new(1.3, color),
            );
            ui.painter().line_segment(
                [
                    egui::pos2(center.x - s, center.y + s),
                    egui::pos2(center.x + s, center.y - s),
                ],
                Stroke::new(1.3, color),
            );
            if resp.clicked() {
                self.process_query.clear();
            }
        }
    }

    // ── Вкладка «Настройки» ───────────────────────────────────────────

    fn ui_settings(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.spacing_mut().item_spacing.y = 0.0;
        let gap = 4.0;
        let natural = SettingsPage::ALL
            .map(|section| galley(ui, semi(section.title(), 10.5, TEXT)).size().x + 10.0);
        let total: f32 = natural.iter().sum::<f32>() + gap * 3.0;
        let available = ui.available_width();
        let scale = if total > available {
            (available - gap * 3.0).max(1.0) / (total - gap * 3.0)
        } else {
            1.0
        };
        let mut selected = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (section, need) in SettingsPage::ALL.into_iter().zip(natural) {
                let width = (need * scale).floor();
                if chip(ui, section.title(), self.settings_page == section, width).clicked()
                    && self.settings_page != section
                {
                    selected = Some(section);
                }
            }
        });
        if let Some(section) = selected {
            self.settings_page = section;
            ctx.request_repaint();
        }
        ui.add_space(11.0);
        match self.settings_page {
            SettingsPage::General => self.ui_settings_general(ui),
            SettingsPage::Interface => self.ui_settings_interface(ui, ctx),
            SettingsPage::Tray => {
                ui.label(text(tr("Пока что пусто.", "Nothing here yet."), 11.0, DIM));
            }
            SettingsPage::Cleaning => self.ui_settings_cleaning(ui),
        }
    }

    fn ui_settings_general(&mut self, ui: &mut egui::Ui) {
        let mut changed = false;

        changed |= checkbox(
            ui,
            &mut self.settings.always_on_top,
            tr("Поверх остальных окон", "Always on top"),
        )
        .on_hover_text(tr(
            "Окно RAM Pilot всегда будет выше других окон.",
            "Keep the RAM Pilot window above other windows.",
        ))
        .changed();
        ui.add_space(4.0);

        let mut autostart = self.autostart_enabled;
        if checkbox(
            ui,
            &mut autostart,
            tr("Запуск при загрузке системы", "Launch at Windows startup"),
        )
        .on_hover_text(tr(
            "Добавляет RAM Pilot в автозагрузку Windows.",
            "Adds RAM Pilot to Windows startup.",
        ))
        .changed()
        {
            if autostart::set(autostart) {
                self.autostart_enabled = autostart;
                self.autostart_error = false;
            } else {
                self.autostart_error = true;
            }
        }
        ui.add_space(4.0);

        changed |= checkbox(
            ui,
            &mut self.settings.start_minimized,
            tr("Запускать свёрнутой", "Start minimized"),
        )
        .on_hover_text(tr(
            "При запуске окно не показывается — программа сразу живёт в трее.",
            "On launch, the window stays hidden and the app starts in the tray.",
        ))
        .changed();
        ui.add_space(4.0);

        changed |= checkbox(
            ui,
            &mut self.settings.confirm_clean,
            tr("Спрашивать подтверждение очистки", "Ask before cleaning"),
        )
        .on_hover_text(tr(
            "Перед ручной очисткой памяти (кнопка, трей или горячая клавиша) \
             программа спросит подтверждение.",
            "Ask for confirmation before manual memory cleaning (button, tray, or hotkey).",
        ))
        .changed();

        if self.autostart_error {
            ui.add_space(6.0);
            ui.add(
                egui::Label::new(text(
                    tr(
                        "Ошибка: не удалось изменить автозапуск. Проверь доступ к реестру \
                         (HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run).",
                        "Error: could not change autostart. Check access to the registry \
                         (HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run).",
                    ),
                    11.0,
                    TEXT,
                ))
                .wrap(),
            );
        }

        if changed {
            self.save_settings();
        }
    }

    fn ui_settings_interface(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let mut selected_language = None;
        ui.horizontal(|ui| {
            ui.label(text(
                tr("Язык интерфейса", "Interface language"),
                11.5,
                TEXT,
            ));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for language in Language::ALL.into_iter().rev() {
                    let active = self.settings.language == language;
                    if chip(ui, language.label(), active, 62.0).clicked() && !active {
                        selected_language = Some(language);
                    }
                }
            });
        });
        if let Some(language) = selected_language {
            self.set_language(ctx, language);
        }

        ui.add_space(13.0);
        hline(ui, BORDER);
        ui.add_space(11.0);

        let mut accent = self.settings.accent;
        ui.horizontal(|ui| {
            ui.label(text(tr("Основной цвет", "Accent color"), 11.5, TEXT));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(text(theme::hex(accent), 10.5, MUTED));
            });
        });
        ui.add_space(7.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for preset in theme::PRESETS {
                let selected = accent == preset;
                if swatch(ui, preset, selected)
                    .on_hover_text(theme::hex(preset))
                    .clicked()
                    && !selected
                {
                    accent = preset;
                }
            }
            if let Some(picked) = custom_swatch(ui, accent, !theme::PRESETS.contains(&accent)) {
                accent = picked;
            }
        });
        if accent != self.settings.accent {
            self.set_accent(ctx, accent);
        }

        ui.add_space(13.0);
        hline(ui, BORDER);
        ui.add_space(11.0);

        let changed = checkbox(
            ui,
            &mut self.settings.transparent_background,
            tr("Использовать прозрачный фон", "Use transparent background"),
        )
        .on_hover_text(tr(
            "Фон окна становится полупрозрачным — сквозь него видно рабочий стол. \
             Текст и элементы остаются читаемыми.",
            "Makes the window background semi-transparent so the desktop shows through. \
             Text and controls stay readable.",
        ))
        .changed();
        if changed {
            self.save_settings();
        }
    }

    fn ui_settings_cleaning(&mut self, ui: &mut egui::Ui) {
        let mut changed = false;
        let auto_was = self.settings.auto_clean;

        section_title(ui, tr("Горячие клавиши", "Hotkeys"));
        ui.add_space(7.0);
        let recording = self.hotkey_recording;
        let shown = if recording {
            Hotkey::OFF
        } else {
            self.hotkey_pending.unwrap_or(self.settings.clean_hotkey)
        };
        let can_edit = self.hotkeys.is_some() && self.hotkey_pending.is_none();
        let field_text = if recording {
            tr("Нажмите сочетание…", "Press a shortcut…").to_owned()
        } else {
            shown.label(self.settings.language)
        };
        let (mut start_record, mut cancel_record, mut clear) = (false, false, false);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.label(text(tr("Очистка памяти:", "Clean memory:"), 11.5, TEXT));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if recording || !shown.is_off() {
                    let hint = if recording {
                        tr("Отмена (Esc)", "Cancel (Esc)")
                    } else {
                        tr("Убрать сочетание", "Remove shortcut")
                    };
                    if icon_button_x(ui, can_edit).on_hover_text(hint).clicked() {
                        if recording {
                            cancel_record = true;
                        } else {
                            clear = true;
                        }
                    }
                }
                let field = hotkey_field(ui, &field_text, recording, can_edit, 128.0);
                if can_edit {
                    let hint = if recording {
                        tr("Esc — отмена", "Esc to cancel")
                    } else {
                        tr(
                            "Нажми, чтобы назначить сочетание клавиш",
                            "Click to assign a shortcut",
                        )
                    };
                    if field.on_hover_text(hint).clicked() {
                        if recording {
                            cancel_record = true;
                        } else {
                            start_record = true;
                        }
                    }
                }
            });
        });
        if start_record {
            self.start_hotkey_record();
        } else if cancel_record {
            self.cancel_hotkey_record();
        } else if clear {
            self.choose_hotkey(Hotkey::OFF);
        }

        ui.add_space(5.0);
        if self.hotkey_error {
            ui.add(
                egui::Label::new(text(
                    tr(
                        "Ошибка: не удалось назначить сочетание — возможно, его уже занимает \
                         другая программа. Назначь другое.",
                        "Error: could not assign the shortcut — another program may already \
                         be using it. Choose a different one.",
                    ),
                    11.0,
                    TEXT,
                ))
                .wrap(),
            );
        } else if self.hotkeys.is_none() {
            ui.label(text(
                tr(
                    "Ошибка: не удалось запустить обработчик горячих клавиш.",
                    "Error: could not start the hotkey listener.",
                ),
                11.0,
                TEXT,
            ));
        } else if recording {
            let (message, color) = if self.hotkey_record_hint {
                (
                    tr(
                        "Нужен модификатор: Ctrl, Alt или Shift (или клавиша F1–F24).",
                        "A modifier is required: Ctrl, Alt, or Shift (or an F1–F24 key).",
                    ),
                    MUTED,
                )
            } else {
                (
                    tr(
                        "Нажми сочетание… Esc — отмена.",
                        "Press a shortcut… Esc to cancel.",
                    ),
                    DIM,
                )
            };
            ui.label(text(message, 10.5, color));
        }

        ui.add_space(13.0);
        hline(ui, BORDER);
        ui.add_space(11.0);

        section_title(ui, tr("Автоочистка", "Auto-clean"));
        ui.add_space(7.0);
        changed |= checkbox(
            ui,
            &mut self.settings.auto_clean,
            tr(
                "Чистить при занятости выше",
                "Clean when memory usage exceeds",
            ),
        )
        .changed();
        ui.add_space(3.0);
        ui.horizontal(|ui| {
            ui.add_space(22.0);
            ui.add_enabled_ui(self.settings.auto_clean, |ui| {
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut self.settings.auto_clean_above_percent)
                            .range(Settings::MIN_PERCENT..=Settings::MAX_PERCENT)
                            .speed(1.0)
                            .suffix("%"),
                    )
                    .changed();
            });
            ui.label(text(
                tr("занятой ОЗУ", "of RAM used"),
                11.0,
                if self.settings.auto_clean { MUTED } else { DIM },
            ));
        });
        if changed {
            self.settings.clamp();
            if !auto_was && self.settings.auto_clean {
                // Включили автоочистку — пусть сработает сразу, если память уже забита.
                self.last_auto_clean_at = None;
            }
            settings::save(&self.settings);
        }
    }

    // ── Вкладка «О программе» ─────────────────────────────────────────

    fn ui_about(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            if let Some(icon) = &self.icon {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(52.0, 52.0), egui::Sense::hover());
                ui.painter().image(
                    icon.id(),
                    rect,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
            ui.vertical(|ui| {
                ui.add_space(7.0);
                ui.label(bold("RAM Pilot", 18.0, TEXT));
                ui.add_space(1.0);
                ui.label(text(
                    match i18n::current() {
                        Language::Ru => {
                            format!("Версия {} · лицензия MIT", env!("CARGO_PKG_VERSION"))
                        }
                        Language::En => {
                            format!("Version {} · MIT License", env!("CARGO_PKG_VERSION"))
                        }
                    },
                    10.5,
                    MUTED,
                ));
            });
        });
        ui.add_space(9.0);
        ui.add(
            egui::Label::new(text(
                tr(
                    "Умный клинер оперативной памяти для Windows. Открытый исходный код, \
                     без рекламы и телеметрии.",
                    "A smart RAM cleaner for Windows. Open source, with no ads or telemetry.",
                ),
                11.0,
                MUTED,
            ))
            .wrap(),
        );
        ui.add_space(11.0);
        hline(ui, BORDER);
        ui.add_space(3.0);

        let github = action_row(
            ui,
            tr("GitHub программы", "Project GitHub"),
            "semetriya/ram-pilot",
            theme::accent(),
            theme::accent_hover(),
            true,
        );
        if github.clicked() {
            ctx.open_url(egui::OpenUrl::new_tab(update::REPO_URL));
        }
        ui.add_space(2.0);

        let (value, value_color, enabled) = match &self.update {
            UpdateState::Checking => (tr("Проверяю…", "Checking…").to_owned(), MUTED, false),
            UpdateState::Downloading {
                downloaded, total, ..
            } => {
                let percent = total
                    .filter(|total| *total > 0)
                    .map(|total| format!(" {}%", (downloaded * 100 / total).min(100)))
                    .unwrap_or_default();
                (
                    format!("{}{percent}", tr("Скачиваю…", "Downloading…")),
                    MUTED,
                    false,
                )
            }
            UpdateState::Installing { .. } => {
                (tr("Устанавливаю…", "Installing…").to_owned(), MUTED, false)
            }
            _ => (
                tr("Проверить наличие обновления", "Check for updates").to_owned(),
                theme::accent(),
                true,
            ),
        };
        let hover_color = if enabled {
            theme::accent_hover()
        } else {
            value_color
        };
        let check = action_row(
            ui,
            tr("Обновления", "Updates"),
            &value,
            value_color,
            hover_color,
            enabled,
        );
        if check.clicked() {
            self.start_update_check(ctx);
        }

        ui.add_space((ui.available_height() - 16.0).max(8.0));
        ui.vertical_centered(|ui| {
            ui.label(text("© 2026 semetriya · MIT", 10.0, DIM));
        });
    }

    // ── Всплывающие окна ──────────────────────────────────────────────

    fn show_modals(&mut self, ctx: &egui::Context) {
        if self.confirm_clean_open {
            self.modal_confirm_clean(ctx);
        }
        if self.process_error.is_some() {
            self.modal_process_error(ctx);
        }
        if self.update_modal {
            self.modal_update(ctx);
        }
    }

    fn modal_process_error(&mut self, ctx: &egui::Context) {
        let Some((name, reason)) = &self.process_error else {
            return;
        };
        let mut close = false;
        let response = egui::Modal::new(egui::Id::unique("process_error"))
            .frame(modal_frame())
            .backdrop_color(Color32::from_black_alpha(150))
            .show(ctx, |ui| {
                ui.set_width(232.0);
                ui.label(semi(
                    tr("Не удалось завершить процесс", "Could not end the process"),
                    12.5,
                    TEXT,
                ));
                ui.add_space(5.0);
                ui.add(
                    egui::Label::new(text(
                        match i18n::current() {
                            Language::Ru => {
                                format!("Ошибка: не удалось завершить «{name}» — {reason}.")
                            }
                            Language::En => {
                                format!("Error: could not end “{name}” — {reason}.")
                            }
                        },
                        10.5,
                        TEXT,
                    ))
                    .wrap(),
                );
                ui.add_space(12.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ghost_button(ui, tr("Закрыть", "Close"), 24.0).clicked() {
                        close = true;
                    }
                });
            });
        if close || response.should_close() {
            self.process_error = None;
        }
    }

    fn modal_confirm_clean(&mut self, ctx: &egui::Context) {
        let mut decision: Option<bool> = None;
        let response = egui::Modal::new(egui::Id::unique("confirm_clean"))
            .frame(modal_frame())
            .backdrop_color(Color32::from_black_alpha(150))
            .show(ctx, |ui| {
                ui.set_width(240.0);
                ui.label(semi(tr("Очистить память?", "Clean memory?"), 12.5, TEXT));
                ui.add_space(5.0);
                ui.add(
                    egui::Label::new(text(
                        tr(
                            "Освободить standby-кэш и рабочие наборы фоновых процессов?",
                            "Free the standby cache and trim working sets of background processes?",
                        ),
                        10.5,
                        MUTED,
                    ))
                    .wrap(),
                );
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ghost_button(ui, tr("Отмена", "Cancel"), 26.0).clicked() {
                        decision = Some(false);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if primary_button(ui, tr("Очистить", "Clean"), !self.cleaning).clicked()
                        {
                            decision = Some(true);
                        }
                    });
                });
            });

        if decision == Some(true) {
            self.confirm_clean_open = false;
            self.start_clean(ctx, false);
        } else if decision == Some(false) || response.should_close() {
            self.confirm_clean_open = false;
        }
    }

    fn modal_update(&mut self, ctx: &egui::Context) {
        let state = self.update.clone();
        let language = self.settings.language;
        let version_title = |version: &str| match language {
            Language::Ru => format!("Вышла версия {version}"),
            Language::En => format!("Version {version} is available"),
        };
        let mut close = false;

        let response = egui::Modal::new(egui::Id::unique("update_modal"))
            .frame(modal_frame())
            .backdrop_color(Color32::from_black_alpha(150))
            .show(ctx, |ui| {
                ui.set_width(232.0);
                match &state {
                    UpdateState::NoUpdates => {
                        ui.add(
                            egui::Label::new(text(
                                tr("Пока что нет обновлений", "No updates available"),
                                12.0,
                                TEXT,
                            ))
                            .wrap(),
                        );
                        ui.add_space(12.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ghost_button(ui, tr("Закрыть", "Close"), 24.0).clicked() {
                                close = true;
                            }
                        });
                    }
                    UpdateState::Downloading {
                        version,
                        downloaded,
                        total,
                    } => {
                        ui.label(semi(version_title(version), 12.5, TEXT));
                        ui.add_space(5.0);
                        ui.add(
                            egui::Label::new(text(
                                tr("Скачиваю обновление…", "Downloading update…"),
                                10.5,
                                MUTED,
                            ))
                            .wrap(),
                        );
                        ui.add_space(9.0);
                        let bar_width = ui.available_width();
                        progress_bar(ui, *downloaded, *total, bar_width);
                        ui.add_space(5.0);
                        let unit = language.pick("МБ", "MB");
                        let status = match total {
                            Some(total) if *total > 0 => format!(
                                "{} {} {} {unit}",
                                fmt_mb(language, *downloaded),
                                language.pick("из", "of"),
                                fmt_mb(language, *total),
                            ),
                            _ => format!("{} {unit}", fmt_mb(language, *downloaded)),
                        };
                        ui.label(text(status, 10.5, DIM));
                    }
                    UpdateState::Installing { version } => {
                        ui.label(semi(version_title(version), 12.5, TEXT));
                        ui.add_space(5.0);
                        ui.add(
                            egui::Label::new(text(
                                tr(
                                    "Устанавливаю обновление и перезапускаю RAM Pilot…",
                                    "Installing the update and restarting RAM Pilot…",
                                ),
                                10.5,
                                MUTED,
                            ))
                            .wrap(),
                        );
                    }
                    UpdateState::Failed { title, detail } => {
                        ui.add(egui::Label::new(semi(title.clone(), 12.5, TEXT)).wrap());
                        ui.add_space(5.0);
                        ui.add(egui::Label::new(text(detail.clone(), 10.5, MUTED)).wrap());
                        ui.add_space(12.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ghost_button(ui, tr("Закрыть", "Close"), 24.0).clicked() {
                                close = true;
                            }
                        });
                    }
                    UpdateState::Checking | UpdateState::Idle => {
                        close = true;
                    }
                }
            });

        if close || (response.should_close() && !self.update.busy()) {
            self.update_modal = false;
            if !self.update.busy() {
                self.update = UpdateState::Idle;
            }
        }
    }
}

impl eframe::App for RamPilotApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_second_launch(ctx);
        self.handle_tray(ctx);
        self.handle_hotkeys(ctx);
        self.handle_hotkey_recorder(ctx);
        self.poll_cleaner(ctx);
        self.poll_update(ctx);

        let now = Instant::now();
        if now.duration_since(self.last_stats_at) >= REFRESH_STATS {
            self.stats = memory::collect();
            self.last_stats_at = now;
        }

        // «Поверх остальных окон» применяем, когда настройка изменилась.
        if self.applied_on_top != self.settings.always_on_top {
            self.applied_on_top = self.settings.always_on_top;
            let level = if self.applied_on_top {
                egui::WindowLevel::AlwaysOnTop
            } else {
                egui::WindowLevel::Normal
            };
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(level));
        }

        if self.accent_unsaved && !ctx.input(|i| i.pointer.any_down()) {
            self.save_settings();
        }

        self.maybe_auto_clean(ctx, now);
        self.sync_tray();

        // Плавно обновляем цифры и список процессов только когда окно реально
        // видно; в трее, свёрнутом или перекрытом виде просыпаемся реже — к
        // следующему сбору статистики.
        let on_screen = self.shown && ctx.input(|i| i.viewport().visible().unwrap_or(true));

        if on_screen
            && self.page == Page::Processes
            && self
                .last_processes_at
                .is_none_or(|t| now.duration_since(t) >= REFRESH_PROCESSES)
        {
            self.refresh_processes();
        }

        let next_tick = if on_screen {
            Duration::from_millis(200)
        } else {
            REFRESH_STATS
                .saturating_sub(now.duration_since(self.last_stats_at))
                .max(Duration::from_millis(50))
        };
        ctx.request_repaint_after(next_tick);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let margin = egui::Margin {
            left: PANEL_MARGIN_X,
            right: PANEL_MARGIN_X,
            top: PANEL_MARGIN_TOP,
            bottom: PANEL_MARGIN_BOTTOM,
        };
        let fill = if self.settings.transparent_background {
            BG_TRANSPARENT
        } else {
            BG
        };
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(fill).inner_margin(margin))
            .show(ui, |ui| {
                self.ui_top(ui, &ctx);
                ui.add_space(11.0);
                match self.page {
                    Page::Memory => self.ui_main(ui, &ctx),
                    Page::Processes => self.ui_processes(ui, &ctx),
                    Page::Settings => self.ui_settings(ui, &ctx),
                    Page::About => self.ui_about(ui, &ctx),
                }
            });
        self.show_modals(&ctx);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        if self.settings.transparent_background {
            [0.0, 0.0, 0.0, 0.0]
        } else {
            BG.to_normalized_gamma_f32()
        }
    }
}

// ── Оформление ──────────────────────────────────────────────────────────

fn setup_style(ctx: &egui::Context) {
    ctx.set_theme(egui::ThemePreference::Dark);

    // Inter с кириллицей: вариативный шрифт, жирность задаём через variation("wght", ..).
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "Inter".to_owned(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!(
            "../assets/fonts/Inter.ttf"
        ))),
    );
    if let Some(family) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
        family.insert(0, "Inter".to_owned());
    }
    ctx.set_fonts(fonts);

    apply_visuals(ctx);

    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = egui::vec2(7.0, 4.0);
        style.spacing.button_padding = egui::vec2(8.0, 3.0);
        style.spacing.interact_size.y = 21.0;
        // Подсказки при наведении — почти сразу, а не через полсекунды.
        style.interaction.tooltip_delay = 0.2;
        // И не шире окна, иначе длинный текст обрезается по краю.
        style.spacing.tooltip_width = 215.0;
        style.text_styles.insert(
            egui::TextStyle::Body,
            egui::FontId::new(11.0, egui::FontFamily::Proportional),
        );
        style.text_styles.insert(
            egui::TextStyle::Button,
            egui::FontId::new(11.0, egui::FontFamily::Proportional),
        );
    });
}

/// Применить нейтральную палитру и текущий основной цвет к виджетам egui.
fn apply_visuals(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG;
    visuals.window_fill = BG;
    visuals.window_stroke = Stroke::new(1.0, BORDER_STRONG);
    visuals.window_corner_radius = CornerRadius::same(6);
    visuals.menu_corner_radius = CornerRadius::same(4);
    visuals.extreme_bg_color = SURFACE;
    visuals.text_edit_bg_color = Some(SURFACE);
    visuals.faint_bg_color = Color32::from_rgb(37, 39, 44);
    visuals.override_text_color = Some(TEXT);
    visuals.selection.bg_fill = theme::accent_selected();
    visuals.selection.stroke = Stroke::new(1.0, TEXT);
    // В интерфейсе один акцент, поэтому служебные цвета egui тоже нейтральные.
    visuals.hyperlink_color = theme::accent();
    visuals.warn_fg_color = TEXT;
    visuals.error_fg_color = TEXT;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.inactive.bg_fill = SURFACE;
    visuals.widgets.inactive.weak_bg_fill = SURFACE;
    visuals.widgets.inactive.corner_radius = CornerRadius::same(RADIUS);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, BORDER_STRONG);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.5, TEXT);
    visuals.widgets.hovered.bg_fill = SURFACE_HOVER;
    visuals.widgets.hovered.weak_bg_fill = SURFACE_HOVER;
    visuals.widgets.hovered.corner_radius = CornerRadius::same(RADIUS);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, theme::accent());
    visuals.widgets.active.fg_stroke = Stroke::new(1.5, TEXT);
    visuals.widgets.active.bg_fill = SURFACE_ACTIVE;
    visuals.widgets.active.weak_bg_fill = SURFACE_ACTIVE;
    visuals.widgets.active.corner_radius = CornerRadius::same(RADIUS);
    visuals.widgets.open.corner_radius = CornerRadius::same(RADIUS);
    ctx.set_visuals(visuals);
}

fn load_icon_texture(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let image = image::load_from_memory(include_bytes!("../assets/icon.png"))
        .ok()?
        .into_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    let color_image = egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw());
    Some(ctx.load_texture("ram-pilot-icon", color_image, egui::TextureOptions::LINEAR))
}

/// Подходит ли процесс под поисковый запрос (уже в нижнем регистре).
fn process_matches(process: &ProcessInfo, query_lower: &str) -> bool {
    query_lower.is_empty() || process.name_lower.contains(query_lower)
}

// ── Виджеты ─────────────────────────────────────────────────────────────

fn galley(ui: &egui::Ui, rich: RichText) -> std::sync::Arc<egui::Galley> {
    egui::WidgetText::from(rich).into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        egui::TextStyle::Button,
    )
}

fn modal_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, BORDER_STRONG))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::same(13))
}

/// Ширины вкладок: по тексту с отступами; если места больше — делим поровну,
/// если меньше — пропорционально сжимаем, чтобы все четыре влезли.
fn tab_widths(ui: &egui::Ui, available: f32, gap: f32) -> [f32; 4] {
    let natural = Page::ALL.map(|page| galley(ui, semi(page.title(), 11.0, TEXT)).size().x + 10.0);
    let gaps = gap * (natural.len() as f32 - 1.0);
    let total: f32 = natural.iter().sum::<f32>() + gaps;
    let mut widths = [0.0f32; 4];
    if total <= available {
        let extra = (available - total) / natural.len() as f32;
        for (width, need) in widths.iter_mut().zip(&natural) {
            *width = need + extra;
        }
    } else {
        let usable = (available - gaps).max(1.0);
        let scale = usable / (total - gaps).max(1.0);
        for (width, need) in widths.iter_mut().zip(&natural) {
            *width = (need * scale).floor();
        }
    }
    widths
}

fn tab_button(ui: &mut egui::Ui, label: &str, active: bool, width: f32) -> egui::Response {
    let color = if active { TEXT } else { MUTED };
    let rich = if active {
        semi(label, 11.0, color)
    } else {
        text(label, 11.0, color)
    };
    let galley = galley(ui, rich);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, TAB_HEIGHT), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);

    let radius = CornerRadius::same(RADIUS);
    if active {
        ui.painter().rect_filled(rect, radius, SURFACE);
        let line = egui::Rect::from_min_max(
            egui::pos2(rect.left() + 7.0, rect.bottom() - 2.0),
            egui::pos2(rect.right() - 7.0, rect.bottom()),
        );
        ui.painter()
            .rect_filled(line, CornerRadius::same(1), theme::accent());
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, radius, SURFACE);
    }

    let pos = rect.center() - galley.size() / 2.0 - egui::vec2(0.0, 1.0);
    ui.painter().galley(pos, galley, color);
    resp
}

/// Главная кнопка на всю ширину: «Быстрая очистка».
fn primary_button_wide(
    ui: &mut egui::Ui,
    label: &str,
    enabled: bool,
    width: f32,
    height: f32,
) -> egui::Response {
    let fg = if enabled { theme::on_accent() } else { MUTED };
    let galley = galley(ui, semi(label, 11.5, fg));
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, height), sense);
    let resp = if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    };
    let fill = if !enabled {
        SURFACE_ACTIVE
    } else if resp.is_pointer_button_down_on() {
        theme::accent_active()
    } else if resp.hovered() {
        theme::accent_hover()
    } else {
        theme::accent()
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(RADIUS), fill);
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, fg);
    resp
}

/// Основная кнопка обычного размера (для диалогов).
fn primary_button(ui: &mut egui::Ui, label: &str, enabled: bool) -> egui::Response {
    let fg = if enabled { theme::on_accent() } else { MUTED };
    let galley = galley(ui, semi(label, 11.5, fg));
    let width = (galley.size().x + 28.0).max(96.0);
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, 26.0), sense);
    let resp = if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    };
    let fill = if !enabled {
        SURFACE_ACTIVE
    } else if resp.is_pointer_button_down_on() {
        theme::accent_active()
    } else if resp.hovered() {
        theme::accent_hover()
    } else {
        theme::accent()
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(RADIUS), fill);
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, fg);
    resp
}

fn ghost_button(ui: &mut egui::Ui, label: &str, height: f32) -> egui::Response {
    let galley = galley(ui, text(label, 11.0, TEXT));
    let size = egui::vec2(galley.size().x + 18.0, height);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);

    let (fill, border) = if resp.is_pointer_button_down_on() {
        (SURFACE_ACTIVE, BORDER_STRONG)
    } else if resp.hovered() {
        (SURFACE_HOVER, BORDER_STRONG)
    } else {
        (SURFACE, BORDER)
    };
    let radius = CornerRadius::same(RADIUS);
    ui.painter().rect_filled(rect, radius, fill);
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, TEXT);
    resp
}

/// Поле с текущим сочетанием клавиш; по клику начинает запись нового.
fn hotkey_field(
    ui: &mut egui::Ui,
    label: &str,
    recording: bool,
    enabled: bool,
    width: f32,
) -> egui::Response {
    let color = if !enabled {
        MUTED
    } else if recording {
        theme::accent()
    } else {
        TEXT
    };
    let galley = galley(ui, text(label, 10.5, color));
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, 24.0), sense);
    let resp = if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    };
    let radius = CornerRadius::same(RADIUS);
    let fill = if recording {
        SURFACE_ACTIVE
    } else if enabled && resp.hovered() {
        SURFACE_HOVER
    } else {
        SURFACE
    };
    ui.painter().rect_filled(rect, radius, fill);
    let border = if recording {
        theme::accent()
    } else if enabled && resp.hovered() {
        BORDER_STRONG
    } else {
        BORDER
    };
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    // Длинное сочетание обрезаем по полю, чтобы не вылезло за рамку.
    let pos = egui::pos2(rect.left() + 7.0, rect.center().y - galley.size().y / 2.0);
    ui.painter()
        .with_clip_rect(rect.shrink2(egui::vec2(5.0, 0.0)))
        .galley(pos, galley, color);
    resp
}

/// Маленький крестик рядом с полем: убрать сочетание или отменить запись.
fn icon_button_x(ui: &mut egui::Ui, enabled: bool) -> egui::Response {
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(20.0, 24.0), sense);
    let resp = if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    };
    if enabled && resp.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(RADIUS), SURFACE_HOVER);
    }
    let color = if !enabled {
        DIM
    } else if resp.hovered() {
        TEXT
    } else {
        MUTED
    };
    let c = rect.center();
    let s = 3.2;
    ui.painter().line_segment(
        [egui::pos2(c.x - s, c.y - s), egui::pos2(c.x + s, c.y + s)],
        Stroke::new(1.3, color),
    );
    ui.painter().line_segment(
        [egui::pos2(c.x - s, c.y + s), egui::pos2(c.x + s, c.y - s)],
        Stroke::new(1.3, color),
    );
    resp
}

/// Квадратик готового основного цвета; выбранный обведён светлой рамкой.
fn swatch(ui: &mut egui::Ui, rgb: [u8; 3], selected: bool) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(SWATCH_SIZE, SWATCH_SIZE), egui::Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    let color = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
    ui.painter()
        .rect_filled(rect.shrink(1.0), CornerRadius::same(RADIUS), color);
    if selected || response.hovered() {
        let stroke = if selected {
            Stroke::new(1.5, TEXT)
        } else {
            Stroke::new(1.0, MUTED)
        };
        ui.painter().rect_stroke(
            rect.shrink(0.75),
            CornerRadius::same(RADIUS + 1),
            stroke,
            egui::StrokeKind::Inside,
        );
    }
    response
}

/// Квадратик «свой цвет»: плюс на нейтральном фоне или выбранный цвет.
/// По клику открывает палитру egui; возвращает новый цвет, если его меняют.
fn custom_swatch(ui: &mut egui::Ui, accent: [u8; 3], selected: bool) -> Option<[u8; 3]> {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(SWATCH_SIZE, SWATCH_SIZE), egui::Sense::click());
    let response = response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tr("Свой цвет…", "Custom color…"));

    if selected {
        ui.painter().rect_filled(
            rect.shrink(1.0),
            CornerRadius::same(RADIUS),
            Color32::from_rgb(accent[0], accent[1], accent[2]),
        );
        ui.painter().rect_stroke(
            rect.shrink(0.75),
            CornerRadius::same(RADIUS + 1),
            Stroke::new(1.5, TEXT),
            egui::StrokeKind::Inside,
        );
    } else {
        let fill = if response.hovered() {
            SURFACE_HOVER
        } else {
            SURFACE
        };
        ui.painter()
            .rect_filled(rect.shrink(1.0), CornerRadius::same(RADIUS), fill);
        ui.painter().rect_stroke(
            rect.shrink(0.75),
            CornerRadius::same(RADIUS + 1),
            Stroke::new(1.0, if response.hovered() { MUTED } else { BORDER }),
            egui::StrokeKind::Inside,
        );
        let center = rect.center();
        let arm = 3.0;
        let color = if response.hovered() { TEXT } else { MUTED };
        let stroke = Stroke::new(1.4, color);
        ui.painter().line_segment(
            [
                egui::pos2(center.x - arm, center.y),
                egui::pos2(center.x + arm, center.y),
            ],
            stroke,
        );
        ui.painter().line_segment(
            [
                egui::pos2(center.x, center.y - arm),
                egui::pos2(center.x, center.y + arm),
            ],
            stroke,
        );
    }

    let mut picked = None;
    egui::Popup::menu(&response)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.spacing_mut().slider_width = 275.0;
            let mut color = Color32::from_rgb(accent[0], accent[1], accent[2]);
            if egui::color_picker::color_picker_color32(
                ui,
                &mut color,
                egui::color_picker::Alpha::Opaque,
            ) {
                picked = Some([color.r(), color.g(), color.b()]);
            }
        });
    picked
}

fn chip(ui: &mut egui::Ui, label: &str, active: bool, width: f32) -> egui::Response {
    let color = if active { TEXT } else { MUTED };
    let rich = if active {
        semi(label, 10.5, color)
    } else {
        text(label, 10.5, color)
    };
    let galley = galley(ui, rich);
    let size = egui::vec2(width.max(galley.size().x + 8.0), 22.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);

    let fill = if active {
        Some(SURFACE_ACTIVE)
    } else if resp.hovered() {
        Some(SURFACE)
    } else {
        None
    };
    if let Some(fill) = fill {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(RADIUS), fill);
    }
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, color);
    resp
}

fn checkbox(ui: &mut egui::Ui, checked: &mut bool, label: &str) -> egui::Response {
    let galley = galley(ui, text(label, 11.5, TEXT));
    let size = egui::vec2(15.0 + 7.0 + galley.size().x, 20.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, egui::Sense::click());
    resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);

    let box_rect = egui::Rect::from_min_size(
        egui::pos2(rect.left(), rect.center().y - 7.5),
        egui::vec2(15.0, 15.0),
    );
    let radius = CornerRadius::same(3);
    let painter = ui.painter();
    if *checked {
        let fill = if resp.is_pointer_button_down_on() {
            theme::accent_active()
        } else if resp.hovered() {
            theme::accent_hover()
        } else {
            theme::accent()
        };
        painter.rect_filled(box_rect, radius, fill);
        let c = box_rect.center();
        painter.add(egui::Shape::line(
            vec![
                egui::pos2(c.x - 3.5, c.y + 0.2),
                egui::pos2(c.x - 1.0, c.y + 2.7),
                egui::pos2(c.x + 3.7, c.y - 2.6),
            ],
            Stroke::new(1.6, theme::on_accent()),
        ));
    } else {
        let fill = if resp.hovered() {
            SURFACE_HOVER
        } else {
            SURFACE
        };
        painter.rect_filled(box_rect, radius, fill);
        painter.rect_stroke(
            box_rect,
            radius,
            Stroke::new(1.0, if resp.hovered() { MUTED } else { BORDER_STRONG }),
            egui::StrokeKind::Inside,
        );
    }
    let text_pos = egui::pos2(
        box_rect.right() + 7.0,
        rect.center().y - galley.size().y / 2.0,
    );
    painter.galley(text_pos, galley, TEXT);

    if resp.clicked() {
        *checked = !*checked;
        resp.mark_changed();
    }
    resp
}

/// Строка-ссылка: название слева, действие справа; по клику — действие.
fn action_row(
    ui: &mut egui::Ui,
    title: &str,
    value: &str,
    value_color: Color32,
    hover_value: Color32,
    enabled: bool,
) -> egui::Response {
    let width = ui.available_width();
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, 30.0), sense);
    let resp = if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    };
    if enabled && resp.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(RADIUS), SURFACE);
    }
    let title_color = if enabled { TEXT } else { MUTED };
    let value_color = if enabled && resp.hovered() {
        hover_value
    } else {
        value_color
    };
    let title_galley = galley(ui, text(title, 11.5, title_color));
    let value_galley = galley(ui, text(value, 10.5, value_color));
    let cy = rect.center().y;
    let pad = 7.0;
    ui.painter().galley(
        egui::pos2(rect.left() + pad, cy - title_galley.size().y / 2.0),
        title_galley,
        title_color,
    );
    ui.painter().galley(
        egui::pos2(
            rect.right() - pad - value_galley.size().x,
            cy - value_galley.size().y / 2.0,
        ),
        value_galley,
        value_color,
    );
    resp
}

/// Ячейка фиксированного размера с выравниванием содержимого.
fn cell(
    ui: &mut egui::Ui,
    width: f32,
    height: f32,
    align: Align,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let layout = match align {
        Align::RIGHT => Layout::right_to_left(Align::Center),
        _ => Layout::left_to_right(Align::Center),
    };
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(layout));
    add_contents(&mut child);
}

fn hline(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 0.0, color);
}

fn section_title(ui: &mut egui::Ui, title: &str) {
    ui.label(semi(title, 11.5, TEXT));
}

// ── Графика данных ──────────────────────────────────────────────────────

/// Блок как в системном мониторе: заголовок-плашка и три строки
/// «Используется / Доступно / Всего доступно» с вертикальным разделителем.
fn usage_block(
    ui: &mut egui::Ui,
    language: Language,
    title: &str,
    total: u64,
    used: u64,
    percent: f32,
) {
    let width = ui.available_width();
    let (head, _) =
        ui.allocate_exact_size(egui::vec2(width, BLOCK_HEADER_HEIGHT), egui::Sense::hover());
    ui.painter()
        .rect_filled(head, CornerRadius::same(3), SURFACE);
    let title_galley = galley(ui, semi(title, 11.0, TEXT));
    ui.painter().galley(
        egui::pos2(
            head.left() + 9.0,
            head.center().y - title_galley.size().y / 2.0,
        ),
        title_galley,
        TEXT,
    );

    let rows_top = ui.cursor().top();
    let rows = [
        (
            language.pick("Используется", "Used"),
            fmt_percent(language, percent),
        ),
        (
            language.pick("Доступно", "Available"),
            fmt_bytes(language, total.saturating_sub(used)),
        ),
        (
            language.pick("Всего доступно", "Total"),
            fmt_bytes(language, total),
        ),
    ];
    for (label, value) in rows {
        let (row, _) =
            ui.allocate_exact_size(egui::vec2(width, BLOCK_ROW_HEIGHT), egui::Sense::hover());
        let cy = row.center().y;
        let label_galley = galley(ui, text(label, 11.0, MUTED));
        ui.painter().galley(
            egui::pos2(
                row.center().x - COLUMN_GAP - label_galley.size().x,
                cy - label_galley.size().y / 2.0,
            ),
            label_galley,
            MUTED,
        );
        let value_galley = galley(ui, text(value, 11.0, TEXT));
        ui.painter().galley(
            egui::pos2(
                row.center().x + COLUMN_GAP,
                cy - value_galley.size().y / 2.0,
            ),
            value_galley,
            TEXT,
        );
    }
    let divider_x = ui.min_rect().left() + width / 2.0;
    let rows_bottom = rows_top + BLOCK_ROW_HEIGHT * 3.0;
    ui.painter().line_segment(
        [
            egui::pos2(divider_x, rows_top),
            egui::pos2(divider_x, rows_bottom),
        ],
        Stroke::new(1.0, BORDER),
    );
}

fn progress_bar(ui: &mut egui::Ui, downloaded: u64, total: Option<u64>, width: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 5.0), egui::Sense::hover());
    let radius = CornerRadius::same(3);
    ui.painter().rect_filled(rect, radius, TRACK);
    let fraction = match total {
        Some(total) if total > 0 => (downloaded as f64 / total as f64).clamp(0.0, 1.0) as f32,
        _ => 0.0,
    };
    if fraction > 0.0 {
        let mut fill = rect;
        fill.set_width((rect.width() * fraction).clamp(6.0, rect.width()));
        ui.painter().rect_filled(fill, radius, theme::accent());
    }
}

/// Записать форматированные аргументы в строку, заменив десятичную точку
/// на запятую для русского языка. Числа форматируются без групп разрядов,
/// поэтому других точек в выводе нет.
fn push_localized(out: &mut String, language: Language, args: std::fmt::Arguments<'_>) {
    use std::fmt::Write as _;

    struct Localized<'a> {
        out: &'a mut String,
        decimal: char,
    }

    impl std::fmt::Write for Localized<'_> {
        fn write_str(&mut self, s: &str) -> std::fmt::Result {
            if self.decimal == '.' {
                self.out.push_str(s);
            } else {
                for ch in s.chars() {
                    self.out.push(if ch == '.' { self.decimal } else { ch });
                }
            }
            Ok(())
        }
    }

    let decimal = match language {
        Language::Ru => ',',
        Language::En => '.',
    };
    let _ = Localized { out, decimal }.write_fmt(args);
}

fn clean_message(language: Language, report: &CleanReport, auto: bool) -> (String, Color32) {
    let mut secs = String::with_capacity(6);
    push_localized(
        &mut secs,
        language,
        format_args!("{:.2}", report.duration_ms as f64 / 1000.0),
    );
    if report.freed > 0 {
        let freed = fmt_bytes(language, report.freed);
        let body = match language {
            Language::Ru => format!(
                "освобождено {freed} за {secs} с. подчищено процессов: {}.",
                report.trimmed
            ),
            Language::En => format!(
                "freed {freed} in {secs} s, processes trimmed: {}.",
                report.trimmed
            ),
        };
        let line = if auto {
            format!("{}: {body}", language.pick("Автоочистка", "Auto-clean"))
        } else {
            capitalize(&body)
        };
        (line, TEXT)
    } else if !report.admin {
        (
            language
                .pick(
                    "Ошибка: нет прав администратора, память не очищена.",
                    "Error: administrator rights required, memory was not cleaned.",
                )
                .to_owned(),
            TEXT,
        )
    } else if !report.purge_ok {
        (
            language
                .pick(
                    "Ошибка: не удалось очистить standby-кэш.",
                    "Error: could not clear the standby cache.",
                )
                .to_owned(),
            TEXT,
        )
    } else {
        (
            language
                .pick(
                    "Освободилось 0 МБ — память и так почти не забита.",
                    "0 MB freed — memory is barely loaded anyway.",
                )
                .to_owned(),
            MUTED,
        )
    }
}

fn capitalize(value: &str) -> String {
    let mut chars = value.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// Пора ли запускать автоочистку: занято больше порога (в процентах).
fn should_auto_clean(stats: &MemoryStats, threshold_percent: u8) -> bool {
    stats.total > 0 && stats.used_percent() > threshold_percent as f32
}

fn text(value: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(value.into()).size(size).color(color)
}

fn semi(value: impl Into<String>, size: f32, color: Color32) -> RichText {
    text(value, size, color).variation("wght", 600.0)
}

fn bold(value: impl Into<String>, size: f32, color: Color32) -> RichText {
    text(value, size, color).variation("wght", 720.0)
}

/// Доля в процентах с одним знаком: «37,3%» / «37.3%».
fn fmt_percent(language: Language, value: f32) -> String {
    let mut out = String::with_capacity(8);
    push_localized(&mut out, language, format_args!("{value:.1}%"));
    out
}

/// Байты → «6,35 ГБ» / «512 МБ» / «6.35 GB» / «512 MB» (с неразрывным пробелом).
pub fn fmt_bytes(language: Language, bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    let b = bytes as f64;
    let (value, decimals, unit) = if b >= KIB * KIB * KIB {
        (b / (KIB * KIB * KIB), 2, language.pick("ГБ", "GB"))
    } else if b >= KIB * KIB {
        (b / (KIB * KIB), 0, language.pick("МБ", "MB"))
    } else if b >= KIB {
        (b / KIB, 0, language.pick("КБ", "KB"))
    } else {
        (b, 0, language.pick("Б", "B"))
    };
    let mut out = String::with_capacity(16);
    push_localized(
        &mut out,
        language,
        format_args!("{value:.decimals$}\u{00A0}{unit}"),
    );
    out
}

/// Мегабайты с двумя знаками — для прогресса загрузки обновления.
fn fmt_mb(language: Language, bytes: u64) -> String {
    let mut out = String::with_capacity(8);
    push_localized(
        &mut out,
        language,
        format_args!("{:.2}", bytes as f64 / (1024.0 * 1024.0)),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats_with_used_percent(percent: f64) -> MemoryStats {
        let total = 10_000u64;
        let used = (total as f64 * percent / 100.0) as u64;
        MemoryStats {
            total,
            used,
            available: total - used,
            ..Default::default()
        }
    }

    #[test]
    fn process_search_matches_cached_lowercase_name() {
        let process = ProcessInfo {
            pid: 42,
            name: "RAM Pilot.exe".to_owned(),
            name_lower: "ram pilot.exe".to_owned(),
            working_set: 0,
            private_bytes: 0,
        };
        assert!(process_matches(&process, ""));
        assert!(process_matches(&process, "ram"));
        assert!(process_matches(&process, "pilot.exe"));
        assert!(!process_matches(&process, "chrome"));
    }

    #[test]
    fn auto_clean_triggers_only_when_used_is_above_threshold() {
        assert!(!should_auto_clean(&stats_with_used_percent(89.9), 90));
        assert!(!should_auto_clean(&stats_with_used_percent(90.0), 90));
        assert!(should_auto_clean(&stats_with_used_percent(90.1), 90));
        assert!(should_auto_clean(&stats_with_used_percent(97.0), 50));
        assert!(!should_auto_clean(&MemoryStats::default(), 50));
    }

    #[test]
    fn percent_is_formatted_by_language() {
        assert_eq!(fmt_percent(Language::Ru, 37.32), "37,3%");
        assert_eq!(fmt_percent(Language::Ru, 0.0), "0,0%");
        assert_eq!(fmt_percent(Language::Ru, 100.0), "100,0%");
        assert_eq!(fmt_percent(Language::En, 37.32), "37.3%");
        assert_eq!(fmt_percent(Language::En, 0.0), "0.0%");
        assert_eq!(fmt_percent(Language::En, 100.0), "100.0%");
    }

    #[test]
    fn bytes_are_formatted_by_language_with_nbsp() {
        assert_eq!(fmt_bytes(Language::Ru, 0), "0\u{00A0}Б");
        assert_eq!(fmt_bytes(Language::Ru, 512 * 1024), "512\u{00A0}КБ");
        assert_eq!(
            fmt_bytes(Language::Ru, 1536 * 1024 * 1024),
            "1,50\u{00A0}ГБ"
        );
        assert_eq!(
            fmt_bytes(Language::Ru, (6.35 * 1024.0 * 1024.0 * 1024.0) as u64),
            "6,35\u{00A0}ГБ"
        );
        assert_eq!(
            fmt_bytes(Language::Ru, 2 * 1024 * 1024 * 1024),
            "2,00\u{00A0}ГБ"
        );

        assert_eq!(fmt_bytes(Language::En, 0), "0\u{00A0}B");
        assert_eq!(fmt_bytes(Language::En, 512 * 1024), "512\u{00A0}KB");
        assert_eq!(
            fmt_bytes(Language::En, 1536 * 1024 * 1024),
            "1.50\u{00A0}GB"
        );
        assert_eq!(
            fmt_bytes(Language::En, 2 * 1024 * 1024 * 1024),
            "2.00\u{00A0}GB"
        );
        assert_eq!(fmt_mb(Language::Ru, 1536 * 1024), "1,50");
        assert_eq!(fmt_mb(Language::En, 1536 * 1024), "1.50");
    }

    fn clean_report(freed: u64, trimmed: usize, admin: bool, purge_ok: bool) -> CleanReport {
        CleanReport {
            freed,
            trimmed,
            admin,
            purge_ok,
            duration_ms: 420,
            after: None,
        }
    }

    #[test]
    fn clean_message_is_localized() {
        let report = clean_report(1536 * 1024 * 1024, 12, true, true);
        assert_eq!(
            clean_message(Language::Ru, &report, false),
            (
                "Освобождено 1,50\u{00A0}ГБ за 0,42 с. подчищено процессов: 12.".to_owned(),
                TEXT
            )
        );
        assert_eq!(
            clean_message(Language::Ru, &report, true).0,
            "Автоочистка: освобождено 1,50\u{00A0}ГБ за 0,42 с. подчищено процессов: 12."
        );
        assert_eq!(
            clean_message(Language::En, &report, false),
            (
                "Freed 1.50\u{00A0}GB in 0.42 s, processes trimmed: 12.".to_owned(),
                TEXT
            )
        );
        assert_eq!(
            clean_message(Language::En, &report, true).0,
            "Auto-clean: freed 1.50\u{00A0}GB in 0.42 s, processes trimmed: 12."
        );
    }

    #[test]
    fn clean_message_errors_and_zero_are_localized() {
        let no_admin = clean_report(0, 0, false, true);
        assert_eq!(
            clean_message(Language::Ru, &no_admin, false).0,
            "Ошибка: нет прав администратора, память не очищена."
        );
        assert_eq!(
            clean_message(Language::En, &no_admin, false).0,
            "Error: administrator rights required, memory was not cleaned."
        );

        let purge_failed = clean_report(0, 5, true, false);
        assert_eq!(
            clean_message(Language::Ru, &purge_failed, false).0,
            "Ошибка: не удалось очистить standby-кэш."
        );
        assert_eq!(
            clean_message(Language::En, &purge_failed, false).0,
            "Error: could not clear the standby cache."
        );

        let zero = clean_report(0, 5, true, true);
        assert_eq!(
            clean_message(Language::Ru, &zero, false),
            (
                "Освободилось 0 МБ — память и так почти не забита.".to_owned(),
                MUTED
            )
        );
        assert_eq!(
            clean_message(Language::En, &zero, false),
            (
                "0 MB freed — memory is barely loaded anyway.".to_owned(),
                MUTED
            )
        );
    }
}
