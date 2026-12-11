//! Глобальная горячая клавиша Ctrl+Shift+Z для быстрого включения и выключения обхода
//! поверх любого окна или полноэкранной игры (через WinAPI RegisterHotKey, без опроса).

use std::{
    sync::Mutex,
    thread,
};

use windows_sys::Win32::{
    System::Threading::GetCurrentThreadId,
    UI::{
        Input::KeyboardAndMouse::{
            RegisterHotKey, UnregisterHotKey, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT,
        },
        WindowsAndMessaging::{GetMessageW, PeekMessageW, PostThreadMessageW, MSG, PM_NOREMOVE, WM_HOTKEY, WM_QUIT},
    },
};

const HOTKEY_ID: i32 = 0x5A32; // 'Z2'
const VK_Z: u32 = 0x5A;

struct ActiveHotkey {
    tid: u32,
    join: thread::JoinHandle<()>,
}

#[derive(Default)]
pub struct GlobalHotkey {
    active: Mutex<Option<ActiveHotkey>>,
}

impl GlobalHotkey {
    pub fn apply(&self, enabled: bool, on_press: impl Fn() + Send + 'static) {
        self.stop();
        if !enabled {
            return;
        }
        let (tx, rx) = std::sync::mpsc::sync_channel::<Option<u32>>(1);
        let join = thread::spawn(move || unsafe {
            let tid = GetCurrentThreadId();
            let mut msg: MSG = std::mem::zeroed();
            // Принудительно создаём очередь сообщений потока до отправки tid,
            // иначе быстрый stop() может получить ERROR_INVALID_THREAD_ID.
            let _ = PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE);
            let mods = MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT;
            if RegisterHotKey(std::ptr::null_mut(), HOTKEY_ID, mods, VK_Z) == 0 {
                let _ = tx.send(None);
                return;
            }
            let _ = tx.send(Some(tid));
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                if msg.message == WM_HOTKEY && msg.wParam as i32 == HOTKEY_ID {
                    on_press();
                }
            }
            let _ = UnregisterHotKey(std::ptr::null_mut(), HOTKEY_ID);
        });
        if let Ok(Some(tid)) = rx.recv() {
            *self.active.lock().unwrap() = Some(ActiveHotkey { tid, join });
        } else {
            let _ = join.join();
        }
    }

    pub fn stop(&self) {
        if let Some(a) = self.active.lock().unwrap().take() {
            unsafe {
                let _ = PostThreadMessageW(a.tid, WM_QUIT, 0, 0);
            }
            let _ = a.join.join();
        }
    }
}

impl Drop for GlobalHotkey {
    fn drop(&mut self) {
        self.stop();
    }
}
