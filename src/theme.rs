//! Основной (акцентный) цвет приложения.
//!
//! Пользователь выбирает его в «Настройки → Интерфейс». Цвет влияет на
//! кнопки, чекбоксы, ссылки, прогресс и плашку с цифрами в трее, поэтому
//! текущее значение лежит в атомарной переменной: виджеты и трей читают его
//! без прокидывания через все сигнатуры.

use std::sync::atomic::{AtomicU32, Ordering};

use eframe::egui::Color32;

/// Синий — цвет RAM Pilot по умолчанию.
pub const DEFAULT: [u8; 3] = [72, 132, 232];

/// Готовые цвета в «Настройки → Интерфейс».
pub const PRESETS: [[u8; 3]; 10] = [
    [72, 132, 232],  // синий
    [110, 104, 232], // индиго
    [160, 96, 224],  // фиолетовый
    [214, 84, 154],  // розовый
    [220, 82, 82],   // красный
    [220, 122, 54],  // оранжевый
    [198, 154, 42],  // золотой
    [58, 160, 96],   // зелёный
    [36, 160, 154],  // бирюзовый
    [112, 124, 142], // графит
];

static ACCENT: AtomicU32 = AtomicU32::new(pack(DEFAULT));

const fn pack(rgb: [u8; 3]) -> u32 {
    ((rgb[0] as u32) << 16) | ((rgb[1] as u32) << 8) | rgb[2] as u32
}

const fn unpack(value: u32) -> [u8; 3] {
    [
        ((value >> 16) & 0xFF) as u8,
        ((value >> 8) & 0xFF) as u8,
        (value & 0xFF) as u8,
    ]
}

/// Запомнить выбранный основной цвет.
pub fn set_accent(rgb: [u8; 3]) {
    ACCENT.store(pack(rgb), Ordering::Relaxed);
}

/// Текущий основной цвет в RGB.
pub fn accent_rgb() -> [u8; 3] {
    unpack(ACCENT.load(Ordering::Relaxed))
}

/// Основной цвет для заливок.
pub fn accent() -> Color32 {
    to_color(accent_rgb())
}

/// Основной цвет под курсором — чуть светлее.
pub fn accent_hover() -> Color32 {
    to_color(lighten(accent_rgb(), 0.10))
}

/// Основной цвет в нажатом состоянии — чуть темнее.
pub fn accent_active() -> Color32 {
    to_color(darken(accent_rgb(), 0.11))
}

/// Приглушённый основной цвет для выделения текста.
pub fn accent_selected() -> Color32 {
    to_color(scale(accent_rgb(), 0.65))
}

/// Цвет текста и значков на основном цвете.
pub fn on_accent() -> Color32 {
    to_color(on_accent_rgb(accent_rgb()))
}

/// Подобрать читаемый цвет цифр/текста для плашки заданного цвета:
/// на тёмных и средних — почти белый, на светлых (жёлтый, салатовый,
/// голубой) — почти чёрный.
pub fn on_accent_rgb(rgb: [u8; 3]) -> [u8; 3] {
    if luminance(rgb) > 0.30 {
        [18, 19, 20]
    } else {
        [248, 250, 252]
    }
}

/// Цвет в привычной записи `#4884E8` для подсказок и подписи выбора.
pub fn hex(rgb: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2])
}

fn to_color(rgb: [u8; 3]) -> Color32 {
    Color32::from_rgb(rgb[0], rgb[1], rgb[2])
}

fn lerp_channel(channel: u8, target: f32, amount: f32) -> u8 {
    let value = channel as f32 + (target - channel as f32) * amount;
    value.round().clamp(0.0, 255.0) as u8
}

fn lighten(rgb: [u8; 3], amount: f32) -> [u8; 3] {
    rgb.map(|channel| lerp_channel(channel, 255.0, amount))
}

fn darken(rgb: [u8; 3], amount: f32) -> [u8; 3] {
    rgb.map(|channel| lerp_channel(channel, 0.0, amount))
}

fn scale(rgb: [u8; 3], factor: f32) -> [u8; 3] {
    rgb.map(|channel| (channel as f32 * factor).round().clamp(0.0, 255.0) as u8)
}

/// Относительная яркость sRGB (WCAG): 0 — чёрный, 1 — белый.
fn luminance(rgb: [u8; 3]) -> f32 {
    let linear = |channel: u8| {
        let value = channel as f32 / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(rgb[0]) + 0.7152 * linear(rgb[1]) + 0.0722 * linear(rgb[2])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_blue() {
        assert_eq!(DEFAULT, [72, 132, 232]);
        assert_eq!(unpack(pack(DEFAULT)), DEFAULT);
        assert_eq!(PRESETS[0], DEFAULT);
        assert_eq!(hex(DEFAULT), "#4884E8");
    }

    #[test]
    fn light_accents_get_dark_text_and_dark_get_white() {
        assert_eq!(on_accent_rgb(DEFAULT), [248, 250, 252]);
        assert_eq!(on_accent_rgb([220, 82, 82]), [248, 250, 252]);
        assert_eq!(on_accent_rgb([255, 214, 64]), [18, 19, 20]);
        assert_eq!(on_accent_rgb([255, 255, 255]), [18, 19, 20]);
    }

    #[test]
    fn hover_is_lighter_and_active_is_darker() {
        let base = DEFAULT;
        assert_ne!(lighten(base, 0.10), base);
        assert!(lighten(base, 0.10)[0] > base[0]);
        assert!(darken(base, 0.11)[0] < base[0]);
        assert_eq!(scale(base, 0.65), [47, 86, 151]);
    }

    #[test]
    fn current_accent_can_be_changed() {
        set_accent([58, 160, 96]);
        assert_eq!(accent_rgb(), [58, 160, 96]);
        assert_eq!(accent(), Color32::from_rgb(58, 160, 96));
        set_accent(DEFAULT);
        assert_eq!(accent_rgb(), DEFAULT);
    }
}
