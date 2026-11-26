// Settings → Actions: driving the Mac safely, dictation, quiet mode, agents and a few general options.
// Uses the same mechanism as settings.js: get_settings → S, save_settings{patch} → new S.
// Keys (see INTEGRATION.md): drive_remember_yes, drive_max_steps, dictation_key, quiet_on_calls,
// quiet_on_share, quiet_on_focus, open_at_login, user_name, agents_max_running, agents_keep_days, agents_model.
(() => {
  "use strict";
  const K = window.KitePagesKit;
  const { h, icon, clear } = K;

  const DEFAULTS = {
    drive_remember_yes: true, drive_max_steps: 40, dictation_key: "right_option",
    quiet_on_calls: true, quiet_on_share: true, quiet_on_focus: false, open_at_login: false, user_name: "", obsidian_vault: "",
    agents_max_running: 4, agents_keep_days: 30, agents_model: "",
  };
  const DICTATION = [["right_option", "Right ⌥ Option"], ["right_command", "Right ⌘ Command"], ["fn", "fn / 🌐 Globe"], ["off", "Off"]];
  const HOTKEY_USES = { right_command: "right_command" }; // push-to-talk choices that collide with a dictation key

  // Live status from the backend (actions_status): permissions, login item, quiet mode.
  const LOGIN = {
    enabled: ["ok", "On"], not_registered: ["muted", "Off"], requires_approval: ["warn", "Needs your OK in System Settings → General → Login Items"],
    not_found: ["muted", "Off"], unavailable: ["warn", "Not available on this Mac"],
  };
  const QUIET_WHY = { call: "you're on a call", share: "you're sharing your screen", focus: "Focus is on" };

  function render(root, api) {
    let S = null, ST = null, pollT = 0;
    const body = h("div");
    root.append(K.pageHead("Actions", "How Kite acts on your Mac, types for you, and when it stays quiet."), body);

    const v = (k) => (S && S[k] !== undefined && S[k] !== null ? S[k] : DEFAULTS[k]);
    async function save(patch, revert) {
      try {
        const r = await api.invoke("save_settings", { patch });
        if (r && typeof r === "object") S = r; else S = Object.assign({}, S, patch);
        return true;
      } catch (e) {
        console.error(e);
        K.toast(`Couldn't save: ${K.errText(e)}`, true);
        if (revert) revert();
        return false;
      }
    }
    const toggle = (key, label) => {
      const s = K.sw(!!v(key), (on) => save({ [key]: on }, () => { s.input.checked = !on; }), label);
      return s.el;
    };
    const choose = (key, options, label, parse) => {
      const s = K.select(options, String(v(key)), (val) => {
        const prev = v(key);
        save({ [key]: parse ? parse(val) : val }, () => { s.input.value = String(prev); }).then(() => paintWarn());
      }, label);
      return s.el;
    };

    const warn = h("p.kp-inline-warn.hidden", { role: "status" });
    function paintWarn() {
      const clash = S && S.hotkey && HOTKEY_USES[S.hotkey] && HOTKEY_USES[S.hotkey] === v("dictation_key");
      warn.classList.toggle("hidden", !clash);
      warn.textContent = clash ? "Your push-to-talk key is also Right ⌘. Pick a different dictation key, or change push-to-talk in Shortcuts & behavior." : "";
    }

    function permRow(title, small, ok, pane, req) {
      const fix = ok ? null : K.btn("secondary", "Open settings", () => {
        if (req) api.invoke("request_permission", { kind: req }).catch(() => {});
        else api.invoke("open_pane", { kind: pane }).catch(() => {});
      });
      return K.row(title, small, h("span.kp-perm", K.pill(ok ? "ok" : "bad", ok ? "Allowed" : "Not allowed"), fix));
    }

    function statusCard() {
      if (!ST) return h("div.card.kp-loading", K.spinner(), h("span", { text: "Checking permissions…" }));
      return h("div.card",
        permRow("Accessibility", "Needed to click, type and press keys for you, and for dictation to type at your cursor.", !!ST.accessibility, "accessibility", "accessibility"),
        permRow("Input Monitoring", "Needed for the dictation key, Esc to stop, and noticing when you take the mouse back.", !!ST.input_monitoring, "input", "input"),
        permRow("Screen Recording", "Kite looks at the screen before every step it takes.", !!ST.screen, "screen", "screen"),
        K.row("Automation", "macOS asks the first time Kite controls Music or Spotify. You can change it in System Settings → Privacy & Security → Automation.",
          K.btn("secondary", "Open settings", () => api.invoke("open_pane", { kind: "automation" }).catch(() => {}))));
    }

    function paint() {
      clear(body);
      if (!S) { body.appendChild(h("div.card.kp-loading", K.spinner(), h("span", { text: "Loading…" }))); return; }
      const models = Array.isArray(S.model_choices) ? S.model_choices.map((m) => [m.id, m.label || m.id]) : [];
      const cur = String(v("agents_model"));
      if (cur && !models.some(([id]) => id === cur)) models.push([cur, cur]);

      // Locked switch: always ask before acting.
      const lockedIn = h("input", { type: "checkbox", role: "switch", checked: true, disabled: true, "aria-label": "Always ask before acting (always on)" });
      const locked = h("span.ctrl-locked", h("span.kp-locked", icon("lock"), "Always on"), h("label.switch.locked", lockedIn, h("span")));

      // Name field: saves on blur or Enter.
      const name = h("input.field.kp-name", { type: "text", placeholder: "Not set", autocomplete: "off", spellcheck: "false", maxlength: "60", "aria-label": "Your name (optional)" });
      name.value = String(v("user_name") || "");
      const commitName = async () => {
        const t = name.value.trim();
        if (t === String(v("user_name") || "")) return;
        if (await save({ user_name: t })) K.toast(t ? "Kite will call you " + t : "Name cleared");
      };
      name.addEventListener("change", commitName);

      // Obsidian vault folder: saves on blur or Enter.
      const vault = h("input.field.kp-name", { type: "text", placeholder: "~/Documents/My Vault", autocomplete: "off", spellcheck: "false", maxlength: "400", "aria-label": "Obsidian vault folder (optional)" });
      vault.value = String(v("obsidian_vault") || "");
      vault.addEventListener("change", async () => {
        const t = vault.value.trim();
        if (t === String(v("obsidian_vault") || "")) return;
        if (await save({ obsidian_vault: t })) K.toast(t ? "Agents will use this vault" : "Vault cleared");
      });
      vault.addEventListener("keydown", (e) => { if (e.key === "Enter") { e.preventDefault(); vault.blur(); } });
      name.addEventListener("keydown", (e) => { if (e.key === "Enter") { e.preventDefault(); name.blur(); } });

      const keysRow = h("div.row",
        h("div.label", h("b", { text: "Taking back control" }),
          h("small", { text: "You're always in charge. Kite never blocks your mouse or keyboard." }),
          h("div.kp-keys",
            h("span", h("kbd", { text: "esc" }), "stops"),
            h("span", h("kbd", { text: "⌃" }), h("kbd", { text: "⌥" }), "talk to stop"),
            h("span", { text: "Your own click or key stops" }),
            h("span", { text: "Moving the mouse pauses" }))));

      const lg = LOGIN[(ST && ST.login_item) || ""] || null;
      const loginRow = h("div.row",
        h("div.label", h("b", { text: "Open at login" }), h("small", { text: "Start Kite when you log in to your Mac." }),
          lg ? h("div.kp-status-line", K.pill(lg[0], lg[1])) : null),
        h("div.ctrl", toggle("open_at_login", "Open at login")));
      const q = ST && ST.quiet;
      const quietNow = q && q.on ? h("div.card.kp-alert.info", { role: "status" }, icon("moon"), h("div", h("b", { text: "Kite is quiet right now" }), h("p", { text: `Because ${QUIET_WHY[q.reason] || q.reason || "of your settings"}. Captions still show.` }))) : null;

      body.append(
        K.groupHead("Permissions"),
        statusCard(),

        K.groupHead("Doing things on your screen"),
        h("div.card",
          K.row("Always ask before acting", "Kite shows a card and waits for your yes (a click, or just say “yes”) before it clicks or types anything.", locked),
          K.row("Remember my yes for 10 minutes", "Kite can keep going on the same task without asking again. Sending, deleting, buying or posting always asks.", toggle("drive_remember_yes", "Remember my yes for 10 minutes")),
          K.row("Step limit", "Kite stops and hands back after this many actions in one go.", choose("drive_max_steps", [[20, "20 steps"], [40, "40 steps"], [60, "60 steps"], [100, "100 steps"]], "Step limit", Number)),
          keysRow),

        K.groupHead("Dictation"),
        h("div.card",
          h("div.row",
            h("div.label", h("b", { text: "Dictation key" }), h("small", { text: "Hold it, speak, let go: your words are typed where your cursor is. Never types into password fields." }), warn),
            h("div.ctrl", choose("dictation_key", DICTATION, "Dictation key")))),

        K.groupHead("Quiet mode"),
        quietNow || "", // Element.append(null) would print "null"
        h("div.card",
          K.row("On calls", "When another app is using the microphone, like FaceTime, Zoom or Meet.", toggle("quiet_on_calls", "Quiet on calls")),
          K.row("While sharing your screen", "Kite won't talk or play sounds while others can see your screen.", toggle("quiet_on_share", "Quiet while sharing your screen")),
          K.row("In Focus or Do Not Disturb", "Best effort: some Focus modes can't be detected.", toggle("quiet_on_focus", "Quiet in Focus"))),
        h("p.footnote", { text: "When quiet, Kite still shows captions and cards. It just doesn't speak or chime." }),

        K.groupHead("Background agents"),
        h("div.card",
          K.row("Jobs at once", "More jobs wait in a queue until one finishes.", choose("agents_max_running", [1, 2, 3, 4, 5, 6].map((n) => [n, String(n)]), "Jobs at once", Number)),
          K.row("Keep finished jobs for", "Older jobs leave the Jobs list.", choose("agents_keep_days", [[7, "1 week"], [30, "30 days"], [90, "90 days"], [365, "1 year"]], "Keep finished jobs for", Number)),
          K.row("Agent model", "The Codex model background agents use.", choose("agents_model", [["", "Same as Deep thinking"], ...models], "Agent model")),
          K.row("Obsidian vault (optional)", "The folder agents read and edit for your notes. Writing there always asks you first.", vault)),

        K.groupHead("General"),
        h("div.card",
          loginRow,
          K.row("Your name (optional)", "Only if you want Kite to use it. Kite never guesses or saves it on its own.", name)));
      paintWarn();
    }

    async function loadStatus() {
      try { ST = await api.invoke("actions_status"); } catch (_) { ST = null; }
    }
    async function load() {
      try { S = await api.invoke("get_settings"); } catch (e) { console.error(e); S = Object.assign({}, DEFAULTS); }
      if (!S) S = Object.assign({}, DEFAULTS);
      await loadStatus();
      paint();
    }
    // Permissions and the login item can change in System Settings: refresh while visible.
    function startPoll() {
      clearInterval(pollT);
      pollT = setInterval(async () => {
        const focus = document.activeElement && root.contains(document.activeElement) && document.activeElement.tagName !== "BUTTON";
        const before = JSON.stringify(ST);
        await loadStatus();
        if (!focus && JSON.stringify(ST) !== before) paint();
      }, 5000);
    }
    const offs = [api.on("settings", async (ev) => {
      if (!ev.settings) return;
      const focus = document.activeElement && root.contains(document.activeElement);
      S = Object.assign({}, S, ev.settings);
      await loadStatus();
      if (!focus) paint();
    }), api.on("quiet", async () => {
      // Quiet mode changes whenever a call starts or ends: never wipe a half-typed field (#18).
      const focus = document.activeElement && root.contains(document.activeElement) && document.activeElement.tagName !== "BUTTON";
      await loadStatus();
      if (!focus) paint();
    })];
    paint();
    load();
    startPoll();
    return { show() { load(); startPoll(); }, hide() { clearInterval(pollT); }, destroy() { clearInterval(pollT); offs.forEach((f) => f()); } };
  }

  window.KitePages.actions = { title: "Actions", icon: K.iconHTML("actions"), render, DEFAULTS };
})();
