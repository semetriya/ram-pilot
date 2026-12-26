//! Сбор статистики физической памяти через WinAPI.
//!
//! `GlobalMemoryStatusEx` даёт общие цифры (всего/доступно), `GetPerformanceInfo` —
//! commit, кэш и размер страницы, а `NtQuerySystemInformation(SystemMemoryListInformation)`
//! — разбивку по спискам страниц (zero/free/modified/standby), как в RAMMap.

use std::ffi::c_void;
use std::mem::size_of;

use windows::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

const SYSTEM_MEMORY_LIST_INFORMATION: i32 = 80;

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

/// Снимок состояния оперативной памяти. Все размеры — в байтах.
#[derive(Clone, Copy, Debug, Default)]
pub struct MemoryStats {
    /// Всего физической памяти.
    pub total: u64,
    /// Доступно приложениям (свободная + standby), как в Диспетчере задач.
    pub available: u64,
    /// Занято приложениями (total - available).
    pub used: u64,
    /// Активная память (рабочие наборы процессов + ядро).
    pub active: u64,
    /// Standby-кэш: данные приложений, которые можно вытеснить без потерь.
    pub standby: u64,
    /// Изменённые страницы, ждут записи в файл подкачки.
    pub modified: u64,
    /// Полностью свободные страницы (zero + free).
    pub free: u64,
    /// Выделено памяти (commit) и её предел (ОЗУ + файл подкачки).
    pub commit_used: u64,
    pub commit_limit: u64,
    /// Кэш файловой системы и память ядра.
    pub system_cache: u64,
    pub kernel_paged: u64,
    pub kernel_nonpaged: u64,
    /// Удалось ли получить разбивку по спискам страниц.
    pub breakdown_ok: bool,
    pub page_size: u64,
}

impl MemoryStats {
    /// Процент занятой памяти (0–100).
    pub fn used_percent(&self) -> f32 {
        if self.total == 0 {
            0.0
        } else {
            (self.used as f64 / self.total as f64 * 100.0) as f32
        }
    }

    /// Сколько памяти реально можно освободить: standby-кэш + изменённые страницы.
    pub fn reclaimable(&self) -> u64 {
        self.standby + self.modified
    }
}

/// Собрать актуальную статистику памяти. При ошибках WinAPI возвращает нули,
/// а не падает.
pub fn collect() -> MemoryStats {
    let mut stats = MemoryStats::default();

    // 1. Всего / доступно.
    let mut mem = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    let mem_ok = unsafe { GlobalMemoryStatusEx(&mut mem) }.is_ok();
    if mem_ok {
        stats.total = mem.ullTotalPhys;
        stats.available = mem.ullAvailPhys;
    }

    // 2. Commit, кэш, ядро, размер страницы.
    let mut perf = PERFORMANCE_INFORMATION {
        cb: size_of::<PERFORMANCE_INFORMATION>() as u32,
        ..Default::default()
    };
    let perf_ok = unsafe { GetPerformanceInfo(&mut perf, perf.cb) }.is_ok();
    let page_size: u64 = if perf_ok && perf.PageSize > 0 {
        stats.page_size = perf.PageSize as u64;
        stats.commit_used = perf.CommitTotal as u64 * perf.PageSize as u64;
        stats.commit_limit = perf.CommitLimit as u64 * perf.PageSize as u64;
        stats.system_cache = perf.SystemCache as u64 * perf.PageSize as u64;
        stats.kernel_paged = perf.KernelPaged as u64 * perf.PageSize as u64;
        stats.kernel_nonpaged = perf.KernelNonpaged as u64 * perf.PageSize as u64;
        if !mem_ok {
            stats.total = perf.PhysicalTotal as u64 * perf.PageSize as u64;
            stats.available = perf.PhysicalAvailable as u64 * perf.PageSize as u64;
        }
        perf.PageSize as u64
    } else {
        4096
    };

    // 3. Разбивка по спискам страниц.
    // Буфер с запасом: структура менялась между сборками Windows
    // (15 полей в старых, 22 в новых), реальный размер приходит в return_length.
    let mut buf = [0usize; 64];
    let mut ret_len: u32 = 0;
    let status = unsafe {
        NtQuerySystemInformation(
            SYSTEM_MEMORY_LIST_INFORMATION,
            buf.as_mut_ptr() as *mut c_void,
            size_of::<[usize; 64]>() as u32,
            &mut ret_len,
        )
    };

    if status >= 0 {
        let fields = if ret_len > 0 {
            (ret_len as usize / size_of::<usize>()).min(buf.len())
        } else {
            15
        };

        if fields >= 13 {
            let zero = buf[0] as u64;
            let free_list = buf[1] as u64;
            let modified = buf[2] as u64;
            let modified_no_write = buf[3] as u64;
            let standby_prio: u64 = buf[5..13].iter().map(|&v| v as u64).sum();
            // В новых сборках вместо одного RepurposedPagesCount массив из 8 значений.
            let repurposed: u64 = if fields >= 22 {
                buf[13..21].iter().map(|&v| v as u64).sum()
            } else if fields >= 15 {
                buf[13] as u64
            } else {
                0
            };

            let free = (zero + free_list) * page_size;
            let modified_total = (modified + modified_no_write) * page_size;
            let standby_prio_bytes = standby_prio * page_size;
            let _ = repurposed;

            // Доступно = свободно + standby (+ repurposed). Считаем standby как
            // остаток доступного, чтобы разбивка сходилась с Диспетчером задач.
            let standby = stats.available.saturating_sub(free);
            let active = stats
                .total
                .saturating_sub(stats.available)
                .saturating_sub(modified_total);

            stats.breakdown_ok = true;
            stats.free = free;
            stats.modified = modified_total;
            stats.standby = if standby > 0 {
                standby
            } else {
                standby_prio_bytes
            };
            stats.active = active;
        }
    }

    stats.used = stats.total.saturating_sub(stats.available);

    // Если разбивку получить не удалось — не показываем пустоту.
    if !stats.breakdown_ok {
        stats.active = stats.used;
    }

    stats
}
