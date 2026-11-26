// Kite settings pages: an in-browser stand-in for the Rust backend, used only when Tauri is absent
// (demo.html, or settings.html opened in a plain browser). It keeps state and streams fake job
// events so every page renders filled-in and live.
//
// Query flags (demo.html?…): nostream (freeze the clock-driven events) · signedout (connectors) ·
// browser=off · jobs=empty · routines=empty
(() => {
  "use strict";
  const Q = new URLSearchParams(location.search);
  const clone = (v) => JSON.parse(JSON.stringify(v));
  const HOME = "/Users/you";
  const JOBS = `${HOME}/Kite/Jobs`;
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

  function create(emit) {
    const now = Date.now();
    const min = 60e3, hr = 3600e3, day = 86400e3;
    const folder = (title, t) => `${JOBS}/${new Date(t || now).toISOString().slice(0, 10)} ${title}`;

    // ───────────── Jobs ─────────────
    const jobs = new Map();
    const logs = new Map();
    const tasks = new Map();
    const add = (j, task, log) => { jobs.set(j.id, Object.assign({ routine: null, error: null, result: null, needs: [], plan: [], started_at: null, finished_at: null }, j)); tasks.set(j.id, task || j.title); logs.set(j.id, log || []); };
    if (Q.get("jobs") !== "empty") {
      add({ id: "j1", title: "One-page PDF on home solar", status: "running", created_at: now - 4 * min - 10e3, started_at: now - 4 * min,
        status_line: "Drafting the text", folder: folder("Home solar one-pager"),
        plan: [{ step: "Look up 2026 install costs", status: "completed" }, { step: "Compare panel types", status: "completed" }, { step: "Draft the text", status: "in_progress" }, { step: "Lay out the PDF", status: "pending" }, { step: "Check the numbers", status: "pending" }] },
      "Make a one-page PDF about whether home solar is worth it in 2026, with costs and payback time.",
      ["Plan: 5 steps", "Search: average cost of residential solar 2026", "Reading: energy.gov/eere/solar/homeowners-guide", "Reading: nrel.gov/docs/pv-cost-benchmark", "Search: monocrystalline vs polycrystalline efficiency", "$ mkdir -p output && cd output", "Wrote notes.md (2.1 KB)", "Drafting the text…"]);
      add({ id: "j2", title: "Tidy the website repo", status: "needs_you", created_at: now - 9 * min, started_at: now - 9 * min,
        status_line: "Waiting for your yes", folder: folder("Tidy the website repo"),
        plan: [{ step: "Read the project", status: "completed" }, { step: "Install packages", status: "in_progress" }, { step: "Fix lint errors", status: "pending" }],
        needs: [{ request: "req-2a", kind: "command", text: "Install the project's packages. This runs outside the job folder.", detail: { command: "npm install --no-audit", cwd: "~/Desktop/site" }, options: [] }] },
      "Clean up the lint errors in ~/Desktop/site and tell me what changed.",
      ["Reading: ~/Desktop/site/package.json", "Reading: ~/Desktop/site/.eslintrc", "Needs approval: npm install --no-audit"]);
      add({ id: "j8", title: "Plan a weekend in Lisbon", status: "needs_you", created_at: now - 2 * min, started_at: now - 2 * min,
        status_line: "Waiting for your answer", folder: folder("Weekend in Lisbon"),
        plan: [{ step: "Pick dates", status: "in_progress" }, { step: "Find flights and a hotel", status: "pending" }, { step: "Write the itinerary", status: "pending" }],
        needs: [{ request: "req-8a", kind: "question", text: "Which weekend works for you?", detail: "", options: ["Dec 5–7", "Dec 12–14", "Jan 9–11"] }] },
      "Plan a 3-day weekend in Lisbon: flights from London, a hotel near Alfama, and a day-by-day plan.", ["Asked: Which weekend works for you?"]);
      add({ id: "j6", title: "Summarize this week's Linear issues", status: "queued", created_at: now - 30e3, status_line: "Waiting for a free slot", folder: folder("Linear weekly summary") },
        "Summarize this week's Linear issues for the Mobile team into a short doc.");
      add({ id: "j3", title: "Compare 3 standing desks", status: "done", created_at: now - 52 * min, started_at: now - 52 * min, finished_at: now - 41 * min,
        status_line: "Done", folder: folder("Standing desks", now - 52 * min),
        plan: [{ step: "Shortlist desks under $700", status: "completed" }, { step: "Compare specs and reviews", status: "completed" }, { step: "Write the comparison", status: "completed" }],
        result: { answer: "The Flexispot E7 is the best value: it's the steadiest at full height and costs $120 less than the Uplift V2. Everything is in the PDF and the spreadsheet.",
          artifacts: [`${folder("Standing desks", now - 52 * min)}/output/standing-desks.pdf`, `${folder("Standing desks", now - 52 * min)}/output/standing-desks.csv`],
          next_actions: ["Email this to me", "Add a fourth desk under $400", "Find the best Black Friday price"] } },
      "Compare 3 standing desks under $700 and recommend one.",
      ["Plan: 3 steps", "Search: best standing desk 2026 stability test", "Reading: wirecutter.com/reviews/best-standing-desk", "Reading: rtings.com/desk/tests/stability", "Wrote output/standing-desks.csv", "$ python3 make_pdf.py", "Wrote output/standing-desks.pdf (184 KB)", "ANSWER: The Flexispot E7 is the best value…"]);
      add({ id: "j4", title: "Draft replies to unread email", status: "cut_off", created_at: now - 3 * hr, started_at: now - 3 * hr, finished_at: now - 3 * hr + 6 * min,
        status_line: "Kite quit before this finished", folder: folder("Email replies", now - 3 * hr),
        plan: [{ step: "Read unread email", status: "completed" }, { step: "Draft replies", status: "in_progress" }, { step: "Save drafts", status: "pending" }] },
      "Draft short replies to my unread email from today. Don't send anything.", ["Gmail: 7 unread", "Drafting reply 1 of 7…"]);
      add({ id: "j5", title: "Deploy the portfolio site", status: "failed", created_at: now - 26 * hr, started_at: now - 26 * hr, finished_at: now - 26 * hr + 3 * min,
        status_line: "Stopped", folder: folder("Deploy portfolio", now - 26 * hr), error: "The Vercel CLI isn't signed in. Run `vercel login` in Terminal, then try again.",
        plan: [{ step: "Build the site", status: "completed" }, { step: "Deploy to Vercel", status: "in_progress" }] },
      "Deploy ~/Projects/portfolio to Vercel.", ["$ npm run build", "Built in 8.2 s", "$ vercel deploy --prod", "Error: No existing credentials found. Please run `vercel login`."]);
      add({ id: "j7", title: "Rename screenshots by date", status: "cancelled", created_at: now - 30 * hr, started_at: now - 30 * hr, finished_at: now - 30 * hr + 40e3,
        status_line: "Cancelled", folder: folder("Rename screenshots", now - 30 * hr) }, "Rename the screenshots on my Desktop by date.");
    }
    const summary = (j) => clone(j);
    const push = (j) => emit({ type: "job", job: summary(j) });
    const log = (id, text) => { (logs.get(id) || logs.set(id, []).get(id)).push(text); emit({ type: "job_log", id, text }); };

    // Stream j1 forward: log lines, plan steps, then a result.
    const script = [
      [1600, "log", "Wrote draft.md (3.4 KB)"],
      [1400, "step", "Laying out the PDF"],
      [1200, "log", "$ python3 -m pip install --user reportlab"],
      [1500, "log", "$ python3 make_pdf.py"],
      [1600, "log", "Wrote output/home-solar-2026.pdf (212 KB)"],
      [1400, "step", "Checking the numbers"],
      [1600, "log", "Reading: eia.gov/electricity/monthly"],
      [1800, "done"],
    ];
    async function stream() {
      if (Q.has("nostream")) return;
      for (const [wait, kind, text] of script) {
        await sleep(wait);
        const j = jobs.get("j1");
        if (!j || j.status !== "running") return;
        if (kind === "log") log("j1", text);
        if (kind === "step") {
          const i = j.plan.findIndex((s) => s.status === "in_progress");
          if (i >= 0) j.plan[i].status = "completed";
          if (j.plan[i + 1]) j.plan[i + 1].status = "in_progress";
          j.status_line = text;
          log("j1", text + "…");
          push(j);
        }
        if (kind === "done") {
          j.plan.forEach((s) => (s.status = "completed"));
          j.status = "done"; j.status_line = "Done"; j.finished_at = Date.now();
          j.result = { answer: "Solar pays for itself in about 8 years for a typical home. The one-pager has costs, savings and a payback chart.",
            artifacts: [`${j.folder}/output/home-solar-2026.pdf`], next_actions: ["Make it two pages with sources", "Redo it for a flat in London"] };
          log("j1", "ANSWER: Solar pays for itself in about 8 years…");
          push(j);
          // The queued job gets the free slot.
          const q = jobs.get("j6");
          if (q && q.status === "queued") { await sleep(900); q.status = "running"; q.started_at = Date.now(); q.status_line = "Reading Linear"; q.plan = [{ step: "List this week's issues", status: "in_progress" }, { step: "Group by project", status: "pending" }, { step: "Write the summary", status: "pending" }]; push(q); log("j6", "Linear: list_issues(team: Mobile, updated: 7d)"); }
        }
      }
    }
    setTimeout(stream, 400);

    function resumeJob(j, line) {
      j.status = "running"; j.needs = []; j.status_line = line || "Working";
      const i = j.plan.findIndex((s) => s.status === "in_progress");
      push(j);
      setTimeout(() => {
        if (j.status !== "running") return;
        if (i >= 0) { j.plan[i].status = "completed"; if (j.plan[i + 1]) j.plan[i + 1].status = "in_progress"; }
        j.status_line = j.plan[i + 1] ? j.plan[i + 1].step : "Wrapping up";
        push(j);
      }, 1800);
    }
    let jobSeq = 100;

    // ───────────── Routines ─────────────
    const at = (hh, mm, dayOffset) => { const d = new Date(); d.setHours(hh, mm, 0, 0); d.setDate(d.getDate() + (dayOffset || 0)); return d.getTime(); };
    let routines = Q.get("routines") === "empty" ? [] : [
      { id: "r1", title: "Morning briefing", task: "Summarize my calendar, unread email and anything due today in five bullets.", schedule: { kind: "weekdays", at: "08:30", weekday: 1 }, enabled: true, last_run: at(8, 30), next_run: at(8, 30, 1), fails: 0, paused_reason: null },
      { id: "r2", title: "Expenses to a spreadsheet", task: "Collect this week's receipts from Gmail into expenses.csv with date, merchant and amount.", schedule: { kind: "weekly", at: "17:00", weekday: 5 }, enabled: true, last_run: now - 6 * day, fails: 0, paused_reason: null },
      { id: "r3", title: "Check the portfolio site is up", task: "Open my portfolio site and tell me if anything is broken.", schedule: { kind: "hourly", at: "00:15", weekday: 0 }, enabled: true, last_run: now - 40 * min, next_run: null, fails: 3, paused_reason: "Failed 3 times in a row: the site didn't load (timeout after 30 s)." },
      { id: "r4", title: "Weekly reading list", task: "Find 5 good articles about on-device AI from this week.", schedule: { kind: "weekly", at: "09:00", weekday: 0 }, enabled: false, last_run: now - 13 * day, fails: 0, paused_reason: null },
    ];
    function nextRun(r) {
      if (!r.enabled || r.paused_reason) return null;
      const [hh, mm] = String(r.schedule.at || "09:00").split(":").map(Number);
      const d = new Date();
      if (r.schedule.kind === "hourly") { d.setMinutes(mm, 0, 0); if (d <= new Date()) d.setHours(d.getHours() + 1); return d.getTime(); }
      d.setHours(hh, mm, 0, 0);
      for (let i = 0; i < 8; i++) {
        const ok = d > new Date() && (r.schedule.kind === "daily" || (r.schedule.kind === "weekdays" && d.getDay() % 6 !== 0) || (r.schedule.kind === "weekly" && d.getDay() === Number(r.schedule.weekday)));
        if (ok) return d.getTime();
        d.setDate(d.getDate() + 1);
      }
      return null;
    }

    // ───────────── Memory ─────────────
    const today = new Date(), iso = (d) => d.toISOString().slice(0, 10);
    const dayAgo = (n) => { const d = new Date(today); d.setDate(d.getDate() - n); return d; };
    const mem = {
      "profile.md": "# About you\n\n- Prefers short answers with the steps numbered  ·  2026-11-02\n- Works as a product designer; uses Figma, Linear and Notion every day  ·  2026-11-02\n- Lives in London (GMT)  ·  2026-11-10\n",
      "notes.md": "# Things to remember\n\n- The Wi-Fi password for the studio is on the fridge, never type it anywhere  ·  2026-11-12\n- Mum's birthday is 14 March  ·  2026-11-18\n- Standing desk budget is $700  ·  2026-11-26\n",
      "howtos.md": "# How-tos\n\n- Export from Figma as PDF: File → Export frames to PDF  ·  2026-11-20\n- The portfolio deploys with `vercel deploy --prod` from ~/Projects/portfolio  ·  2026-11-25\n",
      "dictionary.md": "# Dictionary\n\n- Kite\n- Supertonic\n- Flexispot\n- Alfama\n",
    };
    for (let i = 0; i < 9; i++) {
      const d = dayAgo(i);
      mem[`history/${iso(d)}.md`] = `# ${iso(d)}\n\n### 09:12 · push-to-talk\nQ: What's this chart showing?\nA: Monthly signups; the dip in March is the pricing change.\n\n### 14:03 · talk\nQ: Remind me how to export this as PDF\nA: File → Export frames to PDF, then pick a folder.\n`;
    }
    const memMod = {};
    Object.keys(mem).forEach((k, i) => { memMod[k] = k.startsWith("history/") ? Date.parse(k.slice(8, 18)) + 15 * hr : now - (i + 1) * 3 * hr; });

    // ───────────── Connectors ─────────────
    const app = (id, name, description, connected, enabled) => ({ id, name, description, logoUrl: null, installUrl: `https://chatgpt.com/apps/${id}`, isAccessible: connected, isEnabled: enabled });
    const conn = {
      signed_in: !Q.has("signedout"),
      apps: [
        app("gmail", "Gmail", "Search, read and draft email.", true, true),
        app("google-calendar", "Google Calendar", "See and plan your events.", true, true),
        app("google-drive", "Google Drive", "Find and read your Docs, Sheets and files.", true, false),
        app("notion", "Notion", "Search and update your pages and databases.", false, false),
        app("slack", "Slack", "Read channels and draft messages.", false, false),
        app("linear", "Linear", "Track issues, projects and cycles.", true, true),
        app("github", "GitHub", "Browse repos, issues and pull requests.", false, false),
      ],
      plugins: [
        { id: "documents", name: "Documents", description: "Make and edit PDF, Word, Excel and PowerPoint files.", installed: true },
        { id: "vercel", name: "Vercel", description: "Deploy sites and check deployments.", installed: false },
        { id: "figma", name: "Figma", description: "Read frames and export assets.", installed: false },
      ],
      mcp: [
        { name: "filesystem-notes", kind: "stdio", command: "npx -y @modelcontextprotocol/server-filesystem ~/Notes", status: "connected", auth: "none", tools: 11 },
        { name: "sentry", kind: "http", url: "https://mcp.sentry.dev/mcp", status: "connected", auth: "needs_login", tools: 0 },
        { name: "postgres-local", kind: "stdio", command: "uvx mcp-server-postgres postgresql://localhost/app", status: "failed", auth: "none", tools: 0, error: "Exited with code 1: connection refused (localhost:5432)" },
        { name: "context7", kind: "http", url: "https://mcp.context7.com/mcp", status: "connected", auth: "ok", tools: 2, source: "codex" },
      ],
      kite_mcp: ["filesystem-notes", "sentry", "postgres-local"],
    };

    // ───────────── Browser & settings ─────────────
    let browser = Q.get("browser") === "off"
      ? { connected: false, browser: null, browser_version: null, ext_version: null, port: 47823, extension_path: "/Applications/Kite.app/Contents/Resources/browser-extension" }
      : { connected: true, browser: "Google Chrome", browser_version: "142.0.7444.60", ext_version: "0.1.0", port: 47823, extension_path: "/Applications/Kite.app/Contents/Resources/browser-extension" };
    const settings = {
      drive_remember_yes: true, drive_max_steps: 40, dictation_key: "right_option",
      quiet_on_calls: true, quiet_on_share: true, quiet_on_focus: false, open_at_login: false, user_name: "", obsidian_vault: "",
      agents_max_running: 4, agents_keep_days: 30, agents_model: "",
      model_choices: [{ id: "gpt-5.5", label: "GPT-5.5" }, { id: "gpt-5.5-mini", label: "GPT-5.5 mini" }, { id: "gpt-5.3-codex", label: "GPT-5.3 Codex" }],
    };

    // ───────────── invoke ─────────────
    async function invoke(cmd, a) {
      a = a || {};
      await sleep(cmd.endsWith("_list") || cmd === "get_settings" ? 60 : 220);
      switch (cmd) {
        case "jobs_list": return [...jobs.values()].map(summary);
        case "job_get": { const j = jobs.get(a.id); if (!j) throw new Error("No such job"); return Object.assign(summary(j), { task: tasks.get(a.id), log: (logs.get(a.id) || []).slice() }); }
        case "job_cancel": { const j = jobs.get(a.id); if (j) { j.status = "cancelled"; j.needs = []; j.status_line = "Cancelled"; j.finished_at = Date.now(); push(j); } return null; }
        case "job_delete": jobs.delete(a.id); emit({ type: "jobs", jobs: [...jobs.values()].map(summary) }); return null;
        case "job_resume": { const j = jobs.get(a.id); if (j) { j.finished_at = null; log(a.id, "Resumed"); resumeJob(j, "Picking up where it left off"); } return null; }
        case "job_answer": {
          const j = jobs.get(a.id); if (!j) return null;
          const ans = a.answer;
          const said = typeof ans === "string" ? ans : ans.text || ans.choice;
          log(a.id, `You: ${said}`);
          if (ans === "deny") { j.needs = j.needs.filter((n) => n.request !== a.request); j.status = "running"; j.status_line = "Skipping that step"; push(j); return null; }
          resumeJob(j, ans.choice ? `Going with ${ans.choice}` : "Continuing");
          return null;
        }
        case "job_follow_up": {
          const j = jobs.get(a.id); if (!j) return null;
          log(a.id, `You: ${a.text}`);
          if (j.status !== "running") { j.status = "running"; j.result = null; j.finished_at = null; j.plan = [{ step: a.text, status: "in_progress" }]; }
          j.status_line = "Working on your follow-up"; push(j); return null;
        }
        case "job_spawn": {
          const id = `j${++jobSeq}`, t = Date.now();
          add({ id, title: a.title, status: "queued", created_at: t, status_line: "Starting", folder: folder(a.title) }, a.task);
          push(jobs.get(id));
          setTimeout(() => { const j = jobs.get(id); if (!j || j.status !== "queued") return; j.status = "running"; j.started_at = Date.now(); j.status_line = "Making a plan"; j.plan = [{ step: "Understand the task", status: "in_progress" }, { step: "Do the work", status: "pending" }, { step: "Write up the result", status: "pending" }]; push(j); log(id, "Plan: 3 steps"); }, 1200);
          return id;
        }
        case "job_open": console.info("[preview] open", a.path || jobs.get(a.id)?.folder, a.reveal ? "(reveal)" : ""); return null;

        case "routines_list": return routines.map((r) => Object.assign(clone(r), { next_run: nextRun(r) }));
        case "routine_save": {
          const r = clone(a.routine);
          if (!r.id) r.id = `r${Date.now()}`;
          r.fails = r.paused_reason ? r.fails || 0 : 0;
          r.next_run = nextRun(r);
          const i = routines.findIndex((x) => x.id === r.id);
          if (i >= 0) routines[i] = Object.assign(routines[i], r); else routines.push(Object.assign({ last_run: null }, r));
          return clone(routines.find((x) => x.id === r.id));
        }
        case "routine_delete": routines = routines.filter((r) => r.id !== a.id); return null;
        case "routine_run": { const r = routines.find((x) => x.id === a.id); if (r) { r.last_run = Date.now(); await invoke("job_spawn", { title: r.title, task: r.task }); } return null; }

        case "memory_files": return Object.keys(mem).map((name) => ({ name, size: new Blob([mem[name]]).size, modified: memMod[name] }));
        case "memory_read": if (!(a.name in mem)) throw new Error("No such file"); return mem[a.name];
        case "memory_write": mem[a.name] = String(a.text); memMod[a.name] = Date.now(); return null;
        case "memory_forget": {
          const q = String(a.query || "").toLowerCase().trim(), removed = [];
          if (!q) return removed;
          for (const k of Object.keys(mem)) {
            if (k.startsWith("history/")) continue;
            const keep = mem[k].split("\n").filter((l) => { const hit = l.startsWith("- ") && l.toLowerCase().includes(q); if (hit) removed.push(l.slice(2).split("  ·  ")[0]); return !hit; });
            if (keep.length !== mem[k].split("\n").length) { mem[k] = keep.join("\n"); memMod[k] = Date.now(); emit({ type: "memory_changed", file: k }); }
          }
          return removed;
        }

        case "connectors_state": if (!conn.signed_in) return { signed_in: false, error: "Sign in to ChatGPT in Kite first.", apps: [], plugins: [], mcp: [], kite_mcp: [] }; return clone(conn);
        case "connector_open": console.info("[preview] open", a.url); return null;
        case "app_set_enabled": { const x = conn.apps.find((p) => p.id === a.id); if (x) x.isEnabled = !!a.enabled; return null; }
        case "plugin_install": { await sleep(900); const p = conn.plugins.find((x) => x.id === a.id); if (p) p.installed = true; return null; }
        case "mcp_add": {
          const e = a.entry;
          if (conn.mcp.some((m) => m.name === e.name)) throw new Error(`A server named “${e.name}” already exists.`);
          conn.mcp.push({ name: e.name, kind: e.transport, command: e.transport === "stdio" ? [e.command, ...(e.args || [])].join(" ") : undefined, url: e.url, status: "starting", auth: e.transport === "http" ? "needs_login" : "none", tools: 0 });
          conn.kite_mcp.push(e.name);
          setTimeout(() => { const m = conn.mcp.find((x) => x.name === e.name); if (m) { m.status = "connected"; m.tools = 4; emit({ type: "connectors_changed" }); } }, 1500);
          return null;
        }
        case "mcp_remove": conn.mcp = conn.mcp.filter((m) => m.name !== a.name); conn.kite_mcp = conn.kite_mcp.filter((n) => n !== a.name); return null;
        case "mcp_login": { await sleep(800); const m = conn.mcp.find((x) => x.name === a.name); if (m) m.auth = "ok"; return { url: `https://example.com/oauth/${a.name}` }; }

        case "browser_status": return clone(browser);
        case "browser_reveal_extension": console.info("[preview] reveal", browser.extension_path); if (!browser.connected) setTimeout(() => { browser = Object.assign(browser, { connected: true, browser: "Google Chrome", browser_version: "142.0.7444.60", ext_version: "0.1.0" }); }, 2500); return null;
        case "browser_test": { await sleep(900); if (!browser.connected) throw new Error("The extension isn't connected."); return { ok: true, ms: 412, title: "Kite browser test" }; }

        case "get_settings": return clone(settings);
        case "save_settings": Object.assign(settings, a.patch || {}); emit({ type: "settings", settings: clone(settings) }); return clone(settings);
        default: console.info("[preview] invoke", cmd, a); return null;
      }
    }
    return { invoke, jobs, emit };
  }

  window.KitePagesMock = { create };
})();
