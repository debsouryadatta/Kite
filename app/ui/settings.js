(() => {
  "use strict";
  const T = window.__TAURI__;
  const invoke = T && T.core ? T.core.invoke : mockInvoke();
  const $ = (id) => document.getElementById(id);
  let S = null;   // settings
  let ST = null;  // last status

  const PAGES = ["home", "jobs", "routines", "memory", "connectors", "browser", "actions", "voice", "models", "connection", "permissions", "shortcuts", "advanced"];
  const LANES = [
    ["fast", "Quick questions", "“What's this?”, pointing at things"],
    ["draw", "Explain & draw", "Whiteboard answers, walkthroughs"],
    ["research", "Web lookups", "“Latest”, news, prices"],
    ["deep", "Deep thinking", "Lesson plans, hard problems"],
    ["instant", "Small talk", "Thanks, OK, stop"],
  ];
  const EFFORTS = [["low", "Low"], ["medium", "Medium"], ["high", "High"], ["xhigh", "Extra high"]];
  const NV = { F1: "Female 1", F2: "Female 2", F3: "Female 3", F4: "Female 4", F5: "Female 5", M1: "Male 1", M2: "Male 2", M3: "Male 3", M4: "Male 4", M5: "Male 5" };
  const SVG = (d) => `<svg class="ico" viewBox="0 0 24 24">${d}</svg>`;
  const PERM_ICONS = {
    screen: SVG('<rect x="3" y="4" width="18" height="12" rx="2"/><path d="M8 20h8M12 16v4"/>'),
    input: SVG('<rect x="2.5" y="6" width="19" height="12" rx="2.5"/><path d="M6.5 10h.01M10 10h.01M14 10h.01M17.5 10h.01M8 14h8"/>'),
    accessibility: SVG('<circle cx="12" cy="4.8" r="1.6"/><path d="M5 8.5l7 1.5 7-1.5M12 10v4.5M9 21l3-6.5 3 6.5"/>'),
    microphone: SVG('<rect x="9" y="3" width="6" height="11" rx="3"/><path d="M18.5 11a6.5 6.5 0 0 1-13 0"/><path d="M12 17.5V21"/>'),
    speech: SVG('<path d="M4 6a2 2 0 0 1 2-2h12a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H9l-5 4z"/><path d="M9 8.5v3M12 7v6M15 8.5v3"/>'),
  };

  const esc = (s) => String(s == null ? "" : s).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
  const opts = (list) => list.map(([v, l]) => `<option value="${esc(v)}">${esc(l)}</option>`).join("");

  // ───────────── Toast ─────────────
  let toastTimer = 0;
  function toast(msg, isError) {
    const t = $("toast");
    t.textContent = msg;
    t.classList.toggle("error", !!isError);
    t.classList.add("show");
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => t.classList.remove("show"), isError ? 4200 : 2200);
  }

  async function save(patch) {
    try { const r = await invoke("save_settings", { patch }); if (r) S = r; }
    catch (e) { console.error(e); toast(`Couldn't save: ${e}`, true); }
  }

  // ───────────── Routing ─────────────
  function go(page) {
    if (!PAGES.includes(page)) page = "home";
    document.querySelectorAll(".page").forEach((p) => p.classList.toggle("active", p.dataset.page === page));
    document.querySelectorAll(".nav a").forEach((a) => {
      const on = a.dataset.page === page;
      a.classList.toggle("active", on);
      if (on) a.setAttribute("aria-current", "page"); else a.removeAttribute("aria-current");
    });
    $("scroll").scrollTop = 0;
    $("topbar").classList.remove("scrolled");
  }
  const pageFromHash = () => (location.hash || "#home").slice(1);

  // ───────────── Render settings ─────────────
  function renderHotkey() {
    const sel = $("hotkey");
    const label = sel.selectedOptions[0] ? sel.selectedOptions[0].textContent : "⌃ Control + ⌥ Option";
    $("hkKeys").innerHTML = label.split(" + ").map((k) => `<kbd>${esc(k)}</kbd>`).join('<span class="plus">+</span>');
  }

  function renderUiVolume() {
    const r = $("uiVolume"), v = parseFloat(r.value) || 0;
    $("uiVolumeOut").textContent = `${Math.round(v * 100)}%`;
    r.style.setProperty("--pct", `${v * 100}%`);
    r.disabled = !$("uiSounds").checked;
  }
  // Let the user hear the new level (sounds.js plays here too, in the settings window).
  function previewSound() {
    if (!window.sfx) return;
    sfxSettings({ ui_sounds: $("uiSounds").checked, ui_sound_volume: parseFloat($("uiVolume").value) || 0 });
    sfx("pop");
  }
  // Play a short sample stroke (a circle-length swipe, then an arrowhead) in the chosen style.
  function previewDraw() {
    if (!window.sfxStroke) return;
    sfxSettings({ ui_sounds: true, ui_sound_volume: parseFloat($("uiVolume").value) || 0.7, draw_sound: $("drawSound").value });
    if ($("drawSound").value === "off") return;
    sfxStroke(null, 900, { kind: "felt", force: true });
    sfx("flick", { delay: 950, force: true });
    setTimeout(() => sfxSettings({ ui_sounds: $("uiSounds").checked }), 1400);
  }
  function renderRate() {
    const r = $("localRate");
    const v = parseFloat(r.value) || 1;
    $("rateOut").textContent = `${v.toFixed(2)}×`;
    r.style.setProperty("--pct", `${((v - 0.6) / 1.2) * 100}%`);
  }

  function renderLanes() {
    const choices = (S.model_choices || []).map((m) => [m.id, m.label]);
    $("forceModel").innerHTML = `<option value="">Off</option>` + opts(choices);
    $("forceModel").value = (S.routing && S.routing.force_model) || "";
    const forced = !!$("forceModel").value;

    const box = $("lanes");
    box.innerHTML = "";
    box.style.opacity = forced ? ".5" : "";
    box.title = forced ? "Turn off “Use one model for everything” to pick per kind of question." : "";
    for (const [key, name, hint] of LANES) {
      const lane = (S.routing && S.routing[key]) || {};
      const row = document.createElement("div");
      row.className = "row lane";
      row.innerHTML = `<div class="label"><b>${esc(name)}</b><small>${esc(hint)}</small></div>
        <div class="ctrl"><span class="sel model"><select aria-label="${esc(name)} model"></select></span><span class="sel effort"><select aria-label="${esc(name)} effort"></select></span></div>`;
      const [m, e] = row.querySelectorAll("select");
      m.innerHTML = opts(choices);
      m.value = lane.model || "";
      e.innerHTML = opts(EFFORTS);
      e.value = lane.effort || "medium";
      m.disabled = e.disabled = forced;
      const push = () => { const r = Object.assign({}, S.routing); r[key] = { model: m.value, effort: e.value }; save({ routing: r }); };
      m.onchange = push; e.onchange = push;
      box.appendChild(row);
    }
  }

  function fillVoices() {
    const sel = $("localVoice");
    const lang = (navigator.language || "en").slice(0, 2);
    const vs = ("speechSynthesis" in window ? speechSynthesis.getVoices() : []).filter((v) => v.lang && v.lang.startsWith(lang));
    sel.innerHTML = `<option value="">Automatic (best available)</option>` + vs.map((v) => `<option value="${esc(v.name)}">${esc(v.name)}</option>`).join("");
    sel.value = S ? S.local_voice || "" : "";
    if (sel.selectedIndex < 0) sel.value = "";
  }

  let neuralVoiceKey = "";
  function fillNeuralVoices(list) {
    let ids = Object.keys(NV);
    if (Array.isArray(list) && list.length) {
      ids = list.map((v) => (typeof v === "string" ? v : v && (v.id || v.name))).filter(Boolean);
    }
    const key = ids.join(",");
    if (key === neuralVoiceKey) return;
    neuralVoiceKey = key;
    $("neuralVoice").innerHTML = opts(ids.map((id) => [id, NV[id] || id]));
    $("neuralVoice").value = S.neural_voice;
  }

  function render() {
    document.querySelectorAll("input[name=route]").forEach((r) => { r.checked = r.value === S.route; });
    const api = S.route === "api_key";
    $("codexGroup").classList.toggle("hidden", api);
    $("apiGroup").classList.toggle("hidden", !api);
    $("liveVoiceRow").classList.toggle("hidden", api);
    $("apiVoiceRow").classList.toggle("hidden", !api);
    $("apiKey").value = S.openai_api_key || "";
    $("rtModel").value = S.api_realtime_model || "gpt-realtime";

    $("voiceMode").value = S.voice_mode;
    if ($("talkEngine")) $("talkEngine").value = S.talk_engine || "kite";
    if ($("sttEngine")) $("sttEngine").value = S.stt_engine || "apple";
    if ($("drawSound")) $("drawSound").value = S.draw_sound || "off";
    document.querySelectorAll("[data-inuse]").forEach((p) => p.classList.toggle("hidden", p.dataset.inuse !== S.voice_mode));
    neuralVoiceKey = "";
    fillNeuralVoices(ST && ST.neural && ST.neural.voices);
    $("neuralSteps").value = String(S.neural_steps);
    $("liveVoice").innerHTML = (S.voice_choices || []).map((v) => `<option>${esc(v)}</option>`).join("");
    $("liveVoice").value = S.live_voice;
    $("apiVoice").value = S.api_tts_voice;
    $("localRate").value = S.local_rate;
    renderRate();

    $("hotkey").value = S.hotkey;
    renderHotkey();
    $("buddyAlways").checked = !!S.buddy_always;
    $("uiSounds").checked = S.ui_sounds !== false;
    $("uiVolume").value = S.ui_sound_volume ?? 0.7;
    renderUiVolume();
    $("shotMax").value = String(S.screenshot_max);
    $("idle").value = String(S.conversation_idle_secs);
    $("excluded").value = (S.excluded_apps || []).join("\n");
    $("debugHud").checked = !!S.debug_hud;
    $("memoryEnabled").checked = S.memory_enabled !== false;
    $("ctxDocuments").checked = S.context_documents !== false;
    $("ctxPages").checked = S.context_pages !== false;
    $("ctxDisplays").checked = S.context_all_displays !== false;
    fillVoices();
    renderLanes();
    if (ST) renderChips(ST);
  }

  // ───────────── Status ─────────────
  function setChip(id, cls, text) {
    const c = $(id);
    c.className = `chip ${cls}`;
    c.querySelector(".chip-text").textContent = text;
  }

  function permList(P) {
    return [
      ["screen", "Screen Recording", "So Kite can see what you're asking about.", !!P.screen],
      ["input", "Input Monitoring", "So holding the keys works in every app.", !!P.input],
      ["accessibility", "Accessibility", "Lets Kite point at real buttons precisely.", !!P.accessibility],
      ["microphone", "Microphone", "So Kite can hear you while you hold the keys.", P.microphone === "granted"],
      ["speech", "Speech Recognition", "Turns your voice into text on this Mac.", P.speech === "granted"],
    ];
  }

  function renderChips(st) {
    const c = st.codex || {};
    const acct = c.account || {};
    const api = S.route === "api_key";
    if (api) setChip("chipCodex", S.has_api_key ? "ok" : "bad", S.has_api_key ? "API key set" : "API key missing");
    else if (!c.ok) setChip("chipCodex", "bad", "Codex not found");
    else setChip("chipCodex", acct.signed_in ? "ok" : "bad", acct.signed_in ? "Codex signed in" : "Codex not signed in");

    const n = st.neural || {};
    if (S.voice_mode === "neural") {
      if (n.installed) setChip("chipVoice", "ok", "Voice ready");
      else if (n.downloading) setChip("chipVoice", "warn", `Voice downloading ${n.total ? Math.round((100 * n.downloaded) / n.total) : 0}%`);
      else if (n.error) setChip("chipVoice", "bad", "Voice download failed");
      else setChip("chipVoice", "warn", "Voice needs download");
    } else if (S.voice_mode === "open_ai") {
      const ok = api ? S.has_api_key : c.ok && acct.signed_in;
      setChip("chipVoice", ok ? "ok" : "warn", ok ? "Voice ready" : "Voice needs sign-in");
    } else setChip("chipVoice", "ok", "Voice ready");

    const missing = st.permissions ? permList(st.permissions).filter((p) => !p[3]).length : 0;
    setChip("chipPerms", missing ? "bad" : "ok", missing ? `${missing} permission${missing > 1 ? "s" : ""} missing` : "Permissions OK");
    $("navPermBadge").textContent = String(missing);
    $("navPermBadge").classList.toggle("hidden", !missing);
  }

  function setTalk(on) {
    document.querySelectorAll(".talk-btn").forEach((b) => {
      b.classList.toggle("on", !!on);
      b.querySelector(".talk-label").textContent = on ? "Stop talk mode" : "Start talk mode";
    });
  }

  let permKey = "";
  document.addEventListener("click", (e) => {
    if (e.target && e.target.id === "grantAll") invoke("request_all_permissions").catch(console.error);
  });
  function renderPerms(P) {
    const list = permList(P);
    const key = list.map((p) => (p[3] ? 1 : 0)).join("");
    const missing = list.filter((p) => !p[3]).length;
    $("permSummary").textContent = missing
      ? `${missing} of ${list.length} still needed. Kite needs these to see, hear and point.`
      : "All set. Kite can see, hear and point.";
    $("grantAll").classList.toggle("hidden", !missing);
    if (key === permKey) return; // avoid re-rendering (and losing focus) every poll
    permKey = key;
    const box = $("perms");
    box.innerHTML = "";
    for (const [kind, name, why, ok] of list) {
      const row = document.createElement("div");
      row.className = "row";
      row.innerHTML = `<span class="perm-icon ${ok ? "ok" : "bad"}">${PERM_ICONS[kind]}</span>
        <div class="label"><b>${esc(name)}</b><small>${esc(why)}</small></div>
        <div class="ctrl"><span class="pill ${ok ? "ok" : "bad"}">${ok ? "Allowed" : "Needed"}</span></div>`;
      const ctrl = row.querySelector(".ctrl");
      if (!ok) {
        const b = document.createElement("button");
        b.className = "btn primary";
        b.textContent = "Grant";
        b.onclick = async () => {
          try { await invoke("request_permission", { kind }); } catch (e) { console.error(e); }
          setTimeout(() => invoke("open_pane", { kind }), 400);
        };
        ctrl.appendChild(b);
      } else {
        const b = document.createElement("button");
        b.className = "btn ghost";
        b.textContent = "Open";
        b.title = "Open this pane in System Settings";
        b.onclick = () => invoke("open_pane", { kind });
        ctrl.appendChild(b);
      }
      box.appendChild(row);
    }
  }

  function renderNeural(n) {
    const mb = (b) => `${Math.round(b / 1e6)} MB`;
    const pct = n.total ? Math.round((100 * n.downloaded) / n.total) : 0;
    $("neuralDl").classList.toggle("hidden", !!n.installed || !!n.downloading);
    $("neuralDl").textContent = n.error ? "Retry download" : "Download";
    $("neuralMeter").classList.toggle("hidden", !n.downloading);
    $("neuralPill").classList.toggle("hidden", !n.installed);
    $("neuralPill").textContent = n.loaded ? "Ready" : "Installed";
    $("neuralVoiceRow").classList.toggle("hidden", !n.installed);
    $("neuralStepsRow").classList.toggle("hidden", !n.installed);
    if (n.downloading) {
      $("neuralBar").style.width = `${pct}%`;
      $("neuralPct").textContent = `${pct}%`;
      $("neuralInfo").textContent = `Downloading… ${mb(n.downloaded)} of ${mb(n.total)}`;
    } else if (n.error) $("neuralInfo").textContent = `Download failed: ${n.error}`;
    else if (n.installed) $("neuralInfo").textContent = `Runs on this Mac${n.loaded ? " · loaded" : ""}${n.last_synth_ms ? ` · last line took ${n.last_synth_ms} ms` : ""}`;
    else $("neuralInfo").textContent = "Runs on this Mac and works offline. One-time 410 MB download.";
    fillNeuralVoices(n.voices);
  }

  function renderCodex(c) {
    if (S.route !== "codex") return;
    if (c.ok) {
      const acct = c.account || {};
      const plan = acct.plan || acct.auth_type;
      $("codexInfo").textContent = `Version ${c.version || "?"} · ${acct.signed_in ? `signed in${plan ? ` (${plan})` : ""}` : "not signed in"}${c.warm_spare ? " · warmed up" : ""}`;
      $("codexPill").className = `pill ${acct.signed_in ? "ok" : "bad"}`;
      $("codexPill").textContent = acct.signed_in ? "Ready" : "Not signed in";
      $("signIn").classList.toggle("hidden", !!acct.signed_in);
      const p = c.rate_limits && c.rate_limits.primary;
      $("usageRow").classList.toggle("hidden", !p);
      if (p) {
        const used = Math.max(0, Math.min(100, Math.round(p.usedPercent)));
        const bar = $("usageBar");
        bar.style.width = `${used}%`;
        bar.className = used >= 90 ? "bad" : used >= 70 ? "warn" : "";
        $("usagePct").textContent = `${used}%`;
        const reset = p.resetsAt ? new Date(p.resetsAt * 1000).toLocaleString(undefined, { weekday: "short", hour: "numeric", minute: "2-digit" }) : "";
        $("usageInfo").textContent = reset ? `Resets ${reset}` : `${used}% used`;
      }
    } else {
      $("codexInfo").textContent = c.error || "Codex CLI isn't installed or couldn't start.";
      $("codexPill").className = "pill bad";
      $("codexPill").textContent = "Missing";
      $("signIn").classList.add("hidden");
      $("usageRow").classList.add("hidden");
    }
  }

  async function refreshStatus() {
    let st = null;
    try { st = await invoke("status"); } catch (e) { st = null; }
    if (!st) return;
    ST = st;
    if (st.version) $("version").textContent = `Kite ${st.version}`;
    const running = st.hotkey_running !== false;
    $("footDot").className = `dot ${running ? "ok" : "bad"}`;
    $("footDot").parentElement.title = running ? "Listening for your push-to-talk keys" : "Push-to-talk keys aren't active";
    $("hint").classList.toggle("warn", !running);
    $("hint").lastChild.textContent = running ? " and talk" : " and talk · keys not active yet, check Permissions";
    setTalk(!!st.talk_on);
    if (st.permissions) renderPerms(st.permissions);
    renderNeural(st.neural || {});
    renderCodex(st.codex || {});
    renderChips(st);
  }

  // ───────────── Actions ─────────────
  async function ask(text) {
    const t = (text || "").trim();
    if (!t) return;
    try { await invoke("ask", { text: t }); toast("Asked Kite. Look at your screen."); }
    catch (e) { toast(String(e), true); }
  }

  async function toggleTalk(btn) {
    const btns = document.querySelectorAll(".talk-btn");
    btns.forEach((b) => (b.disabled = true));
    try { const on = await invoke("toggle_talk"); setTalk(!!on); }
    catch (e) { toast(String(e), true); }
    btns.forEach((b) => (b.disabled = false));
    if (btn) btn.focus();
  }

  async function newConversation() {
    try { await invoke("new_conversation"); toast("Started a new conversation"); }
    catch (e) { toast(String(e), true); }
  }

  async function init() {
    go(pageFromHash());
    window.addEventListener("hashchange", () => go(pageFromHash()));
    document.querySelectorAll("[data-go]").forEach((el) => (el.onclick = () => { location.hash = el.dataset.go; }));
    $("scroll").addEventListener("scroll", () => $("topbar").classList.toggle("scrolled", $("scroll").scrollTop > 2), { passive: true });

    try { S = await invoke("get_settings"); } catch (e) { console.error(e); }
    if (!S) return;
    render();
    refreshStatus();
    setInterval(refreshStatus, 3000);
    if ("speechSynthesis" in window) speechSynthesis.onvoiceschanged = fillVoices;

    document.querySelectorAll("input[name=route]").forEach((r) => (r.onchange = async () => { await save({ route: r.value }); render(); refreshStatus(); }));
    $("rtModel").onchange = () => save({ api_realtime_model: $("rtModel").value.trim() || "gpt-realtime" });
    $("apiKey").onchange = async () => { await save({ openai_api_key: $("apiKey").value.trim() }); toast("API key saved"); if (ST) renderChips(ST); };
    $("voiceMode").onchange = async () => { await save({ voice_mode: $("voiceMode").value }); render(); };
    $("talkEngine").onchange = () => save({ talk_engine: $("talkEngine").value });
    $("sttEngine").onchange = () => save({ stt_engine: $("sttEngine").value });
    $("drawSound").onchange = () => { save({ draw_sound: $("drawSound").value }); previewDraw(); };
    $("drawSoundTest").onclick = previewDraw;
    $("neuralVoice").onchange = () => save({ neural_voice: $("neuralVoice").value });
    $("neuralSteps").onchange = () => save({ neural_steps: parseInt($("neuralSteps").value, 10) });
    $("neuralDl").onclick = () => { invoke("neural_download"); setTimeout(refreshStatus, 300); };
    $("neuralTest").onclick = async () => {
      $("neuralTest").disabled = true;
      try { await invoke("test_neural_voice"); } catch (e) { toast(String(e), true); }
      $("neuralTest").disabled = false;
      refreshStatus();
    };
    $("liveVoice").onchange = () => save({ live_voice: $("liveVoice").value });
    $("apiVoice").onchange = () => save({ api_tts_voice: $("apiVoice").value });
    $("localVoice").onchange = () => save({ local_voice: $("localVoice").value });
    $("localRate").oninput = renderRate;
    $("localRate").onchange = () => save({ local_rate: Math.min(1.8, Math.max(0.6, parseFloat($("localRate").value) || 1)) });
    $("hotkey").onchange = async () => { await save({ hotkey: $("hotkey").value }); renderHotkey(); };
    $("buddyAlways").onchange = () => save({ buddy_always: $("buddyAlways").checked });
    $("uiSounds").onchange = () => { const on = $("uiSounds").checked; renderUiVolume(); save({ ui_sounds: on }); if (on) previewSound(); };
    $("uiVolume").oninput = renderUiVolume;
    $("uiVolume").onchange = () => { save({ ui_sound_volume: parseFloat($("uiVolume").value) || 0 }); previewSound(); };
    $("shotMax").onchange = () => save({ screenshot_max: parseInt($("shotMax").value, 10) });
    $("idle").onchange = () => save({ conversation_idle_secs: parseInt($("idle").value, 10) });
    $("excluded").onchange = () => save({ excluded_apps: $("excluded").value.split("\n").map((s) => s.trim()).filter(Boolean) });
    $("debugHud").onchange = () => save({ debug_hud: $("debugHud").checked });
    $("memoryEnabled").onchange = () => save({ memory_enabled: $("memoryEnabled").checked });
    $("ctxDocuments").onchange = () => save({ context_documents: $("ctxDocuments").checked });
    $("ctxPages").onchange = () => save({ context_pages: $("ctxPages").checked });
    $("ctxDisplays").onchange = () => save({ context_all_displays: $("ctxDisplays").checked });
    $("forceModel").onchange = async () => { await save({ routing: Object.assign({}, S.routing, { force_model: $("forceModel").value || null }) }); renderLanes(); };
    $("newConvo").onclick = newConversation;
    $("newConvoHome").onclick = newConversation;
    $("talkBtn").onclick = () => toggleTalk($("talkBtn"));
    $("talkHome").onclick = () => toggleTalk($("talkHome"));
    $("signIn").onclick = () => invoke("sign_in");
    $("testVoice").onclick = () => {
      if (!("speechSynthesis" in window)) return;
      const u = new SpeechSynthesisUtterance("Hi! I'm Kite, your screen buddy. Hold the keys and ask me anything.");
      const v = speechSynthesis.getVoices().find((x) => x.name === $("localVoice").value);
      if (v) u.voice = v;
      u.rate = parseFloat($("localRate").value) || 1;
      speechSynthesis.speak(u);
    };
    $("askForm").onsubmit = (e) => { e.preventDefault(); const t = $("askText").value; $("askText").value = ""; ask(t); };
    document.querySelectorAll(".example").forEach((b) => (b.onclick = () => ask(b.dataset.q)));
  }

  // ───────────── Browser preview (no Tauri) ─────────────
  // Realistic mock data so the page renders filled-in in a plain browser.
  // Variants: ?mock=download | signedout | apikey | talk
  function mockInvoke() {
    const mode = new URLSearchParams(location.search).get("mock") || "";
    const now = Date.now() / 1000;
    const models = [
      { id: "gpt-5.5", label: "GPT-5.5" },
      { id: "gpt-5.5-mini", label: "GPT-5.5 mini" },
      { id: "gpt-5.3-codex", label: "GPT-5.3 Codex" },
      { id: "gpt-5.3-codex-spark", label: "GPT-5.3 Codex Spark" },
    ];
    const settings = {
      route: mode === "apikey" ? "api_key" : "codex",
      openai_api_key: mode === "apikey" ? "••••••••" : "",
      has_api_key: mode === "apikey",
      api_realtime_model: "gpt-realtime",
      voice_mode: "neural",
      talk_engine: "kite",
      stt_engine: "apple",
      draw_sound: "off",
      neural_voice: "F2",
      neural_steps: 5,
      live_voice: "marin",
      voice_choices: ["alloy", "ash", "ballad", "cedar", "coral", "echo", "marin", "sage", "shimmer", "verse"],
      api_tts_voice: "marin",
      local_voice: "",
      local_rate: 1.05,
      hotkey: "control_option",
      buddy_always: true,
      ui_sounds: true,
      ui_sound_volume: 0.7,
      screenshot_max: 1280,
      conversation_idle_secs: 600,
      excluded_apps: ["com.1password.1password", "com.bitwarden.desktop", "com.apple.keychainaccess"],
      debug_hud: false,
      model_choices: models,
      routing: {
        force_model: null,
        fast: { model: "gpt-5.3-codex-spark", effort: "low" },
        draw: { model: "gpt-5.5", effort: "medium" },
        research: { model: "gpt-5.5-mini", effort: "medium" },
        deep: { model: "gpt-5.5", effort: "high" },
        instant: { model: "gpt-5.3-codex-spark", effort: "low" },
      },
    };
    let talk = mode === "talk";
    let dl = mode === "download" ? 0.38 : null;
    const status = () => {
      if (dl !== null && dl < 1) dl = Math.min(1, dl + 0.04);
      const downloading = dl !== null && dl < 1;
      return {
        version: "0.4.0",
        talk_on: talk,
        hotkey_running: true,
        route: settings.route,
        neural: downloading
          ? { installed: false, loaded: false, downloading: true, downloaded: Math.round(dl * 410e6), total: 410e6, error: null, voices: [] }
          : { installed: true, loaded: true, downloading: false, downloaded: 0, total: 0, error: null, last_synth_ms: 184, voices: [] },
        codex: {
          ok: true,
          version: "0.64.0",
          account: { signed_in: mode !== "signedout", plan: "plus", auth_type: "chatgpt" },
          rate_limits: { primary: { usedPercent: 23, resetsAt: now + 3 * 86400 + 4 * 3600 } },
          warm_spare: true,
          error: null,
        },
        permissions: { screen: true, accessibility: false, input: true, speech: "granted", microphone: "granted" },
      };
    };
    return async (cmd, args) => {
      switch (cmd) {
        case "get_settings": return JSON.parse(JSON.stringify(settings));
        case "save_settings": {
          Object.assign(settings, args.patch);
          if (args.patch.openai_api_key !== undefined) {
            settings.has_api_key = !!args.patch.openai_api_key;
            settings.openai_api_key = settings.has_api_key ? "••••••••" : "";
          }
          return JSON.parse(JSON.stringify(settings));
        }
        case "status": return status();
        case "toggle_talk": talk = !talk; return talk;
        case "neural_download": dl = 0; return null;
        default: console.info("[preview] invoke", cmd, args || ""); return null;
      }
    };
  }

  init();
})();
