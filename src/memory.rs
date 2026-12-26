//! Сбор статистики памяти через WinAPI: физическая память, файл подкачки
//! и системный кэш.
//!
//! `GlobalMemoryStatusEx` даёт общие цифры по ОЗУ, `GetPerformanceInfo` — размер
//! страницы, `NtQuerySystemInformation(SystemPagefileInformation)` — файлы
//! подкачки, а `SystemFileCacheInformation` — размер рабочего набора кэша.

use std::ffi::c_void;
use std::mem::size_of;

use windows::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

const SYSTEM_PAGEFILE_INFORMATION: i32 = 18;
const SYSTEM_FILECACHE_INFORMATION: i32 = 21;
const SYSTEM_MEMORY_LIST_INFORMATION: i32 = 80;
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(
        system_information_class: i32,
        system_information: *mut c_void,
        system_information_length: u32,
        return_length: *mut u32,
    ) -> i32;

    fn NtSetSystemInformation(
        system_information_class: i32,
        system_information: *mut c_void,
        system_information_length: u32,
    ) -> i32;
}

/// Команды для `NtSetSystemInformation(SystemMemoryListInformation, ...)`.
pub const MEMORY_FLUSH_MODIFIED_LIST: i32 = 3;
pub const MEMORY_PURGE_STANDBY_LIST: i32 = 4;

/// Отправить команду спискам памяти. Возвращает NTSTATUS (>= 0 — успех).
pub fn memory_list_command(command: i32) -> i32 {
    let mut value = command;
    unsafe {
        NtSetSystemInformation(
            SYSTEM_MEMORY_LIST_INFORMATION,
            &mut value as *mut i32 as *mut c_void,
            size_of::<i32>() as u32,
        )
    }
}

/// Снимок состояния памяти. Все размеры — в байтах.
#[derive(Clone, Copy, Debug, Default)]
pub struct MemoryStats {
    /// Физическая память: всего / доступно приложениям / занято.
    pub total: u64,
    pub available: u64,
    pub used: u64,
    /// Файл подкачки: выделено системой / используется.
    pub pagefile_total: u64,
    pub pagefile_used: u64,
    /// Пиковый размер кэша / текущий размер (оба поля — в байтах).
    pub cache_total: u64,
    pub cache_used: u64,
}

impl MemoryStats {
    /// Процент занятой физической памяти (0–100).
    pub fn used_percent(&self) -> f32 {
        percent(self.used, self.total)
    }

    /// Процент занятого файла подкачки (0–100).
    pub fn pagefile_percent(&self) -> f32 {
        percent(self.pagefile_used, self.pagefile_total)
    }

    /// Процент занятого системного кэша (0–100).
    pub fn cache_percent(&self) -> f32 {
        percent(self.cache_used, self.cache_total)
    }
}

fn percent(used: u64, total: u64) -> f32 {
    if total == 0 {
        0.0
    } else {
        (used as f64 / total as f64 * 100.0) as f32
    }
}

/// Собрать актуальную статистику памяти. При ошибках WinAPI возвращает нули,
/// а не падает.
pub fn collect() -> MemoryStats {
    let mut stats = MemoryStats::default();

    // 1. Физическая память: всего / доступно.
    let mut mem = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    let mem_ok = unsafe { GlobalMemoryStatusEx(&mut mem) }.is_ok();
    if mem_ok {
        stats.total = mem.ullTotalPhys;
        stats.available = mem.ullAvailPhys;
    }

    // 2. Размер страницы (и запасной вариант по ОЗУ).
    let mut perf = PERFORMANCE_INFORMATION {
        cb: size_of::<PERFORMANCE_INFORMATION>() as u32,
        ..Default::default()
    };
    let perf_ok = unsafe { GetPerformanceInfo(&mut perf, perf.cb) }.is_ok();
    let page_size: u64 = if perf_ok && perf.PageSize > 0 {
        if !mem_ok {
            stats.total = perf.PhysicalTotal as u64 * perf.PageSize as u64;
            stats.available = perf.PhysicalAvailable as u64 * perf.PageSize as u64;
        }
        perf.PageSize as u64
    } else {
        4096
    };
    stats.used = stats.total.saturating_sub(stats.available);

    // 3. Файл подкачки: список файлов, размеры в страницах.
    let mut buf: Vec<u8> = vec![0; 1024];
    let mut attempts = 6;
    let mut pagefile_status = STATUS_INFO_LENGTH_MISMATCH;
    while attempts > 0 {
        let mut ret_len: u32 = 0;
        pagefile_status = unsafe {
            NtQuerySystemInformation(
                SYSTEM_PAGEFILE_INFORMATION,
                buf.as_mut_ptr() as *mut c_void,
                buf.len() as u32,
                &mut ret_len,
            )
        };
        if pagefile_status != STATUS_INFO_LENGTH_MISMATCH {
            break;
        }
        buf.resize(buf.len() * 2, 0);
        attempts -= 1;
    }
    if pagefile_status >= 0 {
        let mut offset = 0usize;
        loop {
            if offset + 16 > buf.len() {
                break;
            }
            let next = u32::from_le_bytes(buf[offset..offset + 4].try_into().unwrap()) as usize;
            let total_pages = u32::from_le_bytes(buf[offset + 4..offset + 8].try_into().unwrap());
            let used_pages = u32::from_le_bytes(buf[offset + 8..offset + 12].try_into().unwrap());
            stats.pagefile_total += total_pages as u64 * page_size;
            stats.pagefile_used += used_pages.min(total_pages) as u64 * page_size;
            if next == 0 || offset + next > buf.len() {
                break;
            }
            offset += next;
        }
    }

    // 4. Системный кэш: CurrentSize / PeakSize — уже в байтах (выровнены по странице).
    //    Умножать на размер страницы не нужно: иначе получаются сотни гигабайт.
    let mut cache_buf = [0u8; 128];
    let mut cache_ret: u32 = 0;
    let cache_status = unsafe {
        NtQuerySystemInformation(
            SYSTEM_FILECACHE_INFORMATION,
            cache_buf.as_mut_ptr() as *mut c_void,
            cache_buf.len() as u32,
            &mut cache_ret,
        )
    };
    if cache_status >= 0 {
        let current = usize::from_le_bytes(cache_buf[0..8].try_into().unwrap()) as u64;
        let peak = usize::from_le_bytes(cache_buf[8..16].try_into().unwrap()) as u64;
        stats.cache_used = current;
        stats.cache_total = peak.max(current);
    }

    stats
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_handles_zero_total() {
        assert_eq!(percent(10, 0), 0.0);
        assert_eq!(percent(0, 0), 0.0);
    }

    #[test]
    fn percent_matches_ratio() {
        assert!((percent(50, 200) - 25.0).abs() < 0.001);
        assert!((percent(1, 3) - 33.333).abs() < 0.01);
        assert_eq!(percent(200, 200), 100.0);
    }

    #[test]
    fn stats_percents_use_their_own_totals() {
        let stats = MemoryStats {
            total: 100,
            available: 40,
            used: 60,
            pagefile_total: 200,
            pagefile_used: 50,
            cache_total: 80,
            cache_used: 64,
            ..Default::default()
        };
        assert!((stats.used_percent() - 60.0).abs() < 0.001);
        assert!((stats.pagefile_percent() - 25.0).abs() < 0.001);
        assert!((stats.cache_percent() - 80.0).abs() < 0.001);
    }
}
