"use strict";
/* Главное окно. Общие функции — в common.js. */

let state = null;
let strategies = [];
let report = null;
let busy = false;
let stopping = false;
let busyCount = 0;
let testing = false;
let prevExpert = null;
let dohCustomEditing = false;

function isValidHttpsUrl(raw) {
  try {
    const u = new URL(raw);
    return u.protocol === "https:" && u.hostname.length > 0 && !/\s/.test(raw);
  } catch {
    return false;
  }
}

async function refresh() {
  try {
    state = await invoke("get_state");
    testing = state.testing;
    applyAppearance(state.settings.theme, state.platform, state.settings.animations, state.settings.dark_material);
    I18N.sync(state.settings.lang, state.platform?.lang);
    render();
  } catch (e) {
    console.error(e);
  }
}

async function loadStrategies() {
  try { strategies = await invoke("get_strategies"); } catch (e) { toast(errText(e), "err"); }
  try { report = (await invoke("get_last_report")) || report; } catch {}
  renderStrategies();
}

/* ===================================================================== window controls */
if (appWindow) {
  $("#winMin").addEventListener("click", () => appWindow.minimize());
  $("#winMax").addEventListener("click", () => appWindow.toggleMaximize());
  $("#winClose").addEventListener("click", () => appWindow.close());
  const syncMax = async () => {
    const max = await appWindow.isMaximized();
    $("#winMax span").innerHTML = iconSvg(max ? "restore" : "max");
    $("#winMax").title = max ? "Восстановить" : "Развернуть";
  };
  appWindow.onResized(syncMax);
  appWindow.onFocusChanged(({ payload }) => $(".titlebar").classList.toggle("inactive", !payload));
  syncMax();
} else {
  $(".caption").hidden = true;
}

/* ===================================================================== navigation */
function goto(page) {
  $$(".nav-item").forEach((b) => b.classList.toggle("active", b.dataset.page === page));
  $$(".page").forEach((p) => p.classList.toggle("active", p.id === `page-${page}`));
  $(".content").scrollTop = 0;
  if (page === "strategies") { loadCommandLine(); loadIsp(); loadNetHistory(); }
  if (page === "settings") loadOthers();
  if (page === "warp") { loadWarpPacks(); loadRunningApps(); }
  if (page === "lists") loadList(state?.settings.expert || currentList.startsWith("pack:") ? currentList : "user");
  if (page === "logs") scrollLog();
}
$$(".nav-item").forEach((b) => b.addEventListener("click", () => goto(b.dataset.page)));
$$("[data-goto]").forEach((b) => b.addEventListener("click", () => goto(b.dataset.goto)));
listen("navigate", ({ payload }) => goto(payload));

/* ===================================================================== render */
function render() {
  if (!state) return;
  const st = state.status;
  const running = st.running;
  const s = state.settings;
  const strat = strategies.find((x) => x.id === s.strategy);

  // статус в навигации и док 4 контуров
  const ns = $("#navStatus");
  const dpiOn = running && !busy;
  const warpOn = !!state.warp?.running && !!state.warp?.connected;
  const tgOn = !!state.tg_proxy?.running;
  const dohOn = !!state.dns_guard?.running;
  ns.classList.toggle("on", dpiOn);
  ns.classList.toggle("busy", busy || testing);
  $("#navStatusTitle").textContent = testing ? "Подбор стратегии…" : busy ? "Подождите…" : running ? "Контуры" : "Обход выключен";
  $("#navStatusSub").textContent = `zapret2 ${state.engine_version || "—"} · v${state.app_version}`;
  if ($("#brandVer")) $("#brandVer").textContent = `${state.engine_version || "—"} · v${state.app_version}`;
  const activeCount = [dpiOn, warpOn, tgOn, dohOn].filter(Boolean).length;
  if ($("#activeContoursCount")) $("#activeContoursCount").textContent = `${activeCount} / 4`;
  $("#ledDpi")?.classList.toggle("on-dpi", dpiOn);
  $("#ledDpi")?.classList.toggle("busy", busy || testing);
  $("#ledWarp")?.classList.toggle("on-warp", warpOn);
  $("#ledTg")?.classList.toggle("on-tg", tgOn);
  $("#ledDoh")?.classList.toggle("on-doh", dohOn);
  $("#navDotWarp")?.classList.toggle("on-warp", warpOn);
  $("#navDotTg")?.classList.toggle("on-tg", tgOn);
  if ($("#titlebarHotkey")) $("#titlebarHotkey").hidden = !s.hotkey;

  // главный блок DPI
  const power = $("#powerBtn");
  power.classList.toggle("on", dpiOn);
  power.classList.toggle("busy", busy || testing);
  $(".hero").classList.toggle("on", dpiOn);
  $("#dpiDeck")?.classList.toggle("is-on", dpiOn);
  $("#heroState").textContent = testing ? "Идёт подбор стратегии"
    : busy ? (stopping ? "Остановка…" : running ? "Перезапуск…" : "Запуск…")
    : running ? "Zapret запущен" : "Zapret остановлен";
  $("#powerLabel").textContent = running ? "Остановить" : "Запустить";
  power.disabled = busy || testing;
  syncProbes();
  $("#heroStrategyName").textContent = strat ? strat.name : s.strategy;
  const ytStrat = s.youtube_strategy ? strategies.find((x) => x.id === s.youtube_strategy) : null;
  $("#heroYt").hidden = !ytStrat || !s.youtube;
  $("#heroYtName").textContent = ytStrat ? `YouTube: ${ytStrat.name}` : "";
  updateUptime();

  const ytSel = $("#ytStrategy");
  const ytOpts = `<option value="">Как основная</option>` + strategies.map((x) => `<option value="${esc(x.id)}">${esc(x.name)}</option>`).join("");
  if (ytSel.dataset.opts !== ytOpts) { ytSel.innerHTML = ytOpts; ytSel.dataset.opts = ytOpts; }
  ytSel.value = s.youtube_strategy || "";

  // уведомления
  const banners = [];
  if (state.conflicts.length) {
    const names = otherNames();
    // Рядом с ними Zapret2 работает: WARP и Telegram доступны, нельзя только два обхода сразу.
    banners.push(st.running
      ? `<div class="infobar warn">${icon("alert")}<div>Вместе с обходом Zapret2 запущен ${esc(names)}: сайты могут не открываться.</div><button class="btn" id="killConflicts">Отключить</button></div>`
      : `<div class="infobar">${icon("info")}<div>Работает ${esc(names)}. WARP и прокси для Telegram работают рядом с ним, а обход Zapret2 включится, когда он будет отключён.</div><button class="btn" id="killConflicts">Отключить</button></div>`);
  }
  if (engineDl && engineDl.stage !== "done") {
    const pct = engineDl.percent != null ? ` ${engineDl.percent}%` : "";
    banners.push(engineDl.stage === "error"
      ? `<div class="infobar error">${icon("alert")}<div>${esc(engineDl.message)}. Проверьте подключение к интернету.</div><button class="btn small" id="engRetry">Повторить</button></div>`
      : `<div class="infobar">${icon("download")}<div>${esc(engineDl.message)}${pct}<div class="progress" style="margin:8px 0 0"><div class="progress-bar" style="width:${engineDl.percent ?? 100}%"></div></div></div></div>`);
  }
  if (watchdogNote) banners.push(watchdogNote);
  if (st.last_error && !running) {
    banners.push(`<div class="infobar error">${icon("alert")}<div>${esc(st.last_error)}</div><button class="btn" data-goto="logs">Журнал</button></div>`);
  }
  const pf = state.platform;
  if (pf?.arm64 && !pf.testsigning) {
    banners.push(`<div class="infobar warn">${icon("chip")}<div><b>Компьютер на ARM64.</b> Для ARM64 нет подписанного драйвера WinDivert, поэтому Windows загрузит его только в режиме тестовой подписи. ${pf.secure_boot ? "Сначала выключите Secure Boot в настройках UEFI/BIOS, затем включите тестовый режим здесь." : "Включите тестовый режим и перезагрузите компьютер."}</div><button class="btn small" id="armTs"${pf.secure_boot ? " disabled" : ""}>Включить тестовый режим</button></div>`);
  }
  const bannersEl = $("#banners");
  const bannersHtml = banners.join("");
  if (bannersEl.dataset.html !== bannersHtml) {
    bannersEl.innerHTML = bannersHtml;
    bannersEl.dataset.html = bannersHtml;
    $("#armTs")?.addEventListener("click", enableTestsigning);
    $("#killConflicts")?.addEventListener("click", killConflicts);
    $("#engRetry")?.addEventListener("click", () => { engineDl = { stage: "download", percent: 0, message: "Загрузка zapret2…" }; render(); invoke("download_engine").catch(() => {}); });
    $("#wdRepick")?.addEventListener("click", () => { watchdogNote = ""; goto("strategies"); runTest(); });
    $("#wdHide")?.addEventListener("click", () => { watchdogNote = ""; render(); });
    $$("#banners [data-goto]").forEach((b) => b.addEventListener("click", () => goto(b.dataset.goto)));
  }

  // переключатели
  $$("input[data-setting]").forEach((inp) => {
    const k = inp.dataset.setting;
    inp.checked = k === "autostart" ? !!state.autostart : !!s[k];
    const lbl = inp.closest(".setting-control")?.querySelector(".state-label");
    if (lbl) lbl.textContent = inp.checked ? "Вкл." : "Откл.";
  });
  $$(".services .setting").forEach((el) => el.classList.toggle("checked", !!s[el.dataset.key]));
  $$("#customMode button").forEach((b) => b.classList.toggle("active", b.dataset.mode === s.custom_mode));
  $$("#themeSel button").forEach((b) => b.classList.toggle("active", b.dataset.theme === (s.theme || "system")));

  // Защита DNS (DoH): провайдер, счётчики и карточка на главной
  const dohRow = $("#dohProviderRow");
  const dg = state.dns_guard;
  $("#cardDoh")?.classList.toggle("on-doh", !!s.dns_doh && !!dg?.running);
  if ($("#dohHomeDesc")) {
    const provLabels = { auto: "1.1.1.1 / 8.8.8.8", cloudflare: "Cloudflare 1.1.1.1", google: "Google 8.8.8.8", quad9: "Quad9 9.9.9.9", adguard: "AdGuard DNS", custom: "Свой URL" };
    $("#dohHomeDesc").textContent = !s.dns_doh
      ? "Системный DNS"
      : dg?.running ? `${provLabels[s.doh_provider] || provLabels.auto} · IPv4/IPv6` : "Запуск…";
  }
  if (dohRow) {
    dohRow.hidden = !s.dns_doh;
    const prov = dohCustomEditing ? "custom" : (s.doh_provider || "auto");
    if ($("#dohProvider").value !== prov) $("#dohProvider").value = prov;
    $("#dohCustomWrap").hidden = prov !== "custom";
    if (document.activeElement !== $("#dohCustomUrl") && !dohCustomEditing) $("#dohCustomUrl").value = s.doh_custom_url || "";
    const desc = $("#dnsDohDesc");
    if (desc) {
      desc.textContent = dg?.running
        ? (dg.fallback
          ? `Активно · запросов: ${dg.total} · из кэша: ${dg.cached} · напрямую: ${dg.fallback}`
          : `Активно · запросов: ${dg.total} · из кэша: ${dg.cached}`)
        : "Шифрует DNS-запросы через выбранный DoH-сервер, если провайдер подменяет адреса сайтов";
    }
  }
  $$("#langSel button").forEach((b) => b.classList.toggle("active", b.dataset.lang === (s.lang || "auto")));
  applyMode(s);
  $("#customModeCard").hidden = !s.custom;
  const ud = state.user_domains, ad = state.auto_domains;
  $("#customDesc").textContent =
    s.custom_mode === "all" ? "Все сайты, кроме исключений"
    : s.custom_mode === "auto" ? `${ud} ${plural(ud, "сайт", "сайта", "сайтов")} + ${ad} найдено автоматически`
    : ud ? `${ud} ${plural(ud, "сайт", "сайта", "сайтов")} в списке` : "Список пуст — добавьте сайты";

  // настройки
  $("#engVer").textContent = state.engine_version || "—";
  $("#appVer").textContent = state.app_version;
  $("#contentVer").textContent = state.content_version || "—";
  $("#dataDir").textContent = state.portable ? `${state.data_dir} · портативный режим` : state.data_dir;
  if (document.activeElement !== $("#updateUrl")) $("#updateUrl").value = s.app_update_url || "";

  if (document.activeElement !== $("#tgPort")) $("#tgPort").value = s.tg_proxy_port || 1443;

  renderUpdatePill(state.app_update);
  renderTgProxy();
  renderWarp();
  renderPacks();
  $("#testBtn").disabled = testing;
  $("#cancelTestBtn").hidden = !testing;
  renderStrategySelection();
}

async function enableTestsigning() {
  const ok = confirm(I18N.t(
    "Включить режим тестовой подписи драйверов?\n\n" +
    "Это нужно, чтобы Windows на ARM64 загрузила неподписанный драйвер WinDivert.\n" +
    "• в углу рабочего стола появится надпись «Тестовый режим»;\n" +
    "• Windows разрешит загрузку неподписанных драйверов;\n" +
    "• выключить потом можно командой bcdedit /set {current} testsigning off.\n\n" +
    "После включения нужна перезагрузка."
  ));
  if (!ok) return;
  try { toast(await invoke("enable_testsigning"), "info", 12000); }
  catch (e) { toast(errText(e), "err", 9000); }
}

/* Подсказка при первом запуске: пока стратегия не подбиралась и не менялась. */
function showOnboarding() {
  let hidden = false;
  try { hidden = localStorage.getItem("z2.onboarded") === "1"; } catch {}
  const s = state.settings;
  return !hidden && !report && !testing && s.strategy === "fake_multisplit_md5" && !s.youtube_strategy;
}
function hideOnboarding() {
  try { localStorage.setItem("z2.onboarded", "1"); } catch {}
}

function updateUptime() {
  const st = state?.status;
  const el = $("#heroUptime");
  if (st?.running && st.since && !busy) {
    el.hidden = false;
    $("#heroUptimeText").textContent = fmtUptime(Math.max(0, Math.floor(Date.now() / 1000) - st.since));
  } else el.hidden = true;
}
everyWhileVisible(1000, updateUptime);

/* ===================================================================== actions */
async function togglePower() {
  if (busy || testing || !state) return;
  if (!state.status.running && state.conflicts.length && !(await confirmDisableOthers())) return;
  stopping = state.status.running;
  busy = true; render();
  try {
    if (stopping) await invoke("stop_engine");
    else {
      await invoke("start_engine");
      toast("Обход включён");
      autoProbe = setTimeout(() => { if (state?.status.running) runQuickCheck(); }, 1200);
    }
  } catch (e) {
    toast(errText(e), "err", 9000);
  } finally {
    stopping = false;
    busy = false;
    await refresh();
  }
}
$("#powerBtn").addEventListener("click", togglePower);

const ENGINE_KEYS = ["strategy", "youtube_strategy", "packs", "youtube", "discord", "discord_voice", "custom", "custom_mode", "quic", "warp", "debug_log", "custom_tls", "custom_http", "custom_quic"];
let saveChain = Promise.resolve(true);

function saveSettings(patch, opts = {}) {
  const run = async () => {
    const { quiet = false } = opts;
    if (!state) return false;
    const next = { ...state.settings, ...patch };
    const willRestart = state.status.running && !testing && ENGINE_KEYS.some((k) => k in patch);
    if (willRestart) { busyCount++; busy = true; render(); }
    if ("theme" in patch || "dark_material" in patch) applyAppearance(patch.theme, null, undefined, patch.dark_material);
    if ("animations" in patch) applyAppearance(null, null, patch.animations);
    let ok = false;
    try {
      state.settings = await invoke("save_settings", { new: next });
      if ("autostart" in patch) state.autostart = !!state.settings.autostart;
      if (!quiet && willRestart) toast("Настройки применены, обход перезапущен");
      ok = true;
    } catch (e) {
      toast(errText(e), "err", 9000);
    } finally {
      if (willRestart) { busyCount = Math.max(0, busyCount - 1); busy = busyCount > 0; }
      await refresh();
    }
    return ok;
  };
  const p = saveChain.then(run, run);
  saveChain = p.catch(() => false);
  return p;
}

$$("input[data-setting]").forEach((inp) =>
  inp.addEventListener("change", () => saveSettings({ [inp.dataset.setting]: inp.checked }))
);
$$("#customMode button").forEach((b) => b.addEventListener("click", () => saveSettings({ custom_mode: b.dataset.mode })));
$$("#themeSel button").forEach((b) => b.addEventListener("click", () => saveSettings({ theme: b.dataset.theme })));
$$("[data-material]").forEach((b) => b.addEventListener("click", () => {
  saveSettings({ dark_material: b.dataset.material });
}));
$$("#langSel button").forEach((b) => b.addEventListener("click", () => saveSettings({ lang: b.dataset.lang })));
$("#ytStrategy").addEventListener("change", (e) => saveSettings({ youtube_strategy: e.target.value }).then(loadCommandLine));

/* Другие программы обхода: zapret-discord-youtube, GoodbyeDPI и другие сборки zapret. */
let others = [];
async function loadOthers() {
  try { others = await invoke("find_other_bypass"); } catch { others = []; }
  render(); renderOthersSettings();
  if (wizardOpen()) renderWizOthers();
}
function otherNames() {
  const names = [...new Set((others.length ? others.filter((o) => o.running) : []).map((o) => o.product))];
  return names.length ? names.join(", ") : [...new Set(state.conflicts.map((c) => c.name))].join(", ");
}
async function confirmDisableOthers() {
  if (!confirm(I18N.t(`Чтобы включить обход Zapret2, нужно отключить ${otherNames()}: два обхода вместе не работают.\n\nСлужба перестанет запускаться вместе с Windows. Вернуть её можно в Настройках → Дополнительно.`))) return false;
  await killConflicts();
  return true;
}
async function killConflicts() {
  try {
    await invoke("kill_conflicts");
    toast(`Отключено: ${otherNames()}`);
  } catch (e) { toast(errText(e), "err"); }
  await refresh();
  loadOthers();
}

/* Настройки → Дополнительно: перенос списков и возврат отключённых служб. */
async function renderOthersSettings() {
  const el = $("#othersRow");
  if (!el) return;
  let disabled = [];
  try { disabled = await invoke("get_disabled_services"); } catch {}
  const importable = others.reduce((n, o) => n + o.import_user + o.import_exclude, 0);
  const products = [...new Set(others.map((o) => o.product))];
  if (!disabled.length && !importable) { el.hidden = true; return; }
  el.hidden = false;
  $("#othersDesc").textContent = disabled.length
    ? `Отключено Zapret2: ${disabled.map((d) => d.product).join(", ")}`
    : `Найдено: ${products.join(", ")}`;
  $("#othersActions").innerHTML = (importable ? `<button class="btn" id="importOthers">Перенести сайты (${importable})</button>` : "")
    + disabled.map((d) => `<button class="btn" data-restore-service="${esc(d.service)}">Вернуть ${esc(d.product)}</button>`).join("");
  $("#importOthers")?.addEventListener("click", importOthers);
  $$("[data-restore-service]").forEach((b) => b.addEventListener("click", async () => {
    try { toast(await invoke("restore_service", { service: b.dataset.restoreService })); } catch (e) { toast(errText(e), "err", 9000); }
    await refresh(); loadOthers();
  }));
}
async function importOthers() {
  try { toast(await invoke("import_other_lists")); } catch (e) { toast(errText(e), "err"); }
  await refresh(); loadOthers();
}

/* ===================================================================== доступность сервисов */
const SERVICE_NAMES = { youtube: "YouTube", discord: "Discord", custom: "Мои сайты" };
let checking = false;
let autoProbe, probeContext;
let probeRevision = 0;

// Invalidate measurements when the process or its selected services change.
function syncProbes() {
  const { status, settings } = state;
  const context = JSON.stringify([status.running, status.since, testing, busy,
    ...ENGINE_KEYS.map(key => settings[key])]);
  if (context !== probeContext) {
    if (busy || testing || !status.running) clearTimeout(autoProbe);
    probeContext = context;
    probeRevision++;
    clearProbes();
  }
  $("#checkBtn").disabled = checking || testing || busy;
}

function clearProbes() {
  $("#statusItems").replaceChildren();
  $("#checkTime").textContent = "";
  $$(".probe-result").forEach(el => { el.hidden = true; el.replaceChildren(); });
}

function showProbe(service, text, checks = []) {
  const row = $$(".services [data-key]").find(el => el.dataset.key === service);
  if (!row) return false;
  const result = row.querySelector(".probe-result");
  result.hidden = false;
  result.classList.toggle("partial", checks.some(c => !c.ok));
  result.textContent = text;
  const dots = document.createElement("span");
  dots.className = "probe-dots";
  dots.setAttribute("aria-hidden", "true");
  for (const c of checks) {
    const dot = document.createElement("i");
    dot.className = c.ok ? "pass" : "fail";
    dots.append(dot);
  }
  result.append(dots);
  return true;
}

function statusItem(name, cls, meta) {
  return `<span class="status-item ${cls}"><span class="dot"></span>${esc(name)}${meta ? ` <span class="meta">${esc(meta)}</span>` : ""}</span>`;
}

async function runQuickCheck() {
  if (checking || testing || busy || !state) return;
  clearTimeout(autoProbe);
  const revision = probeRevision;
  checking = true;
  clearProbes();
  $("#checkBtn").disabled = true;
  const s = state.settings;
  for (const key of Object.keys(SERVICE_NAMES)) {
    if (s[key] || (key !== "custom" && !s.youtube && !s.discord && !s.custom))
      showProbe(key, "проверка…");
  }
  try {
    const r = await invoke("quick_check");
    if (revision !== probeRevision) return;
    clearProbes();
    const groups = new Map();
    for (const c of r.checks) {
      if (!groups.has(c.service)) groups.set(c.service, []);
      groups.get(c.service).push(c);
    }
    const extra = [];
    for (const [svc, list] of groups) {
      const ok = list.filter(c => c.ok);
      const cls = ok.length === list.length ? "good" : ok.length ? "mid" : "bad";
      const ms = ok.length ? Math.round(ok.reduce((a, c) => a + c.ms, 0) / ok.length) : 0;
      const meta = cls === "bad" ? "не открывается" : `${ok.length}/${list.length} · ${ms} мс`;
      if (!showProbe(svc, meta, list))
        extra.push(statusItem(packs.find(p => p.id === svc)?.name || svc, cls, meta));
    }
    $("#statusItems").innerHTML = extra.join("");
    $("#checkTime").textContent = `Проверено в ${new Date().toLocaleTimeString(I18N.locale, { hour: "2-digit", minute: "2-digit" })}${state.status.running ? "" : " · обход выключен"}`;
  } catch (e) {
    if (revision !== probeRevision) return;
    clearProbes();
    toast(errText(e), "err");
  } finally {
    checking = false;
    syncProbes();
  }
}
$("#checkBtn").addEventListener("click", runQuickCheck);

/* ===================================================================== наборы сайтов */
let packs = [];
async function loadPacks() {
  try { packs = await invoke("get_packs"); } catch { packs = []; }
  renderPacks();
}
function renderPacks() {
  const box = $("#packs");
  if (!box || !state) return;
  const on = new Set(state.settings.packs || []);
  const enabled = packs.filter((p) => on.has(p.id)).length;
  $("#packsCount").textContent = enabled ? ` · включено ${enabled}` : "";
  const navPill = $("#navPacksPill");
  if (navPill) {
    navPill.hidden = !enabled;
    navPill.textContent = String(enabled);
  }
  const html = packs.map((p) => `
    <div class="pack ${on.has(p.id) ? "on" : ""}" data-id="${esc(p.id)}" role="button" tabindex="0" title="${esc(p.description)}">
      <div class="pack-top"><span class="pack-ico">${icon(p.icon || "globe")}</span><span class="pack-check">${icon("tick")}</span></div>
      <div class="pack-name">${esc(p.name)}</div>
      <div class="pack-desc">${esc(p.description)}</div>
      <div class="pack-foot">
        <span class="pack-count">${p.kind === "ipset" ? `${p.domains.toLocaleString(I18N.locale)} ${plural(p.domains, "подсеть", "подсети", "подсетей")}` : `${p.domains} ${plural(p.domains, "домен", "домена", "доменов")}`}</span>
        ${p.kind === "ipset" ? "" : `<button class="pack-peek" type="button" data-peek="${esc(p.id)}">Состав</button>`}
      </div>
    </div>`).join("");
  if (box.dataset.html === html) return;
  box.innerHTML = html;
  box.dataset.html = html;
  const togglePack = (el) => {
    const set = new Set(state.settings.packs || []);
    set.has(el.dataset.id) ? set.delete(el.dataset.id) : set.add(el.dataset.id);
    el.classList.toggle("on");
    // Сразу обновляем состояние, чтобы быстрые повторные нажатия не теряли выбор.
    state.settings.packs = [...set];
    saveSettings({ packs: state.settings.packs });
  };
  $$(".pack", box).forEach((b) => {
    b.addEventListener("click", (ev) => {
      if (ev.target.closest("[data-peek]")) return;
      togglePack(b);
    });
    b.addEventListener("keydown", (ev) => {
      if ((ev.key === "Enter" || ev.key === " ") && !ev.target.closest("[data-peek]")) {
        ev.preventDefault();
        togglePack(b);
      }
    });
  });
  $$("[data-peek]", box).forEach((btn) => btn.addEventListener("click", (ev) => {
    ev.stopPropagation();
    loadList(`pack:${btn.dataset.peek}`).then(() => $("#listEditor")?.scrollIntoView({ behavior: "smooth", block: "nearest" }));
  }));
}

/* ===================================================================== прокси для Telegram */
function renderTgProxy() {
  const tg = state.tg_proxy;
  const on = !!state.settings.tg_proxy;
  const card = $("#tgCard");
  card.querySelector(".setting").classList.toggle("checked", on);
  card.classList.toggle("on", on && tg.running);
  $("#cardTg")?.classList.toggle("on-tg", on && tg.running);
  const failed = on && !tg.running && tg.last_error;
  $("#tgActions").hidden = !on || !tg.available;
  $("#tgOpen").hidden = $("#tgCopy").hidden = !tg.running;
  $("#tgRetry").hidden = !failed;
  $("#tgHint").textContent = failed ? tg.last_error
    : tg.running ? "Нажмите «Подключить» и подтвердите в Telegram. Это нужно сделать один раз."
    : "Запуск…";
  $("#tgHint").classList.toggle("err", !!failed);
  $("#tgHomeDesc").textContent = !on ? "Для приложения Telegram"
    : tg.running ? `Работает · 127.0.0.1:${tg.port}` : failed ? "Ошибка, подробнее в разделе Telegram" : "Запуск…";
  $("#tgDesc").textContent = !tg.available ? "Не входит в эту сборку приложения"
    : !on ? "Приложение Telegram подключится через WebSocket, без настройки обхода"
    : tg.running ? `Работает на 127.0.0.1:${tg.port}`
    : failed ? "Не запущен" : "Запуск…";
}

$("#tgOpen").addEventListener("click", async () => {
  try { await invoke("tg_proxy_open"); toast("Подтвердите подключение к прокси в окне Telegram", "info", 7000); }
  catch (e) { toast(errText(e), "err"); }
});
$("#tgCopy").addEventListener("click", () =>
  navigator.clipboard.writeText(state.tg_proxy.link).then(() => toast("Ссылка скопирована. Отправьте её себе в Telegram и откройте")));
$("#tgRetry").addEventListener("click", async () => {
  $("#tgRetry").disabled = true;
  try { await invoke("tg_proxy_start"); } catch (e) { toast(errText(e), "err", 9000); }
  $("#tgRetry").disabled = false;
  refresh();
});
$("#saveTgPort").addEventListener("click", async () => {
  const port = parseInt($("#tgPort").value, 10);
  if (!(port >= 1024 && port <= 65535)) { toast("Порт должен быть числом от 1024 до 65535", "err"); return; }
  if (await saveSettings({ tg_proxy_port: port }, { quiet: true })) toast(`Порт сохранён: ${port}`);
});
listen("tg-proxy-state", () => { if (!busy) refresh(); });

/* ===================================================================== проверка конкретного сайта */
$("#siteCheck").addEventListener("submit", (e) => {
  e.preventDefault();
  const v = $("#siteCheck input").value.trim();
  if (v) runTest(v);
});

/* ===================================================================== быстрое добавление сайта */
$$(".add-site input").forEach((inp) => inp.addEventListener("keydown", (e) => {
  if (e.key === "Enter") { e.preventDefault(); inp.form?.requestSubmit(); }
}));
$$(".add-site:not(.site-check):not(.add-warp-site):not(.add-warp-exe)").forEach((form) => form.addEventListener("submit", async (e) => {
  e.preventDefault();
  const input = $("input", form);
  const value = input.value.trim();
  if (!value) return;
  const btn = $("button", form);
  if (btn.disabled) return;
  btn.disabled = true;
  const submitted = input.value;
  try {
    const msg = await invoke("add_domain", { input: value, list: form.dataset.list });
    toast(msg);
    if (input.value === submitted) input.value = "";
    if (currentList === form.dataset.list && $("#page-lists").classList.contains("active") && !listDirty) loadList(currentList);
    await refresh();
  } catch (err) {
    toast(errText(err), "err");
  } finally {
    btn.disabled = false;
  }
}));

/* ===================================================================== strategies */
function resultFor(id) {
  return report?.results?.find((r) => r.id === id);
}
function scoreBadge(label, ok, total, ms) {
  const cls = ok === total ? "good" : ok > 0 ? "mid" : "bad";
  return `<span class="badge ${cls}">${label}${ok}/${total}${ms && ok ? ` · ${ms} мс` : ""}</span>`;
}
function badgeFor(r, { split = true } = {}) {
  if (!r) return "";
  if (r.error) return `<span class="badge bad">ошибка</span>`;
  if (split && r.yt_total && r.other_total) {
    return scoreBadge("YouTube ", r.yt_ok, r.yt_total) + " " + scoreBadge("Остальные ", r.other_ok, r.other_total);
  }
  return scoreBadge("", r.ok, r.total, r.avg_ms);
}

function renderStrategies() {
  const list = $("#strategyList");
  list.innerHTML = strategies.map((st) => {
    const r = resultFor(st.id);
    const best = (report?.best === st.id ? `<span class="badge best">лучшая</span>` : "")
      + (report?.best_youtube === st.id ? ` <span class="badge best">лучшая для YouTube</span>` : "")
      + (state?.settings.youtube_strategy === st.id ? ` <span class="badge">выбрана для YouTube</span>` : "");
    const args = [...st.tls, ...st.http, ...(st.quic || [])].join(" ");
    const isUserPreset = st.id.startsWith("user_");
    const extra = st.id === "custom" ? `
      <div class="custom-fields" data-stop>
        <div><label>TLS (HTTPS)</label><textarea data-custom="custom_tls">${esc(state?.settings.custom_tls)}</textarea></div>
        <div><label>HTTP</label><textarea data-custom="custom_http">${esc(state?.settings.custom_http)}</textarea></div>
        <div><label>QUIC (пусто — как в остальных стратегиях)</label><textarea data-custom="custom_quic">${esc(state?.settings.custom_quic)}</textarea></div>
        <div class="field-row">
          <button class="btn primary" data-save-custom>Сохранить параметры</button>
          <input type="text" data-custom-name placeholder="Название пресета…" maxlength="48" style="max-width:220px" />
          <button class="btn" data-save-preset>Сохранить как пресет</button>
        </div>
      </div>`
      : `<div class="field-row" style="width:auto;gap:12px" data-stop><button class="link-btn" data-toggle-args>Показать параметры</button>${isUserPreset ? `<button class="link-btn" data-del-custom="${esc(st.id)}">Удалить</button>` : ""}</div><div class="strategy-args"><pre class="code">${esc(args)}</pre></div>`;
    return `
      <div class="card strategy" data-id="${esc(st.id)}">
        <span class="radio"></span>
        <div>
          <div class="strategy-name">${esc(st.name)} ${best} ${badgeFor(r)}</div>
          <div class="strategy-desc">${esc(st.description)}</div>
          ${extra}
        </div>
      </div>`;
  }).join("");

  $$(".strategy", list).forEach((el) => {
    el.addEventListener("click", (ev) => {
      if (ev.target.closest("[data-stop]")) return;
      if (state.settings.strategy !== el.dataset.id) saveSettings({ strategy: el.dataset.id }).then(loadCommandLine);
    });
  });
  $$("[data-toggle-args]", list).forEach((b) => b.addEventListener("click", () => {
    const card = b.closest(".strategy");
    card.classList.toggle("open");
    b.textContent = card.classList.contains("open") ? "Скрыть параметры" : "Показать параметры";
  }));
  $("[data-save-custom]", list)?.addEventListener("click", async () => {
    const patch = {};
    $$("[data-custom]", list).forEach((t) => (patch[t.dataset.custom] = t.value.trim()));
    if (!(await saveSettings(patch, { quiet: true }))) return;
    toast("Параметры сохранены");
    loadStrategies();
    loadCommandLine();
  });
  $("[data-save-preset]", list)?.addEventListener("click", async () => {
    const name = ($("[data-custom-name]", list)?.value || "").trim();
    if (!name) { toast("Укажите название пресета", "err"); return; }
    const tls = ($("[data-custom=custom_tls]", list)?.value || "").trim();
    const http = ($("[data-custom=custom_http]", list)?.value || "").trim();
    const quic = ($("[data-custom=custom_quic]", list)?.value || "").trim();
    try {
      state.settings = await invoke("save_custom_strategy", { name, tls, http, quic });
      toast("Стратегия сохранена");
      await loadStrategies();
      loadCommandLine();
    } catch (e) { toast(errText(e), "err"); }
  });
  $$("[data-del-custom]", list).forEach((b) => b.addEventListener("click", async () => {
    try {
      state.settings = await invoke("delete_custom_strategy", { id: b.dataset.delCustom });
      toast("Стратегия удалена");
      await loadStrategies();
      loadCommandLine();
    } catch (e) { toast(errText(e), "err"); }
  }));
  renderStrategySelection();
  if (state) render();
}

function renderStrategySelection() {
  if (!state) return;
  $$(".strategy").forEach((el) => el.classList.toggle("selected", el.dataset.id === state.settings.strategy));
}

async function loadCommandLine() {
  try { $("#cmdLine").textContent = await invoke("get_command_line"); }
  catch (e) { $("#cmdLine").textContent = errText(e); }
}
$("#copyCmd").addEventListener("click", () => navigator.clipboard.writeText($("#cmdLine").textContent).then(() => toast("Скопировано")));

/* ---------- автоподбор */
let testRows = [];
const expandedTestRows = new Set();
function renderTestRows(runningIndex = -1) {
  const box = $("#testRows");
  box.innerHTML = testRows.map((row, i) => {
    const r = row.result;
    const running = i === runningIndex && !r;
    const err = r?.error ? `<span class="err">${esc(r.error.split("\n")[0])}</span>` : "";
    const checks = r?.checks || [];
    const canExpand = checks.length > 0;
    const details = canExpand ? `<div class="test-checks">${checks.map((c) => {
      const host = c.url.replace(/^https?:\/\//, "").replace(/\/$/, "");
      const meta = c.ok ? `${c.ms} мс` : (c.error || "не открывается");
      return `<div class="test-check-line ${c.ok ? "good" : "bad"}"><span class="dot"></span><span class="url" data-no-i18n>${esc(host)}</span><span class="c-meta">${esc(meta)}</span></div>`;
    }).join("")}</div>` : "";
    return `<div class="test-row ${running ? "running" : ""} ${canExpand ? "expandable" : ""} ${expandedTestRows.has(row.id) ? "open" : ""}" data-row-id="${esc(row.id)}">
      <div>${esc(row.name)}${err}</div>
      <div>${running ? `<span class="badge">проверка…</span>` : r ? badgeFor(r) : `<span class="badge">ожидание</span>`}</div>
      <div class="ms">${r && r.ok ? r.avg_ms + " мс" : ""}</div>
      ${details}
    </div>`;
  }).join("");
  $$(".test-row.expandable", box).forEach((el) => el.addEventListener("click", () => {
    const id = el.dataset.rowId;
    expandedTestRows.has(id) ? expandedTestRows.delete(id) : expandedTestRows.add(id);
    el.classList.toggle("open");
  }));
}

/** Подбор стратегии; `site` — проверить только этот сайт. */
async function runTest(site = null, { throwOnErr = false } = {}) {
  if (testing) return;
  testing = true;
  expandedTestRows.clear();
  const customUntouched = state?.settings && !state.settings.custom_tls?.trim() && !state.settings.custom_http?.trim() && !state.settings.custom_quic?.trim();
  const listToTest = strategies.filter((s) => !(s.id === "custom" && customUntouched));
  testRows = [{ id: "baseline", name: "Без обхода", result: null }, ...listToTest.map((s) => ({ id: s.id, name: s.name, result: null }))];
  $("#testPanel").hidden = false;
  $("#testFoot").hidden = true;
  $("#testTitle").textContent = site ? `Проверка сайта ${site}` : "Подбор стратегии";
  $("#testSub").textContent = site
    ? "Сайт проверяется без обхода и с каждой стратегией по очереди."
    : "Каждая стратегия запускается по очереди, и проверяется, открываются ли сайты. Это займёт около минуты.";
  $("#testCount").textContent = "";
  $("#testBar").style.width = "0%";
  if (site) $("#testPanel").scrollIntoView({ behavior: "smooth", block: "start" });
  renderTestRows(0);
  render();
  try {
    const r = await invoke("run_strategy_test", { site });
    if (r.site) finishSiteTest(r);
    else { report = r; finishTest(); }
  } catch (e) {
    testRows = testRows.filter((row) => row.result);
    renderTestRows(-1);
    $("#testTitle").textContent = site ? `Проверка ${site} остановлена` : "Подбор остановлен";
    const message = errText(e);
    $("#testSub").textContent = message;
    toast(message, "err", 9000);
    if (throwOnErr) throw e;
  } finally {
    testing = false;
    await refresh();
    renderStrategies();
  }
}

function finishSiteTest(r) {
  $("#testBar").style.width = "100%";
  testRows.forEach((row) => {
    row.result = row.id === "baseline" ? r.baseline : r.results.find((x) => x.id === row.id) || row.result;
  });
  testRows = testRows.filter((row) => row.result);
  renderTestRows(-1);
  $("#testTitle").textContent = `Проверка ${r.site}${r.cancelled ? " остановлена" : " завершена"}`;
  const working = r.results.filter((x) => x.ok > 0);
  let msg;
  if (r.baseline.ok > 0) msg = `${r.site} открывается и без обхода: блокировки нет или она частичная.`;
  else if (working.length) msg = `${r.site} открывается со стратегиями: ${working.map((x) => `«${I18N.t(x.name)}»`).join(", ")}.`;
  else msg = `${r.site} не открылся ни с одной стратегией. Возможно, сайт заблокирован по IP — попробуйте пустить его через WARP.`;
  const current = working.some((x) => x.id === state.settings.strategy);
  const best = r.results.find((x) => x.id === r.best);
  const foot = $("#testFoot");
  foot.hidden = false;
  const hint = working.length && !current
    ? (working.length > 1 && best ? `Текущая стратегия для него не подходит, быстрее всех «${best.name}».` : "Текущая стратегия для него не подходит.")
    : "";
  const actionBtn = working.length
    ? `<button class="btn primary" id="addCheckedSite">Добавить в «Мои сайты»</button>`
    : (!r.baseline.ok && !r.cancelled ? `<button class="btn primary" id="routeSiteWarp">Пустить через WARP</button>` : "");
  foot.innerHTML = `<div>${esc(msg)}${hint ? `<br>${esc(hint)}` : ""}</div>${actionBtn}`;
  $("#addCheckedSite")?.addEventListener("click", async () => {
    try { toast(await invoke("add_domain", { input: r.site, list: "user" })); $("#addCheckedSite")?.remove(); refresh(); }
    catch (e) { toast(errText(e), "err"); }
  });
  $("#routeSiteWarp")?.addEventListener("click", async () => {
    try { toast(await invoke("add_warp_domain", { input: r.site })); $("#routeSiteWarp")?.remove(); refresh(); }
    catch (e) { toast(errText(e), "err"); }
  });
}

function finishTest() {
  $("#testBar").style.width = "100%";
  testRows.forEach((row) => {
    row.result = row.id === "baseline" ? report.baseline : report.results.find((r) => r.id === row.id) || row.result;
  });
  testRows = testRows.filter((row) => row.result);
  renderTestRows(-1);
  const base = report.baseline;
  const best = report.results.find((r) => r.id === report.best);
  const bestYt = report.results.find((r) => r.id === report.best_youtube);
  $("#testTitle").textContent = report.cancelled ? "Подбор остановлен" : "Подбор завершён";

  const lines = [];
  if (base && base.total && base.ok === base.total) {
    lines.push("Все адреса открываются и без обхода: похоже, блокировки сейчас нет.");
  } else {
    if (best) {
      const [ok, total] = base.yt_total && base.other_total ? [best.other_ok, best.other_total] : [best.ok, best.total];
      lines.push(`${bestYt ? "Discord и остальные" : "Лучшая"}: «${best.name}» — ${ok} из ${total}.`);
    }
    if (bestYt) lines.push(`YouTube: «${bestYt.name}» — ${bestYt.yt_ok} из ${bestYt.yt_total}.`);
    else if (base.yt_total) lines.push("Для YouTube ни одна стратегия не сработала. Попробуйте выключить QUIC и повторить подбор.");
    if (report.recommend_quic_off && state.settings.quic) {
      lines.push("Для YouTube лучше выключить QUIC — настройка будет применена автоматически.");
    }
    if (!best && !bestYt) lines.push("Ни одна стратегия не помогла. Попробуйте выключить QUIC, проверить антивирус или задать свои параметры.");
  }

  // Что применить: основную и отдельную для YouTube (если отличается).
  const patch = {};
  if (best && best.id !== state.settings.strategy) patch.strategy = best.id;
  if (bestYt) {
    const main = patch.strategy || state.settings.strategy;
    const yt = bestYt.id === main ? "" : bestYt.id;
    if (yt !== (state.settings.youtube_strategy || "")) patch.youtube_strategy = yt;
  }
  if (report.recommend_quic_off && state.settings.quic) patch.quic = false;
  const foot = $("#testFoot");
  foot.hidden = false;
  const canShare = !report.site && !report.cancelled && (best || bestYt);
  const shareBtn = `<button class="btn subtle small" id="shareResult" title="Откроет на GitHub заполненное сообщение: провайдер и стратегии. Так другие пользователи с тем же провайдером получат подсказку">Поделиться результатом</button>`;
  foot.innerHTML = `<div>${lines.map(esc).join("<br>")}</div>${Object.keys(patch).length ? `<button class="btn primary" id="applyBest">Применить</button>` : canShare ? shareBtn : ""}`;
  const bindShare = () => $("#shareResult")?.addEventListener("click", async () => {
    try { await invoke("share_isp_result"); } catch (e) { toast(errText(e), "err"); }
  });
  bindShare();
  $("#applyBest")?.addEventListener("click", async (ev) => {
    const btn = ev.currentTarget;
    btn.disabled = true;
    if (!(await saveSettings(patch, { quiet: true }))) {
      btn.disabled = false;
      return;
    }
    toast("Стратегии применены");
    if (canShare) { btn.outerHTML = shareBtn; bindShare(); } else btn.remove();
    renderStrategies();
    loadCommandLine();
  });
}

/* ===================================================================== график трафика */
const TRAFFIC_POINTS = 300; // 10 минут по 2 секунды
const trafRx = [], trafTx = [];
let trafLast = null;

function fmtRate(bps) {
  if (bps >= 1048576) return `${(bps / 1048576).toFixed(1).replace(".", ",")} МБ/с`;
  if (bps >= 1024) return `${Math.round(bps / 1024)} КБ/с`;
  return `${Math.round(bps)} Б/с`;
}

/* Плавная линия через точки (кривые Безье по средним точкам). */
function smoothPath(pts) {
  if (!pts.length) return "";
  let d = `M${pts[0][0].toFixed(1)} ${pts[0][1].toFixed(1)}`;
  for (let i = 1; i < pts.length; i++) {
    const [x0, y0] = pts[i - 1], [x1, y1] = pts[i];
    const mx = (x0 + x1) / 2;
    d += ` C${mx.toFixed(1)} ${y0.toFixed(1)} ${mx.toFixed(1)} ${y1.toFixed(1)} ${x1.toFixed(1)} ${y1.toFixed(1)}`;
  }
  return d;
}

function drawTraffic() {
  const W = 600, H = 140, top = 12;
  // Сглаживание для спокойной линии: трафик рывками, а график не должен дёргаться.
  const ema = (arr) => { let v = arr[0] || 0; return arr.map((x) => (v = v + (x - v) * 0.35)); };
  const sRx = ema(trafRx), sTx = ema(trafTx);
  const max = Math.max(64 * 1024, ...sRx, ...sTx) * 1.15;
  const toPts = (arr) => arr.map((v, i) => [W - (arr.length - 1 - i) * (W / (TRAFFIC_POINTS - 1)), H - (v / max) * (H - top)]);
  const rx = toPts(sRx), tx = toPts(sTx);
  const rxPath = smoothPath(rx);
  $("#trafRxLine").setAttribute("d", rxPath);
  $("#trafTxLine").setAttribute("d", smoothPath(tx));
  $("#trafFill").setAttribute("d", rx.length ? `${rxPath} L${W} ${H} L${rx[0][0].toFixed(1)} ${H} Z` : "");
  if (trafHoverIdx == null) {
    $("#trafRx").textContent = trafRx.length ? fmtRate(trafRx[trafRx.length - 1]) : "—";
    $("#trafTx").textContent = trafTx.length ? fmtRate(trafTx[trafTx.length - 1]) : "—";
  }
  const peakEl = $("#trafPeak");
  if (peakEl) {
    const peak = trafRx.length ? Math.max(...trafRx) : 0;
    peakEl.textContent = peak > 0 ? `пик ${fmtRate(peak)} · ` : "";
  }
}

let trafHoverIdx = null;
$("#trafChart")?.addEventListener("mousemove", (ev) => {
  if (trafRx.length < 2) return;
  const rect = ev.currentTarget.getBoundingClientRect();
  const ratio = Math.max(0, Math.min(1, (ev.clientX - rect.left) / Math.max(1, rect.width)));
  const startSlot = TRAFFIC_POINTS - trafRx.length;
  const slot = Math.round(ratio * (TRAFFIC_POINTS - 1));
  const idx = slot - startSlot;
  if (idx < 0 || idx >= trafRx.length) {
    $("#trafCursor").setAttribute("hidden", "");
    trafHoverIdx = null;
    return;
  }
  trafHoverIdx = idx;
  const x = ((startSlot + idx) / (TRAFFIC_POINTS - 1)) * 600;
  const cur = $("#trafCursor");
  cur.setAttribute("x1", x.toFixed(1));
  cur.setAttribute("x2", x.toFixed(1));
  cur.removeAttribute("hidden");
  $("#trafRx").textContent = fmtRate(trafRx[idx]);
  $("#trafTx").textContent = fmtRate(trafTx[idx]);
});
$("#trafChart")?.addEventListener("mouseleave", () => {
  trafHoverIdx = null;
  $("#trafCursor")?.setAttribute("hidden", "");
  $("#trafRx").textContent = trafRx.length ? fmtRate(trafRx[trafRx.length - 1]) : "—";
  $("#trafTx").textContent = trafTx.length ? fmtRate(trafTx[trafTx.length - 1]) : "—";
});

async function sampleTraffic() {
  let t;
  try { t = await invoke("net_traffic"); } catch { return; }
  const now = performance.now();
  if (trafLast && now > trafLast.at) {
    const sec = (now - trafLast.at) / 1000;
    // Пропуск после сна или скрытого окна: не рисуем один огромный всплеск.
    if (sec < 10) {
      trafRx.push(Math.max(0, (t.rx - trafLast.rx) / sec));
      trafTx.push(Math.max(0, (t.tx - trafLast.tx) / sec));
      if (trafRx.length > TRAFFIC_POINTS) { trafRx.shift(); trafTx.shift(); }
      drawTraffic();
    }
  }
  trafLast = { rx: t.rx, tx: t.tx, at: now };
}
everyWhileVisible(2000, sampleTraffic);
onVisible(() => { trafLast = null; });

/* ===================================================================== мастер первого запуска */
const WIZ_CHOICES = [
  { id: "youtube", name: "YouTube", icon: "play", desc: "Сайт, видео и превью" },
  { id: "discord", name: "Discord", icon: "chat", desc: "Сайт, приложение и голосовые каналы" },
  { id: "telegram", name: "Telegram", icon: "send", desc: "Приложение Telegram Desktop" },
  { id: "meta", name: "Instagram и Facebook", icon: "camera", desc: "Instagram, Facebook, WhatsApp" },
  { id: "hosting", name: "Другие сайты и игры", icon: "server", desc: "Грузятся бесконечно или обрываются" },
];
let wizPicked = new Set(["youtube", "discord"]);
const wizardOpen = () => !$("#wizard").hidden;

function wizStep(n) { $$(".wizard-step").forEach((el) => { el.hidden = el.dataset.step !== String(n); }); }

let wizardTrigger;
function openWizard() {
  wizardTrigger = document.activeElement;
  const s = state.settings;
  wizPicked = new Set(WIZ_CHOICES.map((c) => c.id).filter((id) =>
    id === "telegram" ? s.tg_proxy : ["youtube", "discord"].includes(id) ? s[id] : (s.packs || []).includes(id)));
  if (!wizPicked.size) wizPicked = new Set(["youtube", "discord"]);
  $("#wizChoices").innerHTML = WIZ_CHOICES.map((c) => `
    <button class="pack ${wizPicked.has(c.id) ? "on" : ""}" data-id="${c.id}">
      <div class="pack-top"><span class="pack-ico">${icon(c.icon)}</span><span class="pack-check">${icon("tick")}</span></div>
      <div class="pack-name">${esc(c.name)}</div>
      <div class="pack-desc">${esc(c.desc)}</div>
    </button>`).join("");
  $$("#wizChoices .pack").forEach((b) => b.addEventListener("click", () => {
    wizPicked.has(b.dataset.id) ? wizPicked.delete(b.dataset.id) : wizPicked.add(b.dataset.id);
    b.classList.toggle("on");
    $("#wizNext").disabled = !wizPicked.size;
  }));
  $("#wizNext").disabled = !wizPicked.size;
  renderWizOthers();
  wizStep(1);
  $("#wizard").hidden = false;
  $(".window").inert = true;
  $("#wizChoices button")?.focus();
}
function renderWizOthers() {
  const el = $("#wizOthers");
  const products = [...new Set(others.map((o) => o.product))];
  const sites = others.reduce((n, o) => n + o.import_user + o.import_exclude, 0);
  el.hidden = !products.length;
  if (!products.length) return;
  el.innerHTML = `${icon("info")}<div>У вас установлен ${esc(products.join(", "))}. Zapret2 отключит его (вернуть можно в Настройках)${sites ? ` и перенесёт ваши сайты: ${sites}` : ""}.</div>`;
}
function closeWizard() {
  $("#wizard").hidden = true;
  $(".window").inert = false;
  wizardTrigger?.focus();
  hideOnboarding();
  refresh();
}

/* Сводка быстрой проверки: строки «YouTube · 3/3». */
function wizSummary(r) {
  const by = {};
  for (const c of r.checks) (by[c.service] ||= []).push(c);
  const items = Object.entries(by).map(([svc, list]) => {
    const ok = list.filter((c) => c.ok).length;
    const cls = ok === list.length ? "good" : ok ? "mid" : "bad";
    return { ok: cls !== "bad", good: cls === "good", html: statusItem(SERVICE_NAMES[svc] || packs.find((p) => p.id === svc)?.name || svc, cls, cls === "bad" ? "не открывается" : `${ok}/${list.length}`) };
  });
  return { allOk: items.every((i) => i.ok), allGood: items.every((i) => i.good), html: items.map((i) => i.html).join("") };
}

async function runWizard() {
  wizStep(2);
  $("#wizard").focus();
  const work = (title, sub, pct) => { $("#wizWorkTitle").textContent = title; $("#wizWorkSub").textContent = sub; if (pct != null) $("#wizBar").style.width = `${pct}%`; };
  work("Применяем настройки…", "", 5);
  const yt = wizPicked.has("youtube"), dc = wizPicked.has("discord");
  const packIds = WIZ_CHOICES.map((c) => c.id).filter((id) => !["youtube", "discord", "telegram"].includes(id));
  const keepPacks = (state.settings.packs || []).filter((id) => !packIds.includes(id));
  const patch = {
    youtube: yt, discord: dc, discord_voice: dc,
    packs: [...keepPacks, ...packIds.filter((id) => wizPicked.has(id))],
    tg_proxy: wizPicked.has("telegram"),
  };
  // Только Telegram: обход не нужен, хватит прокси.
  const needEngine = yt || dc || patch.packs.length > 0 || state.settings.custom;
  let shared = false;
  try {
    if (!others.length) await loadOthers();
    // Другая программа обхода: переносим её сайты и отключаем, иначе два обхода помешают друг другу.
    if (others.length && needEngine) {
      if (others.some((o) => o.import_user + o.import_exclude > 0)) { try { await invoke("import_other_lists"); } catch {} }
      if (others.some((o) => o.running || o.autostart)) { try { await invoke("kill_conflicts"); } catch {} }
      others = [];
    }
    if (!(await saveSettings(patch, { quiet: true }))) throw new Error("Не удалось сохранить настройки");
    if (needEngine) {
      // Рекомендация для провайдера: пробуем её первой.
      work("Определяем провайдера…", "", 12);
      try { isp = isp || await invoke("get_isp"); } catch {}
      if (isp?.hint) {
        work("Пробуем стратегию для вашего провайдера…", isp.hint.name, 20);
        await saveSettings({ strategy: isp.hint.strategy, youtube_strategy: isp.hint.youtube_strategy || "" }, { quiet: true });
      }
      if (!state.status.running) await invoke("start_engine");
      let check = await invoke("quick_check");
      if (!wizSummary(check).allOk) {
        work("Подбираем стратегию…", "Каждая стратегия проверяется по очереди", 25);
        report = null;
        await runTest(null, { throwOnErr: true });
        if (report && (report.best || report.best_youtube)) {
          const p = {};
          if (report.best) p.strategy = report.best;
          if (report.best_youtube) p.youtube_strategy = report.best_youtube === (p.strategy || state.settings.strategy) ? "" : report.best_youtube;
          if (report.recommend_quic_off) p.quic = false;
          await saveSettings(p, { quiet: true });
          shared = true;
        }
        if (!state.status.running) await invoke("start_engine");
        work("Проверяем результат…", "", 100);
        check = await invoke("quick_check");
      }
      const sum = wizSummary(check);
      $("#wizResult").innerHTML = sum.html;
      $("#wizDoneTitle").textContent = sum.allGood ? "Готово, всё открывается" : sum.allOk ? "Готово" : "Готово, но не всё открывается";
      $("#wizDoneSub").textContent = sum.allOk ? "Обход включён и будет запускаться вместе с программой."
        : "Попробуйте выключить QUIC на странице «Стратегии» или добавить проблемные сайты в «Мои сайты».";
    } else {
      $("#wizResult").innerHTML = "";
      $("#wizDoneTitle").textContent = "Готово";
      $("#wizDoneSub").textContent = "";
    }
  } catch (e) {
    $("#wizResult").innerHTML = "";
    $("#wizDoneTitle").textContent = "Не получилось";
    $("#wizDoneSub").textContent = errText(e);
  }
  await refresh();
  const tg = wizPicked.has("telegram");
  $("#wizTg").hidden = !tg || !state.tg_proxy?.running;
  if (tg && state.tg_proxy?.running) $("#wizDoneSub").textContent += ($("#wizDoneSub").textContent ? " " : "") + "Для Telegram нажмите «Подключить в Telegram» и подтвердите в приложении.";
  $("#wizShare").hidden = !shared;
  wizStep(3);
  $("#wizDone").focus();
}

$("#wizNext").addEventListener("click", runWizard);
$("#wizSkip").addEventListener("click", closeWizard);
$("#wizDone").addEventListener("click", closeWizard);
$("#wizTg").addEventListener("click", () => $("#tgOpen").click());
$("#wizShare").addEventListener("click", async () => { try { await invoke("share_isp_result"); } catch (e) { toast(errText(e), "err"); } });
$("#openWizard").addEventListener("click", openWizard);

/* ===================================================================== WARP */
let warpPacks = [];
async function loadWarpPacks() {
  try { warpPacks = await invoke("get_warp_packs"); } catch { warpPacks = []; }
  renderWarp();
}
async function loadRunningApps() {
  const sel = $("#runningApps");
  if (!sel) return;
  try {
    const apps = await invoke("get_running_apps");
    sel.innerHTML = `<option value="">Из запущенных…</option>` + apps.map((a) => `<option value="${esc(a)}" data-no-i18n>${esc(a)}</option>`).join("");
  } catch {}
}
function fmtBytes(n) {
  return n >= 1073741824 ? `${(n / 1073741824).toFixed(1)} ГБ` : n >= 1048576 ? `${(n / 1048576).toFixed(1)} МБ` : `${Math.round(n / 1024)} КБ`;
}
/* Как WARP скрыт от провайдера (подбирается автоматически). */
const WARP_MASK = { junk: "случайные пакеты", dns: "маскировка под DNS", quic: "маскировка под QUIC", plain: "без маскировки" };
function renderWarp() {
  if (!state || !state.warp) return;
  const w = state.warp, s = state.settings, on = !!s.warp;
  const failed = on && !w.running && w.last_error;
  const connecting = on && !w.running && !w.last_error;
  const exes = (s.warp_exes || []).length;
  const exesMeta = exes ? `, ${exes} ${plural(exes, "программа", "программы", "программ")}` : "";
  $("#warpCard .setting").classList.toggle("checked", on);
  $("#warpCard").classList.toggle("on", on && w.running);
  $("#cardWarp")?.classList.toggle("on-warp", on && w.connected);
  $("#warpActions").hidden = !on;
  $("#warpCheck").hidden = !w.running;
  $("#warpRetry").hidden = !failed;
  $("#warpRepick").hidden = !(w.running || failed);
  $("#warpHint").textContent = failed ? w.last_error
    : w.running ? `Получено ${fmtBytes(w.rx)}, отправлено ${fmtBytes(w.tx)}${w.mask ? ` · ${WARP_MASK[w.mask] || w.mask}` : ""}${state.status.running ? " · через обход" : ""}`
    : "Подбираем способ подключения…";
  $("#warpHint").classList.toggle("err", !!failed);
  $("#warpDesc").textContent = !on ? "Выключен"
    : failed ? "Не подключён" : connecting ? "Подключение…"
    : w.connected ? `Подключён через ${w.endpoint} · ${w.domains} ${plural(w.domains, "сайт", "сайта", "сайтов")}${exesMeta}${w.apps ? " · браузеры и программы" : ""}` : "Переподключение…";
  $("#warpHomeDesc").textContent = !on ? "Туннель для заблокированных сайтов"
    : failed ? "Ошибка, подробнее в разделе WARP" : w.connected ? "Подключён" : "Подключение…";

  const enabled = new Set(s.warp_packs || []);
  const box = $("#warpPacks");
  // Готовых наборов может не быть: тогда только свои сайты.
  box.hidden = $("#warpPacksTitle").hidden = !warpPacks.length;
  const html = warpPacks.map((p) => `
    <button class="pack ${enabled.has(p.id) ? "on" : ""}" data-id="${esc(p.id)}" title="${esc(p.description)}">
      <div class="pack-top"><span class="pack-ico">${icon(p.icon || "globe")}</span><span class="pack-check">${icon("tick")}</span></div>
      <div class="pack-name">${esc(p.name)}</div>
      <div class="pack-desc">${esc(p.description)}</div>
      <div class="pack-count">${p.domains.length} ${plural(p.domains.length, "сайт", "сайта", "сайтов")}</div>
    </button>`).join("");
  if (box.dataset.html !== html) {
    box.innerHTML = html;
    box.dataset.html = html;
    $$(".pack", box).forEach((b) => b.addEventListener("click", () => {
      const set = new Set(state.settings.warp_packs || []);
      set.has(b.dataset.id) ? set.delete(b.dataset.id) : set.add(b.dataset.id);
      state.settings.warp_packs = [...set];
      saveSettings({ warp_packs: state.settings.warp_packs }, { quiet: true });
    }));
  }
  const ta = $("#warpCustom");
  if (document.activeElement !== ta && !ta.dataset.dirty) ta.value = (s.warp_custom || []).join("\n");
  updateWarpCustomCount();
  const exeTa = $("#warpExes");
  if (exeTa && document.activeElement !== exeTa && !exeTa.dataset.dirty) exeTa.value = (s.warp_exes || []).join("\n");
  updateWarpExesCount();
  if (document.activeElement !== $("#warpPort")) $("#warpPort").value = s.warp_port || 40080;
  if ($("#warpLicense") && document.activeElement !== $("#warpLicense")) $("#warpLicense").value = s.warp_license || "";
}
function updateWarpCustomCount() {
  const ta = $("#warpCustom");
  const n = countDomains(ta.value);
  $("#warpCustomCount").textContent = `${n} ${plural(n, "сайт", "сайта", "сайтов")}${ta.dataset.dirty ? " · есть несохранённые изменения" : ""}`;
}
function updateWarpExesCount() {
  const ta = $("#warpExes");
  if (!ta) return;
  const n = countDomains(ta.value);
  $("#warpExesCount").textContent = `${n} ${plural(n, "программа", "программы", "программ")}${ta.dataset.dirty ? " · есть несохранённые изменения" : ""}`;
}
$("#warpCustom").addEventListener("input", (e) => { e.target.dataset.dirty = "1"; updateWarpCustomCount(); });
$("#warpCustomSave").addEventListener("click", async () => {
  const list = $("#warpCustom").value.split(/\r?\n/).map((x) => x.trim()).filter(Boolean);
  if (!(await saveSettings({ warp_custom: list }, { quiet: true }))) return;
  delete $("#warpCustom").dataset.dirty;
  $("#warpCustom").value = (state.settings.warp_custom || []).join("\n");
  updateWarpCustomCount();
  toast("Сайты для WARP сохранены");
});
$("#addWarpSite").addEventListener("submit", async (e) => {
  e.preventDefault();
  const input = $("#addWarpSite input");
  const val = input.value.trim();
  if (!val) return;
  if ($("#warpCustom").dataset.dirty && !confirm(I18N.t("Есть несохранённые изменения. Отбросить их?"))) return;
  const btn = $("#addWarpSite button");
  btn.disabled = true;
  try {
    const msg = await invoke("add_warp_domain", { input: val });
    toast(msg);
    input.value = "";
    delete $("#warpCustom").dataset.dirty;
    await refresh();
  } catch (err) {
    toast(errText(err), "err");
  } finally {
    btn.disabled = false;
  }
});
$("#warpExes")?.addEventListener("input", (e) => { e.target.dataset.dirty = "1"; updateWarpExesCount(); });
$("#warpExesSave")?.addEventListener("click", async () => {
  const list = $("#warpExes").value.split(/\r?\n/).map((x) => x.trim()).filter(Boolean);
  if (!(await saveSettings({ warp_exes: list }, { quiet: true }))) return;
  delete $("#warpExes").dataset.dirty;
  $("#warpExes").value = (state.settings.warp_exes || []).join("\n");
  updateWarpExesCount();
  toast("Программы для WARP сохранены");
});
$("#runningApps")?.addEventListener("focus", loadRunningApps);
$("#runningApps")?.addEventListener("change", (e) => {
  const v = e.target.value;
  if (!v) return;
  $("#warpExeInput").value = v;
  e.target.value = "";
  $("#addWarpExe")?.requestSubmit();
});
$("#addWarpExe")?.addEventListener("submit", async (e) => {
  e.preventDefault();
  const input = $("#warpExeInput");
  const val = input.value.trim();
  if (!val) return;
  if ($("#warpExes")?.dataset.dirty && !confirm(I18N.t("Есть несохранённые изменения. Отбросить их?"))) return;
  const btn = $("#addWarpExe button");
  btn.disabled = true;
  try {
    const msg = await invoke("add_warp_exe", { input: val });
    toast(msg);
    input.value = "";
    delete $("#warpExes").dataset.dirty;
    await refresh();
  } catch (err) {
    toast(errText(err), "err");
  } finally {
    btn.disabled = false;
  }
});
$("#saveWarpPort").addEventListener("click", async () => {
  const port = parseInt($("#warpPort").value, 10);
  if (!(port >= 1024 && port <= 65535)) { toast("Порт должен быть числом от 1024 до 65535", "err"); return; }
  if (await saveSettings({ warp_port: port }, { quiet: true })) toast(`Порт сохранён: ${port}`);
});
$("#saveWarpLicense")?.addEventListener("click", async () => {
  const lic = $("#warpLicense").value.trim();
  const btn = $("#saveWarpLicense");
  btn.disabled = true;
  try {
    if (await saveSettings({ warp_license: lic }, { quiet: true })) {
      toast(lic ? "Ключ WARP+ применён" : "Ключ WARP+ очищен");
    }
  } finally {
    btn.disabled = false;
  }
});
$("#resetWarpAccount")?.addEventListener("click", async () => {
  if (!confirm(I18N.t("Перевыпустить аккаунт WARP? Текущий ключ WireGuard будет заменён новым бесплатным ключом."))) return;
  const btn = $("#resetWarpAccount");
  btn.disabled = true;
  try {
    if (state.settings.warp_license) await saveSettings({ warp_license: "" }, { quiet: true });
    toast(await invoke("warp_reset_account"));
    await refresh();
  } catch (e) {
    toast(errText(e), "err", 9000);
  } finally {
    btn.disabled = false;
  }
});
$("#warpCheck").addEventListener("click", async () => {
  const btn = $("#warpCheck");
  btn.disabled = true;
  try {
    const t = await invoke("warp_check");
    $("#warpHint").textContent = t.warp ? `Работает: ваш адрес через WARP ${t.ip}, страна ${t.loc}` : `Ответ получен, но WARP не активен (${t.ip})`;
  } catch (e) { toast(errText(e), "err"); }
  btn.disabled = false;
});
$("#warpRepick").addEventListener("click", async () => {
  const btn = $("#warpRepick");
  btn.disabled = true;
  $("#warpHint").textContent = "Подбираем способ подключения…";
  try { await invoke("warp_repick"); toast("Способ подключения к WARP подобран заново"); } catch (e) { toast(errText(e), "err", 9000); }
  btn.disabled = false;
  refresh();
});
$("#warpRetry").addEventListener("click", async () => {
  $("#warpRetry").disabled = true;
  try { await invoke("warp_start"); } catch (e) { toast(errText(e), "err", 9000); }
  $("#warpRetry").disabled = false;
  refresh();
});
listen("warp-state", () => { if (!busy) refresh(); });

/* ===================================================================== диагностика */
const DIAG_ACTIONS = {
  start_engine: "Включить обход",
  strategies: "Подобрать стратегию",
  warp: "Открыть WARP",
  kill_conflicts: "Отключить",
  enable_doh: "Включить защиту DNS",
  repair_windivert: "Починить WinDivert",
};
let diagReport = [];
$("#diagRun").addEventListener("click", async () => {
  const btn = $("#diagRun");
  btn.disabled = true;
  btn.lastChild.textContent = "Проверяем…";
  $("#diagList").hidden = false;
  $("#diagList").innerHTML = `<div class="diag-row"><span class="dot" style="animation:blink 1s infinite"></span><div class="setting-desc">Идёт проверка…</div></div>`;
  try {
    diagReport = await invoke("run_diagnostics");
    $("#diagList").innerHTML = diagReport.map((d) => {
      const actBtn = d.action && DIAG_ACTIONS[d.action]
        ? `<button class="btn small" data-diag-act="${esc(d.action)}">${esc(DIAG_ACTIONS[d.action])}</button>`
        : "";
      return `<div class="diag-row ${d.status}"><span class="dot"></span><div>
        <div class="setting-title">${esc(d.title)}</div>
        <div class="setting-desc">${esc(d.detail)}</div>
        ${d.advice ? `<div class="diag-advice">${esc(d.advice)}</div>` : ""}
      </div>${actBtn}</div>`;
    }).join("");
    $$("[data-diag-act]", $("#diagList")).forEach((b) => b.addEventListener("click", async () => {
      const act = b.dataset.diagAct;
      if (act === "start_engine") { goto("home"); if (!state.status.running) togglePower(); }
      else if (act === "strategies") { if (!state.settings.expert) await saveSettings({ expert: true }, { quiet: true }); goto("strategies"); runTest(); }
      else if (act === "warp") goto("warp");
      else if (act === "kill_conflicts") { await killConflicts(); $("#diagRun").click(); }
      else if (act === "enable_doh") { if (await saveSettings({ dns_doh: true }, { quiet: true })) { toast("Защита DNS (DoH) включена"); $("#diagRun").click(); } }
      else if (act === "repair_windivert") {
        try { const msg = await invoke("repair_windivert"); toast(msg); }
        catch (e) { toast(errText(e), "err"); }
        $("#diagRun").click();
      }
    }));
    $("#diagCopy").hidden = false;
  } catch (e) {
    $("#diagList").innerHTML = "";
    toast(errText(e), "err");
  } finally {
    btn.disabled = false;
    btn.lastChild.textContent = "Проверить снова";
  }
});
$("#diagCopy").addEventListener("click", () => {
  const mark = { good: "OK", warn: "!", bad: "X", info: "-" };
  const text = [`Zapret2 GUI ${state?.app_version || ""}, zapret2 ${state?.engine_version || "-"}`,
    ...diagReport.map((d) => `[${mark[d.status]}] ${I18N.t(d.title)}: ${I18N.t(d.detail)}${d.advice ? ` (${I18N.t(d.advice)})` : ""}`)].join(String.fromCharCode(10));
  navigator.clipboard.writeText(text).then(() => toast("Отчёт скопирован"));
});

/* ===================================================================== провайдер */
let isp = null;
async function loadIsp() {
  if (isp) return renderIsp();
  try { isp = await invoke("get_isp"); } catch { return; }
  renderIsp();
}
function renderIsp() {
  const el = $("#ispLine");
  if (!isp || !state) return;
  const h = isp.hint;
  const s = state.settings;
  const name = h?.name || isp.isp.name || "неизвестен";
  const hintName = h && strategies.find((x) => x.id === h.strategy)?.name;
  const applied = h && s.strategy === h.strategy && (s.youtube_strategy || "") === (h.youtube_strategy || "");
  el.innerHTML = `${icon("globe")}<span>Провайдер: <b>${esc(name)}</b> · AS${isp.isp.asn}</span>`
    + (hintName && !applied ? `<span class="isp-hint">Для него обычно работает «${esc(hintName)}»</span><button class="btn small" id="applyIsp">Применить</button>` : "")
    + (hintName && applied ? `<span class="isp-hint">Выбрана рекомендуемая стратегия</span>` : "");
  el.hidden = false;
  const tbNet = $("#titlebarNet");
  if (tbNet) {
    tbNet.innerHTML = `${icon("globe")}<span data-no-i18n>${esc(name)}${isp.isp.asn ? ` · AS${isp.isp.asn}` : ""}</span>`;
    tbNet.hidden = false;
  }
  $("#applyIsp")?.addEventListener("click", async () => {
    if (!(await saveSettings({ strategy: h.strategy, youtube_strategy: h.youtube_strategy || "" }, { quiet: true }))) return;
    toast("Применена стратегия для вашего провайдера");
    renderStrategies(); loadCommandLine(); renderIsp();
  });
}

/* Простой режим: скрываем экспертные разделы в меню, но не выкидываем пользователя
   с уже открытой страницы стратегий/журнала или просмотра состава набора. */
function applyMode(s) {
  const simple = !s.expert;
  const turnedSimple = prevExpert === true && simple;
  prevExpert = !!s.expert;
  document.body.classList.toggle("simple", simple);
  if (turnedSimple) {
    const open = $(".nav-item.active");
    if (open?.classList.contains("expert-only") && !testing) goto("home");
    if (currentList !== "user" && !currentList.startsWith("pack:") && $("#page-lists").classList.contains("active")) loadList("user");
  }
}

/* История стратегий в текущей сети: можно вернуть прежнюю. */
let netHistory = null;
const NET_SOURCE = { test: "подбор", manual: "выбрана вручную", rollback: "возврат после переподбора", restore: "возвращена из истории", initial: "была при первом входе в сеть" };
async function loadNetHistory() {
  try { netHistory = await invoke("get_network_history"); } catch { netHistory = null; }
  renderNetHistory();
}
function renderNetHistory() {
  const el = $("#netHistory");
  const h = netHistory?.history || [];
  if (!el || !state || h.length < 2) { if (el) el.hidden = true; return; }
  const s = state.settings;
  const name = (id) => strategies.find((x) => x.id === id)?.name || id;
  const when = (t) => new Date(t * 1000).toLocaleString(I18N.locale, { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });
  const isCurrent = (e) => e.strategy === s.strategy && (e.youtube_strategy || "") === (s.youtube_strategy || "") && e.quic === s.quic;
  el.innerHTML = `<div class="net-title">История стратегий в этой сети</div>` + h.slice(0, 5).map((e) => `
    <div class="net-row">
      <div class="net-main"><b>${esc(name(e.strategy))}</b>${e.youtube_strategy ? `<span> · YouTube: </span><span>${esc(name(e.youtube_strategy))}</span>` : ""}${e.quic ? "" : `<span> · без QUIC</span>`}
        <div class="net-meta"><span>${esc(NET_SOURCE[e.source] || e.source)}</span><span> · ${esc(when(e.at))}</span></div></div>
      ${isCurrent(e) ? `<span class="badge">сейчас</span>` : `<button class="btn small" data-restore="${e.at}">Вернуть</button>`}
    </div>`).join("");
  el.hidden = false;
  $$("[data-restore]", el).forEach((b) => b.addEventListener("click", async () => {
    b.disabled = true;
    try { await invoke("restore_strategy", { at: Number(b.dataset.restore) }); toast("Стратегия возвращена"); await refresh(); renderStrategies(); loadCommandLine(); }
    catch (e) { toast(errText(e), "err"); b.disabled = false; }
  }));
}
listen("networks-changed", () => loadNetHistory());
loadOthers();
listen("isp-changed", () => { isp = null; loadIsp(); loadNetHistory(); });
listen("notice", ({ payload }) => toast(payload, "info", 9000));

$("#testBtn").addEventListener("click", () => runTest());
$("#cancelTestBtn").addEventListener("click", () => invoke("cancel_strategy_test"));
listen("start-test", () => { goto("strategies"); runTest(); });

listen("test-progress", ({ payload: p }) => {
  if (wizardOpen()) {
    $("#wizBar").style.width = `${Math.round((Math.min(p.index, p.total) / p.total) * 100)}%`;
    if (p.current) $("#wizWorkSub").textContent = `Проверяем: ${p.current}`;
  }
  if (!testRows.length) return;
  if (p.result) {
    const row = testRows.find((r) => r.id === p.result.id);
    if (row) row.result = p.result;
  }
  $("#testCount").textContent = `${Math.min(p.index, p.total)} / ${p.total}`;
  $("#testBar").style.width = `${Math.round((Math.min(p.index, p.total) / p.total) * 100)}%`;
  renderTestRows(p.result || p.index >= testRows.length ? -1 : p.index);
});

/* ===================================================================== lists */
const LIST_INFO = {
  user: { hint: "Сайты, к которым применяется обход, когда включён сервис «Мои сайты».", editable: true },
  exclude: { hint: "К этим сайтам обход не применяется никогда. Особенно важно в режиме «Все сайты».", editable: true },
  auto: { hint: "Сайты, найденные автоматически в режиме «Список + авто»: после нескольких неудачных подключений домен добавляется сюда.", editable: true, clear: true },
  youtube: { hint: "Встроенный список, обновляется автоматически с GitHub. Свои сайты добавляйте в «Мои сайты».", editable: false },
  discord: { hint: "Встроенный список, обновляется автоматически с GitHub. Свои сайты добавляйте в «Мои сайты».", editable: false },
};
let currentList = "user";
let listDirty = false;
let listRequest = 0;
const drafts = new Map();
const savingLists = new Set();
let listBase = "";
function rememberDraft() {
  const editor = $("#listEditor");
  listDirty = true;
  drafts.set(currentList, { text: editor.value, base: listBase, cursor: editor.selectionStart });
  updateListCount();
}

function countDomains(text) {
  return text.split(/\r?\n/).map((l) => l.trim()).filter((l) => l && !l.startsWith("#")).length;
}
function updateListCount() {
  const n = countDomains($("#listEditor").value);
  $("#listCount").textContent = `${n} ${plural(n, "домен", "домена", "доменов")}${listDirty ? " · есть несохранённые изменения" : ""}`;
}

async function loadList(name) {
  const request = ++listRequest;
  const editor = $("#listEditor");
  const draft = drafts.get(name);
  currentList = name;
  listDirty = !!draft;
  $$("#listTabs .tab").forEach((t) => t.classList.toggle("active", t.dataset.list === name));
  const isPack = name.startsWith("pack:");
  const packObj = isPack ? packs.find((p) => p.id === name.slice(5)) : null;
  const info = isPack
    ? { hint: `Набор «${packObj?.name || name.slice(5)}»: встроенный список, обновляется с GitHub.`, editable: false }
    : LIST_INFO[name] || LIST_INFO.user;
  $("#listHint").textContent = info.hint;
  $("#listBackToUser").hidden = !isPack;
  $("#listSave").hidden = !info.editable;
  $("#listReload").hidden = !info.editable;
  $("#listClear").hidden = !info.clear;
  editor.readOnly = true;
  editor.value = "";
  $("#listCount").textContent = "";
  $("#listSave").disabled = $("#listClear").disabled = true;
  $("#listReload").disabled = savingLists.has(name);
  try {
    const value = draft ? draft.text : await invoke("read_list", { name });
    if (request !== listRequest) return;
    listBase = draft ? draft.base : value;
    editor.value = value;
    if (draft) editor.setSelectionRange(draft.cursor, draft.cursor);
    editor.readOnly = !info.editable || savingLists.has(name);
    $("#listSave").disabled = $("#listClear").disabled = editor.readOnly;
    updateListCount();
  } catch (e) {
    if (request === listRequest) toast(errText(e), "err");
  }
}

$("#listReload").addEventListener("click", () => {
  if (listDirty && !confirm(I18N.t("Есть несохранённые изменения. Отбросить их?"))) return;
  drafts.delete(currentList);
  loadList(currentList);
});
$("#listBackToUser").addEventListener("click", () => loadList("user"));
$$("#listTabs .tab").forEach((t) => t.addEventListener("click", () => loadList(t.dataset.list)));
$("#listEditor").addEventListener("input", rememberDraft);
$("#listSave").addEventListener("click", async () => {
  const name = currentList;
  const editor = $("#listEditor");
  if (editor.readOnly || savingLists.has(name)) return;
  savingLists.add(name);
  editor.readOnly = true;
  $("#listSave").disabled = $("#listClear").disabled = $("#listReload").disabled = true;
  try {
    const saved = await invoke("write_list", { name, content: editor.value, base: listBase });
    drafts.delete(name);
    if (currentList === name) {
      ++listRequest;
      listDirty = false;
      listBase = editor.value = saved;
      updateListCount();
    }
    toast("Список сохранён");
    refresh();
  } catch (e) { toast(errText(e), "err"); }
  finally {
    savingLists.delete(name);
    if (currentList === name) {
      editor.readOnly = false;
      $("#listSave").disabled = $("#listClear").disabled = $("#listReload").disabled = false;
    }
  }
});
$("#listClear").addEventListener("click", async () => {
  if (!confirm(I18N.t("Очистить автоматически найденные сайты?"))) return;
  $("#listEditor").value = "";
  rememberDraft();
  $("#listSave").click();
});
$("#openListsDir").addEventListener("click", () => invoke("open_folder", { which: "lists" }));

/* ===================================================================== logs */
const MAX_LOG_LINES = 3000;
let logSourceFilter = "all";
let logQuery = "";

function classifyLog(text) {
  const low = text.toLowerCase();
  const isErr = low.includes("error") || low.includes("ошибк") || low.includes("fail") || low.includes("не удал");
  const src = text.startsWith("[app]") ? "app" : text.startsWith("[warp]") ? "warp" : text.startsWith("[tg]") ? "tg" : "winws";
  return { src, isErr };
}

function matchesLogFilter(el) {
  if (logSourceFilter === "err" && el.dataset.err !== "1") return false;
  if (logSourceFilter !== "all" && logSourceFilter !== "err" && el.dataset.src !== logSourceFilter) return false;
  if (logQuery && !el.textContent.toLowerCase().includes(logQuery)) return false;
  return true;
}

function applyLogFilters() {
  $$("#log > div").forEach((el) => { el.hidden = !matchesLogFilter(el); });
  if ($("#autoScroll").checked) scrollLog();
}

function logLine(text, withTime = true) {
  const log = $("#log");
  const div = document.createElement("div");
  const { src, isErr } = classifyLog(text);
  div.dataset.src = src;
  if (isErr) div.dataset.err = "1";
  if (isErr) div.className = "l-err";
  else if (src === "app") div.className = "l-app";
  else if (src === "warp") div.className = "l-warp";
  else if (src === "tg") div.className = "l-tg";
  const t = withTime ? `<span class="t">${new Date().toLocaleTimeString(I18N.locale)}</span> ` : "";
  div.innerHTML = t + esc(text);
  div.hidden = !matchesLogFilter(div);
  log.appendChild(div);
  while (log.childElementCount > MAX_LOG_LINES) log.firstElementChild.remove();
  if (!div.hidden && $("#autoScroll").checked) scrollLog();
}
function scrollLog() { const l = $("#log"); l.scrollTop = l.scrollHeight; }
$$("#logFilter button").forEach((b) => b.addEventListener("click", () => {
  logSourceFilter = b.dataset.filter;
  $$("#logFilter button").forEach((x) => x.classList.toggle("active", x === b));
  applyLogFilters();
}));
$("#logSearch")?.addEventListener("input", (e) => {
  logQuery = e.target.value.trim().toLowerCase();
  applyLogFilters();
});
$("#copyLogs").addEventListener("click", () => {
  const visible = $$("#log > div:not([hidden])").map((d) => d.innerText).join("\n");
  navigator.clipboard.writeText(visible).then(() => toast("Журнал скопирован"));
});
$("#clearLogs").addEventListener("click", async () => { await invoke("clear_logs"); $("#log").innerHTML = ""; });
listen("log", ({ payload }) => logLine(payload));

/* ===================================================================== updates */
function setStatus(el, text, cls = "") {
  el.textContent = text;
  el.className = `update-status ${cls}`;
}

$("#contentCheck").addEventListener("click", async () => {
  const st = $("#contentStatus");
  const btn = $("#contentCheck");
  btn.disabled = true;
  setStatus(st, "Проверяем…");
  try {
    const msg = await invoke("update_content");
    setStatus(st, msg, "good");
    await loadStrategies();
    refresh();
  } catch (e) { setStatus(st, errText(e), "bad"); }
  finally { btn.disabled = false; }
});
listen("content-updated", ({ payload }) => {
  toast(`Стратегии и списки обновлены (версия ${payload})`);
  loadStrategies();
  loadPacks();
  refresh();
});

$("#engCheck").addEventListener("click", async () => {
  const st = $("#engStatus");
  setStatus(st, "Проверяем…");
  try {
    const info = await invoke("check_engine_update");
    if (info.available) {
      setStatus(st, `Доступна версия ${info.latest} от ${new Date(info.published_at).toLocaleDateString(I18N.locale)}`, "good");
      $("#engInstall").hidden = false;
    } else {
      setStatus(st, `Установлена последняя версия (${info.latest})`);
      $("#engInstall").hidden = true;
    }
  } catch (e) { setStatus(st, errText(e), "bad"); }
});
$("#engInstall").addEventListener("click", async () => {
  const btn = $("#engInstall");
  btn.disabled = true;
  try {
    const msg = await invoke("install_engine_update");
    setStatus($("#engStatus"), msg, "good");
    btn.hidden = true;
    toast(msg);
  } catch (e) { setStatus($("#engStatus"), errText(e), "bad"); }
  finally { btn.disabled = false; refresh(); }
});
listen("engine-update-progress", ({ payload }) => setStatus($("#engStatus"), payload));
listen("engine-updated", ({ payload }) => { toast(`zapret2 обновлён до ${payload}`); refresh(); });

$("#appCheck").addEventListener("click", async () => {
  const st = $("#appStatus");
  setStatus(st, "Проверяем…");
  try {
    const info = await invoke("check_app_update");
    if (!info.configured) setStatus(st, "Источник обновлений не настроен.", "bad");
    else if (info.available) { setStatus(st, `Доступна версия ${info.latest}${info.notes ? "\n" + info.notes : ""}`, "good"); $("#appInstall").hidden = false; }
    else setStatus(st, "Установлена последняя версия");
  } catch (e) { setStatus(st, errText(e), "bad"); }
});
$("#appInstall").addEventListener("click", async () => {
  $("#appInstall").disabled = true;
  setStatus($("#appStatus"), "Загрузка обновления…");
  try { await invoke("install_app_update"); }
  catch (e) { setStatus($("#appStatus"), errText(e), "bad"); $("#appInstall").disabled = false; }
});
listen("app-update-progress", ({ payload: [done, total] }) => {
  setStatus($("#appStatus"), total ? `Загрузка: ${Math.round((done / total) * 100)}%` : `Загружено ${Math.round(done / 1024)} КБ`);
});
listen("app-update-available", ({ payload }) => {
  toast(`Доступна версия ${payload.latest}. Нажмите «Обновить» вверху окна.`, "info", 8000);
  setStatus($("#appStatus"), `Доступна версия ${payload.latest}`, "good");
  $("#appInstall").hidden = false;
});
$("#dohProvider")?.addEventListener("change", async () => {
  const v = $("#dohProvider").value;
  dohCustomEditing = v === "custom";
  $("#dohCustomWrap").hidden = v !== "custom";
  if (v !== "custom") {
    if (await saveSettings({ doh_provider: v }, { quiet: true })) toast("Сервер DoH обновлён");
  } else if (isValidHttpsUrl($("#dohCustomUrl").value.trim())) {
    dohCustomEditing = false;
    if (await saveSettings({ doh_provider: v, doh_custom_url: $("#dohCustomUrl").value.trim() }, { quiet: true })) toast("Сервер DoH обновлён");
  }
});
$("#saveDohCustom")?.addEventListener("click", async () => {
  const v = $("#dohCustomUrl").value.trim();
  if (!isValidHttpsUrl(v)) return toast("Адрес должен начинаться с https://", "err");
  if (await saveSettings({ doh_provider: "custom", doh_custom_url: v }, { quiet: true })) {
    dohCustomEditing = false;
    toast("Сервер DoH обновлён");
  }
});
$("#saveUpdateUrl").addEventListener("click", async () => {
  const v = $("#updateUrl").value.trim();
  if (v && !isValidHttpsUrl(v)) return toast("Адрес должен начинаться с https://", "err");
  if (await saveSettings({ app_update_url: v }, { quiet: true })) toast("Источник обновлений сохранён");
});

$("#openDataDir").addEventListener("click", () => invoke("open_folder", { which: "root" }));
$$("[data-url]").forEach((a) => a.addEventListener("click", (e) => { e.preventDefault(); invoke("open_url", { url: a.dataset.url }); }));

/* Резервная копия настроек и списков */
$("#exportBackup")?.addEventListener("click", async () => {
  try { toast(await invoke("export_backup")); }
  catch (e) { toast(errText(e), "err", 9000); }
});
$("#importBackup")?.addEventListener("click", () => $("#importBackupFile")?.click());
$("#importBackupFile")?.addEventListener("change", async (e) => {
  const file = e.target.files?.[0];
  e.target.value = "";
  if (!file) return;
  if (file.size > 5 * 1024 * 1024) { toast("Файл резервной копии повреждён или не подходит", "err"); return; }
  try {
    const json = await file.text();
    const msg = await invoke("import_backup", { json });
    toast(msg);
    delete $("#warpCustom").dataset.dirty;
    if ($("#warpExes")) delete $("#warpExes").dataset.dirty;
    ++listRequest;
    await refresh();
    await loadStrategies();
    if ($("#page-lists").classList.contains("active")) loadList(currentList);
  } catch (err) {
    toast(errText(err), "err", 9000);
  }
});

/* Горячие клавиши: Ctrl+S для сохранения, Ctrl+F для поиска в журнале, Esc для закрытия мастера */
document.addEventListener("keydown", (e) => {
  if (wizardOpen()) {
    if (e.key === "Escape" && $('[data-step="2"]').hidden) closeWizard();
    if (e.key === "Tab") {
      const buttons = $$("#wizard button:not(:disabled)").filter(b => b.getClientRects().length);
      const ix = buttons.indexOf(document.activeElement);
      if (!buttons.length || ix < 0 || (e.shiftKey ? ix === 0 : ix === buttons.length - 1)) {
        e.preventDefault();
        (buttons[e.shiftKey ? buttons.length - 1 : 0] || $("#wizard")).focus();
      }
    }
    return;
  }
  const mod = e.ctrlKey || e.metaKey;
  if (mod && e.key.toLowerCase() === "s") {
    if ($("#page-lists").classList.contains("active") && !$("#listSave").hidden) {
      e.preventDefault();
      $("#listSave").click();
    } else if ($("#page-warp").classList.contains("active")) {
      e.preventDefault();
      (document.activeElement === $("#warpExes") ? $("#warpExesSave") : $("#warpCustomSave"))?.click();
    } else if ($("#page-strategies").classList.contains("active") && state?.settings.strategy === "custom") {
      e.preventDefault();
      $("[data-save-custom]")?.click();
    }
  } else if (mod && e.key.toLowerCase() === "f" && $("#page-logs").classList.contains("active")) {
    e.preventDefault();
    $("#logSearch")?.focus();
  }
});

/* ===================================================================== events */
listen("engine-state", () => { if (!busy) refresh(); });
listen("settings-changed", ({ payload }) => {
  if (!state) return;
  const strategyChanged = state.settings.strategy !== payload.strategy;
  state.settings = payload;
  state.autostart = !!payload.autostart;
  applyAppearance(payload.theme, null, payload.animations, payload.dark_material);
  I18N.sync(payload.lang, state.platform?.lang);
  render();
  renderNetHistory();
  if (strategyChanged) loadCommandLine();
});
listen("toast", ({ payload }) => toast(payload, "err", 9000));

/* Первая загрузка zapret2 (в установщик он не входит). */
let engineDl = null;
listen("engine-download", ({ payload }) => {
  engineDl = payload;
  if (payload.stage === "done") { toast(payload.message); refresh(); }
  else render();
});

/* Сторож: сервисы перестали открываться. */
let watchdogNote = "";
listen("strategy-broken", ({ payload: b }) => {
  const names = b.services.map((s) => I18N.t(SERVICE_NAMES[s] || packs.find((p) => p.id === s)?.name || s)).join(", ");
  if (b.repicked && b.fixed) {
    watchdogNote = "";
    toast(`${names}: перестали открываться, Zapret2 подобрал новую стратегию`);
  } else {
    const text = b.repicked
      ? `<b>${esc(names)}</b> перестали открываться, и автоподбор не нашёл рабочую стратегию. Попробуйте выключить QUIC или проверить сайт вручную.`
      : `<b>${esc(names)}</b> перестали открываться: похоже, провайдер изменил блокировку.`;
    watchdogNote = `<div class="infobar warn">${icon("alert")}<div>${text}</div><button class="btn small" id="wdRepick">Подобрать заново</button><button class="btn small subtle" id="wdHide">Скрыть</button></div>`;
  }
  refresh();
  loadStrategies();
});

// Конфликтующие процессы и состояние автозапуска могут поменяться извне.
everyWhileVisible(5000, () => { if (!busy) refresh(); });
onVisible(() => { if (!busy) refresh(); });

/* ===================================================================== init */
(async function init() {
  hydrateIcons();
  const mark = $(".signal-mark");
  for (let i = 0; i < 160; i++) {
    const dot = document.createElement("i");
    const x = i % 16;
    if (Math.abs(4.5 - Math.floor(i / 16) - 2.6 * Math.sin(x * .49)) < 1.5)
      dot.className = "wave";
    mark.append(dot);
  }
  await refresh();
  await loadStrategies();
  await loadPacks();
  loadIsp();
  try { (await invoke("get_logs")).forEach((l) => logLine(l, false)); } catch {}
  sampleTraffic();
  if (state?.testing) { testing = true; render(); }
  if (TAURI && state && showOnboarding()) openWizard();
  // Демо-режим для скриншотов (только в браузере, без Tauri).
  const demo = !TAURI && new URLSearchParams(location.search);
  if (demo && demo.get("demo")) {
    hideOnboarding();
    render();
    if (demo.get("page")) goto(demo.get("page"));
    if (demo.get("wizard")) openWizard();
    if (demo.get("page") === "diag") $("#diagRun").click();
    for (let i = 0; i < 300; i++) {
      trafRx.push((2.4 + 1.8 * Math.sin(i / 14) + 0.6 * Math.sin(i / 5.3) + Math.random() * 0.3) * 1048576);
      trafTx.push((0.25 + 0.12 * Math.sin(i / 6)) * 1048576);
    }
    drawTraffic();
    if (demo.get("page") === "strategies") runTest();
    else runQuickCheck();
    if (demo.get("scroll")) setTimeout(() => { $(".content").scrollTop = +demo.get("scroll"); }, 300);
  }
})();
