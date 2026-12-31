//! Список процессов и их потребление памяти (ToolHelp + GetProcessMemoryInfo).

use std::mem::size_of;

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::ProcessStatus::{
    K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_VM_READ,
};

use crate::i18n::tr;

#[derive(Clone, Debug)]
pub struct ProcessInfo {
    pub pid: u32,
    pub name: String,
    /// Имя в нижнем регистре: для сортировки и поиска без повторных аллокаций.
    pub name_lower: String,
    /// Рабочий набор — сколько физической памяти занимает процесс сейчас.
    pub working_set: u64,
    /// Частная память (private bytes) — сколько процесс запросил только для себя.
    pub private_bytes: u64,
}

/// Обойти снимок ToolHelp и для каждого процесса отдать PID и имя.
fn for_each_basic(mut visit: impl FnMut(u32, String)) {
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return;
        };
        if snapshot.is_invalid() {
            return;
        }

        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                visit(entry.th32ProcessID, wide_to_string(&entry.szExeFile));
                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);
    }
}

/// Все процессы из снимка ToolHelp: (PID, имя exe).
pub fn list_basic() -> Vec<(u32, String)> {
    let mut result = Vec::with_capacity(256);
    for_each_basic(|pid, name| result.push((pid, name)));
    result
}

/// Все процессы, отсортированные по занимаемой физической памяти (крупные сверху).
/// Если память процесса прочитать не удалось, он остаётся в списке с нулём.
pub fn all_sorted() -> Vec<ProcessInfo> {
    let mut list = Vec::with_capacity(256);
    for_each_basic(|pid, name| {
        if pid == 0 {
            return;
        }
        let (working_set, private_bytes) = memory_of(pid).unwrap_or((0, 0));
        let name_lower = name.to_lowercase();
        list.push(ProcessInfo {
            pid,
            name,
            name_lower,
            working_set,
            private_bytes,
        });
    });
    list.sort_unstable_by(|a, b| {
        b.working_set
            .cmp(&a.working_set)
            .then_with(|| b.private_bytes.cmp(&a.private_bytes))
            .then_with(|| a.name_lower.cmp(&b.name_lower))
            .then(a.pid.cmp(&b.pid))
    });
    list
}

/// Завершить процесс. `Err` — короткая причина для сообщения пользователю.
pub fn terminate(pid: u32) -> Result<(), String> {
    use windows::Win32::System::Threading::{
        PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
    };

    if pid == std::process::id() {
        return Err(tr("это сама программа RAM Pilot", "this is RAM Pilot itself").to_owned());
    }
    if pid <= 4 {
        return Err(tr(
            "это системный процесс Windows",
            "this is a Windows system process",
        )
        .to_owned());
    }
    unsafe {
        let handle =
            OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, false, pid).map_err(|_| {
                tr(
                    "нет доступа (процесс защищён системой)",
                    "access denied (process is protected by the system)",
                )
                .to_owned()
            })?;
        let result = TerminateProcess(handle, 1);
        if result.is_ok() {
            // Немного ждём, чтобы процесс успел исчезнуть из списка.
            let _ = WaitForSingleObject(handle, 500);
        }
        let _ = CloseHandle(handle);
        result.map_err(|_| {
            tr(
                "Windows отклонил завершение",
                "Windows rejected termination",
            )
            .to_owned()
        })
    }
}

/// Working set и private bytes процесса. `None`, если процесс защищён/недоступен.
fn memory_of(pid: u32) -> Option<(u64, u64)> {
    unsafe {
        let handle = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ,
            false,
            pid,
        )
        .ok()?;
        let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
        let ok = K32GetProcessMemoryInfo(
            handle,
            &mut counters as *mut PROCESS_MEMORY_COUNTERS_EX as *mut PROCESS_MEMORY_COUNTERS,
            size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        );
        let _ = CloseHandle(handle);
        if ok.as_bool() {
            Some((counters.WorkingSetSize as u64, counters.PrivateUsage as u64))
        } else {
            None
        }
    }
}

fn wide_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}
