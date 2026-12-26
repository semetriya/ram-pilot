//! Один экземпляр на пользователя: именованный мьютекс и событие «показать окно».
//!
//! Первый запуск занимает мьютекс и слушает событие. Повторный запуск видит,
//! что мьютекс уже занят, будит событие (окно первого экземпляра показывается)
//! и сразу выходит.

use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent,
    WaitForSingleObject,
};
use windows::core::PCWSTR;

const MUTEX_NAME: &str = "Local\\RAM-Pilot-Single-Instance";
const EVENT_NAME: &str = "Local\\RAM-Pilot-Show-Window";

/// Занятое место единственного экземпляра. Пока объект жив, мьютекс и событие открыты.
pub struct SingleInstance {
    mutex: usize,
    event: usize,
    stop: Arc<AtomicBool>,
}

/// Занять место единственного экземпляра. `None` — RAM Pilot уже запущен:
/// ему отправлен сигнал показать окно, а этот процесс должен выйти.
pub fn acquire() -> Option<SingleInstance> {
    acquire_named(MUTEX_NAME, EVENT_NAME)
}

fn wide(name: &str) -> Vec<u16> {
    name.encode_utf16().chain(Some(0)).collect()
}

fn acquire_named(mutex_name: &str, event_name: &str) -> Option<SingleInstance> {
    let mutex_wide = wide(mutex_name);
    let event_wide = wide(event_name);

    let (mutex, last_error) = unsafe {
        let created = CreateMutexW(None, false, PCWSTR(mutex_wide.as_ptr()));
        (created, GetLastError())
    };
    let mutex = mutex.ok()?;
    if last_error == ERROR_ALREADY_EXISTS {
        unsafe {
            let _ = CloseHandle(mutex);
        }
        signal_show(&event_wide);
        return None;
    }

    let event = unsafe { CreateEventW(None, false, false, PCWSTR(event_wide.as_ptr())) };
    let Ok(event) = event else {
        unsafe {
            let _ = CloseHandle(mutex);
        };
        return None;
    };

    Some(SingleInstance {
        mutex: mutex.0 as usize,
        event: event.0 as usize,
        stop: Arc::new(AtomicBool::new(false)),
    })
}

/// Разбудить уже работающий экземпляр, чтобы он показал своё окно.
fn signal_show(event_name: &[u16]) {
    unsafe {
        if let Ok(event) = OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(event_name.as_ptr())) {
            let _ = SetEvent(event);
            let _ = CloseHandle(event);
        }
    }
}

impl SingleInstance {
    /// Слушать сигналы повторного запуска в фоне; `wake` будит интерфейс.
    pub fn listen<F>(&self, wake: F) -> Receiver<()>
    where
        F: Fn() + Send + 'static,
    {
        let (tx, rx) = mpsc::channel();
        let event_addr = self.event;
        let stop = Arc::clone(&self.stop);
        thread::spawn(move || {
            let event = HANDLE(event_addr as *mut c_void);
            loop {
                let waited = unsafe { WaitForSingleObject(event, INFINITE) };
                if stop.load(Ordering::Acquire) {
                    break;
                }
                if waited != WAIT_OBJECT_0 || tx.send(()).is_err() {
                    break;
                }
                wake();
            }
        });
        rx
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        // Будим свой поток-слушатель, чтобы он отпустил объект события до закрытия.
        self.stop.store(true, Ordering::Release);
        unsafe {
            let _ = SetEvent(HANDLE(self.event as *mut c_void));
            let _ = CloseHandle(HANDLE(self.event as *mut c_void));
            let _ = CloseHandle(HANDLE(self.mutex as *mut c_void));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Duration;

    #[test]
    fn second_launch_wakes_first_and_backs_off() {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let mutex = format!("Local\\RAM-Pilot-Test-Mutex-{pid}-{id}");
        let event = format!("Local\\RAM-Pilot-Test-Event-{pid}-{id}");

        let first = acquire_named(&mutex, &event).expect("first instance acquires");
        let rx = first.listen(|| {});

        assert!(
            acquire_named(&mutex, &event).is_none(),
            "second instance must back off"
        );
        rx.recv_timeout(Duration::from_secs(2))
            .expect("first instance is woken by the second launch");

        drop(first);
        let again =
            acquire_named(&mutex, &event).expect("new instance starts after the first exits");
        let rx = again.listen(|| {});
        assert!(
            rx.recv_timeout(Duration::from_millis(50)).is_err(),
            "no stale signal after restart"
        );
    }
}
