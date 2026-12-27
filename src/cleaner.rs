//! Очистка памяти: подчистка рабочих наборов процессов, сброс изменённых
//! страниц и очистка standby-списка.
//!
//! Глубокая очистка требует прав администратора и привилегий
//! `SeProfileSingleProcessPrivilege` / `SeIncreaseQuotaPrivilege`.

use std::ffi::c_void;
use std::mem::size_of;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, GetLastError, HANDLE, LUID};
use windows::Win32::Security::{
    AdjustTokenPrivileges, GetTokenInformation, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW,
    SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES, TOKEN_ELEVATION, TOKEN_PRIVILEGES, TOKEN_QUERY,
    TokenElevation,
};
use windows::Win32::System::ProcessStatus::EmptyWorkingSet;
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_INFORMATION, PROCESS_SET_QUOTA,
};
use windows::core::{PCWSTR, w};

use crate::memory::{self, MemoryStats};
use crate::processes;

/// Процессы, которые трогать нельзя: системные и критические.
const PROTECTED: &[&str] = &[
    "system",
    "system idle process",
    "registry",
    "memory compression",
    "secure system",
    "smss.exe",
    "csrss.exe",
    "wininit.exe",
    "services.exe",
    "lsass.exe",
    "winlogon.exe",
    "fontdrvhost.exe",
    "dwm.exe",
    "audiodg.exe",
];

/// Итог одной очистки.
#[derive(Clone, Debug, Default)]
pub struct CleanReport {
    pub after: Option<MemoryStats>,
    /// Сколько памяти реально добавилось в «доступно» (байт).
    pub freed: u64,
    /// Сколько процессов удалось подчистить.
    pub trimmed: usize,
    pub purge_ok: bool,
    pub admin: bool,
    pub duration_ms: u128,
}

/// Запущена ли программа с правами администратора.
pub fn is_admin() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let res = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut TOKEN_ELEVATION as *mut c_void),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        );
        let _ = CloseHandle(token);
        res.is_ok() && elevation.TokenIsElevated != 0
    }
}

/// Включить привилегию в текущем процессе.
fn enable_privilege(name: PCWSTR) -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        )
        .is_err()
        {
            return false;
        }

        let mut luid = LUID::default();
        let mut ok = false;
        if LookupPrivilegeValueW(PCWSTR::null(), name, &mut luid).is_ok() {
            let privileges = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES {
                    Luid: luid,
                    Attributes: SE_PRIVILEGE_ENABLED,
                }],
            };
            if AdjustTokenPrivileges(token, false, Some(&privileges), 0, None, None).is_ok() {
                // AdjustTokenPrivileges возвращает Ok, даже если привилегии нет.
                ok = GetLastError() == ERROR_SUCCESS;
            }
        }
        let _ = CloseHandle(token);
        ok
    }
}

/// Полный цикл умной (пока что просто аккуратной) очистки.
pub fn clean() -> CleanReport {
    let started = Instant::now();
    let admin = is_admin();
    let before = memory::collect();

    enable_privilege(w!("SeProfileSingleProcessPrivilege"));
    enable_privilege(w!("SeIncreaseQuotaPrivilege"));

    let trimmed = trim_working_sets();
    let flush_ok = memory::memory_list_command(memory::MEMORY_FLUSH_MODIFIED_LIST) >= 0;
    if flush_ok {
        // Даём системе дописать изменённые страницы перед очисткой standby.
        std::thread::sleep(Duration::from_millis(60));
    }
    let purge_ok = memory::memory_list_command(memory::MEMORY_PURGE_STANDBY_LIST) >= 0;
    // Небольшая пауза, чтобы счётчики памяти успели пересчитаться.
    std::thread::sleep(Duration::from_millis(100));

    let after = memory::collect();
    let freed = after.available.saturating_sub(before.available);

    CleanReport {
        after: Some(after),
        freed,
        trimmed,
        purge_ok,
        admin,
        duration_ms: started.elapsed().as_millis(),
    }
}

/// Подчистить рабочие наборы фоновых процессов (EmptyWorkingSet).
/// Возвращает число процессов, которые удалось обработать.
fn trim_working_sets() -> usize {
    let own_pid = unsafe { GetCurrentProcessId() };
    let mut trimmed = 0usize;

    for (pid, name) in processes::list_basic() {
        if pid == 0 || pid == 4 || pid == own_pid {
            continue;
        }
        if PROTECTED
            .iter()
            .any(|protected| name.eq_ignore_ascii_case(protected))
        {
            continue;
        }

        unsafe {
            let Ok(handle) = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_SET_QUOTA, false, pid)
            else {
                continue;
            };
            if EmptyWorkingSet(handle).is_ok() {
                trimmed += 1;
            }
            let _ = CloseHandle(handle);
        }
    }

    trimmed
}
