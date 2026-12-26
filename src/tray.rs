//! Иконка в системном трее: правый клик — меню, левый — открыть окно.
//!
//! События мыши и меню приходят в колбэки `tray-icon`; мы пересылаем их
//! в канал приложения и будим egui, чтобы `logic` обработал их сразу.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::i18n::Language;

/// Что попросил пользователь через трей.
#[derive(Clone, Copy, Debug)]
pub enum TrayAction {
    /// Показать окно.
    Open,
    /// Запустить очистку (окно может быть скрыто).
    Clean,
    /// Полностью выйти из программы.
    Quit,
}

/// Живая иконка в трее + приёмник её команд.
pub struct Tray {
    icon: TrayIcon,
    rx: Receiver<TrayAction>,
    open: MenuItem,
    clean: MenuItem,
    quit: MenuItem,
}

impl Tray {
    /// Создаёт иконку и меню на выбранном языке. `None`, если трей создать не удалось —
    /// приложение просто продолжит работать без него.
    pub fn new(egui_ctx: eframe::egui::Context, language: Language) -> Option<Self> {
        let open = MenuItem::new(
            language.pick("Открыть RAM Pilot", "Open RAM Pilot"),
            true,
            None,
        );
        let clean = MenuItem::new(language.pick("Очистить память", "Clean memory"), true, None);
        let separator = PredefinedMenuItem::separator();
        let quit = MenuItem::new(language.pick("Выход", "Quit"), true, None);

        let menu = Menu::new();
        if menu
            .append_items(&[&open, &clean, &separator, &quit])
            .is_err()
        {
            return None;
        }

        let mut builder = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip(language.pick(
                "RAM Pilot — память под контролем",
                "RAM Pilot — memory under control",
            ))
            // Левый клик открывает окно, меню — по правому клику.
            .with_menu_on_left_click(false);
        if let Some(icon) = tray_icon() {
            builder = builder.with_icon(icon);
        }
        let icon = builder.build().ok()?;

        let (tx, rx) = mpsc::channel::<TrayAction>();

        // Клики по пунктам меню.
        let open_id = open.id().clone();
        let clean_id = clean.id().clone();
        let quit_id = quit.id().clone();
        let menu_tx = tx.clone();
        let menu_ctx = egui_ctx.clone();
        MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
            let action = if event.id == open_id {
                TrayAction::Open
            } else if event.id == clean_id {
                TrayAction::Clean
            } else if event.id == quit_id {
                TrayAction::Quit
            } else {
                return;
            };
            let _ = menu_tx.send(action);
            menu_ctx.request_repaint();
        })));

        // Клики по самой иконке (только Windows): левый клик или двойной клик — открыть.
        let icon_tx = tx;
        let icon_ctx = egui_ctx;
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            let open = match event {
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } => true,
                TrayIconEvent::DoubleClick { .. } => true,
                _ => false,
            };
            if open {
                let _ = icon_tx.send(TrayAction::Open);
                icon_ctx.request_repaint();
            }
        }));

        Some(Self {
            icon,
            rx,
            open,
            clean,
            quit,
        })
    }

    /// Переписать меню и стартовую подсказку на выбранный язык.
    pub fn set_language(&self, language: Language) {
        self.open
            .set_text(language.pick("Открыть RAM Pilot", "Open RAM Pilot"));
        self.clean
            .set_text(language.pick("Очистить память", "Clean memory"));
        self.quit.set_text(language.pick("Выход", "Quit"));
        let _ = self.icon.set_tooltip(Some(language.pick(
            "RAM Pilot — память под контролем",
            "RAM Pilot — memory under control",
        )));
    }

    /// Забрать накопившиеся команды из трея.
    pub fn poll(&self) -> Vec<TrayAction> {
        let mut actions = Vec::new();
        loop {
            match self.rx.try_recv() {
                Ok(action) => actions.push(action),
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        }
        actions
    }

    /// Подсказка, которая появляется при наведении на иконку.
    pub fn set_tooltip(&self, text: &str) {
        let _ = self.icon.set_tooltip(Some(text));
    }
}

/// Иконка 32×32 из PNG, вшитого в exe.
fn tray_icon() -> Option<Icon> {
    let image = image::load_from_memory(include_bytes!("../assets/icon.png"))
        .ok()?
        .into_rgba8();
    let resized = image::imageops::resize(&image, 32, 32, image::imageops::FilterType::Lanczos3);
    let (width, height) = resized.dimensions();
    Icon::from_rgba(resized.into_raw(), width, height).ok()
}
