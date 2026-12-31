//! Глобальные горячие клавиши (`RegisterHotKey`) в отдельном потоке.
//!
//! У потока нет окна: `WM_HOTKEY` приходит в его очередь сообщений, а чтобы
//! сменить сочетание на лету, main-поток будит его через `PostThreadMessageW`.

use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::{self, JoinHandle};

use eframe::egui;
use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT,
    RegisterHotKey, UnregisterHotKey,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, WM_APP, WM_HOTKEY, WM_QUIT,
};

use crate::i18n::Language;

const HOTKEY_ID: i32 = 0x5241;
const WAKE_MESSAGE: u32 = WM_APP + 1;

/// Сочетание клавиш для быстрой очистки памяти.
///
/// `mods` — битовая маска Win32 (`MOD_ALT` / `MOD_CONTROL` / `MOD_SHIFT`),
/// `vk` — виртуальный код клавиши; `vk == 0` значит «не назначено».
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hotkey {
    pub mods: u32,
    pub vk: u32,
}

impl Hotkey {
    pub const OFF: Self = Self { mods: 0, vk: 0 };

    pub fn new(mods: u32, vk: u32) -> Self {
        if vk == 0 {
            Self::OFF
        } else {
            Self {
                mods: mods & (MOD_ALT.0 | MOD_CONTROL.0 | MOD_SHIFT.0),
                vk,
            }
        }
    }

    pub fn is_off(self) -> bool {
        self.vk == 0
    }

    /// Подпись для интерфейса: «Ctrl + Alt + M».
    pub fn label(self, language: Language) -> String {
        if self.is_off() {
            return language.pick("Не назначена", "Not assigned").to_owned();
        }
        let mut parts = Vec::with_capacity(4);
        if self.mods & MOD_CONTROL.0 != 0 {
            parts.push("Ctrl".to_owned());
        }
        if self.mods & MOD_ALT.0 != 0 {
            parts.push("Alt".to_owned());
        }
        if self.mods & MOD_SHIFT.0 != 0 {
            parts.push("Shift".to_owned());
        }
        parts.push(key_label(language, self.vk));
        parts.join(" + ")
    }

    /// Сочетание из нажатия в окне программы. `None` — такую клавишу
    /// назначить нельзя (голый модификатор, обычная клавиша без модификатора
    /// или клавиша, которую нельзя повесить глобально).
    pub fn from_egui(key: egui::Key, modifiers: &egui::Modifiers) -> Option<Self> {
        let vk = key_to_vk(key)?;
        let mut mods = 0;
        if modifiers.ctrl {
            mods |= MOD_CONTROL.0;
        }
        if modifiers.alt {
            mods |= MOD_ALT.0;
        }
        if modifiers.shift {
            mods |= MOD_SHIFT.0;
        }
        let function_key = (0x70..=0x87).contains(&vk);
        if mods == 0 && !function_key {
            return None;
        }
        Some(Self { mods, vk })
    }

    fn registration(self) -> Option<(u32, u32)> {
        if self.is_off() {
            return None;
        }
        let mods = self.mods & (MOD_ALT.0 | MOD_CONTROL.0 | MOD_SHIFT.0);
        let function_key = (0x70..=0x87).contains(&self.vk);
        if mods == 0 && !function_key {
            return None;
        }
        Some((mods, self.vk))
    }
}

/// Можно ли вообще назначить эту клавишу на горячую (в паре с модификатором или F1–F24).
pub fn is_mappable(key: egui::Key) -> bool {
    key_to_vk(key).is_some()
}

/// Сочетание из физического VK и зажатых модификаторов. `None` — клавиша
/// не подходит (обычная клавиша без модификатора и не F1–F24).
pub fn from_vk(vk: u32, mods: u32) -> Option<Hotkey> {
    if !mappable_vks().any(|candidate| candidate == vk) {
        return None;
    }
    let hotkey = Hotkey::new(mods, vk);
    hotkey.registration().map(|_| hotkey)
}

/// Те же клавиши, что умеет разбирать `key_to_vk`.
fn mappable_vks() -> impl Iterator<Item = u32> {
    (0x41..=0x5A).chain(0x30..=0x39).chain(0x70..=0x87).chain([
        0x08, 0x09, 0x0D, 0x13, 0x14, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x2C,
        0x2D, 0x2E, 0xBD, 0xBB, 0xBC, 0xBE, 0xBA, 0xDE, 0xDC, 0xBF, 0xC0, 0xDB, 0xDD, 0x90, 0x91,
    ])
}

fn key_down(vk: i32) -> bool {
    (unsafe { GetAsyncKeyState(vk) } as u16 & 0x8000) != 0
}

/// Зажатые сейчас модификаторы (Ctrl / Alt / Shift) в формате `Hotkey::mods`.
pub fn held_modifiers() -> u32 {
    let mut mods = 0;
    if key_down(0x12) {
        mods |= MOD_ALT.0;
    }
    if key_down(0x11) {
        mods |= MOD_CONTROL.0;
    }
    if key_down(0x10) {
        mods |= MOD_SHIFT.0;
    }
    mods
}

/// Запомнить, какие клавиши уже зажаты (на момент начала записи сочетания).
pub fn snapshot_keys(prev: &mut [bool; 256]) {
    *prev = [false; 256];
    for vk in mappable_vks() {
        prev[vk as usize] = key_down(vk as i32);
    }
    prev[0x1B] = key_down(0x1B);
}

/// `(Esc нажата впервые, VK только что нажатых назначаемых клавиш)`.
///
/// Нужен рекордеру: сочетание, занятое другой программой (`RegisterHotKey`),
/// не доходит до окна как событие клавиатуры, но физическое состояние клавиш
/// видно всегда.
pub fn newly_pressed(prev: &mut [bool; 256]) -> (bool, Vec<u32>) {
    let esc = key_down(0x1B);
    let esc_new = esc && !prev[0x1B];
    prev[0x1B] = esc;

    let mut fresh = Vec::new();
    for vk in mappable_vks() {
        let down = key_down(vk as i32);
        if down && !prev[vk as usize] {
            fresh.push(vk);
        }
        prev[vk as usize] = down;
    }
    (esc_new, fresh)
}

/// egui-клавиша (физическая) → виртуальный код Windows.
fn key_to_vk(key: egui::Key) -> Option<u32> {
    use egui::Key as K;
    let raw = key as u32;
    if (K::A as u32..=K::Z as u32).contains(&raw) {
        return Some(0x41 + raw - K::A as u32);
    }
    if (K::Num0 as u32..=K::Num9 as u32).contains(&raw) {
        return Some(0x30 + raw - K::Num0 as u32);
    }
    if (K::F1 as u32..=K::F24 as u32).contains(&raw) {
        return Some(0x70 + raw - K::F1 as u32);
    }
    Some(match key {
        K::Backspace => 0x08,
        K::Tab => 0x09,
        K::Enter => 0x0D,
        K::Pause => 0x13,
        K::CapsLock => 0x14,
        K::Space => 0x20,
        K::PageUp => 0x21,
        K::PageDown => 0x22,
        K::End => 0x23,
        K::Home => 0x24,
        K::ArrowLeft => 0x25,
        K::ArrowUp => 0x26,
        K::ArrowRight => 0x27,
        K::ArrowDown => 0x28,
        K::PrintScreen => 0x2C,
        K::Insert => 0x2D,
        K::Delete => 0x2E,
        K::Minus => 0xBD,
        K::Plus | K::Equals => 0xBB,
        K::Comma => 0xBC,
        K::Period => 0xBE,
        K::Semicolon => 0xBA,
        K::Quote => 0xDE,
        K::Backslash => 0xDC,
        K::Slash => 0xBF,
        K::Backtick => 0xC0,
        K::OpenBracket => 0xDB,
        K::CloseBracket => 0xDD,
        K::NumLock => 0x90,
        K::ScrollLock => 0x91,
        _ => return None,
    })
}

/// Виртуальный код Windows → короткая подпись клавиши.
fn key_label(language: Language, vk: u32) -> String {
    match vk {
        0x08 => "Backspace".to_owned(),
        0x09 => "Tab".to_owned(),
        0x0D => "Enter".to_owned(),
        0x13 => "Pause".to_owned(),
        0x14 => "CapsLock".to_owned(),
        0x20 => "Space".to_owned(),
        0x21 => "PageUp".to_owned(),
        0x22 => "PageDown".to_owned(),
        0x23 => "End".to_owned(),
        0x24 => "Home".to_owned(),
        0x25 => "←".to_owned(),
        0x26 => "↑".to_owned(),
        0x27 => "→".to_owned(),
        0x28 => "↓".to_owned(),
        0x2C => "PrintScreen".to_owned(),
        0x2D => "Insert".to_owned(),
        0x2E => "Delete".to_owned(),
        0x30..=0x39 | 0x41..=0x5A => ((vk as u8) as char).to_string(),
        0x70..=0x87 => format!("F{}", vk - 0x70 + 1),
        0x90 => "NumLock".to_owned(),
        0x91 => "ScrollLock".to_owned(),
        0xBA => ";".to_owned(),
        0xBB => "=".to_owned(),
        0xBC => ",".to_owned(),
        0xBD => "-".to_owned(),
        0xBE => ".".to_owned(),
        0xBF => "/".to_owned(),
        0xC0 => "`".to_owned(),
        0xDB => "[".to_owned(),
        0xDC => "\\".to_owned(),
        0xDD => "]".to_owned(),
        0xDE => "'".to_owned(),
        other => format!("{} {other}", language.pick("Клавиша", "Key")),
    }
}

enum Command {
    Set(Hotkey),
}

/// Поток с очередью сообщений, в котором живут горячие клавиши.
pub struct HotkeyManager {
    commands: Sender<Command>,
    thread_id: u32,
    results: Receiver<(Hotkey, bool)>,
    events: Receiver<()>,
    worker: Option<JoinHandle<()>>,
}

impl HotkeyManager {
    /// Запускает поток горячих клавиш. `None`, если поток не создался.
    pub fn new(ctx: eframe::egui::Context) -> Option<Self> {
        let (commands, command_rx) = mpsc::channel::<Command>();
        let (id_tx, id_rx) = mpsc::channel::<u32>();
        let (results, result_rx) = mpsc::channel::<(Hotkey, bool)>();
        let (events, event_rx) = mpsc::channel::<()>();

        let worker = thread::Builder::new()
            .name("ram-pilot-hotkeys".to_owned())
            .spawn(move || worker(command_rx, id_tx, results, events, ctx))
            .ok()?;
        let thread_id = id_rx.recv().ok()?;

        Some(Self {
            commands,
            thread_id,
            results: result_rx,
            events: event_rx,
            worker: Some(worker),
        })
    }

    /// Попросить зарегистрировать сочетание (или выключить).
    /// Чем всё закончилось — скажут `take_results`.
    pub fn set(&self, hotkey: Hotkey) {
        if self.commands.send(Command::Set(hotkey)).is_ok() {
            unsafe {
                let _ = PostThreadMessageW(self.thread_id, WAKE_MESSAGE, WPARAM(0), LPARAM(0));
            }
        }
    }

    /// Итоги регистрации: `(сочетание, удалось ли)`.
    pub fn take_results(&self) -> Vec<(Hotkey, bool)> {
        drain(&self.results)
    }

    /// Нажимал ли пользователь горячую клавишу с прошлой проверки.
    pub fn triggered(&self) -> bool {
        !drain(&self.events).is_empty()
    }
}

impl Drop for HotkeyManager {
    fn drop(&mut self) {
        // Просим поток выйти из GetMessageW; перед выходом он снимает
        // регистрацию горячей клавиши.
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn drain<T>(rx: &Receiver<T>) -> Vec<T> {
    let mut items = Vec::new();
    loop {
        match rx.try_recv() {
            Ok(item) => items.push(item),
            Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
        }
    }
    items
}

fn unregister() {
    unsafe {
        let _ = UnregisterHotKey(None, HOTKEY_ID);
    }
}

fn register(hotkey: Hotkey) -> bool {
    let Some((mods, vk)) = hotkey.registration() else {
        return false;
    };
    let modifiers = HOT_KEY_MODIFIERS(mods | MOD_NOREPEAT.0);
    unsafe { RegisterHotKey(None, HOTKEY_ID, modifiers, vk).is_ok() }
}

fn worker(
    command_rx: Receiver<Command>,
    id_tx: Sender<u32>,
    results: Sender<(Hotkey, bool)>,
    events: Sender<()>,
    ctx: eframe::egui::Context,
) {
    let thread_id = unsafe { GetCurrentThreadId() };
    // Создаём очередь сообщений до того, как сообщим id: иначе PostThreadMessageW
    // из главного потока может не застать очередь.
    let mut queue_msg = MSG::default();
    unsafe {
        let _ = PeekMessageW(&mut queue_msg, None, 0, 0, PM_NOREMOVE);
    }
    if id_tx.send(thread_id).is_err() {
        return;
    }
    let mut current = Hotkey::OFF;

    loop {
        let mut msg = MSG::default();
        // 0 — WM_QUIT, -1 — ошибка.
        if unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 <= 0 {
            break;
        }
        if msg.message == WAKE_MESSAGE {
            loop {
                match command_rx.try_recv() {
                    Ok(Command::Set(next)) => {
                        unregister();
                        let ok = if next.is_off() {
                            current = Hotkey::OFF;
                            true
                        } else if register(next) {
                            current = next;
                            true
                        } else {
                            // Не вышло — возвращаем то, что работало раньше.
                            let _ = register(current);
                            false
                        };
                        let _ = results.send((next, ok));
                        ctx.request_repaint();
                    }
                    Err(_) => break,
                }
            }
        } else if msg.message == WM_HOTKEY {
            let _ = events.send(());
            ctx.request_repaint();
        }
    }

    unregister();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_lists_modifiers_in_order() {
        let hotkey = Hotkey::from_egui(
            egui::Key::M,
            &egui::Modifiers {
                ctrl: true,
                alt: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(hotkey.label(Language::Ru), "Ctrl + Alt + M");
        assert_eq!(hotkey.label(Language::En), "Ctrl + Alt + M");
        assert_eq!(Hotkey::OFF.label(Language::Ru), "Не назначена");
        assert_eq!(Hotkey::OFF.label(Language::En), "Not assigned");
        assert!(Hotkey::OFF.is_off());
    }

    #[test]
    fn plain_keys_need_a_modifier_but_function_keys_do_not() {
        assert!(Hotkey::from_egui(egui::Key::M, &egui::Modifiers::NONE).is_none());
        assert!(Hotkey::from_egui(egui::Key::Escape, &egui::Modifiers::NONE).is_none());
        let f9 = Hotkey::from_egui(egui::Key::F9, &egui::Modifiers::NONE).unwrap();
        assert_eq!(f9.label(Language::En), "F9");
        let digit = Hotkey::from_egui(
            egui::Key::Num5,
            &egui::Modifiers {
                shift: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(digit.label(Language::Ru), "Shift + 5");
        assert_eq!(key_label(Language::Ru, 0x99), "Клавиша 153");
        assert_eq!(key_label(Language::En, 0x99), "Key 153");
    }
}
