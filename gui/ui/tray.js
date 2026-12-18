"use strict";
/* Мини-окно в трее. */

let st = null;
let strategies = [];
let busy = false;
let localError = "";

const ENGINE_KEYS = ["strategy", "youtube", "discord", "discord_voice", "custom", "warp"];

window.__trayToast = (msg) => {
  localError = String(msg || "");
  render();
};

async function loadStrategies() {
  try { strategies = await invoke("get_strategies"); } catch {}
}

async function refresh(reloadStrats = false) {
  try {
    st = await invoke("get_state");
    applyAppearance(st.settings.theme, st.platform, st.settings.animations, st.settings.dark_material);
    I18N.sync(st.settings.lang, st.platform?.lang);
    if (!strategies.length || reloadStrats) await loadStrategies();
    render();
  } catch (e) { console.error(e); }
}

function render() {
  if (!st) return;
  const running = st.status.running;
  const s = st.settings;

  const p = $("#power");
  p.classList.toggle("on", running && !busy);
  p.classList.toggle("busy", busy || st.testing);
  $("#state").textContent = st.testing ? "Подбор стратегии…" : busy ? (running ? "Выключение…" : "Запуск…") : running ? "Обход включён" : "Обход выключен";
  const extra = [
    st.warp?.connected ? "WARP" : "",
    st.tg_proxy?.running ? "TG" : "",
    st.dns_guard?.running ? "DoH" : "",
  ].filter(Boolean).join(" · ");
  $("#sub").textContent = running && st.status.since
    ? (extra
      ? `${fmtUptime(Math.max(0, Math.floor(Date.now() / 1000) - st.status.since))} · ${extra}`
      : `Работает ${fmtUptime(Math.max(0, Math.floor(Date.now() / 1000) - st.status.since))}`)
    : extra ? `Активно: ${extra}` : "Нажмите, чтобы включить";

  const sel = $("#strategy");
  const opts = strategies.map((x) => `<option value="${esc(x.id)}">${esc(x.name)}</option>`).join("");
  if (sel.dataset.opts !== opts) {
    sel.innerHTML = opts;
    sel.dataset.opts = opts;
  }
  sel.value = s.strategy;
  sel.disabled = st.testing;

  $$(".tile").forEach((t) => t.classList.toggle("on", !!s[t.dataset.key]));
  renderUpdatePill(st.app_update);

  const warn = $("#warn");
  if (localError) {
    warn.className = "fly-warn err";
    warn.textContent = localError;
    warn.hidden = false;
  } else if (st.conflicts.length) {
    warn.className = "fly-warn";
    warn.textContent = "Запущены другие программы обхода. Откройте главное окно, чтобы их завершить.";
    warn.hidden = false;
  } else if (st.status.last_error && !running) {
    warn.className = "fly-warn err";
    warn.textContent = st.status.last_error;
    warn.hidden = false;
  } else warn.hidden = true;
}

async function save(patch) {
  if (!st || busy) return;
  localError = "";
  const running = st.status.running;
  const affectsEngine = ENGINE_KEYS.some((k) => k in patch);
  st.settings = { ...st.settings, ...patch };
  if (running && affectsEngine) busy = true;
  render();
  try { st.settings = await invoke("save_settings", { new: st.settings }); }
  catch (e) { localError = errText(e); }
  finally { busy = false; await refresh(); }
}

$("#power").addEventListener("click", async () => {
  if (busy || !st || st.testing) return;
  localError = "";
  busy = true; render();
  try {
    if (st.status.running) await invoke("stop_engine");
    else await invoke("start_engine");
  } catch (e) { localError = errText(e); }
  finally { busy = false; await refresh(); }
});

$("#strategy").addEventListener("change", (e) => {
  if (!st || busy) return;
  save({ strategy: e.target.value });
});
$$(".tile").forEach((t) => t.addEventListener("click", () => {
  if (!st || busy) return;
  save({ [t.dataset.key]: !st.settings[t.dataset.key] });
}));

$("#openMain").addEventListener("click", () => invoke("open_main", { page: "home" }));
$("#settings").addEventListener("click", () => invoke("open_main", { page: "settings" }));
$("#diag").addEventListener("click", () => invoke("open_main", { page: "diag" }));
$("#test").addEventListener("click", async () => {
  await invoke("open_main", { page: "strategies" });
  TAURI?.event.emitTo("main", "start-test");
});
$("#quit").addEventListener("click", () => invoke("quit_app"));
document.addEventListener("keydown", (e) => { if (e.key === "Escape") invoke("hide_flyout"); });

listen("flyout-shown", () => { localError = ""; refresh(true); });
listen("engine-state", () => { if (!busy) refresh(); });
listen("warp-state", () => { if (!busy) refresh(); });
listen("tg-proxy-state", () => { if (!busy) refresh(); });
listen("settings-changed", async ({ payload }) => {
  if (!st) return;
  const customChanged = JSON.stringify(st.settings.custom_strategies || []) !== JSON.stringify(payload.custom_strategies || []);
  st.settings = payload;
  applyAppearance(payload.theme, null, payload.animations, payload.dark_material);
  I18N.sync(payload.lang, st.platform?.lang);
  if (customChanged) await loadStrategies();
  render();
});
listen("content-updated", async () => { await loadStrategies(); render(); });
everyWhileVisible(1000, render);

hydrateIcons();
refresh(true);
