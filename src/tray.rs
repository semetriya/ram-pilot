//! Иконка в системном трее: правый клик — меню, левый — открыть окно.
//!
//! События мыши и меню приходят в колбэки `tray-icon`; мы пересылаем их
//! в канал приложения и будим egui, чтобы `logic` обработал их сразу.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::i18n::Language;

/// Размер иконки трея: Windows сам масштабирует её под панель задач и DPI.
const ICON_SIZE: usize = 32;
/// Акцентный цвет RAM Pilot — как у кнопок в окне.
const ACCENT: [u8; 4] = [72, 132, 232, 255];
/// Цвет текста на акценте.
const ON_ACCENT: [u8; 4] = [248, 250, 252, 255];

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
    /// Создаёт иконку с процентом занятой памяти и меню на выбранном языке.
    /// `None`, если трей создать не удалось — приложение просто продолжит работать без него.
    pub fn new(egui_ctx: eframe::egui::Context, language: Language, percent: u32) -> Option<Self> {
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
        if let Some(icon) = percent_icon(percent) {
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

    /// Показать в иконке трея процент занятой памяти.
    pub fn set_percent(&self, percent: u32) {
        if let Some(icon) = percent_icon(percent) {
            let _ = self.icon.set_icon(Some(icon));
        }
    }
}

/// Пиксельные цифры 3×5 и знак «%»; у единицы две колонки — чтобы «100%» влезало в иконку.
const GLYPHS: [[&str; 5]; 11] = [
    ["111", "101", "101", "101", "111"], // 0
    ["01", "11", "01", "01", "11"],      // 1
    ["111", "001", "111", "100", "111"], // 2
    ["111", "001", "111", "001", "111"], // 3
    ["101", "101", "111", "001", "001"], // 4
    ["111", "100", "111", "001", "111"], // 5
    ["111", "100", "111", "101", "111"], // 6
    ["111", "001", "010", "010", "010"], // 7
    ["111", "101", "111", "101", "111"], // 8
    ["111", "101", "111", "001", "111"], // 9
    ["101", "001", "010", "100", "101"], // %
];

/// Иконка 32×32: «37%» белым на акцентной плашке.
fn percent_icon(percent: u32) -> Option<Icon> {
    Icon::from_rgba(percent_rgba(percent), ICON_SIZE as u32, ICON_SIZE as u32).ok()
}

fn percent_label(percent: u32) -> String {
    format!("{}%", percent.min(100))
}

/// RGBA-пиксели иконки: скруглённая акцентная плашка и процент по центру.
fn percent_rgba(percent: u32) -> Vec<u8> {
    let mut rgba = vec![0u8; ICON_SIZE * ICON_SIZE * 4];
    const RADIUS: f32 = 6.0;
    let edge = ICON_SIZE as f32 - RADIUS;
    for y in 0..ICON_SIZE {
        for x in 0..ICON_SIZE {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let dx = if fx < RADIUS {
                RADIUS - fx
            } else if fx > edge {
                fx - edge
            } else {
                0.0
            };
            let dy = if fy < RADIUS {
                RADIUS - fy
            } else if fy > edge {
                fy - edge
            } else {
                0.0
            };
            if dx * dx + dy * dy <= RADIUS * RADIUS {
                let i = (y * ICON_SIZE + x) * 4;
                rgba[i..i + 4].copy_from_slice(&ACCENT);
            }
        }
    }
    draw_label(&mut rgba, &percent_label(percent));
    rgba
}

fn draw_label(rgba: &mut [u8], label: &str) {
    const COL_PX: usize = 2;
    const ROW_PX: usize = 4;
    const GAP_PX: usize = 2;
    let glyphs: Vec<&[&str; 5]> = label
        .chars()
        .filter_map(|ch| glyph_index(ch).map(|index| &GLYPHS[index]))
        .collect();
    let text_width: usize = glyphs
        .iter()
        .map(|glyph| glyph[0].len() * COL_PX)
        .sum::<usize>()
        + GAP_PX * glyphs.len().saturating_sub(1);
    let y = (ICON_SIZE - 5 * ROW_PX) / 2;
    let mut x = (ICON_SIZE - text_width) / 2;
    for glyph in glyphs {
        for (row, pixels) in glyph.iter().enumerate() {
            for (col, pixel) in pixels.bytes().enumerate() {
                if pixel == b'1' {
                    fill_rect(
                        rgba,
                        x + col * COL_PX,
                        y + row * ROW_PX,
                        COL_PX,
                        ROW_PX,
                        ON_ACCENT,
                    );
                }
            }
        }
        x += glyph[0].len() * COL_PX + GAP_PX;
    }
}

fn glyph_index(ch: char) -> Option<usize> {
    match ch {
        '0'..='9' => Some(ch as usize - '0' as usize),
        '%' => Some(10),
        _ => None,
    }
}

fn fill_rect(rgba: &mut [u8], x: usize, y: usize, width: usize, height: usize, color: [u8; 4]) {
    for py in y..(y + height).min(ICON_SIZE) {
        for px in x..(x + width).min(ICON_SIZE) {
            let i = (py * ICON_SIZE + px) * 4;
            rgba[i..i + 4].copy_from_slice(&color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_labels_are_clamped() {
        assert_eq!(percent_label(0), "0%");
        assert_eq!(percent_label(37), "37%");
        assert_eq!(percent_label(100), "100%");
        assert_eq!(percent_label(150), "100%");
    }

    #[test]
    fn labels_fit_the_icon() {
        for percent in 0..=150 {
            let label = percent_label(percent);
            let width: usize = label
                .chars()
                .filter_map(|ch| glyph_index(ch).map(|index| &GLYPHS[index]))
                .map(|glyph| glyph[0].len() * 2)
                .sum::<usize>()
                + 2 * (label.chars().count() - 1);
            assert!(width <= ICON_SIZE, "{label} is {width} px wide");
        }
    }

    #[test]
    fn percent_icon_draws_badge_and_differs_by_value() {
        let icon = percent_rgba(37);
        assert_eq!(icon.len(), ICON_SIZE * ICON_SIZE * 4);
        let pixel = |x: usize, y: usize| {
            let i = (y * ICON_SIZE + x) * 4;
            [icon[i], icon[i + 1], icon[i + 2], icon[i + 3]]
        };
        assert_eq!(pixel(0, 0)[3], 0, "rounded corner stays transparent");
        assert_eq!(pixel(ICON_SIZE / 2, 1), ACCENT);
        let text_pixels = icon.chunks_exact(4).filter(|px| *px == ON_ACCENT).count();
        assert!(text_pixels > 0, "label is drawn");
        assert_ne!(percent_rgba(37), percent_rgba(38));
        assert_ne!(percent_rgba(9), percent_rgba(100));
    }

    #[test]
    fn percent_icon_is_accepted_by_tray_icon() {
        assert!(percent_icon(0).is_some());
        assert!(percent_icon(100).is_some());
    }
}
