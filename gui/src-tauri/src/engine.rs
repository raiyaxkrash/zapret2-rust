//! Запуск и остановка winws2, сбор его вывода.

use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, Read},
    path::Path,
    process::{Child, Stdio},
    sync::{Arc, Mutex, Weak},
    thread,
    time::Duration,
};

use serde::Serialize;
use tauri::{AppHandle, Emitter};

use crate::util::{hidden_command, join_args, now_unix};
use crate::windivert::{self, FilterError};
use crate::StartError;

/// Job Object с флагом KILL_ON_JOB_CLOSE: дескриптор живёт, пока жив наш процесс.
/// Когда приложение завершается (в том числе аварийно), Windows закрывает
/// дескриптор и завершает все процессы в задании — winws2 не остаётся висеть.
mod job {
    use std::{os::windows::io::AsRawHandle, process::Child, sync::OnceLock};

    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE},
        System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        },
    };

    struct Job(HANDLE);
    // Дескриптор задания можно использовать из любого потока.
    unsafe impl Send for Job {}
    unsafe impl Sync for Job {}

    fn create() -> Option<Job> {
        unsafe {
            let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if h.is_null() {
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                h,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                CloseHandle(h);
                return None;
            }
            Some(Job(h))
        }
    }

    pub fn attach(child: &Child) {
        static JOB: OnceLock<Option<Job>> = OnceLock::new();
        if let Some(job) = JOB.get_or_init(create) {
            unsafe {
                AssignProcessToJobObject(job.0, child.as_raw_handle() as HANDLE);
            }
        }
    }
}

const MAX_LOG: usize = 3000;
/// Процессы, которые тоже используют WinDivert и мешают работе.
const CONFLICTING: &[&str] = crate::others::PROCESSES;

/// Только stdout/stderr одной попытки. Потоки чтения могут пережить сам процесс.
#[derive(Default)]
pub struct StartupOutput {
    pub filter: Option<FilterError>,
    pub tail: VecDeque<String>,
    pub initialized: bool,
}

impl StartupOutput {
    fn record(&mut self, line: &str) {
        self.initialized |= line.contains("windivert initialized");
        if self.filter.is_none() {
            self.filter = windivert::filter_error(line);
        }
        if self.tail.len() == 6 {
            self.tail.pop_front();
        }
        self.tail.push_back(line.to_owned());
    }
}

enum Startup {
    Running(u64),
    Failed(StartupOutput),
}

#[derive(Default)]
struct Inner {
    child: Option<Child>,
    since: Option<u64>,
    stopping: bool,
    generation: u64,
    last_error: Option<StartError>,
    command_line: String,
}

#[derive(Default)]
pub struct Engine {
    inner: Mutex<Inner>,
    logs: Mutex<VecDeque<String>>,
}

#[derive(Serialize, Clone, Debug)]
pub struct EngineStatus {
    pub running: bool,
    pub since: Option<u64>,
    pub last_error: Option<String>,
    pub command_line: String,
    pub pid: Option<u32>,
}

#[derive(Serialize, Clone, Debug)]
pub struct Conflict {
    pub name: String,
    pub pid: u32,
}

impl Engine {
    pub fn status(&self) -> EngineStatus {
        let mut g = self.inner.lock().unwrap();
        let mut running = false;
        let mut pid = None;
        if let Some(c) = g.child.as_mut() {
            if matches!(c.try_wait(), Ok(None)) {
                running = true;
                pid = Some(c.id());
            }
        }
        EngineStatus {
            running,
            since: if running { g.since } else { None },
            last_error: g.last_error.as_ref().map(ToString::to_string),
            command_line: g.command_line.clone(),
            pid,
        }
    }

    pub fn is_running(&self) -> bool {
        self.status().running
    }

    pub fn log(&self, app: &AppHandle, line: impl Into<String>) {
        let line = line.into();
        {
            let mut l = self.logs.lock().unwrap();
            if l.len() >= MAX_LOG {
                l.pop_front();
            }
            l.push_back(line.clone());
        }
        let _ = app.emit("log", line);
    }

    pub fn logs(&self) -> Vec<String> {
        self.logs.lock().unwrap().iter().cloned().collect()
    }

    pub fn clear_logs(&self) {
        self.logs.lock().unwrap().clear();
    }

    fn emit_state(&self, app: &AppHandle) {
        let _ = app.emit("engine-state", self.status());
    }

    /// Монитор получает процесс только после проверки запуска.
    pub async fn start(self: &Arc<Self>, app: &AppHandle, exe: &Path, cwd: &Path, args: &[String]) -> Result<Option<StartupOutput>, String> {
        self.stop(app);
        if !exe.exists() {
            return Err(format!("Не найден {}", exe.display()));
        }
        let cmdline = format!("winws2.exe {}", join_args(args));
        self.log(app, format!("[app] Запуск: {cmdline}"));

        let child = hidden_command(&exe.to_string_lossy())
            .args(args)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Не удалось запустить winws2: {e}"))?;
        // Если наше приложение упадёт, Windows сама завершит winws2.
        job::attach(&child);

        let me = Arc::clone(self);
        let handle = app.clone();
        match self.check_startup(child, cmdline, move |line| me.log(&handle, line)).await? {
            Startup::Running(generation) => {
                self.spawn_monitor(app.clone(), generation);
                self.emit_state(app);
                Ok(None)
            }
            Startup::Failed(failure) => {
                // При ошибке открытия фильтра процесс может ещё завершать работу.
                self.stop(app);
                Ok(Some(failure))
            }
        }
    }

    async fn check_startup(
        &self,
        mut child: Child,
        cmdline: String,
        log: impl Fn(String) + Clone + Send + 'static,
    ) -> Result<Startup, String> {
        let output = Arc::new(Mutex::new(StartupOutput::default()));
        let readers = [
            Self::spawn_reader(child.stdout.take().unwrap(), Arc::downgrade(&output), log.clone()),
            Self::spawn_reader(child.stderr.take().unwrap(), Arc::downgrade(&output), log),
        ];

        let generation = {
            let mut g = self.inner.lock().unwrap();
            g.child = Some(child);
            g.since = Some(now_unix());
            g.stopping = false;
            g.last_error = None;
            g.command_line = cmdline;
            g.generation += 1;
            g.generation
        };
        // Сохраняем минимум 800 мс для ранних ошибок Lua. На медленных ПК ждём
        // инициализации фильтра до 4 с, в том числе при загрузке больших ipset.
        for poll in 1..=40 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let exited = {
                let mut g = self.inner.lock().unwrap();
                if g.generation != generation {
                    return Err("Запуск winws2 отменён".into());
                }
                let status = g.child.as_mut().unwrap().try_wait().map_err(|e| e.to_string())?;
                if status.is_some() {
                    g.child = None;
                    g.since = None;
                }
                status
            };
            if let Some(status) = exited {
                // Код выхода уже доступен, но последняя строка ещё может быть в канале.
                for _ in 0..20 {
                    if readers.iter().all(thread::JoinHandle::is_finished) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                let mut failure = std::mem::take(&mut *output.lock().unwrap());
                if status.code().map(|n| n as u32) == Some(windivert::FWP_E_IN_USE) {
                    failure.filter = Some(FilterError::InUse);
                }
                return Ok(Startup::Failed(failure));
            }
            if poll >= 8 {
                let mut startup = output.lock().unwrap();
                if startup.filter.is_some() {
                    return Ok(Startup::Failed(std::mem::take(&mut *startup)));
                }
                if startup.initialized {
                    break;
                }
            }
        }
        Ok(Startup::Running(generation))
    }

    pub(crate) fn set_start_error(&self, app: &AppHandle, error: StartError) {
        self.inner.lock().unwrap().last_error = Some(error);
        self.emit_state(app);
    }

    pub fn filter_was_busy(&self) -> bool {
        matches!(self.inner.lock().unwrap().last_error, Some(StartError::FilterInUse))
    }

    fn spawn_reader(
        stream: impl Read + Send + 'static,
        output: Weak<Mutex<StartupOutput>>,
        log: impl Fn(String) + Send + 'static,
    ) -> thread::JoinHandle<()> {
        thread::spawn(move || {
            let mut reader = BufReader::new(stream);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let line = String::from_utf8_lossy(&buf).trim_end().to_string();
                        if !line.is_empty() {
                            if let Some(output) = output.upgrade() {
                                output.lock().unwrap().record(&line);
                            }
                            log(line);
                        }
                    }
                }
            }
        })
    }

    fn spawn_monitor(self: &Arc<Self>, app: AppHandle, generation: u64) {
        let me = Arc::clone(self);
        thread::spawn(move || loop {
            thread::sleep(Duration::from_millis(400));
            let mut crashed_after_work = false;
            let exited = {
                let mut g = me.inner.lock().unwrap();
                if g.generation != generation {
                    return;
                }
                let status = match g.child.as_mut() {
                    Some(c) => c.try_wait(),
                    None => return,
                };
                match status {
                    Ok(Some(st)) => {
                        let worked = g.since.map(|s| now_unix().saturating_sub(s)).unwrap_or(0);
                        g.child = None;
                        g.since = None;
                        if !g.stopping {
                            let msg = format!("winws2 неожиданно завершился (код {}). Подробности в журнале.", st.code().unwrap_or(-1));
                            g.last_error = Some(StartError::Other(msg));
                            // Падение сразу после запуска — это ошибка настроек, а не сбой:
                            // такие случаи не перезапускаем.
                            crashed_after_work = worked >= 10;
                        }
                        true
                    }
                    Ok(None) => false,
                    Err(_) => false,
                }
            };
            if exited {
                if let Some(e) = me.status().last_error {
                    me.log(&app, format!("[app] {e}"));
                }
                me.emit_state(&app);
                if crashed_after_work {
                    let _ = app.emit("engine-crashed", ());
                }
                return;
            }
        });
    }

    pub fn stop(&self, app: &AppHandle) {
        let had = {
            let mut g = self.inner.lock().unwrap();
            g.generation += 1;
            g.since = None;
            match g.child.take() {
                Some(mut c) => {
                    g.stopping = true;
                    let _ = c.kill();
                    let _ = c.wait();
                    g.stopping = false;
                    true
                }
                None => false,
            }
        };
        if had {
            self.log(app, "[app] Обход остановлен");
            self.emit_state(app);
        }
    }

    /// Сторонние процессы, использующие WinDivert (кроме нашего).
    pub fn conflicts(&self) -> Vec<Conflict> {
        let own = self.status().pid;
        crate::util::list_processes()
            .into_iter()
            .filter_map(|(name, pid)| {
                let lname = name.to_lowercase();
                (CONFLICTING.contains(&lname.as_str()) && Some(pid) != own).then_some(Conflict { name, pid })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::process::CommandExt;

    // Короткоживущий процесс с такими же каналами, как у winws2, без загрузки драйвера.
    async fn failed_process(engine: &Engine, command: &str) -> StartupOutput {
        let child = hidden_command("cmd.exe")
            .args(["/d", "/c"])
            .raw_arg(command)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let Startup::Failed(failure) = engine.check_startup(child, "test".into(), |_| {}).await.unwrap() else {
            panic!("test process did not exit");
        };
        assert!(!engine.is_running());
        failure
    }

    #[tokio::test]
    async fn startup_uses_only_the_current_childs_output() {
        let engine = Engine::default();
        let busy = failed_process(
            &engine,
            "echo Loaded 16346 ip/subnets & echo windivert: error opening filter: The object is referenced by other objects so cannot be deleted. 1>&2 & exit /b 10",
        ).await;
        assert_eq!(busy.filter, Some(FilterError::InUse));
        assert_eq!(busy.tail.len(), 2);

        let unrelated = failed_process(&engine, "echo bad preset 1>&2 & exit /b 10").await;
        assert_eq!(unrelated.filter, None);
        assert_eq!(unrelated.tail, ["bad preset"]);

        let code_only = failed_process(&engine, "exit /b -2144206838").await;
        assert_eq!(code_only.filter, Some(FilterError::InUse));
        assert!(code_only.tail.is_empty());
    }

    #[test]
    fn late_stdout_cannot_hide_a_filter_error() {
        let mut failure = StartupOutput::default();
        failure.record("windivert: error opening filter: FWP_E_IN_USE");
        for i in 0..10 {
            failure.record(&format!("list {i}"));
        }
        assert_eq!(failure.filter, Some(FilterError::InUse));
        assert_eq!(failure.tail.len(), 6);
        assert_eq!(failure.tail[0], "list 4");
    }

    #[tokio::test]
    async fn slow_list_loading_does_not_count_as_a_successful_start() {
        let engine = Engine::default();
        let mut child = hidden_command("cmd.exe")
            .args(["/d", "/c"])
            .raw_arg("echo loading plain text list & set /p wait= & echo windivert: error opening filter: FWP_E_IN_USE 1>&2 & exit /b 10")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let finish_loading = async move {
            tokio::time::sleep(Duration::from_millis(1100)).await;
            drop(input);
        };
        let (result, ()) = tokio::join!(engine.check_startup(child, "test".into(), |_| {}), finish_loading);
        assert!(matches!(result, Ok(Startup::Failed(StartupOutput { filter: Some(FilterError::InUse), .. }))));
    }
}
