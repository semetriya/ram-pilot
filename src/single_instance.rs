//! Один экземпляр на пользователя: именованный мьютекс и событие «показать окно».
//!
//! Первый запуск занимает мьютекс и слушает событие. Повторный запуск видит,
//! что мьютекс уже занят, будит событие (окно первого экземпляра показывается)
//! и сразу выходит.

use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread::{self, JoinHandle};

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, INFINITE, SetEvent, WaitForSingleObject,
};
use windows::core::PCWSTR;

const MUTEX_NAME: &str = "Local\\RAM-Pilot-Single-Instance";
const EVENT_NAME: &str = "Local\\RAM-Pilot-Show-Window";

/// Занятое место единственного экземпляра. Пока объект жив, мьютекс и событие открыты.
pub struct SingleInstance {
    mutex: usize,
    event: usize,
    stop: Arc<AtomicBool>,
    listener: Option<JoinHandle<()>>,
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

    // Событие создаём до мьютекса: иначе повторный запуск, попавший в окно
    // между CreateMutexW и CreateEventW, не найдёт событие и не сможет
    // показать окно первого экземпляра.
    let event = unsafe { CreateEventW(None, false, false, PCWSTR(event_wide.as_ptr())) };
    let Ok(event) = event else {
        return None;
    };

    let (mutex, last_error) = unsafe {
        let created = CreateMutexW(None, false, PCWSTR(mutex_wide.as_ptr()));
        (created, GetLastError())
    };
    let Ok(mutex) = mutex else {
        unsafe {
            let _ = CloseHandle(event);
        }
        return None;
    };
    if last_error == ERROR_ALREADY_EXISTS {
        // Будим уже работающий экземпляр через открытое событие и уходим.
        unsafe {
            let _ = SetEvent(event);
            let _ = CloseHandle(mutex);
            let _ = CloseHandle(event);
        }
        return None;
    }

    Some(SingleInstance {
        mutex: mutex.0 as usize,
        event: event.0 as usize,
        stop: Arc::new(AtomicBool::new(false)),
        listener: None,
    })
}

impl SingleInstance {
    /// Слушать сигналы повторного запуска в фоне; `wake` будит интерфейс.
    pub fn listen<F>(&mut self, wake: F) -> Receiver<()>
    where
        F: Fn() + Send + 'static,
    {
        let (tx, rx) = mpsc::channel();
        let event_addr = self.event;
        let stop = Arc::clone(&self.stop);
        let handle = thread::spawn(move || {
            let event = HANDLE(event_addr as *mut c_void);
            loop {
                if stop.load(Ordering::Acquire) {
                    break;
                }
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
        self.listener = Some(handle);
        rx
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        // Будим поток-слушатель, дожидаемся его выхода и только потом закрываем
        // хэндлы: иначе Windows может переиспользовать номер хэндла под новое
        // событие, пока старый поток ещё ждёт на нём.
        self.stop.store(true, Ordering::Release);
        unsafe {
            let _ = SetEvent(HANDLE(self.event as *mut c_void));
        }
        if let Some(listener) = self.listener.take() {
            let _ = listener.join();
        }
        unsafe {
            let _ = CloseHandle(HANDLE(self.event as *mut c_void));
            let _ = CloseHandle(HANDLE(self.mutex as *mut c_void));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;
    use std::time::Duration;

    #[test]
    fn second_launch_wakes_first_and_backs_off() {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let mutex = format!("Local\\RAM-Pilot-Test-Mutex-{pid}-{id}");
        let event = format!("Local\\RAM-Pilot-Test-Event-{pid}-{id}");

        let mut first = acquire_named(&mutex, &event).expect("first instance acquires");
        let rx = first.listen(|| {});

        assert!(
            acquire_named(&mutex, &event).is_none(),
            "second instance must back off"
        );
        rx.recv_timeout(Duration::from_secs(2))
            .expect("first instance is woken by the second launch");

        drop(first);
        let mut again =
            acquire_named(&mutex, &event).expect("new instance starts after the first exits");
        let rx = again.listen(|| {});
        assert!(
            rx.recv_timeout(Duration::from_millis(50)).is_err(),
            "no stale signal after restart"
        );
    }
}
