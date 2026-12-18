//! Общая обёртка над WinDivert.dll, таблица приоритетов фильтров и расчёт контрольных сумм.
//!
//! Приоритеты всех WinDivert-слоёв в приложении заданы здесь единым списком,
//! чтобы `DnsGuard`, `warp::apps` и `winws2.exe` не мешали друг другу:
//!
//! - `1100` (`PRIORITY_DNS_INJECT_IN`)   — впрыск чистого DoH-ответа выше WARP, чтобы WARP видел реальные IP
//! - `1000` (`PRIORITY_WARP_APPS`)       — перехват DNS-ответов и трафика выбранных доменов/`.exe` в WARP
//! - `950`  (`PRIORITY_DNS_CAPTURE`)     — перехват исходящих UDP:53 (IPv4 + IPv6) в `DnsGuard`
//! - `900`  (`PRIORITY_DNS_PASSTHROUGH`) — пропуск локальных/неразрешённых DNS-запросов ниже перехвата
//! - `0`    (по умолчанию)               — процесс `winws2.exe` и SOCKET-sniff `warp::apps`

use std::{
    collections::HashMap,
    ffi::c_void,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

pub const PRIORITY_DNS_INJECT_IN: i16 = 1100;
pub const PRIORITY_WARP_APPS: i16 = 1000;
pub const PRIORITY_DNS_CAPTURE: i16 = 950;
pub const PRIORITY_DNS_PASSTHROUGH: i16 = 900;

pub const LAYER_NETWORK: i32 = 0;
pub const LAYER_SOCKET: i32 = 3;

pub const FLAG_DIVERT: u64 = 0;
pub const FLAG_SNIFF_RECV_ONLY: u64 = 1 | 4;
pub const FLAG_SEND_ONLY: u64 = 0x8;
pub const SHUTDOWN_BOTH: i32 = 3;

pub const ADDR_OUTBOUND: u32 = 1 << 17;
pub const ADDR_LOOPBACK: u32 = 1 << 18;
pub const ADDR_IPV6: u32 = 1 << 20;
pub const ADDR_CHECKSUMS_OK: u32 = (1 << 21) | (1 << 22) | (1 << 23);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Addr {
    pub timestamp: i64,
    pub flags: u32,
    pub reserved: u32,
    pub if_idx: u32,
    pub sub_if_idx: u32,
    pub rest: [u8; 56],
}

impl Default for Addr {
    fn default() -> Self {
        Self {
            timestamp: 0,
            flags: 0,
            reserved: 0,
            if_idx: 0,
            sub_if_idx: 0,
            rest: [0; 56],
        }
    }
}

type Handle = *mut c_void;
type Proc = unsafe extern "system" fn() -> isize;
type OpenFn = unsafe extern "C" fn(*const u8, i32, i16, u64) -> Handle;
type RecvFn = unsafe extern "C" fn(Handle, *mut u8, u32, *mut u32, *mut Addr) -> i32;
type SendFn = unsafe extern "C" fn(Handle, *const u8, u32, *mut u32, *const Addr) -> i32;
type CloseFn = unsafe extern "C" fn(Handle) -> i32;
type ShutdownFn = unsafe extern "C" fn(Handle, i32) -> i32;

#[derive(Clone, Copy)]
pub struct Dll {
    open: OpenFn,
    recv: RecvFn,
    send: SendFn,
    close: CloseFn,
    shutdown: ShutdownFn,
}

pub struct HandleGuard {
    h: Handle,
    close: CloseFn,
}

impl Drop for HandleGuard {
    fn drop(&mut self) {
        unsafe { (self.close)(self.h) };
    }
}
unsafe impl Send for HandleGuard {}
unsafe impl Sync for HandleGuard {}

impl Dll {
    /// Загружает WinDivert.dll (с кэшированием по пути, чтобы не плодить счётчик LoadLibraryW).
    pub fn load(path: &Path) -> Result<Dll, String> {
        let cache = dll_cache();
        let load_path = crate::util::short_path_or_same(path);
        if let Ok(g) = cache.lock() {
            if let Some((dll, _)) = g.get(&load_path) {
                return Ok(*dll);
            }
        }
        use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
        let wide: Vec<u16> = load_path.as_os_str().encode_wide().chain(Some(0)).collect();
        let lib = unsafe { LoadLibraryW(wide.as_ptr()) };
        if lib.is_null() {
            return Err(format!("Не удалось загрузить {}", path.display()));
        }
        let sym = |name: &[u8]| {
            unsafe { GetProcAddress(lib, name.as_ptr()) }.ok_or_else(|| "WinDivert.dll: нет нужной функции".to_string())
        };
        let dll = unsafe {
            Dll {
                open: std::mem::transmute::<Proc, OpenFn>(sym(b"WinDivertOpen\0")?),
                recv: std::mem::transmute::<Proc, RecvFn>(sym(b"WinDivertRecv\0")?),
                send: std::mem::transmute::<Proc, SendFn>(sym(b"WinDivertSend\0")?),
                close: std::mem::transmute::<Proc, CloseFn>(sym(b"WinDivertClose\0")?),
                shutdown: std::mem::transmute::<Proc, ShutdownFn>(sym(b"WinDivertShutdown\0")?),
            }
        };
        if let Ok(mut g) = cache.lock() {
            g.insert(load_path, (dll, lib as usize));
        }
        Ok(dll)
    }

    /// Выгружает все кэшированные модули WinDivert.dll (вызывать только после закрытия всех хендлов).
    pub fn unload_all() {
        use windows_sys::Win32::Foundation::FreeLibrary;
        if let Ok(mut g) = dll_cache().lock() {
            for (_, (_, lib)) in g.drain() {
                unsafe {
                    let _ = FreeLibrary(lib as *mut c_void);
                }
            }
        }
    }

    pub fn open_layer(&self, filter: &str, layer: i32, priority: i16, flags: u64, tag: &str) -> Result<HandleGuard, String> {
        let c = format!("{filter}\0");
        let h = unsafe { (self.open)(c.as_ptr(), layer, priority, flags) };
        if h.is_null() || h as isize == -1 {
            return Err(format!("{tag}: ошибка {}", std::io::Error::last_os_error()));
        }
        Ok(HandleGuard { h, close: self.close })
    }

    pub fn open(&self, filter: &str, priority: i16, flags: u64, tag: &str) -> Result<HandleGuard, String> {
        self.open_layer(filter, LAYER_NETWORK, priority, flags, tag)
    }

    pub fn recv(&self, h: &HandleGuard, buf: &mut [u8], addr: &mut Addr) -> Option<usize> {
        let mut n = 0u32;
        let ok = unsafe { (self.recv)(h.h, buf.as_mut_ptr(), buf.len() as u32, &mut n, addr) };
        (ok != 0).then_some(n as usize)
    }

    pub fn send(&self, h: &HandleGuard, pkt: &[u8], addr: &Addr) -> bool {
        let mut n = 0u32;
        unsafe { (self.send)(h.h, pkt.as_ptr(), pkt.len() as u32, &mut n, addr) != 0 }
    }

    pub fn shutdown(&self, h: &HandleGuard) {
        unsafe { (self.shutdown)(h.h, SHUTDOWN_BOTH) };
    }
}

fn dll_cache() -> &'static Mutex<HashMap<PathBuf, (Dll, usize)>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, (Dll, usize)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn sum16(data: &[u8], mut acc: u32) -> u32 {
    let (pairs, rest) = data.as_chunks::<2>();
    for c in pairs {
        acc += u16::from_be_bytes(*c) as u32;
    }
    if let [b] = rest {
        acc += (*b as u32) << 8;
    }
    acc
}

pub fn fold(mut acc: u32) -> u16 {
    while acc >> 16 != 0 {
        acc = (acc & 0xffff) + (acc >> 16);
    }
    !(acc as u16)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceState {
    Running,
    Stopped,
    Disabled,
    Missing,
    Unknown,
}

/// Определяет состояние службы Windows (независимо от локали).
pub fn query_service(name: &str) -> ServiceState {
    let subkey = format!(r"SYSTEM\CurrentControlSet\Services\{name}");
    if crate::util::winreg::get_dword(crate::util::winreg::HKLM, &subkey, "Start") == Some(4) {
        return ServiceState::Disabled;
    }
    let Ok(out) = crate::util::hidden_command("sc").args(["query", name]).output() else {
        return ServiceState::Unknown;
    };
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if !out.status.success() {
        if text.contains("1060") {
            return ServiceState::Missing;
        }
        return ServiceState::Unknown;
    }
    // В выводе `sc query` коды состояний одинаковы на любой локали: 4 = RUNNING, 1 = STOPPED.
    for line in text.lines() {
        if let Some((_, rhs)) = line.split_once(':') {
            let trimmed = rhs.trim();
            if trimmed.starts_with("4 ") || trimmed.contains("RUNNING") {
                return ServiceState::Running;
            }
            if trimmed.starts_with("1 ") || trimmed.contains("STOPPED") {
                return ServiceState::Stopped;
            }
        }
    }
    ServiceState::Unknown
}

pub const FWP_E_IN_USE: u32 = 0x8032_000A;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterError {
    InUse,
    Disabled,
}

/// winws2 может напечатать только текст Windows, а в коде выхода оставить младший байт.
/// Отдельное число 10 не позволяет отличить FWP_E_IN_USE от других ошибок.
pub fn filter_error(line: &str) -> Option<FilterError> {
    let text = line.to_ascii_lowercase();
    let (_, reason) = text.split_once("windivert: error opening filter:")?;
    let mut codes = reason.split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-');
    if reason.contains("the object is referenced by other objects")
        || reason.contains("на него ссылаются другие объекты")
        || codes.clone().any(|s| matches!(s, "fwp_e_in_use" | "0x8032000a" | "2150760458" | "-2144206838"))
    {
        Some(FilterError::InUse)
    } else if reason.contains("the service cannot be started, either because it is disabled") || codes.any(|s| s == "1058") {
        Some(FilterError::Disabled)
    } else {
        None
    }
}

/// Пытается восстановить службу WinDivert и зависимую службу BFE (Base Filtering Engine).
pub fn repair_service() -> Result<String, String> {
    let mut notes: Vec<String> = Vec::new();
    let mut need_reboot = false;

    match query_service("BFE") {
        ServiceState::Disabled => {
            let _ = crate::util::hidden_command("sc").args(["config", "BFE", "start=", "auto"]).output();
            let _ = crate::util::hidden_command("sc").args(["start", "BFE"]).output();
            notes.push("включена служба BFE".into());
        }
        ServiceState::Stopped => {
            let _ = crate::util::hidden_command("sc").args(["start", "BFE"]).output();
            notes.push("запущена служба BFE".into());
        }
        _ => {}
    }

    for svc in ["WinDivert", "WinDivert14"] {
        let state = query_service(svc);
        if state == ServiceState::Missing {
            continue;
        }
        let _ = crate::util::hidden_command("sc").args(["stop", svc]).output();
        let _ = crate::util::hidden_command("sc").args(["config", svc, "start=", "demand"]).output();
        if let Ok(del) = crate::util::hidden_command("sc").args(["delete", svc]).output() {
            let out = format!(
                "{}\n{}",
                String::from_utf8_lossy(&del.stdout),
                String::from_utf8_lossy(&del.stderr)
            );
            if out.contains("1072") {
                need_reboot = true;
            }
        }
        notes.push(format!("сброшена служба {svc}"));
    }

    if need_reboot {
        return Err("Служба WinDivert помечена на удаление — перезагрузите компьютер и попробуйте снова.".into());
    }
    if notes.is_empty() {
        Ok("Службы BFE и WinDivert в порядке.".into())
    } else {
        Ok(format!("Готово: {}.", notes.join(", ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_filter_errors_without_confusing_them_with_service_failures() {
        for reason in [
            "The object is referenced by other objects so cannot be deleted.",
            "The object is referenced by other objects, so it cannot be deleted.",
            "Этот объект не может быть удален, так как на него ссылаются другие объекты.",
            "FWP_E_IN_USE",
            "error 0x8032000A",
            "2150760458",
            "-2144206838",
        ] {
            let line = format!("windivert: error opening filter: {reason}");
            assert_eq!(filter_error(&line), Some(FilterError::InUse), "{reason}");
        }
        for reason in ["The service cannot be started, either because it is disabled or because it has no enabled devices associated with it.", "1058"] {
            let line = format!("WinDivert: error opening filter: {reason}");
            assert_eq!(filter_error(&line), Some(FilterError::Disabled));
        }
        for line in [
            "Loaded 1058 hosts from lists/youtube.txt",
            "[app] Фильтр WinDivert занят (FWP_E_IN_USE, 0x8032000A).",
            "windivert: error opening filter: 10",
            "windivert: error opening filter: 0x80320010",
            "windivert: error opening filter: Access is denied.",
            "windivert: error opening filter: 10581",
        ] {
            assert_eq!(filter_error(line), None, "{line}");
        }
    }
}
