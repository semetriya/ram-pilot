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
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
};

#[derive(Clone, Debug)]
pub struct ProcessInfo {
    pub pid: u32,
    pub name: String,
    /// Рабочий набор — сколько физической памяти занимает процесс сейчас.
    pub working_set: u64,
    /// Частная память (private bytes) — сколько процесс запросил только для себя.
    pub private_bytes: u64,
}

/// Все процессы из снимка ToolHelp: (PID, имя exe).
pub fn list_basic() -> Vec<(u32, String)> {
    let mut result = Vec::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return result;
        };
        if snapshot.is_invalid() {
            return result;
        }

        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                result.push((entry.th32ProcessID, wide_to_string(&entry.szExeFile)));
                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);
    }
    result
}

/// Все процессы, у которых удалось прочитать счётчики памяти.
pub fn all() -> Vec<ProcessInfo> {
    list_basic()
        .into_iter()
        .filter(|(pid, _)| *pid != 0)
        .filter_map(|(pid, name)| {
            let (working_set, private_bytes) = memory_of(pid)?;
            Some(ProcessInfo {
                pid,
                name,
                working_set,
                private_bytes,
            })
        })
        .collect()
}

/// Топ процессов по занимаемой физической памяти (working set).
pub fn top_by_memory(limit: usize) -> Vec<ProcessInfo> {
    let mut list = all();
    list.sort_by(|a, b| {
        b.working_set
            .cmp(&a.working_set)
            .then(b.private_bytes.cmp(&a.private_bytes))
    });
    list.truncate(limit);
    list
}

/// Working set и private bytes процесса. `None`, если процесс защищён/недоступен.
fn memory_of(pid: u32) -> Option<(u64, u64)> {
    unsafe {
        let handle =
            OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, false, pid).ok()?;
        let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
        let ok = K32GetProcessMemoryInfo(
            handle,
            &mut counters as *mut PROCESS_MEMORY_COUNTERS_EX as *mut PROCESS_MEMORY_COUNTERS,
            size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        );
        let _ = CloseHandle(handle);
        if ok.as_bool() {
            Some((
                counters.WorkingSetSize as u64,
                counters.PrivateUsage as u64,
            ))
        } else {
            None
        }
    }
}

fn wide_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}
