//! Язык интерфейса: русский и английский.
//!
//! Язык хранится в настройках, а текущий дублируется в атомарной переменной,
//! чтобы строки в фоновых модулях (трей, обновления, ошибки) не тащили его
//! через все сигнатуры.

use std::sync::atomic::{AtomicU8, Ordering};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    /// Английский — язык интерфейса по умолчанию.
    #[default]
    En,
    Ru,
}

impl Language {
    /// Порядок переключателя в настройках.
    pub const ALL: [Self; 2] = [Self::Ru, Self::En];

    /// Название языка всегда пишем на нём самом.
    pub fn label(self) -> &'static str {
        match self {
            Self::En => "English",
            Self::Ru => "Русский",
        }
    }

    /// Выбрать строку на нужном языке.
    pub fn pick<'a>(self, ru: &'a str, en: &'a str) -> &'a str {
        match self {
            Self::Ru => ru,
            Self::En => en,
        }
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

pub fn current() -> Language {
    if CURRENT.load(Ordering::Relaxed) == 1 {
        Language::Ru
    } else {
        Language::En
    }
}

pub fn set(language: Language) {
    let value = match language {
        Language::En => 0,
        Language::Ru => 1,
    };
    CURRENT.store(value, Ordering::Relaxed);
}

/// Строка на текущем языке интерфейса.
pub fn tr(ru: &'static str, en: &'static str) -> &'static str {
    current().pick(ru, en)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_labels_are_native() {
        assert_eq!(Language::Ru.label(), "Русский");
        assert_eq!(Language::En.label(), "English");
    }

    #[test]
    fn pick_returns_requested_language() {
        assert_eq!(Language::Ru.pick("да", "yes"), "да");
        assert_eq!(Language::En.pick("да", "yes"), "yes");
    }

    #[test]
    fn default_is_english() {
        assert_eq!(Language::default(), Language::En);
        assert_eq!(current(), Language::En);
    }

    #[test]
    fn global_language_switches_tr() {
        set(Language::En);
        assert_eq!(tr("да", "yes"), "yes");
        set(Language::Ru);
        assert_eq!(tr("да", "yes"), "да");
        set(Language::En);
        assert_eq!(tr("да", "yes"), "yes");
    }
}
