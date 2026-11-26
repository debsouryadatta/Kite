// Settings → Routines: tasks an agent runs on a schedule while Kite is open.
// Routine: {id, title, task, schedule:{kind:"hourly"|"daily"|"weekdays"|"weekly", at:"HH:MM", weekday:0-6},
//           enabled, last_run, next_run, fails, paused_reason, last_error, skipped}
// Commands: routines_list, routine_save{routine}, routine_delete{id}, routine_run{id}.
(() => {
  "use strict";
  const K = window.KitePagesKit;
  const { h, icon, btn, busy, clear, ago, when } = K;

  const KINDS = [["hourly", "Every hour"], ["daily", "Every day"], ["weekdays", "Weekdays"], ["weekly", "Every week"]];
  const DAYS = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
  const TEMPLATES = [
    { title: "Morning briefing", task: "Summarize my calendar, unread email and anything due today in five bullets.", schedule: { kind: "weekdays", at: "08:30", weekday: 1 } },
    { title: "Weekly expenses", task: "Collect this week's receipts from Gmail into a spreadsheet with date, merchant and amount.", schedule: { kind: "weekly", at: "17:00", weekday: 5 } },
    { title: "Site check", task: "Open my website and tell me only if something looks broken.", schedule: { kind: "hourly", at: "00:00", weekday: 1 } },
    { title: "Reading list", task: "Find 5 good articles from this week about a topic I care about and save them as a short list.", schedule: { kind: "weekly", at: "09:00", weekday: 0 } },
  ];

  const fmtTime = (at) => {
    const [hh, mm] = String(at || "09:00").split(":").map((x) => parseInt(x, 10) || 0);
    const d = new Date(); d.setHours(hh, mm, 0, 0);
    return d.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
  };
  function schedText(s) {
    s = s || {};
    const mm = String(s.at || "00:00").split(":")[1] || "00";
    switch (s.kind) {
      case "hourly": return mm === "00" ? "Every hour, on the hour" : `Every hour at :${mm}`;
      case "daily": return `Every day at ${fmtTime(s.at)}`;
      case "weekdays": return `Weekdays at ${fmtTime(s.at)}`;
      case "weekly": return `${DAYS[Number(s.weekday) || 0]}s at ${fmtTime(s.at)}`;
      default: return "Not scheduled";
    }
  }

  function render(root, api) {
    let routines = [];
    let editing = null;   // the routine being edited (copy), or null for the list
    let loaded = false;

    const listEl = h("div");
    const editEl = h("div.hidden");
    const newBtn = btn("primary", "New routine", () => edit(null), "plus");
    const head = K.pageHead("Routines", "Tasks an agent runs for you on a schedule. They run while Kite is open; if your Mac was asleep, Kite catches up once when it wakes.", newBtn);
    root.append(head, listEl, editEl);

    async function load() {
      try { const r = await api.invoke("routines_list"); if (Array.isArray(r)) routines = r; } catch (e) { console.error(e); K.toast(K.errText(e), true); }
      loaded = true;
      if (!editing) paintList();
    }

    async function save(r, button) {
      return busy(button, async () => {
        const saved = await api.invoke("routine_save", { routine: r });
        const next = saved && saved.id ? saved : r;
        const i = routines.findIndex((x) => x.id === next.id);
        if (i >= 0) routines[i] = Object.assign({}, routines[i], next); else routines.push(next);
        return next;
      });
    }

    function routineRow(r) {
      const paused = !!r.paused_reason;
      const toggle = K.sw(r.enabled && !paused, async (on, input) => {
        const res = await save(Object.assign({}, r, { enabled: on, paused_reason: on ? null : r.paused_reason, fails: on ? 0 : r.fails }), null);
        if (!res) input.checked = !on; else load();
      }, `Run “${r.title}” on schedule`);
      const meta = h("span.kp-routine-sched", h("span.sched", { text: schedText(r.schedule) }));
      if (r.enabled && !paused && r.next_run) meta.appendChild(h("span.kp-dot-sep", { text: `Next ${when(r.next_run)}` }));
      else if (!r.enabled && !paused) meta.appendChild(h("span.kp-dot-sep", { text: "Off" }));
      if (r.last_run) meta.appendChild(h("span.kp-dot-sep", { text: `Last ran ${ago(r.last_run)}` }));
      const runBtn = btn("secondary", "Run now", (e) => busy(e.currentTarget, async () => { await api.invoke("routine_run", { id: r.id }); K.toast(`Started “${r.title}”. See Jobs.`); load(); }), "play", { "aria-label": `Run “${r.title}” now` });
      const editBtn = btn("ghost.kp-icon-btn", null, () => edit(r), "edit", { title: "Edit", "aria-label": `Edit “${r.title}”` });
      const row = h(`div.row.kp-routine${r.enabled && !paused ? "" : ".off"}`,
        h("div.label", h("b", h("span", { text: r.title || "Untitled routine" }), paused ? K.pill("warn", "Paused") : null), meta),
        h("div.ctrl", runBtn, editBtn, toggle.el));
      if (paused) {
        row.appendChild(h("div.kp-routine-paused", icon("pause"), h("span", h("b", { text: "Paused. " }), r.paused_reason),
          btn("secondary", "Resume", (e) => busy(e.currentTarget, async () => {
            await api.invoke("routine_save", { routine: Object.assign({}, r, { enabled: true, paused_reason: null, fails: 0 }) });
            K.toast("Routine resumed"); load();
          }))));
      } else if (r.enabled && r.last_error) {
        // Skipped runs, a declined question or the last failure: never miss runs silently.
        row.appendChild(h("div.kp-routine-paused", icon("warn"), h("span", h("b", { text: (r.skipped ? "Skipped. " : "Last run: ") }), r.last_error)));
      }
      return row;
    }

    function paintList() {
      clear(listEl);
      if (!loaded) { listEl.appendChild(h("div.card.kp-loading", K.spinner(), h("span", { text: "Loading routines…" }))); return; }
      if (!routines.length) {
        listEl.appendChild(h("div.card", K.empty("routines", "No routines yet", "Kite can run a task every hour, every day, on weekdays or once a week. Start from an idea below or make your own.")));
      } else {
        const sorted = routines.slice().sort((a, b) => (b.paused_reason ? 1 : 0) - (a.paused_reason ? 1 : 0) || (b.enabled ? 1 : 0) - (a.enabled ? 1 : 0));
        listEl.appendChild(h("div.card", sorted.map(routineRow)));
        listEl.appendChild(h("p.footnote", { text: "Each run is a normal job: it shows up in Jobs, works in its own folder and asks before touching anything else. After 3 failures in a row a routine pauses (being offline doesn't count)." }));
      }
      listEl.appendChild(K.groupHead("Ideas"));
      listEl.appendChild(h("div.kp-templates", TEMPLATES.map((t) => h("button.kp-template", { type: "button", onclick: () => edit(Object.assign({ enabled: true }, JSON.parse(JSON.stringify(t))), true) },
        h("span.kp-eyebrow", { text: schedText(t.schedule) }), h("b", { text: t.title }), h("small", { text: t.task })))));
    }

    // ── Editor ──
    function edit(r, isTemplate) {
      const fresh = !r || isTemplate;
      editing = Object.assign({ id: null, title: "", task: "", schedule: { kind: "daily", at: "09:00", weekday: 1 }, enabled: true, paused_reason: null, fails: 0 }, r ? JSON.parse(JSON.stringify(r)) : {});
      if (isTemplate) editing.id = null;
      editing.schedule = Object.assign({ kind: "daily", at: "09:00", weekday: 1 }, editing.schedule || {});
      const s = editing.schedule;

      const title = h("input.field.wide", { type: "text", value: editing.title, placeholder: "e.g. Morning briefing", "aria-label": "Title", maxlength: "80" });
      const task = h("textarea.field.wide", { rows: "4", placeholder: "What should the agent do each time? Be specific about what you want back.", "aria-label": "Task" });
      task.value = editing.task;
      const err = h("div.kp-fld-err", { role: "alert" });

      const seg = h("div.seg", { role: "radiogroup", "aria-label": "How often" }, KINDS.map(([v, l]) => {
        const input = h("input", { type: "radio", name: "kpSchedKind", value: v });
        input.checked = s.kind === v;
        input.addEventListener("change", () => { s.kind = v; syncSched(); });
        return h("label", input, h("span", { text: l }));
      }));
      const time = h("input.field.kp-time", { type: "time", value: s.at || "09:00", "aria-label": "Time", step: "300" });
      time.addEventListener("input", () => syncSched());
      const min0 = parseInt(String(s.at || "").split(":")[1], 10) || 0;
      const minuteSel = K.select(Array.from({ length: 12 }, (_, i) => [String(i * 5).padStart(2, "0"), `at :${String(i * 5).padStart(2, "0")}`]),
        String((Math.round(min0 / 5) * 5) % 60).padStart(2, "0"), () => syncSched(), "Minute past the hour");
      const daySel = K.select(DAYS.map((d, i) => [i, d]), Number(s.weekday) || 0, (v) => { s.weekday = Number(v); syncSched(); }, "Day of the week");
      const sum = h("span.kp-sched-sum", { "aria-live": "polite" });
      const schedCtrl = h("div.kp-sched-ctrl", daySel.el, time, minuteSel.el, sum);
      if (s.kind === "hourly") time.value = "09:00";
      function syncSched() {
        daySel.el.classList.toggle("hidden", s.kind !== "weekly");
        time.classList.toggle("hidden", s.kind === "hourly");
        minuteSel.el.classList.toggle("hidden", s.kind !== "hourly");
        s.at = s.kind === "hourly" ? `00:${minuteSel.input.value}` : time.value || "09:00";
        sum.textContent = schedText(s);
      }
      syncSched();

      const enabled = K.sw(editing.enabled !== false && !editing.paused_reason, null, "Enabled");
      const saveBtn = btn("primary", fresh ? "Create routine" : "Save", null, null, { type: "submit" });
      const cancel = btn("secondary", "Cancel", () => close());
      const del = !fresh ? btn("ghost.kp-danger-text", "Delete", async (e) => {
        const b = e.currentTarget;
        if (!(await K.confirm("Delete this routine?", `“${editing.title}” won't run again. Past jobs stay in Jobs.`, "Delete", true))) return;
        await busy(b, async () => { await api.invoke("routine_delete", { id: editing.id }); routines = routines.filter((x) => x.id !== editing.id); K.toast("Routine deleted"); close(); });
      }, "trash") : null;
      const runNow = !fresh ? btn("secondary", "Run now", (e) => busy(e.currentTarget, async () => { await api.invoke("routine_run", { id: editing.id }); K.toast("Started. See Jobs."); }), "play") : null;

      const form = h("form.card.kp-editor", { novalidate: true, onsubmit: async (e) => {
        e.preventDefault();
        const t = title.value.trim(), k = task.value.trim();
        if (!t) { err.textContent = "Give it a short title."; title.focus(); return; }
        if (!k) { err.textContent = "Describe what the agent should do."; task.focus(); return; }
        err.textContent = "";
        const r2 = Object.assign({}, editing, { title: t, task: k, schedule: Object.assign({}, s), enabled: enabled.input.checked });
        if (r2.enabled) { r2.paused_reason = null; r2.fails = 0; }
        if (!r2.id) delete r2.id;
        const res = await save(r2, saveBtn);
        if (res) { K.toast(fresh ? "Routine created" : "Saved"); close(); }
      } },
        editing.paused_reason ? h("div.kp-alert.warn.kp-inline-alert", icon("pause"), h("div", h("b", { text: "Paused" }), h("p", { text: `${editing.paused_reason} Turn it on and save to resume.` }))) : null,
        h("div.row", h("div.label", h("b", { text: "Title" })), h("div.ctrl.kp-grow", title)),
        h("div.row.stack", h("div.label", h("b", { text: "Task" }), h("small", { text: "Written like you'd ask Kite. The agent gets the same tools and safety rules as any job." })), task),
        h("div.row", h("div.label", h("b", { text: "Schedule" }), h("small", { text: "Runs while Kite is open." })), h("div.ctrl", seg)),
        h("div.row", h("div.label", h("b", { text: "When" })), h("div.ctrl", schedCtrl)),
        h("div.row", h("div.label", h("b", { text: "On" }), h("small", { text: "Turn off to keep the routine without running it." })), h("div.ctrl", enabled.el)),
        h("div.kp-editor-foot", del, runNow, h("span.spacer"), err, cancel, saveBtn));

      clear(editEl).append(
        btn("ghost.kp-back", "Routines", () => close(), "back"),
        h("header.page-head", h("h1", { text: fresh ? "New routine" : editing.title || "Routine" }),
          h("p", { text: fresh ? "Kite runs this as a background job on your schedule." : [editing.last_run ? `Last ran ${ago(editing.last_run)}` : "Hasn't run yet", editing.next_run ? `next ${when(editing.next_run)}` : ""].filter(Boolean).join(" · ") })),
        form);
      head.classList.add("hidden"); listEl.classList.add("hidden"); editEl.classList.remove("hidden");
      scrollTop();
      title.focus({ preventScroll: true });
    }
    function close() {
      editing = null;
      editEl.classList.add("hidden"); head.classList.remove("hidden"); listEl.classList.remove("hidden");
      paintList(); load(); scrollTop();
    }
    function scrollTop() { const s = root.closest(".scroll") || document.getElementById("scroll"); if (s) s.scrollTop = 0; }

    const offs = [api.on("routines", (ev) => { if (Array.isArray(ev.routines)) { routines = ev.routines; if (!editing) paintList(); } })];
    paintList();
    load().then(() => {
      const q = new URLSearchParams(location.search).get("edit");
      if (q) { const r = routines.find((x) => x.id === q); if (r) edit(r); }
    });
    return { show() { if (!editing) load(); }, destroy() { offs.forEach((f) => f()); } };
  }

  window.KitePages.routines = { title: "Routines", icon: K.iconHTML("routines"), render, _schedText: schedText };
})();
