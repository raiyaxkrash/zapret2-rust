mod autostart;
mod backup;
mod content;
mod diag;
mod dns_guard;
mod engine;
mod hotkey;
mod isp;
mod networks;
mod others;
mod paths;
mod platform;
mod presets;
mod settings;
mod tester;
mod tgproxy;
mod traffic;
mod util;
mod warp;
mod watchdog;
mod windivert;
mod zapret_update;

use std::{
    fs,
    sync::{atomic::AtomicBool, Arc, Mutex},
    time::{Duration, Instant},
};

use serde::Serialize;
use tauri::{
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Listener, Manager, PhysicalPosition, Rect, State, WebviewUrl, WebviewWindowBuilder, WindowEvent, Wry,
};
use tauri_plugin_updater::UpdaterExt;

use engine::{Conflict, Engine, EngineStatus};
use paths::Paths;
use presets::{build_args, Presets, Strategy};
use settings::Settings;
use tester::TestReport;
use tgproxy::{TgProxy, TgProxyStatus};
use zapret_update::EngineUpdateInfo;

pub struct AppState {
    pub paths: Paths,
    pub settings: Mutex<Settings>,
    pub engine: Arc<Engine>,
    pub tg: Arc<TgProxy>,
    pub testing: AtomicBool,
    pub cancel_test: AtomicBool,
    pub last_report: Mutex<Option<TestReport>>,
    pub busy: tokio::sync::Mutex<()>,
    /// Пункты меню трея: «Открыть», «Включить/выключить обход», «Выход».
    tray_items: Mutex<Option<[MenuItem<Wry>; 3]>>,
    /// Когда мини-окно в трее скрылось из-за потери фокуса: щелчок по значку
    /// сначала снимает фокус, и без этой отметки окно тут же открылось бы снова.
    flyout_hidden_at: Mutex<Option<Instant>>,
    /// Найденное обновление приложения (для значка в интерфейсе).
    app_update: Mutex<Option<AppUpdateInfo>>,
    /// Провайдер, определённый за этот запуск.
    isp: Mutex<Option<isp::Isp>>,
    pub warp: Arc<warp::Warp>,
    pub dns_guard: Arc<dns_guard::DnsGuard>,
    pub hotkey: hotkey::GlobalHotkey,
}

type CmdResult<T> = Result<T, String>;

// ---------------------------------------------------------------- engine control

/// Аргументы winws2. `youtube_id` — стратегия для YouTube; None — из настроек
/// (пустая настройка означает «как основная»).
pub fn args_for(paths: &Paths, settings: &Settings, strategy_id: &str, youtube_id: Option<&str>) -> CmdResult<Vec<String>> {
    let presets = Presets::load(paths)?;
    let strategy = presets
        .find(settings, strategy_id)
        .ok_or_else(|| format!("Стратегия «{strategy_id}» не найдена"))?;
    let yt_id = youtube_id.unwrap_or(&settings.youtube_strategy);
    let yt = if yt_id.is_empty() { None } else { presets.find(settings, yt_id) }.unwrap_or_else(|| strategy.clone());
    build_args(settings, &presets, &strategy, &yt, paths)
}

#[derive(Serialize, Clone)]
struct EngineDownload {
    /// "download" | "install" | "done" | "error"
    stage: &'static str,
    percent: Option<u32>,
    message: String,
}

/// zapret2 не входит в установщик: если его ещё нет, скачивает последнюю версию
/// из релизов bol-van/zapret2 (с проверкой SHA-256) и устанавливает.
pub(crate) async fn ensure_engine(app: &AppHandle) -> CmdResult<()> {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = LOCK.lock().await;
    let state = app.state::<AppState>();
    let paths = state.paths.clone();
    if paths.winws().exists() {
        return Ok(());
    }
    let emit = |stage: &'static str, percent: Option<u32>, message: String| {
        let _ = app.emit("engine-download", EngineDownload { stage, percent, message });
    };
    let res: CmdResult<String> = async {
        let info = match zapret_update::check(&paths).await {
            Ok(i) => i,
            Err(e) => {
                state.engine.log(app, format!("[app] Не удалось узнать последнюю версию zapret2 ({e}), загружаю проверенную"));
                zapret_update::pinned(&paths)
            }
        };
        state.engine.log(app, format!("[app] Загрузка zapret2 {} с GitHub (bol-van/zapret2)…", info.latest));
        emit("download", Some(0), format!("Загрузка zapret2 {}…", info.latest));
        let last = std::sync::atomic::AtomicU32::new(0);
        let staging = zapret_update::download(&paths, &info, |done, total| {
            if let Some(t) = total.filter(|t| *t > 0) {
                let p = (done * 100 / t) as u32;
                if p != last.swap(p, std::sync::atomic::Ordering::Relaxed) {
                    emit("download", Some(p), format!("Загрузка zapret2 {}…", info.latest));
                }
            }
        })
        .await?;
        emit("install", None, "Установка zapret2…".into());
        zapret_update::install(&paths, &staging)?;
        paths.apply_arm64_driver()?;
        Ok(info.latest)
    }
    .await;
    match res {
        Ok(v) => {
            state.engine.log(app, format!("[app] zapret2 {v} установлен"));
            emit("done", Some(100), format!("zapret2 {v} установлен"));
            Ok(())
        }
        Err(e) => {
            let msg = format!("Не удалось загрузить zapret2: {e}");
            state.engine.log(app, format!("[app] {msg}"));
            emit("error", None, msg.clone());
            Err(msg)
        }
    }
}

#[tauri::command]
async fn run_diagnostics(app: AppHandle) -> Vec<diag::DiagItem> {
    diag::run(app).await
}

#[tauri::command]
async fn download_engine(app: AppHandle) -> CmdResult<()> {
    ensure_engine(&app).await
}

#[tauri::command]
async fn repair_windivert(app: AppHandle) -> CmdResult<String> {
    let state = app.state::<AppState>();
    let _guard = state.busy.lock().await;
    if state.testing.load(std::sync::atomic::Ordering::SeqCst) {
        return Err("Сейчас идёт подбор стратегии, попробуйте позже".into());
    }
    let was_doh = state.dns_guard.is_running();
    let was_warp = state.warp.is_running();
    state.engine.stop(&app);
    state.dns_guard.stop();
    if was_warp {
        state.warp.stop(&app);
    }
    paths::release_driver();
    let res = tokio::task::spawn_blocking(windivert::repair_service)
        .await
        .map_err(|e| e.to_string())?;
    match &res {
        Ok(msg) => state.engine.log(&app, format!("[app] Восстановление WinDivert: {msg}")),
        Err(e) => state.engine.log(&app, format!("[app] Восстановление WinDivert: {e}")),
    }
    if was_doh {
        let _ = dns_apply(&app, true).await;
    }
    if was_warp {
        let h = app.clone();
        tauri::async_runtime::spawn(async move {
            let _ = warp_apply(&h, true).await;
        });
    }
    res
}

#[derive(Clone, Debug)]
pub(crate) enum StartError {
    FilterInUse,
    Other(String),
}

impl From<String> for StartError {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::FilterInUse => f.write_str("Фильтр WinDivert занят (FWP_E_IN_USE, 0x8032000A). Закройте другие программы, использующие WinDivert, и повторите запуск. Если ошибка повторится, перезагрузите компьютер."),
            Self::Other(message) => f.write_str(message),
        }
    }
}

enum Recovery {
    Wait(Duration),
    RepairService,
}

#[derive(Default)]
struct StartupRetries {
    waits: usize,
    repaired: bool,
}

impl StartupRetries {
    fn next(&mut self, failure: engine::StartupOutput) -> Result<Recovery, StartError> {
        use windivert::FilterError;
        match failure.filter {
            Some(FilterError::InUse) => {
                // После выхода winws2 Windows может ещё освобождать фильтр. Службу не трогаем.
                let delay = [400, 1200].get(self.waits).copied().ok_or(StartError::FilterInUse)?;
                self.waits += 1;
                Ok(Recovery::Wait(Duration::from_millis(delay)))
            }
            Some(FilterError::Disabled) if !self.repaired => {
                self.repaired = true;
                Ok(Recovery::RepairService)
            }
            _ => {
                let mut error = String::from("winws2 не запустился.");
                if !failure.tail.is_empty() {
                    error.push_str(" Последние строки журнала:\n");
                    error.push_str(&Vec::from(failure.tail).join("\n"));
                }
                if failure.filter == Some(FilterError::Disabled) {
                    error.push_str("\n\nСлужба WinDivert или BFE отключена/заблокирована. Перезагрузите ПК, проверьте исключения антивируса или запустите «Диагностику».");
                }
                Err(StartError::Other(error))
            }
        }
    }
}

#[cfg(test)]
mod startup_tests {
    use super::*;
    use windivert::FilterError;

    fn failure(filter: FilterError) -> engine::StartupOutput {
        engine::StartupOutput { filter: Some(filter), ..Default::default() }
    }

    #[test]
    fn busy_filter_only_waits_twice() {
        let mut retries = StartupRetries::default();
        for ms in [400, 1200] {
            assert!(matches!(
                retries.next(failure(FilterError::InUse)),
                Ok(Recovery::Wait(delay)) if delay == Duration::from_millis(ms)
            ));
        }
        assert!(matches!(retries.next(failure(FilterError::InUse)), Err(StartError::FilterInUse)));
        assert!(!retries.repaired);
    }

    #[test]
    fn disabled_service_is_repaired_once_and_other_errors_are_not_retried() {
        let mut retries = StartupRetries::default();
        assert!(matches!(retries.next(failure(FilterError::Disabled)), Ok(Recovery::RepairService)));
        assert!(matches!(retries.next(failure(FilterError::Disabled)), Err(StartError::Other(_))));
        assert!(matches!(retries.next(failure(FilterError::InUse)), Ok(Recovery::Wait(_))));
        let unrelated = engine::StartupOutput { tail: ["bad preset".into()].into(), ..Default::default() };
        assert!(matches!(retries.next(unrelated), Err(StartError::Other(msg)) if msg.ends_with("bad preset")));
    }
}

/// При подборе одна стратегия применяется ко всем сервисам, включая YouTube.
pub(crate) async fn start_with(app: &AppHandle, settings: &Settings, trial: Option<&str>) -> Result<(), StartError> {
    ensure_engine(app).await?;
    let state = app.state::<AppState>();
    state.paths.ensure_lists()?;
    let args = args_for(&state.paths, settings, trial.unwrap_or(&settings.strategy), trial)?;
    let conflicts = state.engine.conflicts();
    if !conflicts.is_empty() {
        let names: Vec<_> = conflicts.iter().map(|c| c.name.clone()).collect();
        return Err(format!(
            "Уже запущены другие программы обхода ({}). Закройте их кнопкой «Отключить» на главном экране.",
            names.join(", ")
        )
        .into());
    }

    let winws_path = util::short_path_or_same(&state.paths.winws());
    let cwd_path = util::short_path_or_same(&state.paths.root);
    let mut retries = StartupRetries::default();
    let cancelled = || trial.is_some() && state.cancel_test.load(std::sync::atomic::Ordering::SeqCst);
    while !cancelled() {
        let Some(failure) = state.engine.start(app, &winws_path, &cwd_path, &args).await? else {
            return Ok(());
        };
        if cancelled() {
            break;
        }
        match retries.next(failure) {
            Ok(Recovery::Wait(delay)) => {
                state.engine.log(app, format!("[app] Фильтр WinDivert занят (FWP_E_IN_USE). Повторяю запуск через {} мс…", delay.as_millis()));
                tokio::time::sleep(delay).await;
            }
            Ok(Recovery::RepairService) => {
                state.engine.log(app, "[app] Служба WinDivert отключена или повреждена — пробую восстановить автоматически…");
                let msg = tokio::task::spawn_blocking(windivert::repair_service).await.map_err(|e| e.to_string())??;
                state.engine.log(app, format!("[app] {msg} Повторяю запуск…"));
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            Err(error) => {
                state.engine.set_start_error(app, error.clone());
                return Err(error);
            }
        }
    }
    Err(StartError::Other("Запуск winws2 отменён".into()))
}

async fn start_current(app: &AppHandle) -> CmdResult<()> {
    let settings = app.state::<AppState>().settings.lock().unwrap().clone();
    let r = start_with(app, &settings, None).await.map_err(|e| e.to_string());
    if let Err(e) = &r {
        let state = app.state::<AppState>();
        state.engine.log(app, format!("[app] Ошибка: {e}"));
        state.engine.stop(app);
    }
    update_tray(app);
    if r.is_ok() && settings.warp && !app.state::<AppState>().warp.is_running() {
        let h = app.clone();
        tauri::async_runtime::spawn(async move {
            log_warp(&h, "Обход включён: пробую подключить WARP через него");
            let _ = warp_apply(&h, false).await;
        });
    }
    r
}

fn log_warp(app: &AppHandle, line: &str) {
    app.state::<AppState>().engine.log(app, format!("[warp] {line}"));
}

/// Применяет лучшие стратегии из отчёта подбора (как кнопка «Применить») и перезапускает обход.
pub(crate) async fn apply_report(app: &AppHandle, report: &TestReport) -> CmdResult<()> {
    let state = app.state::<AppState>();
    let mut s = state.settings.lock().unwrap().clone();
    if let Some(best) = &report.best {
        s.strategy = best.clone();
    }
    if let Some(yt) = &report.best_youtube {
        s.youtube_strategy = if *yt == s.strategy { String::new() } else { yt.clone() };
    }
    if report.recommend_quic_off {
        s.quic = false;
    }
    s.save(&state.paths.settings_file())?;
    *state.settings.lock().unwrap() = s.clone();
    let _ = app.emit("settings-changed", s);
    networks::remember(app, "test");
    let _guard = state.busy.lock().await;
    restart_if_running(app).await
}

/// Включает стратегию из истории сети (или прежнюю после неудачного переподбора).
/// `record` — пометка для истории; None, если запись уже есть (стратегия той же сети).
pub(crate) async fn set_strategy(app: &AppHandle, e: &networks::Entry, record: Option<&str>) -> CmdResult<()> {
    let state = app.state::<AppState>();
    let mut s = state.settings.lock().unwrap().clone();
    s.strategy = e.strategy.clone();
    s.youtube_strategy = e.youtube_strategy.clone();
    s.quic = e.quic;
    s.save(&state.paths.settings_file())?;
    *state.settings.lock().unwrap() = s.clone();
    let _ = app.emit("settings-changed", s);
    if let Some(source) = record {
        networks::remember(app, source);
    }
    let _guard = state.busy.lock().await;
    restart_if_running(app).await
}

#[tauri::command]
fn get_network_history(app: AppHandle) -> Option<networks::View> {
    networks::current_view(&app)
}

#[tauri::command]
async fn restore_strategy(app: AppHandle, at: u64) -> CmdResult<()> {
    if app.state::<AppState>().testing.load(std::sync::atomic::Ordering::SeqCst) {
        return Err("Дождитесь окончания подбора стратегии".into());
    }
    let e = networks::find(&app, at).ok_or("Запись не найдена")?;
    set_strategy(&app, &e, Some("restore")).await
}

async fn restart_if_running(app: &AppHandle) -> CmdResult<()> {
    let state = app.state::<AppState>();
    if !state.testing.load(std::sync::atomic::Ordering::SeqCst) && state.engine.is_running() {
        start_current(app).await
    } else {
        Ok(())
    }
}

fn update_tray(app: &AppHandle) {
    let state = app.state::<AppState>();
    let running = state.engine.is_running();
    let en = platform::is_english(&state.settings.lock().unwrap().lang);
    let tr = |ru: &'static str, en_text: &'static str| if en { en_text } else { ru };
    if let Some([open, toggle, quit]) = state.tray_items.lock().unwrap().as_ref() {
        let _ = open.set_text(tr("Открыть Zapret2", "Open Zapret2"));
        let _ = toggle.set_text(if running { tr("Выключить обход", "Turn bypass off") } else { tr("Включить обход", "Turn bypass on") });
        let _ = quit.set_text(tr("Выход", "Quit"));
    }
    if let Some(tray) = app.tray_by_id("main") {
        let update = state.app_update.lock().unwrap().as_ref().map(|u| u.latest.clone());
        let mut tip = String::from(if running {
            tr("Zapret2 — обход включён", "Zapret2: bypass is on")
        } else {
            tr("Zapret2 — обход выключен", "Zapret2: bypass is off")
        });
        if let Some(v) = update {
            tip.push_str(&format!("{}{v}", tr("\nДоступно обновление ", "\nUpdate available: ")));
        }
        let _ = tray.set_tooltip(Some(tip));
        if let Some(icon) = tray_icon(app, running) {
            let _ = tray.set_icon(Some(icon));
        }
    }
}

/// Значок в трее: цветной, когда обход включён, и серый полупрозрачный, когда выключен.
fn tray_icon(app: &AppHandle, running: bool) -> Option<tauri::image::Image<'static>> {
    static OFF: std::sync::OnceLock<Option<(Vec<u8>, u32, u32)>> = std::sync::OnceLock::new();
    let base = app.default_window_icon()?;
    if running {
        return Some(base.clone().to_owned());
    }
    let (rgba, w, h) = OFF
        .get_or_init(|| {
            let mut px = base.rgba().to_vec();
            for p in px.as_chunks_mut::<4>().0 {
                let y = (0.299 * p[0] as f32 + 0.587 * p[1] as f32 + 0.114 * p[2] as f32) as u8;
                // Светло-серый, чтобы значок был виден и на тёмной, и на светлой панели задач.
                let g = 96 + y / 2;
                p[0] = g;
                p[1] = g;
                p[2] = g;
                p[3] = (p[3] as u16 * 200 / 255) as u8;
            }
            Some((px, base.width(), base.height()))
        })
        .clone()?;
    Some(tauri::image::Image::new_owned(rgba, w, h))
}

/// Автоперезапуск winws2, если он упал во время работы (не сразу после запуска).
/// Не больше трёх попыток за 5 минут, чтобы не крутиться в цикле.
fn on_engine_crash(app: AppHandle) {
    static CRASHES: Mutex<Vec<Instant>> = Mutex::new(Vec::new());
    let allowed = {
        let mut c = CRASHES.lock().unwrap();
        c.retain(|t| t.elapsed() < Duration::from_secs(300));
        c.push(Instant::now());
        c.len() <= 3
    };
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        if !allowed {
            state.engine.log(&app, "[app] winws2 падает слишком часто, автоперезапуск остановлен");
            let _ = app.emit("toast", "winws2 несколько раз неожиданно завершился. Обход выключен, подробности в журнале.");
            return;
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
        let _guard = state.busy.lock().await;
        if state.engine.is_running() || state.testing.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        state.engine.log(&app, "[app] winws2 неожиданно завершился, перезапуск…");
        match start_current(&app).await {
            Ok(()) => state.engine.log(&app, "[app] Обход снова работает"),
            Err(e) => state.engine.log(&app, format!("[app] Перезапуск не удался: {e}")),
        }
    });
}

// ---------------------------------------------------------------- telegram proxy

fn tg_status(state: &AppState) -> TgProxyStatus {
    let s = state.settings.lock().unwrap();
    state.tg.status(s.tg_proxy_port, &s.tg_proxy_secret)
}

/// Приводит прокси для Telegram в соответствие с настройками: запускает,
/// перезапускает (если сменился порт или секрет) или останавливает.
async fn tg_apply(app: &AppHandle, restart: bool) -> CmdResult<()> {
    let state = app.state::<AppState>();
    let (on, port, secret) = {
        let s = state.settings.lock().unwrap();
        (s.tg_proxy, s.tg_proxy_port, s.tg_proxy_secret.clone())
    };
    if !on {
        state.tg.stop(app);
        state.tg.clear_error();
        return Ok(());
    }
    if state.tg.is_running() && !restart {
        return Ok(());
    }
    state.tg.start(app, port, &secret).await
}

fn stop_all(app: &AppHandle) {
    save_window_bounds(app);
    let state = app.state::<AppState>();
    state.hotkey.stop();
    state.dns_guard.stop();
    state.engine.stop(app);
    state.tg.stop(app);
    state.warp.stop(app);
}

async fn dns_apply(app: &AppHandle, restart: bool) -> CmdResult<()> {
    let state = app.state::<AppState>();
    let (on, provider, custom_url) = {
        let s = state.settings.lock().unwrap();
        (s.dns_doh, s.doh_provider.clone(), s.doh_custom_url.clone())
    };
    if !on {
        if state.dns_guard.is_running() {
            state.dns_guard.stop();
            state.engine.log(app, "[app] Защита DNS (DoH) выключена");
        }
        return Ok(());
    }
    if state.dns_guard.is_running() && !restart {
        return Ok(());
    }
    ensure_engine(app).await?;
    state.dns_guard.start(&state.paths.engine.join("bin"), &provider, &custom_url)?;
    state.engine.log(app, format!("[app] Защита DNS (DoH: {provider}) включена"));
    Ok(())
}

fn toggle_bypass_bg(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        let _guard = state.busy.lock().await;
        if state.testing.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        if state.engine.is_running() {
            state.engine.stop(&app);
            update_tray(&app);
        } else if let Err(e) = start_current(&app).await {
            let _ = app.emit("toast", format!("Не удалось включить обход: {e}"));
            show_main(&app);
        }
    });
}

fn hotkey_apply(app: &AppHandle, enabled: bool) {
    let h = app.clone();
    app.state::<AppState>().hotkey.apply(enabled, move || {
        toggle_bypass_bg(h.clone());
    });
}

fn save_window_bounds(app: &AppHandle) {
    let Some(w) = app.get_webview_window("main") else { return };
    if w.is_minimized().unwrap_or(false) || w.is_maximized().unwrap_or(false) {
        return;
    }
    let (Ok(pos), Ok(size)) = (w.outer_position(), w.inner_size()) else { return };
    if size.width < 800 || size.height < 550 || pos.x < -16000 || pos.y < -16000 {
        return;
    }
    let bounds = Some([pos.x, pos.y, size.width as i32, size.height as i32]);
    let state = app.state::<AppState>();
    let mut s = state.settings.lock().unwrap();
    if s.window_bounds != bounds {
        s.window_bounds = bounds;
        let _ = s.save(&state.paths.settings_file());
    }
}

fn restore_window_bounds(app: &AppHandle, bounds: Option<[i32; 4]>) {
    let Some([x, y, width, height]) = bounds else { return };
    if width < 800 || height < 550 {
        return;
    }
    let (cx, cy) = ((x + width / 2) as f64, (y + height / 2) as f64);
    let Ok(Some(_)) = app.monitor_from_point(cx, cy) else { return };
    if let Some(w) = app.get_webview_window("main") {
        // Сначала переносим на целевой монитор, затем задаём физический размер,
        // чтобы WM_DPICHANGED не масштабировал размер повторно на другом DPI.
        let _ = w.set_position(PhysicalPosition::new(x, y));
        let _ = w.set_size(tauri::PhysicalSize::new(width as u32, height as u32));
    }
}

// ---------------------------------------------------------------- WARP

/// Домены для WARP: включённые наборы и свои домены.
fn warp_domains(state: &AppState, s: &Settings) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if let Ok(p) = Presets::load(&state.paths) {
        for pack in p.warp_packs.iter().filter(|w| s.warp_packs.contains(&w.id)) {
            out.extend(pack.domains.iter().cloned());
        }
    }
    out.extend(s.warp_custom.iter().filter_map(|d| util::normalize_domain(d).ok()));
    out.sort();
    out.dedup();
    out
}

/// Приводит WARP в соответствие с настройками.
async fn warp_apply(app: &AppHandle, restart: bool) -> CmdResult<()> {
    // Подключения по очереди: иначе два запуска сразу борются за порт прокси.
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = LOCK.lock().await;
    let state = app.state::<AppState>();
    let s = state.settings.lock().unwrap().clone();
    if !s.warp {
        state.warp.stop(app);
        state.warp.clear_error();
        return Ok(());
    }
    let domains = warp_domains(&state, &s);
    let exes = s.warp_exes.clone();
    if state.warp.is_running() && !restart {
        state.warp.set_targets(domains, exes);
        return Ok(());
    }
    let root = state.paths.root.clone();
    let need_apps = s.warp_apps || !exes.is_empty();
    if need_apps {
        let _ = ensure_engine(app).await;
    }
    let apps = need_apps.then(|| state.paths.engine.join("bin"));
    state.warp.start(app, &root, s.warp_port, s.warp_junk, domains, exes, apps).await
}

#[tauri::command]
fn get_running_apps() -> Vec<String> {
    util::running_app_names()
}

#[tauri::command]
async fn add_warp_exe(app: AppHandle, input: String) -> CmdResult<String> {
    let exe = util::normalize_exe_name(&input)?;
    let state = app.state::<AppState>();
    let mut s = state.settings.lock().unwrap().clone();
    if s.warp_exes.iter().any(|x| x.eq_ignore_ascii_case(&exe)) {
        return Ok(format!("{exe} уже есть в списке программ WARP"));
    }
    s.warp_exes.push(exe.clone());
    s.warp_apps = true;
    let turned_on = !s.warp;
    if turned_on {
        s.warp = true;
    }
    save_settings(app, s).await?;
    Ok(if turned_on {
        format!("{exe} добавлен в WARP, туннель включается")
    } else {
        format!("{exe} добавлен в WARP")
    })
}

#[tauri::command]
async fn warp_reset_account(app: AppHandle) -> CmdResult<String> {
    let root = app.state::<AppState>().paths.root.clone();
    warp::reset_account(&root);
    let on = app.state::<AppState>().settings.lock().unwrap().warp;
    if on {
        warp_apply(&app, true).await?;
        Ok("Аккаунт WARP перевыпущен и переподключён".into())
    } else {
        Ok("Аккаунт WARP сброшен: новый ключ создастся при включении".into())
    }
}

#[tauri::command]
fn get_warp_packs(state: State<'_, AppState>) -> CmdResult<Vec<presets::WarpPack>> {
    Ok(Presets::load(&state.paths)?.warp_packs)
}

#[tauri::command]
async fn warp_check(app: AppHandle) -> CmdResult<warp::Trace> {
    let w = app.state::<AppState>().warp.clone();
    w.trace().await
}

#[tauri::command]
async fn warp_start(app: AppHandle) -> CmdResult<warp::WarpStatus> {
    warp_apply(&app, true).await?;
    Ok(app.state::<AppState>().warp.status())
}

/// Забыть подобранный способ подключения и подобрать заново.
#[tauri::command]
async fn warp_repick(app: AppHandle) -> CmdResult<warp::WarpStatus> {
    warp::reset_route(&app.state::<AppState>().paths.root);
    warp_apply(&app, true).await?;
    Ok(app.state::<AppState>().warp.status())
}

/// Показывает или прячет окно и сообщает ему об этом: скрытое окно
/// останавливает анимации и таймеры, чтобы не нагружать видеокарту и процессор.
fn set_shown(app: &AppHandle, label: &str, shown: bool) {
    if let Some(w) = app.get_webview_window(label) {
        let _ = if shown { w.show() } else { w.hide() };
        let _ = app.emit_to(label, "visibility", shown);
    }
}

fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        set_shown(app, "main", true);
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

// ---------------------------------------------------------------- tray flyout

const FLYOUT_W: f64 = 312.0;
const FLYOUT_H: f64 = 382.0;

fn create_flyout(app: &AppHandle) -> tauri::Result<()> {
    let w = WebviewWindowBuilder::new(app, "tray", WebviewUrl::App("tray.html".into()))
        .title("Zapret2")
        .inner_size(FLYOUT_W, FLYOUT_H)
        .resizable(false)
        .decorations(false)
        .shadow(true)
        .background_color(tauri::window::Color(18, 20, 24, 255))
        .skip_taskbar(true)
        .always_on_top(true)
        .visible(false)
        .focused(true)
        .build()?;
    let theme = app.state::<AppState>().settings.lock().unwrap().theme.clone();
    platform::apply_to(&w, match theme.as_str() {
        "light" => Some(tauri::Theme::Light),
        "dark" => Some(tauri::Theme::Dark),
        _ => None,
    });
    Ok(())
}

/// Показывает или прячет мини-окно над значком в трее.
fn toggle_flyout(app: &AppHandle, icon: Rect) {
    let Some(w) = app.get_webview_window("tray") else { return };
    if w.is_visible().unwrap_or(false) {
        set_shown(app, "tray", false);
        return;
    }
    let state = app.state::<AppState>();
    if let Some(t) = *state.flyout_hidden_at.lock().unwrap() {
        if t.elapsed() < Duration::from_millis(300) {
            return;
        }
    }

    let pos = icon.position.to_physical::<f64>(1.0);
    let size = icon.size.to_physical::<f64>(1.0);
    let (cx, cy) = (pos.x + size.width / 2.0, pos.y + size.height / 2.0);
    if let Ok(Some(m)) = app.monitor_from_point(cx, cy) {
        let scale = m.scale_factor();
        let (fw, fh) = (FLYOUT_W * scale, FLYOUT_H * scale);
        let wa = m.work_area();
        let (ax, ay) = (wa.position.x as f64, wa.position.y as f64);
        let (aw, ah) = (wa.size.width as f64, wa.size.height as f64);
        let gap = 12.0 * scale;
        let min_x = ax + gap;
        let max_x = (ax + aw - fw - gap).max(min_x);
        let x = (cx - fw / 2.0).clamp(min_x, max_x);
        // Панель задач снизу (обычно) — окно над значком, иначе под ним.
        let y = if cy > ay + ah / 2.0 { (ay + ah - fh - gap).max(ay + gap) } else { ay + gap };
        let _ = w.set_position(PhysicalPosition::new(x.round() as i32, y.round() as i32));
        let _ = w.set_size(tauri::LogicalSize::new(FLYOUT_W, FLYOUT_H));
    }
    set_shown(app, "tray", true);
    let _ = w.set_focus();
    let _ = app.emit_to("tray", "flyout-shown", ());
}

// ---------------------------------------------------------------- commands

#[derive(Serialize)]
struct AppInfo {
    status: EngineStatus,
    settings: Settings,
    engine_version: String,
    app_version: String,
    conflicts: Vec<Conflict>,
    testing: bool,
    data_dir: String,
    portable: bool,
    dns_doh_running: bool,
    dns_guard: dns_guard::DnsGuardStatus,
    user_domains: usize,
    auto_domains: usize,
    autostart: bool,
    content_version: u64,
    platform: platform::Platform,
    app_update: Option<AppUpdateInfo>,
    tg_proxy: TgProxyStatus,
    warp: warp::WarpStatus,
}

#[tauri::command]
fn get_state(app: AppHandle, state: State<'_, AppState>) -> AppInfo {
    let settings = state.settings.lock().unwrap().clone();
    AppInfo {
        status: state.engine.status(),
        settings,
        engine_version: state.paths.engine_version(),
        app_version: app.package_info().version.to_string(),
        conflicts: state.engine.conflicts(),
        testing: state.testing.load(std::sync::atomic::Ordering::SeqCst),
        data_dir: state.paths.root.to_string_lossy().to_string(),
        portable: state.paths.portable,
        dns_doh_running: state.dns_guard.is_running(),
        dns_guard: state.dns_guard.status(),
        user_domains: paths::count_domains(&state.paths.lists.join("user.txt")),
        auto_domains: paths::count_domains(&state.paths.auto_list()),
        autostart: autostart::is_enabled(),
        content_version: state.paths.content_version(),
        app_update: state.app_update.lock().unwrap().clone(),
        platform: platform::info(),
        tg_proxy: tg_status(&state),
        warp: state.warp.status(),
    }
}

#[tauri::command]
fn open_main(app: AppHandle, page: Option<String>) {
    set_shown(&app, "tray", false);
    show_main(&app);
    if let Some(p) = page {
        let _ = app.emit_to("main", "navigate", p);
    }
}

#[tauri::command]
fn hide_flyout(app: AppHandle) {
    set_shown(&app, "tray", false);
}

#[tauri::command]
fn quit_app(app: AppHandle) {
    stop_all(&app);
    app.exit(0);
}

#[tauri::command]
async fn check_content_update(app: AppHandle) -> CmdResult<content::ContentInfo> {
    let paths = app.state::<AppState>().paths.clone();
    content::check(&paths).await
}

#[tauri::command]
async fn update_content(app: AppHandle) -> CmdResult<String> {
    update_content_inner(&app).await
}

async fn update_content_inner(app: &AppHandle) -> CmdResult<String> {
    let state = app.state::<AppState>();
    let paths = state.paths.clone();
    match content::update(&paths).await? {
        None => Ok(format!("Стратегии и списки актуальны (версия {})", paths.content_version())),
        Some(v) => {
            let msg = format!("Стратегии и списки обновлены до версии {v}");
            state.engine.log(app, format!("[app] {msg}"));
            {
                let _guard = state.busy.lock().await;
                if !state.testing.load(std::sync::atomic::Ordering::SeqCst) {
                    let _ = restart_if_running(app).await;
                }
            }
            let _ = app.emit("content-updated", v);
            Ok(msg)
        }
    }
}

#[tauri::command]
async fn start_engine(app: AppHandle) -> CmdResult<EngineStatus> {
    let state = app.state::<AppState>();
    let _guard = state.busy.lock().await;
    if state.testing.load(std::sync::atomic::Ordering::SeqCst) {
        return Err("Дождитесь окончания подбора стратегии".into());
    }
    start_current(&app).await?;
    Ok(app.state::<AppState>().engine.status())
}

#[tauri::command]
async fn stop_engine(app: AppHandle) -> CmdResult<EngineStatus> {
    let state = app.state::<AppState>();
    let _guard = state.busy.lock().await;
    if state.testing.load(std::sync::atomic::Ordering::SeqCst) {
        return Err("Дождитесь окончания подбора стратегии".into());
    }
    state.engine.stop(&app);
    update_tray(&app);
    Ok(state.engine.status())
}

#[tauri::command]
fn get_strategies(state: State<'_, AppState>) -> CmdResult<Vec<Strategy>> {
    let settings = state.settings.lock().unwrap().clone();
    Ok(Presets::load(&state.paths)?.all(&settings))
}

#[derive(Serialize)]
struct PackInfo {
    #[serde(flatten)]
    pack: presets::Pack,
    domains: usize,
}

#[tauri::command]
fn get_packs(state: State<'_, AppState>) -> CmdResult<Vec<PackInfo>> {
    let presets = Presets::load(&state.paths)?;
    Ok(presets
        .packs
        .into_iter()
        .filter(|p| presets::valid_pack_id(&p.id))
        .map(|p| PackInfo {
            domains: paths::count_domains(&state.paths.lists.join("packs").join(format!("{}.txt", p.id))),
            pack: p,
        })
        .collect())
}

#[tauri::command]
async fn save_settings(app: AppHandle, new: Settings) -> CmdResult<Settings> {
    let state = app.state::<AppState>();
    let mut new = new;
    if new.tg_proxy_port < 1024 {
        return Err("Порт прокси для Telegram должен быть от 1024 до 65535".into());
    }
    if new.warp_port < 1024 {
        return Err("Порт локального прокси WARP должен быть от 1024 до 65535".into());
    }
    if new.warp_port == new.tg_proxy_port {
        return Err("Порты WARP и прокси для Telegram не должны совпадать".into());
    }
    new.warp_custom = util::normalize_domain_vec(&new.warp_custom)?;
    new.warp_exes = util::normalize_exe_vec(&new.warp_exes)?;
    new.warp_license = new.warp_license.trim().to_string();

    // Привязку лицензии WARP+ выполняем вне state.busy, чтобы не блокировать кнопки обхода во время HTTP-запроса.
    let old_license = state.settings.lock().unwrap().warp_license.clone();
    let license_applied = old_license != new.warp_license && !new.warp_license.is_empty();
    if license_applied {
        warp::apply_license(&state.paths.root, &new.warp_license).await?;
    }

    let (need_warp_apply, warp_restart, need_doh_apply, doh_changed, need_tg_apply, tg_changed, engine_err) = {
        let _guard = state.busy.lock().await;
        let old = state.settings.lock().unwrap().clone();
        if new.window_bounds.is_none() {
            new.window_bounds = old.window_bounds;
        }
        if !tgproxy::valid_secret(&new.tg_proxy_secret) {
            new.tg_proxy_secret = old.tg_proxy_secret.clone();
        }
        if new.autostart != old.autostart || new.autostart != autostart::is_enabled() {
            autostart::set(new.autostart)?;
        }
        new.save(&state.paths.settings_file())?;
        *state.settings.lock().unwrap() = new.clone();
        if old.theme != new.theme {
            platform::apply_theme(&app, &new.theme);
        }
        if old.lang != new.lang {
            update_tray(&app);
        }
        if old.hotkey != new.hotkey {
            hotkey_apply(&app, new.hotkey);
        }

        // Всегда рассылаем событие сразу после сохранения, чтобы оба окна синхронизировались.
        let _ = app.emit("settings-changed", new.clone());

        // Перезапускаем обход только если поменялось то, что влияет на winws2 (и не идёт подбор стратегии).
        let custom_active = new.strategy == "custom" || new.youtube_strategy == "custom";
        let engine_changed = old.strategy != new.strategy
            || old.youtube_strategy != new.youtube_strategy
            || old.youtube != new.youtube
            || old.discord != new.discord
            || old.discord_voice != new.discord_voice
            || old.custom != new.custom
            || old.custom_mode != new.custom_mode
            || old.quic != new.quic
            || old.packs != new.packs
            || old.warp != new.warp
            || old.debug_log != new.debug_log
            || old.custom_strategies != new.custom_strategies
            || (custom_active
                && (old.custom_tls != new.custom_tls || old.custom_http != new.custom_http || old.custom_quic != new.custom_quic));
        let engine_err = if engine_changed && !state.testing.load(std::sync::atomic::Ordering::SeqCst) {
            restart_if_running(&app).await.err()
        } else {
            None
        };
        if old.strategy != new.strategy || old.youtube_strategy != new.youtube_strategy || old.quic != new.quic {
            networks::remember(&app, "manual");
        }

        let old_need_apps = old.warp_apps || !old.warp_exes.is_empty();
        let new_need_apps = new.warp_apps || !new.warp_exes.is_empty();
        let warp_restart = old.warp_port != new.warp_port
            || old.warp_junk != new.warp_junk
            || old_need_apps != new_need_apps
            || license_applied;
        let need_warp_apply = old.warp != new.warp
            || (new.warp
                && (warp_restart
                    || old.warp_packs != new.warp_packs
                    || old.warp_custom != new.warp_custom
                    || old.warp_exes != new.warp_exes));
        let doh_changed = old.doh_provider != new.doh_provider || old.doh_custom_url != new.doh_custom_url;
        let need_doh_apply = old.dns_doh != new.dns_doh || (new.dns_doh && doh_changed);
        let tg_changed = old.tg_proxy_port != new.tg_proxy_port || old.tg_proxy_secret != new.tg_proxy_secret;
        let need_tg_apply = old.tg_proxy != new.tg_proxy || (new.tg_proxy && tg_changed);
        (need_warp_apply, warp_restart, need_doh_apply, doh_changed, need_tg_apply, tg_changed, engine_err)
    };

    // Независимые контуры применяем после освобождения state.busy, чтобы долгий подбор WARP не замораживал UI.
    let mut first_err = engine_err;
    if need_doh_apply {
        if let Err(e) = dns_apply(&app, doh_changed).await {
            if first_err.is_none() {
                first_err = Some(e);
            }
        }
    }
    if need_tg_apply {
        if let Err(e) = tg_apply(&app, tg_changed).await {
            if first_err.is_none() {
                first_err = Some(e);
            }
        }
    }
    if need_warp_apply {
        if let Err(e) = warp_apply(&app, warp_restart).await {
            if first_err.is_none() {
                first_err = Some(e);
            }
        }
    }
    if let Some(e) = first_err {
        return Err(e);
    }
    Ok(new)
}

#[tauri::command]
fn get_command_line(state: State<'_, AppState>) -> CmdResult<String> {
    let settings = state.settings.lock().unwrap().clone();
    let args = args_for(&state.paths, &settings, &settings.strategy, None)?;
    Ok(format!("cd /d \"{}\"\nengine\\bin\\winws2.exe {}", state.paths.root.display(), util::join_args(&args)))
}

fn read_list_text(path: &std::path::Path) -> CmdResult<String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("Не удалось прочитать список: {e}")),
    }
}

fn save_list_text(path: &std::path::Path, text: &str) -> CmdResult<()> {
    let tmp = path.with_extension("txt.tmp");
    fs::write(&tmp, text)
        .and_then(|_| fs::rename(&tmp, path))
        .map_err(|e| format!("Не удалось сохранить список: {e}"))
}

// Only complete lines appended since opening the editor can be merged automatically.
fn merge_list_edit(base: &str, disk: &str, draft: &str) -> CmdResult<String> {
    if disk == base {
        return util::normalize_list_text(draft);
    }
    if let Some(added) = disk.strip_prefix(base) {
        if base.is_empty() || base.ends_with('\n') || added.starts_with('\n') || added.starts_with("\r\n") {
            return util::normalize_list_text(&format!("{draft}\n{}", added.trim_start_matches(['\r', '\n'])));
        }
    }
    Err("Список изменился на диске. Скопируйте правки и перечитайте список.".into())
}

#[cfg(test)]
mod list_edit_tests {
    use super::*;

    #[test]
    fn keeps_quick_add_and_rejects_replaced_files() {
        assert_eq!(merge_list_edit("a.org", "a.org\nb.org\n", "c.org").unwrap(), "c.org\nb.org\n");
        assert_eq!(merge_list_edit("", "b.org\n", "b.org").unwrap(), "b.org\n");
        assert!(merge_list_edit("a.org", "a.org.ru", "c.org").is_err());
        assert!(merge_list_edit("a.org\n", "", "c.org").is_err());
    }

    #[test]
    fn unreadable_list_is_not_an_empty_list() {
        let dir = std::env::temp_dir().join(format!("zapret-list-ui-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("user.txt");
        assert!(read_list_text(&path).unwrap().is_empty());
        save_list_text(&path, "a.org").unwrap();
        save_list_text(&path, "b.org").unwrap();
        assert_eq!(read_list_text(&path).unwrap(), "b.org");
        fs::write(&path, [0xff]).unwrap();
        assert!(read_list_text(&path).is_err());
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}

#[tauri::command]
fn read_list(state: State<'_, AppState>, name: String) -> CmdResult<String> {
    let p = state.paths.list_file(&name).ok_or("Неизвестный список")?;
    read_list_text(&p)
}

#[tauri::command]
async fn write_list(app: AppHandle, name: String, content: String, base: String) -> CmdResult<String> {
    let state = app.state::<AppState>();
    if paths::BUILTIN_LISTS.contains(&name.as_str()) || name.starts_with("pack:") {
        return Err("Встроенные списки обновляются вместе с приложением. Добавляйте сайты в «Мои сайты».".into());
    }
    let p = state.paths.list_file(&name).ok_or("Неизвестный список")?;
    let _guard = state.busy.lock().await;
    let normalized = merge_list_edit(&base, &read_list_text(&p)?, &content)?;
    save_list_text(&p, &normalized)?;
    if !state.testing.load(std::sync::atomic::Ordering::SeqCst) {
        restart_if_running(&app).await?;
    }
    Ok(normalized)
}

/// Быстрое добавление домена или ссылки в список сайтов WARP.
#[tauri::command]
async fn add_warp_domain(app: AppHandle, input: String) -> CmdResult<String> {
    let domain = util::normalize_domain(&input)?;
    let state = app.state::<AppState>();
    let mut s = state.settings.lock().unwrap().clone();
    if s.warp_custom.iter().any(|d| d.eq_ignore_ascii_case(&domain)) {
        return Ok(format!("{domain} уже есть в списке WARP"));
    }
    s.warp_custom.push(domain.clone());
    let turned_on = !s.warp;
    if turned_on {
        s.warp = true;
    }
    save_settings(app, s).await?;
    Ok(if turned_on {
        format!("{domain} добавлен в WARP, туннель включается")
    } else {
        format!("{domain} добавлен в WARP")
    })
}

#[tauri::command]
fn dns_guard_status(state: State<'_, AppState>) -> dns_guard::DnsGuardStatus {
    state.dns_guard.status()
}

#[tauri::command]
async fn save_custom_strategy(app: AppHandle, name: String, tls: String, http: String, quic: String) -> CmdResult<Settings> {
    let name = name.trim().to_string();
    if name.is_empty() || name.chars().count() > 48 {
        return Err("Укажите название стратегии (от 1 до 48 символов)".into());
    }
    let state = app.state::<AppState>();
    let mut s = state.settings.lock().unwrap().clone();
    let mut stamp = util::now_unix();
    while s.custom_strategies.iter().any(|entry| entry.id == format!("user_{stamp}")) {
        stamp += 1;
    }
    let id = format!("user_{stamp}");
    if let Some(existing) = s.custom_strategies.iter_mut().find(|c| c.name.eq_ignore_ascii_case(&name)) {
        existing.tls = tls;
        existing.http = http;
        existing.quic = quic;
        s.strategy = existing.id.clone();
    } else {
        s.custom_strategies.push(settings::CustomStrategy { id: id.clone(), name, tls, http, quic });
        s.strategy = id;
    }
    save_settings(app, s).await
}

#[tauri::command]
async fn delete_custom_strategy(app: AppHandle, id: String) -> CmdResult<Settings> {
    let state = app.state::<AppState>();
    let mut s = state.settings.lock().unwrap().clone();
    let before = s.custom_strategies.len();
    s.custom_strategies.retain(|c| c.id != id);
    if s.custom_strategies.len() == before {
        return Err("Стратегия не найдена".into());
    }
    if s.strategy == id {
        s.strategy = Settings::default().strategy;
    }
    if s.youtube_strategy == id {
        s.youtube_strategy.clear();
    }
    save_settings(app, s).await
}

#[tauri::command]
fn export_backup(app: AppHandle, state: State<'_, AppState>) -> CmdResult<String> {
    backup::export(&app, &state)
}

#[tauri::command]
async fn import_backup(app: AppHandle, json: String) -> CmdResult<String> {
    let next = backup::parse_and_write_lists(&app, &json)?;
    save_settings(app, next).await?;
    Ok("Настройки и списки восстановлены из резервной копии".into())
}

/// Добавляет сайт в «Мои сайты» (или в исключения). Принимает и домен, и ссылку целиком.
#[tauri::command]
async fn add_domain(app: AppHandle, input: String, list: Option<String>) -> CmdResult<String> {
    let state = app.state::<AppState>();
    let list = list.unwrap_or_else(|| "user".into());
    if !paths::USER_LISTS.contains(&list.as_str()) {
        return Err("Неизвестный список".into());
    }
    let domain = util::normalize_domain(&input)?;
    let p = state.paths.list_file(&list).ok_or("Неизвестный список")?;
    let _guard = state.busy.lock().await;
    let text = read_list_text(&p)?;
    if text.lines().any(|l| l.trim().eq_ignore_ascii_case(&domain)) {
        return Ok(format!("{domain} уже есть в списке"));
    }
    let mut new_text = text;
    if !new_text.is_empty() && !new_text.ends_with('\n') {
        new_text.push('\n');
    }
    new_text.push_str(&domain);
    new_text.push('\n');
    save_list_text(&p, &new_text)?;

    let mut msg = format!("{domain} добавлен");
    // Чтобы сайт сразу заработал, включаем сервис «Мои сайты».
    if list == "user" {
        let mut s = state.settings.lock().unwrap().clone();
        if !s.custom {
            s.custom = true;
            s.save(&state.paths.settings_file())?;
            *state.settings.lock().unwrap() = s.clone();
            let _ = app.emit("settings-changed", s);
            msg.push_str(", сервис «Мои сайты» включён");
        }
    }
    if !state.testing.load(std::sync::atomic::Ordering::SeqCst) {
        restart_if_running(&app).await?;
    }
    Ok(msg)
}

/// Включает тестовый режим подписи драйверов (только ARM64, только по кнопке с подтверждением).
#[tauri::command]
fn enable_testsigning() -> CmdResult<String> {
    platform::enable_testsigning()?;
    Ok("Тестовый режим включён. Перезагрузите компьютер, после этого обход заработает.".into())
}

/// Быстрая проверка доступности сервисов с текущими настройками (без перезапуска обхода).
#[tauri::command]
async fn quick_check(app: AppHandle) -> CmdResult<tester::StrategyResult> {
    let state = app.state::<AppState>();
    if state.testing.load(std::sync::atomic::Ordering::SeqCst) {
        return Err("Идёт подбор стратегии".into());
    }
    let settings = state.settings.lock().unwrap().clone();
    let urls = tester::targets(&settings, &state);
    Ok(tester::run_checks("now", "Сейчас", &urls).await)
}

#[tauri::command]
fn get_logs(state: State<'_, AppState>) -> Vec<String> {
    state.engine.logs()
}

#[tauri::command]
fn clear_logs(state: State<'_, AppState>) {
    state.engine.clear_logs();
}

#[tauri::command]
async fn run_strategy_test(app: AppHandle, site: Option<String>) -> CmdResult<TestReport> {
    // Проверка конкретного сайта: принимаем и ссылку, и домен.
    let site = match site.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
        Some(s) => Some(util::normalize_domain(&s)?),
        None => None,
    };
    let r = tester::run(app.clone(), site).await;
    update_tray(&app);
    r
}

#[tauri::command]
fn cancel_strategy_test(state: State<'_, AppState>) {
    state.cancel_test.store(true, std::sync::atomic::Ordering::SeqCst);
}

#[tauri::command]
fn get_last_report(state: State<'_, AppState>) -> Option<TestReport> {
    state.last_report.lock().unwrap().clone()
}

/// Отключает другие программы обхода: службы переводятся на ручной запуск (можно вернуть).
#[tauri::command]
async fn kill_conflicts(app: AppHandle) -> usize {
    let state = app.state::<AppState>();
    let (paths, own) = (state.paths.clone(), state.engine.status().pid);
    tauri::async_runtime::spawn_blocking(move || others::stop_all(&paths, own)).await.unwrap_or(0)
}

#[tauri::command]
async fn find_other_bypass(app: AppHandle) -> Vec<others::Other> {
    let state = app.state::<AppState>();
    let (paths, own) = (state.paths.clone(), state.engine.status().pid);
    tauri::async_runtime::spawn_blocking(move || others::detect(&paths, own)).await.unwrap_or_default()
}

#[tauri::command]
async fn import_other_lists(app: AppHandle) -> CmdResult<String> {
    let state = app.state::<AppState>();
    let (paths, own) = (state.paths.clone(), state.engine.status().pid);
    let (user, exclude) = tauri::async_runtime::spawn_blocking(move || others::import_lists(&paths, own)).await.map_err(|e| e.to_string())??;
    if user > 0 {
        let mut s = state.settings.lock().unwrap().clone();
        if !s.custom {
            s.custom = true;
            s.save(&state.paths.settings_file())?;
            *state.settings.lock().unwrap() = s.clone();
            let _ = app.emit("settings-changed", s);
        }
    }
    if user + exclude > 0 {
        let _guard = state.busy.lock().await;
        restart_if_running(&app).await?;
    }
    Ok(format!("Перенесено сайтов: {}", user + exclude))
}

#[tauri::command]
fn get_disabled_services(state: State<'_, AppState>) -> Vec<others::Disabled> {
    others::disabled(&state.paths)
}

#[tauri::command]
async fn restore_service(app: AppHandle, service: String) -> CmdResult<String> {
    let state = app.state::<AppState>();
    if state.engine.is_running() {
        return Err("Сначала выключите обход Zapret2: вместе они работать не могут".into());
    }
    let paths = state.paths.clone();
    let name = service.clone();
    tauri::async_runtime::spawn_blocking(move || others::restore(&paths, &name)).await.map_err(|e| e.to_string())??;
    Ok(format!("Служба {service} снова запускается вместе с Windows"))
}

#[tauri::command]
fn open_folder(state: State<'_, AppState>, which: String) -> CmdResult<()> {
    let p = match which.as_str() {
        "lists" => state.paths.lists.clone(),
        "engine" => state.paths.engine.clone(),
        _ => state.paths.root.clone(),
    };
    util::hidden_command("explorer").arg(p).spawn().map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
fn open_url(url: String) -> CmdResult<()> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("Недопустимая ссылка".into());
    }
    util::hidden_command("rundll32").args(["url.dll,FileProtocolHandler", &url]).spawn().map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
async fn tg_proxy_start(app: AppHandle) -> CmdResult<TgProxyStatus> {
    tg_apply(&app, true).await?;
    Ok(tg_status(&app.state::<AppState>()))
}

/// Открывает ссылку tg://proxy — Telegram Desktop сам предложит подключиться к прокси.
#[tauri::command]
fn tg_proxy_open(state: State<'_, AppState>) -> CmdResult<()> {
    let link = tg_status(&state).link;
    if link.is_empty() {
        return Err("Ссылка на прокси ещё не готова".into());
    }
    util::hidden_command("rundll32")
        .args(["url.dll,FileProtocolHandler", &link])
        .spawn()
        .map_err(|e| format!("Не удалось открыть Telegram: {e}"))?;
    Ok(())
}

/// Суммарные счётчики трафика физических адаптеров (для графика на главной).
#[tauri::command]
fn net_traffic() -> traffic::Totals {
    traffic::totals()
}

// ---------------------------------------------------------------- провайдер

#[derive(Serialize)]
struct IspInfo {
    isp: isp::Isp,
    /// Рекомендуемая стратегия для этого провайдера, если она известна.
    hint: Option<isp::IspHint>,
}

#[tauri::command]
async fn get_isp(app: AppHandle) -> CmdResult<IspInfo> {
    let state = app.state::<AppState>();
    let cached = state.isp.lock().unwrap().clone();
    let isp = match cached {
        Some(i) => i,
        None => {
            let i = isp::detect().await?;
            *state.isp.lock().unwrap() = Some(i.clone());
            i
        }
    };
    let hint = Presets::load(&state.paths).ok().and_then(|p| isp::find_hint(&p.isp, isp.asn).cloned());
    Ok(IspInfo { isp, hint })
}

/// Открывает заполненный issue на GitHub с провайдером и выбранными стратегиями.
#[tauri::command]
async fn share_isp_result(app: AppHandle) -> CmdResult<()> {
    let info = get_isp(app.clone()).await?;
    let state = app.state::<AppState>();
    let settings = state.settings.lock().unwrap().clone();
    let presets = Presets::load(&state.paths)?;
    let name = |id: &str| presets.find(&settings, id).map(|s| format!("{} ({id})", s.name)).unwrap_or_default();
    let url = isp::share_url(&info.isp, &name(&settings.strategy), &name(&settings.youtube_strategy), &app.package_info().version.to_string());
    open_url(url)
}

// ---------------------------------------------------------------- zapret2 updates

#[tauri::command]
async fn check_engine_update(app: AppHandle) -> CmdResult<EngineUpdateInfo> {
    let paths = app.state::<AppState>().paths.clone();
    zapret_update::check(&paths).await
}

#[tauri::command]
async fn install_engine_update(app: AppHandle) -> CmdResult<String> {
    install_engine_update_inner(&app).await
}

async fn install_engine_update_inner(app: &AppHandle) -> CmdResult<String> {
    let state = app.state::<AppState>();
    let paths = state.paths.clone();
    let info = zapret_update::check(&paths).await?;
    if !info.available {
        return Ok(format!("Установлена последняя версия zapret2 ({})", info.current));
    }
    let _ = app.emit("engine-update-progress", "Загрузка…");
    state.engine.log(app, format!("[app] Загрузка zapret2 {}…", info.latest));
    let staging = zapret_update::download(&paths, &info, |_, _| {}).await?;

    let _guard = state.busy.lock().await;
    if state.testing.load(std::sync::atomic::Ordering::SeqCst) {
        return Err("Сейчас идёт подбор стратегии, попробуйте позже".into());
    }
    let was_running = state.engine.is_running();
    let was_doh = state.dns_guard.is_running();
    let was_warp = state.warp.is_running();
    state.engine.stop(app);
    state.dns_guard.stop();
    if was_warp {
        state.warp.stop(app);
    }
    paths::release_driver();
    let _ = app.emit("engine-update-progress", "Установка…");
    let res = zapret_update::install(&paths, &staging).and_then(|_| paths.apply_arm64_driver());
    if was_running {
        let _ = start_current(app).await;
    }
    if was_doh {
        let _ = dns_apply(app, true).await;
    }
    if was_warp {
        let h = app.clone();
        tauri::async_runtime::spawn(async move {
            let _ = warp_apply(&h, true).await;
        });
    }
    res?;
    let msg = format!("zapret2 обновлён до версии {}", info.latest);
    state.engine.log(app, format!("[app] {msg}"));
    let _ = app.emit("engine-updated", info.latest.clone());
    Ok(msg)
}

// ---------------------------------------------------------------- app updates

#[derive(Serialize, Clone)]
struct AppUpdateInfo {
    configured: bool,
    available: bool,
    current: String,
    latest: String,
    notes: String,
}

async fn find_app_update(app: &AppHandle) -> CmdResult<(AppUpdateInfo, Option<tauri_plugin_updater::Update>)> {
    let url = app.state::<AppState>().settings.lock().unwrap().app_update_url.trim().to_string();
    let current = app.package_info().version.to_string();
    if url.is_empty() {
        return Ok((
            AppUpdateInfo { configured: false, available: false, current: current.clone(), latest: current, notes: String::new() },
            None,
        ));
    }
    let endpoint = url.parse().map_err(|_| "Некорректный адрес источника обновлений".to_string())?;
    let updater = app
        .updater_builder()
        .endpoints(vec![endpoint])
        .map_err(|e| e.to_string())?
        .build()
        .map_err(|e| e.to_string())?;
    let update = updater.check().await.map_err(|e| format!("Не удалось проверить обновления: {e}"))?;
    let result = match update {
        Some(u) => (
            AppUpdateInfo {
                configured: true,
                available: true,
                current,
                latest: u.version.clone(),
                notes: u.body.clone().unwrap_or_default(),
            },
            Some(u),
        ),
        None => (AppUpdateInfo { configured: true, available: false, current: current.clone(), latest: current, notes: String::new() }, None),
    };
    // Запоминаем для значка «Доступно обновление» в интерфейсе.
    *app.state::<AppState>().app_update.lock().unwrap() = result.0.available.then(|| result.0.clone());
    Ok(result)
}

#[tauri::command]
async fn check_app_update(app: AppHandle) -> CmdResult<AppUpdateInfo> {
    Ok(find_app_update(&app).await?.0)
}

#[tauri::command]
async fn install_app_update(app: AppHandle) -> CmdResult<()> {
    let (_, update) = find_app_update(&app).await?;
    let update = update.ok_or("Обновлений нет")?;
    let mut downloaded = 0usize;
    let handle = app.clone();
    let bytes = update
        .download(
            move |chunk, total| {
                downloaded += chunk;
                let _ = handle.emit("app-update-progress", (downloaded, total));
            },
            || {},
        )
        .await
        .map_err(|e| format!("Ошибка загрузки обновления: {e}"))?;
    // Перед установкой останавливаем winws2 (его файлы будут заменены) и прокси для Telegram.
    stop_all(&app);
    update.install(bytes).map_err(|e| format!("Ошибка установки: {e}"))?;
    app.restart();
}

// ---------------------------------------------------------------- background tasks

fn spawn_background(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(8)).await;
        loop {
            let settings = app.state::<AppState>().settings.lock().unwrap().clone();
            if settings.engine_auto_update {
                let paths = app.state::<AppState>().paths.clone();
                match zapret_update::check(&paths).await {
                    Ok(info) if info.available => {
                        if let Err(e) = install_engine_update_inner(&app).await {
                            app.state::<AppState>().engine.log(&app, format!("[app] Автообновление zapret2: {e}"));
                        }
                    }
                    Ok(_) => {}
                    Err(e) => app.state::<AppState>().engine.log(&app, format!("[app] Проверка обновлений zapret2: {e}")),
                }
            }
            if settings.content_auto_update {
                if let Err(e) = update_content_inner(&app).await {
                    app.state::<AppState>().engine.log(&app, format!("[app] Обновление стратегий и списков: {e}"));
                }
            }
            if settings.app_auto_check && !settings.app_update_url.trim().is_empty() {
                if let Ok((info, Some(_))) = find_app_update(&app).await {
                    update_tray(&app);
                    let _ = app.emit("app-update-available", info);
                }
            }
            tokio::time::sleep(Duration::from_secs(6 * 3600)).await;
        }
    });
}

fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Открыть Zapret2", true, None::<&str>)?;
    let toggle = MenuItem::with_id(app, "toggle", "Включить обход", true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, "quit", "Выход", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &toggle, &sep, &quit])?;
    *app.state::<AppState>().tray_items.lock().unwrap() = Some([open.clone(), toggle.clone(), quit.clone()]);

    TrayIconBuilder::with_id("main")
        .icon(app.default_window_icon().cloned().expect("no icon"))
        .tooltip("Zapret2")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => show_main(app),
            "toggle" => toggle_bypass_bg(app.clone()),
            "quit" => {
                stop_all(app);
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| match event {
            TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, rect, .. } => {
                toggle_flyout(tray.app_handle(), rect);
            }
            TrayIconEvent::Click { button: MouseButton::Middle, button_state: MouseButtonState::Up, .. } => {
                toggle_bypass_bg(tray.app_handle().clone());
            }
            TrayIconEvent::DoubleClick { button: MouseButton::Left, .. } => {
                open_main(tray.app_handle().clone(), None);
            }
            _ => {}
        })
        .build(app)?;
    Ok(())
}

pub fn run() {
    let autostarted = std::env::args().any(|a| a == "--autostart");

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| show_main(app)))
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(move |app| {
            let handle = app.handle().clone();
            let resources = app.path().resource_dir()?;
            let paths = Paths::new(resources).map_err(|e| e.to_string())?;

            // Остатки прошлого запуска (например, после аварийного завершения).
            let _ = util::hidden_command("taskkill").args(["/F", "/IM", "winws2.exe"]).output();
            let sync_err = paths.sync_resources().err();
            if let Some(e) = &sync_err {
                eprintln!("sync resources: {e}");
            }
            let settings = Settings::load(&paths.settings_file());
            let _ = settings.save(&paths.settings_file());

            app.manage(AppState {
                paths,
                settings: Mutex::new(settings.clone()),
                engine: Arc::new(Engine::default()),
                tg: Arc::new(TgProxy::default()),
                dns_guard: Arc::new(dns_guard::DnsGuard::default()),
                hotkey: hotkey::GlobalHotkey::default(),
                testing: AtomicBool::new(false),
                cancel_test: AtomicBool::new(false),
                last_report: Mutex::new(None),
                busy: tokio::sync::Mutex::new(()),
                tray_items: Mutex::new(None),
                flyout_hidden_at: Mutex::new(None),
                app_update: Mutex::new(None),
                isp: Mutex::new(None),
                warp: Arc::new(warp::Warp::default()),
            });
            if let Some(e) = sync_err {
                handle
                    .state::<AppState>()
                    .engine
                    .log(&handle, format!("[app] Не удалось синхронизировать ресурсы: {e}"));
            }

            platform::apply_theme(&handle, &settings.theme);
            restore_window_bounds(&handle, settings.window_bounds);
            create_flyout(&handle)?;
            build_tray(&handle)?;
            update_tray(&handle);
            hotkey_apply(&handle, settings.hotkey);
            {
                let h = handle.clone();
                handle.listen_any("engine-state", move |_| update_tray(&h));
                let h = handle.clone();
                handle.listen_any("engine-crashed", move |_| on_engine_crash(h.clone()));
            }

            if !(autostarted && settings.start_minimized) {
                show_main(&handle);
            }
            if settings.engine_on_launch {
                let h = handle.clone();
                tauri::async_runtime::spawn(async move {
                    let state = h.state::<AppState>();
                    let _guard = state.busy.lock().await;
                    if !state.engine.conflicts().is_empty() {
                        state.engine.log(&h, "[app] Работает другая программа обхода: обход Zapret2 не включаю, WARP и Telegram работают");
                        return;
                    }
                    if let Err(e) = start_current(&h).await {
                        let _ = h.emit("toast", format!("Не удалось включить обход: {e}"));
                    }
                });
            }
            if settings.dns_doh {
                let h = handle.clone();
                tauri::async_runtime::spawn(async move {
                    if let Err(e) = dns_apply(&h, false).await {
                        let _ = h.emit("toast", format!("Защита DNS: {e}"));
                    }
                });
            }
            // Безусловно убираем наш устаревший PAC после возможного аварийного завершения,
            // чтобы сеть не осталась с мёртвым прокси даже если повторный запуск WARP не удастся.
            warp::cleanup_stale(&handle.state::<AppState>().paths.root);
            if settings.warp {
                let h = handle.clone();
                tauri::async_runtime::spawn(async move {
                    if let Err(e) = warp_apply(&h, false).await {
                        let _ = h.emit("toast", format!("WARP: {e}"));
                    }
                });
            }
            if settings.tg_proxy {
                let h = handle.clone();
                tauri::async_runtime::spawn(async move {
                    if let Err(e) = tg_apply(&h, false).await {
                        let _ = h.emit("toast", format!("Прокси для Telegram: {e}"));
                    }
                });
            }
            // zapret2 скачивается при первом запуске (в установщик он не входит).
            if !handle.state::<AppState>().paths.winws().exists() && !settings.engine_on_launch {
                let h = handle.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = ensure_engine(&h).await;
                });
            }
            watchdog::spawn(handle.clone());
            networks::spawn(handle.clone());
            spawn_background(handle);
            Ok(())
        })
        .on_window_event(|window, event| {
            let app = window.app_handle();
            if window.label() == "tray" {
                match event {
                    WindowEvent::Focused(false) => {
                        if window.is_visible().unwrap_or(false) {
                            *app.state::<AppState>().flyout_hidden_at.lock().unwrap() = Some(Instant::now());
                            set_shown(app, window.label(), false);
                        }
                    }
                    WindowEvent::CloseRequested { api, .. } => {
                        api.prevent_close();
                        set_shown(app, window.label(), false);
                    }
                    _ => {}
                }
                return;
            }
            if let WindowEvent::CloseRequested { api, .. } = event {
                let to_tray = app.state::<AppState>().settings.lock().unwrap().close_to_tray;
                if to_tray {
                    save_window_bounds(app);
                    api.prevent_close();
                    set_shown(app, window.label(), false);
                } else {
                    stop_all(app);
                    app.exit(0);
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_state,
            start_engine,
            stop_engine,
            get_strategies,
            save_settings,
            get_command_line,
            read_list,
            write_list,
            get_logs,
            clear_logs,
            run_strategy_test,
            cancel_strategy_test,
            get_last_report,
            kill_conflicts,
            find_other_bypass,
            import_other_lists,
            get_disabled_services,
            restore_service,
            open_folder,
            open_url,
            check_engine_update,
            install_engine_update,
            check_app_update,
            install_app_update,
            open_main,
            hide_flyout,
            add_domain,
            add_warp_domain,
            add_warp_exe,
            get_running_apps,
            warp_reset_account,
            export_backup,
            import_backup,
            dns_guard_status,
            save_custom_strategy,
            delete_custom_strategy,
            quick_check,
            enable_testsigning,
            repair_windivert,
            get_packs,
            quit_app,
            check_content_update,
            update_content,
            tg_proxy_start,
            tg_proxy_open,
            get_isp,
            net_traffic,
            get_warp_packs,
            get_network_history,
            restore_strategy,
            warp_check,
            warp_start,
            warp_repick,
            download_engine,
            run_diagnostics,
            share_isp_result,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                save_window_bounds(app);
                if let Some(state) = app.try_state::<AppState>() {
                    state.hotkey.stop();
                    state.dns_guard.stop();
                    state.engine.stop(app);
                    state.tg.stop(app);
                    state.warp.stop(app);
                }
            }
        });
}
