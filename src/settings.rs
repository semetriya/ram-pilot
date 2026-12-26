//! Настройки в JSON: `%APPDATA%\ram-pilot\settings.json`.
//!
//! Если файла нет или он битый — берём значения по умолчанию. Новые поля
//! в старых файлах тоже получают значения по умолчанию (`#[serde(default)]`).

use std::path::PathBuf;

use serde::{Deserialize, Deserializer, Serialize};

use crate::hotkey::Hotkey;
use crate::i18n::Language;
use crate::theme;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Язык интерфейса. По умолчанию английский.
    pub language: Language,
    /// Чистить память автоматически, когда она занята сильнее порога.
    pub auto_clean: bool,
    /// Порог занятой памяти в процентах: выше него срабатывает автоочистка.
    pub auto_clean_above_percent: u8,
    /// Держать окно поверх остальных окон.
    pub always_on_top: bool,
    /// Запускать программу свёрнутой в трей.
    pub start_minimized: bool,
    /// Спрашивать подтверждение перед ручной очисткой памяти.
    pub confirm_clean: bool,
    /// Полупрозрачный фон окна.
    pub transparent_background: bool,
    /// Основной (акцентный) цвет интерфейса и иконки трея.
    pub accent: [u8; 3],
    /// Горячая клавиша быстрой очистки памяти.
    #[serde(deserialize_with = "hotkey_or_off")]
    pub clean_hotkey: Hotkey,
}

/// Старый формат (строка вроде `"off"` / `"ctrl_alt_m"`) не должен ронять
/// весь файл настроек — просто считаем сочетание неназначенным.
fn hotkey_or_off<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Hotkey, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).unwrap_or(Hotkey::OFF))
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: Language::default(),
            auto_clean: false,
            auto_clean_above_percent: 90,
            always_on_top: false,
            start_minimized: false,
            confirm_clean: false,
            transparent_background: false,
            accent: theme::DEFAULT,
            clean_hotkey: Hotkey::OFF,
        }
    }
}

impl Settings {
    /// Допустимые границы порога, чтобы настройка не сломала программу.
    pub const MIN_PERCENT: u8 = 50;
    pub const MAX_PERCENT: u8 = 97;

    pub fn clamp(&mut self) {
        self.auto_clean_above_percent = self
            .auto_clean_above_percent
            .clamp(Self::MIN_PERCENT, Self::MAX_PERCENT);
    }
}

fn path() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).or_else(|| {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(PathBuf::from))
    })?;
    Some(base.join("ram-pilot").join("settings.json"))
}

pub fn load() -> Settings {
    let Some(path) = path() else {
        return Settings::default();
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return Settings::default();
    };
    let mut settings: Settings = serde_json::from_str(&text).unwrap_or_default();
    settings.clamp();
    settings
}

pub fn save(settings: &Settings) {
    let Some(path) = path() else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(text) = serde_json::to_string_pretty(settings) {
        let _ = std::fs::write(path, text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_sane() {
        let s = Settings::default();
        assert_eq!(s.language, Language::En);
        assert!(!s.auto_clean);
        assert_eq!(s.auto_clean_above_percent, 90);
        assert!(!s.always_on_top);
        assert!(!s.start_minimized);
        assert!(!s.confirm_clean);
        assert!(!s.transparent_background);
        assert_eq!(s.accent, theme::DEFAULT);
        assert_eq!(s.clean_hotkey, Hotkey::OFF);
    }

    #[test]
    fn clamp_keeps_threshold_in_bounds() {
        let mut s = Settings {
            auto_clean_above_percent: 0,
            ..Default::default()
        };
        s.clamp();
        assert_eq!(s.auto_clean_above_percent, Settings::MIN_PERCENT);

        s.auto_clean_above_percent = 100;
        s.clamp();
        assert_eq!(s.auto_clean_above_percent, Settings::MAX_PERCENT);

        s.auto_clean_above_percent = 75;
        s.clamp();
        assert_eq!(s.auto_clean_above_percent, 75);
    }

    #[test]
    fn old_file_gets_defaults_for_new_fields() {
        let s: Settings = serde_json::from_str(r#"{"always_on_top": true}"#).unwrap();
        assert!(s.always_on_top);
        assert_eq!(s.language, Language::En);
        assert_eq!(s.auto_clean_above_percent, 90);
        assert!(!s.auto_clean);
        assert_eq!(s.accent, theme::DEFAULT);
        assert_eq!(s.clean_hotkey, Hotkey::OFF);
    }

    #[test]
    fn accent_is_saved_and_loaded() {
        let s: Settings = serde_json::from_str(r#"{"accent": [200, 80, 60]}"#).unwrap();
        assert_eq!(s.accent, [200, 80, 60]);
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains(r#""accent":[200,80,60]"#));
        let back: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.accent, [200, 80, 60]);
    }

    #[test]
    fn language_is_saved_and_loaded() {
        let s: Settings = serde_json::from_str(r#"{"language": "ru"}"#).unwrap();
        assert_eq!(s.language, Language::Ru);
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains(r#""language":"ru""#));
        let back: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.language, Language::Ru);

        let en: Settings = serde_json::from_str(r#"{"language": "en"}"#).unwrap();
        assert_eq!(en.language, Language::En);
    }

    #[test]
    fn old_string_hotkey_keeps_other_settings() {
        let s: Settings = serde_json::from_str(
            r#"{"auto_clean": true, "always_on_top": true, "clean_hotkey": "ctrl_alt_m"}"#,
        )
        .unwrap();
        assert!(s.auto_clean);
        assert!(s.always_on_top);
        assert_eq!(s.clean_hotkey, Hotkey::OFF);
    }

    #[test]
    fn settings_roundtrip_through_json() {
        let hotkey = Hotkey::new(3, 0x4D);
        let s = Settings {
            language: Language::Ru,
            always_on_top: true,
            confirm_clean: true,
            transparent_background: true,
            auto_clean: true,
            clean_hotkey: hotkey,
            ..Default::default()
        };
        let text = serde_json::to_string(&s).unwrap();
        let back: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(back.language, Language::Ru);
        assert!(back.always_on_top);
        assert!(back.confirm_clean);
        assert!(back.transparent_background);
        assert_eq!(back.clean_hotkey, hotkey);
        assert_eq!(back.clean_hotkey.label(Language::Ru), "Ctrl + Alt + M");
        assert_eq!(back.clean_hotkey.label(Language::En), "Ctrl + Alt + M");
        assert!(back.auto_clean);
    }
}
