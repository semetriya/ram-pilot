//! Автозапуск при входе в Windows: `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
//!
//! В реестр пишется только одна строковая запись — путь к exe с ключом
//! `--autostart`, чтобы при старте система сразу открывала окно в трее.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SAM_FLAGS, REG_SZ, RegCloseKey,
    RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::core::PCWSTR;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "RAM Pilot";
/// С этим ключом программу запускает автозапуск — окно тогда скрыто в трее.
pub const AUTOSTART_ARG: &str = "--autostart";

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn open_run_key(access: REG_SAM_FLAGS) -> Option<HKEY> {
    let mut key = HKEY::default();
    let sub = wide(RUN_KEY);
    let res = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            Some(0),
            access,
            &mut key,
        )
    };
    (res == ERROR_SUCCESS).then_some(key)
}

fn is_enabled_value(name: &[u16]) -> bool {
    let Some(key) = open_run_key(KEY_QUERY_VALUE) else {
        return false;
    };
    let mut size: u32 = 0;
    let res = unsafe {
        RegQueryValueExW(
            key,
            PCWSTR(name.as_ptr()),
            None,
            None,
            None,
            Some(&mut size),
        )
    };
    unsafe {
        let _ = RegCloseKey(key);
    }
    res == ERROR_SUCCESS && size > 2
}

/// Включён ли автозапуск (есть ли наша запись в реестре).
pub fn is_enabled() -> bool {
    is_enabled_value(&wide(VALUE_NAME))
}

fn set_value(name: &[u16], enabled: bool) -> bool {
    if enabled {
        let Ok(exe) = std::env::current_exe() else {
            return false;
        };
        let command = format!("\"{}\" {AUTOSTART_ARG}", exe.display());
        let Some(key) = open_run_key(KEY_SET_VALUE) else {
            return false;
        };
        let data = wide(&command);
        let bytes = unsafe {
            std::slice::from_raw_parts(
                data.as_ptr() as *const u8,
                data.len() * std::mem::size_of::<u16>(),
            )
        };
        let res = unsafe { RegSetValueExW(key, PCWSTR(name.as_ptr()), None, REG_SZ, Some(bytes)) };
        unsafe {
            let _ = RegCloseKey(key);
        };
        res == ERROR_SUCCESS
    } else {
        let Some(key) = open_run_key(KEY_SET_VALUE) else {
            // Нет доступа к ключу — считаем, что выключить не вышло, только если запись есть.
            return !is_enabled_value(name);
        };
        let res = unsafe { RegDeleteValueW(key, PCWSTR(name.as_ptr())) };
        unsafe {
            let _ = RegCloseKey(key);
        }
        res == ERROR_SUCCESS || res == ERROR_FILE_NOT_FOUND
    }
}

/// Включить или выключить автозапуск. `true`, если получилось.
pub fn set(enabled: bool) -> bool {
    set_value(&wide(VALUE_NAME), enabled)
}

/// Запущена ли программа автозапуском (тогда стартуем сразу в трее).
pub fn started_hidden() -> bool {
    std::env::args().any(|arg| arg == AUTOSTART_ARG)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Пишет и удаляет тестовую запись в HKCU\...\Run — настоящую запись
    /// «RAM Pilot» тест не трогает, чтобы не сбить автозапуск пользователя.
    #[test]
    fn enable_and_disable_roundtrip() {
        const TEST_VALUE: &str = "RAM Pilot (unit test)";
        let name = wide(TEST_VALUE);
        let _ = set_value(&name, false);
        assert!(set_value(&name, true), "не удалось включить автозапуск");
        assert!(is_enabled_value(&name));
        assert!(set_value(&name, false), "не удалось выключить автозапуск");
        assert!(!is_enabled_value(&name));
    }
}
