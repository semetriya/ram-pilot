//! Иконка в системном трее: правый клик — меню, левый — открыть окно.
//!
//! События мыши и меню приходят в колбэки `tray-icon`; мы пересылаем их
//! в канал приложения и будим egui, чтобы `logic` обработал их сразу.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::i18n::Language;

/// Логическая сетка иконки 16×16 — столько пикселей занимает иконка в трее при 100% масштабе.
const ICON_GRID: usize = 16;
/// Иконка отдаётся в 32×32: каждый логический пиксель — блок 2×2.
const ICON_SCALE: usize = 2;
/// Размер иконки трея в пикселях.
const ICON_SIZE: usize = ICON_GRID * ICON_SCALE;
/// Акцентный цвет RAM Pilot — как у кнопок в окне.
const ACCENT: [u8; 4] = [72, 132, 232, 255];
/// Цвет цифр на акценте.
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

/// Ячейка логической сетки: 0 — прозрачно, 1 — фон, 2 — цифры.
type Grid = [[u8; ICON_GRID]; ICON_GRID];

/// Иконка 32×32: крупные белые цифры процента на акцентной плашке.
fn percent_icon(percent: u32) -> Option<Icon> {
    Icon::from_rgba(percent_rgba(percent), ICON_SIZE as u32, ICON_SIZE as u32).ok()
}

fn percent_label(percent: u32) -> String {
    percent.min(100).to_string()
}

/// RGBA-пиксели иконки: скруглённая акцентная плашка и число процентов.
fn percent_rgba(percent: u32) -> Vec<u8> {
    let grid = percent_grid(percent);
    let mut rgba = vec![0u8; ICON_SIZE * ICON_SIZE * 4];
    for gy in 0..ICON_GRID {
        for gx in 0..ICON_GRID {
            let color = match grid[gy][gx] {
                1 => ACCENT,
                2 => ON_ACCENT,
                _ => [0, 0, 0, 0],
            };
            for sy in 0..ICON_SCALE {
                for sx in 0..ICON_SCALE {
                    let x = gx * ICON_SCALE + sx;
                    let y = gy * ICON_SCALE + sy;
                    let i = (y * ICON_SIZE + x) * 4;
                    rgba[i..i + 4].copy_from_slice(&color);
                }
            }
        }
    }
    rgba
}

fn percent_grid(percent: u32) -> Grid {
    let mut grid = [[0u8; ICON_GRID]; ICON_GRID];
    for (y, row) in grid.iter_mut().enumerate() {
        for (x, cell) in row.iter_mut().enumerate() {
            if inside_badge(x, y) {
                *cell = 1;
            }
        }
    }
    draw_number(&mut grid, &percent_label(percent));
    grid
}

/// Скруглённый квадрат радиуса 4 логических пикселя.
fn inside_badge(x: usize, y: usize) -> bool {
    const RADIUS: f32 = 4.0;
    let fx = x as f32 + 0.5;
    let fy = y as f32 + 0.5;
    let edge = ICON_GRID as f32 - RADIUS;
    let dx = fx - fx.clamp(RADIUS, edge);
    let dy = fy - fy.clamp(RADIUS, edge);
    dx * dx + dy * dy <= RADIUS * RADIUS
}

/// Число крупными «семисегментными» цифрами: штрих 2 пикселя, высота 10.
/// Две цифры занимают 14 клеток из 16, три («100») — 15.
fn draw_number(grid: &mut Grid, text: &str) {
    const TOP: usize = 3;
    const HEIGHT: usize = 10;
    let digits: Vec<char> = text.chars().collect();
    let three = digits.len() >= 3;
    let gap = if three { 1 } else { 2 };
    let widths: Vec<usize> = digits
        .iter()
        .map(|&ch| {
            if ch == '1' {
                3
            } else if three {
                5
            } else {
                6
            }
        })
        .collect();
    let total: usize = widths.iter().sum::<usize>() + gap * digits.len().saturating_sub(1);
    let mut x = (ICON_GRID - total) / 2;
    for (ch, width) in digits.iter().zip(widths) {
        if *ch == '1' {
            draw_one(grid, x, TOP);
        } else {
            draw_seven_seg(grid, x, TOP, width, HEIGHT, *ch);
        }
        x += width + gap;
    }
}

/// Единица с флажком: 3 клетки в ширину, чтобы не сливалась с чертой.
fn draw_one(grid: &mut Grid, x: usize, y: usize) {
    grid_rect(grid, x, y, 3, 2);
    grid_rect(grid, x + 1, y + 2, 2, 8);
}

fn draw_seven_seg(grid: &mut Grid, x: usize, y: usize, width: usize, height: usize, digit: char) {
    const T: usize = 2;
    const A: u8 = 1 << 0;
    const B: u8 = 1 << 1;
    const C: u8 = 1 << 2;
    const D: u8 = 1 << 3;
    const E: u8 = 1 << 4;
    const F: u8 = 1 << 5;
    const G: u8 = 1 << 6;
    let segs = match digit {
        '0' => A | B | C | D | E | F,
        '2' => A | B | G | E | D,
        '3' => A | B | G | C | D,
        '4' => F | G | B | C,
        '5' => A | F | G | C | D,
        '6' => A | F | G | E | C | D,
        '7' => A | B | C,
        '8' => A | B | C | D | E | F | G,
        '9' => A | B | C | D | F | G,
        _ => return,
    };
    let on = |seg: u8| segs & seg != 0;
    if on(A) {
        grid_rect(grid, x, y, width, T);
    }
    if on(G) {
        grid_rect(grid, x, y + (height - T) / 2, width, T);
    }
    if on(D) {
        grid_rect(grid, x, y + height - T, width, T);
    }
    if on(F) {
        grid_rect(grid, x, y, T, height / 2 + 1);
    }
    if on(B) {
        grid_rect(grid, x + width - T, y, T, height / 2 + 1);
    }
    if on(E) {
        grid_rect(grid, x, y + (height - T) / 2, T, height / 2 + 1);
    }
    if on(C) {
        grid_rect(grid, x + width - T, y + (height - T) / 2, T, height / 2 + 1);
    }
}

fn grid_rect(grid: &mut Grid, x: usize, y: usize, width: usize, height: usize) {
    for py in y..(y + height).min(ICON_GRID) {
        for px in x..(x + width).min(ICON_GRID) {
            grid[py][px] = 2;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_plain_numbers_up_to_100() {
        assert_eq!(percent_label(0), "0");
        assert_eq!(percent_label(37), "37");
        assert_eq!(percent_label(100), "100");
        assert_eq!(percent_label(150), "100");
    }

    #[test]
    fn numbers_stay_inside_the_badge() {
        for percent in 0..=150 {
            let grid = percent_grid(percent);
            let mut digit_cells = 0;
            for (y, row) in grid.iter().enumerate() {
                for (x, &cell) in row.iter().enumerate() {
                    if cell == 2 {
                        digit_cells += 1;
                        assert!(
                            inside_badge(x, y),
                            "{percent}% draws outside the badge at {x},{y}"
                        );
                    }
                }
            }
            assert!(digit_cells > 20, "{percent}% has no readable digits");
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
        assert_eq!(pixel((ICON_GRID / 2) * ICON_SCALE, 0), ACCENT);
        let text_pixels = icon.chunks_exact(4).filter(|px| *px == ON_ACCENT).count();
        assert!(text_pixels > 0, "digits are drawn");
        assert_ne!(percent_rgba(37), percent_rgba(38));
        assert_ne!(percent_rgba(9), percent_rgba(100));
        assert_eq!(percent_rgba(100), percent_rgba(150));
    }

    #[test]
    fn numbers_fill_the_icon_evenly() {
        let bounds = |percent: u32| {
            let grid = percent_grid(percent);
            let (mut min_x, mut max_x, mut min_y, mut max_y) = (usize::MAX, 0, usize::MAX, 0);
            for (y, row) in grid.iter().enumerate() {
                for (x, &cell) in row.iter().enumerate() {
                    if cell == 2 {
                        min_x = min_x.min(x);
                        max_x = max_x.max(x);
                        min_y = min_y.min(y);
                        max_y = max_y.max(y);
                    }
                }
            }
            (min_x, max_x, min_y, max_y)
        };
        assert_eq!(bounds(5), (5, 10, 3, 12), "one digit is centered");
        assert_eq!(bounds(36), (1, 14, 3, 12), "two digits span 14 of 16 cells");
        assert_eq!(bounds(100), (0, 14, 3, 12), "100 spans 15 of 16 cells");
    }

    #[test]
    fn percent_icon_is_accepted_by_tray_icon() {
        assert!(percent_icon(0).is_some());
        assert!(percent_icon(100).is_some());
    }
}
