// Settings → Jobs: background agents. A list (needs-you first, then running, then recent) and a
// detail view with the live plan, log, result, needs-you cards and a follow-up box.
// Events: job {job}, job_log {id,text}, jobs {jobs}. Commands: see INTEGRATION.md.
(() => {
  "use strict";
  const K = window.KitePagesKit;
  const { h, icon, btn, busy, clear, toMs, duration, ago, basename, tildify } = K;

  const STATUS = {
    needs_you: { label: "Needs you", pill: "warn", ico: "hand", tone: "warn" },
    running: { label: "Running", pill: "run", ico: null, tone: "run" },
    queued: { label: "Queued", pill: "muted", ico: "clock", tone: "muted" },
    done: { label: "Done", pill: "ok", ico: "check", tone: "ok" },
    failed: { label: "Failed", pill: "bad", ico: "x", tone: "bad" },
    cancelled: { label: "Cancelled", pill: "muted", ico: "stop", tone: "muted" },
    cut_off: { label: "Cut off", pill: "warn", ico: "pause", tone: "warn" },
  };
  const ACTIVE = ["needs_you", "running", "queued"];
  const st = (j) => STATUS[j.status] || STATUS.queued;
  const isActive = (j) => ACTIVE.includes(j.status);
  const EXAMPLES = [
    "Make a one-page PDF about home solar costs",
    "Compare 3 standing desks under $700",
    "Summarize this week's Linear issues into a doc",
  ];

  function statusIcon(j) {
    const s = st(j);
    return h(`span.kp-sicon.${s.tone}`, { "aria-hidden": "true" }, s.ico ? icon(s.ico) : K.spinner());
  }
  function statusPill(j) {
    const s = st(j);
    return h(`span.pill.${s.pill}`, { text: s.label });
  }
  // Elapsed time: live while running (ticker updates [data-since]).
  function elapsedEl(j) {
    const start = toMs(j.started_at || j.created_at), end = toMs(j.finished_at);
    const el = h("span.kp-elapsed.mono");
    if (isFinite(end) || !isActive(j)) el.textContent = isFinite(start) && isFinite(end) ? duration(end - start) : "";
    else if (isFinite(start) && j.status !== "queued") { el.dataset.since = String(start); el.textContent = duration(Date.now() - start); }
    return el;
  }
  const planDone = (j) => (j.plan || []).filter((p) => p.status === "completed").length;
  const planNow = (j) => (j.plan || []).find((p) => p.status === "in_progress");

  function progress(j) {
    const n = (j.plan || []).length;
    if (!n) return null;
    const d = planDone(j);
    const bar = h("span.kp-prog", { role: "progressbar", "aria-valuemin": "0", "aria-valuemax": String(n), "aria-valuenow": String(d), "aria-label": "Plan progress" }, h("i"));
    bar.firstChild.style.width = `${Math.round((100 * d) / n)}%`;
    return h("span.kp-progwrap", bar, h("span.kp-progtext", { text: `${d} of ${n}` }));
  }

  // Derive a short title from a task the user typed.
  function titleFrom(task) {
    let t = task.replace(/\s+/g, " ").trim().split(/(?<=[.!?])\s/)[0];
    t = t.replace(/^(please\s+|can you\s+|could you\s+|agent:\s*|take this off my plate:?\s*|in the background,?\s*)/i, "");
    if (t.length > 60) t = t.slice(0, 57).replace(/\s+\S*$/, "") + "…";
    return t.charAt(0).toUpperCase() + t.slice(1);
  }

  // ───────────── Needs-you cards ─────────────
  const KIND = {
    command: { eyebrow: "Needs a yes", title: "Run a command?", ico: "terminal", always: true },
    file_change: { eyebrow: "Needs a yes", title: "Change files?", ico: "edit", always: true },
    permissions: { eyebrow: "Needs a yes", title: "Allow more access?", ico: "shield", always: true },
    question: { eyebrow: "Question", title: null, ico: "question" },
    elicitation: { eyebrow: "Question from a connector", title: null, ico: "question" },
    mac_step: { eyebrow: "Needs your Mac", title: "Let Kite use your screen?", ico: "hand" },
    folder: { eyebrow: "Needs a folder", title: "Allow access to a folder?", ico: "folder" },
    browser_tab: { eyebrow: "Needs your browser", title: null, ico: "browser" },
    // An MCP tool-call approval: an elicitation whose options are exactly approve / deny.
    approval: { eyebrow: "A connector asks", title: null, ico: "shield" },
  };
  // What "always" covers, per kind (the button says it).
  const ALWAYS = {
    command: ["Always allow this command", "Don't ask again for this exact command in this job"],
    file_change: ["Allow these files for this job", "Don't ask again for changes to these files in this job"],
    permissions: ["Allow for this whole job", "Keep this access (only these exact paths) for the rest of this job"],
  };
  const isYesNo = (need) => {
    const o = Array.isArray(need.options) ? need.options.map(String) : [];
    return need.kind === "elicitation" && o.length === 2 && o.includes("approve") && o.includes("deny");
  };

  function detailParts(need) {
    const d = need.detail;
    if (d && typeof d === "object") return { command: d.command || d.cmd || "", cwd: d.cwd || need.cwd || "", text: d.text || d.reason || "", diff: d.diff || "", paths: d.paths || d.files || [] };
    return { command: need.kind === "command" ? String(d || "") : "", cwd: need.cwd || "", text: need.kind === "command" ? "" : String(d || ""), diff: "", paths: [] };
  }

  function codeBlock(text, diff) {
    const pre = h("pre.kp-code");
    String(text).split("\n").forEach((line, i, all) => {
      const cls = diff ? (/^\+(?!\+\+)/.test(line) ? "add" : /^-(?!--)/.test(line) ? "del" : /^@@/.test(line) ? "hunk" : "") : "";
      pre.appendChild(cls ? h(`span.${cls}`, { text: line }) : document.createTextNode(line));
      if (i < all.length - 1) pre.appendChild(document.createTextNode("\n"));
    });
    return pre;
  }

  function needCard(job, need, api, opts) {
    const yesNo = isYesNo(need);
    const kind = yesNo ? KIND.approval : KIND[need.kind] || KIND.question;
    const parts = detailParts(need);
    const card = h("div.card.kp-need", { dataset: { request: need.request }, role: "group", "aria-label": `${kind.eyebrow}: ${job.title}` });
    const status = h("div.kp-need-sent", { "aria-live": "polite" });
    const answer = (value, b) => busy(b, async () => {
      card.querySelectorAll("button, input").forEach((x) => (x.disabled = true));
      await api.invoke("job_answer", { id: job.id, request: need.request, answer: value });
      card.classList.add("answered");
      status.textContent = "Sent. The agent is continuing…";
    }).finally(() => { if (!card.classList.contains("answered")) card.querySelectorAll("button, input").forEach((x) => (x.disabled = false)); });

    const head = h("div.kp-need-head",
      h("span.kp-need-ico", icon(kind.ico)),
      h("div.kp-need-titles",
        h("span.kp-eyebrow", { text: opts && opts.showJob ? `${kind.eyebrow} · ${job.title}` : kind.eyebrow }),
        h("b.kp-need-title", { text: kind.title || need.text || "The agent has a question" })),
      opts && opts.onOpen ? h("button.btn.ghost.kp-open-job", { type: "button", onclick: opts.onOpen, "aria-label": `Open ${job.title}` }, "Open", icon("chevron")) : null);
    card.appendChild(head);

    const body = h("div.kp-need-body");
    if (kind.title && need.text) body.appendChild(h("p.kp-need-text", { text: need.text }));
    if (parts.command) body.appendChild(h("div.kp-cmd", codeBlock(`$ ${parts.command}`), parts.cwd ? h("span.kp-cwd", icon("folder"), h("span", { text: tildify(parts.cwd) })) : null));
    if (parts.diff) body.appendChild(codeBlock(parts.diff, true));
    if (parts.paths && parts.paths.length) body.appendChild(h("ul.kp-paths", parts.paths.map((p) => h("li.mono", { text: tildify(p) }))));
    if (parts.text && !parts.command) {
      if (need.kind === "file_change" && /^(\+|-|@@)/m.test(parts.text)) body.appendChild(codeBlock(parts.text, true));
      else body.appendChild(h("p.kp-need-detail", { text: parts.text }));
    }
    if (need.kind === "mac_step") body.appendChild(h("p.kp-need-hint", { text: "Kite asks again on screen and the edges glow while it works. Press Esc or move the mouse to take over." }));
    if (need.kind === "folder") body.appendChild(h("p.kp-need-hint", { text: "macOS may ask you to confirm once." }));
    card.appendChild(body);

    const actions = h("div.kp-need-actions");
    if ((need.kind === "question" || need.kind === "elicitation") && !yesNo) {
      const opts2 = Array.isArray(need.options) ? need.options.filter((o) => o != null) : [];
      if (opts2.length) {
        const choices = h("div.kp-choices", { role: "group", "aria-label": "Choices" });
        opts2.forEach((o) => { const label = typeof o === "object" ? o.label || o.value : String(o); const value = typeof o === "object" ? o.value || o.label : String(o); choices.appendChild(btn("secondary.kp-choice", label, (e) => answer({ choice: String(value) }, e.currentTarget))); });
        actions.appendChild(choices);
      }
      const input = h("input.field.kp-answer-input", { type: "text", placeholder: opts2.length ? "Or type something else…" : "Type your answer…", "aria-label": "Your answer", autocomplete: "off" });
      const send = btn("primary", "Send", null, null, { type: "submit" });
      const form = h("form.kp-answer", { onsubmit: (e) => { e.preventDefault(); const t = input.value.trim(); if (!t) { input.focus(); return; } answer({ text: t }, send); } }, input, send);
      actions.appendChild(form);
      if (need.kind === "elicitation") actions.appendChild(h("div.kp-need-row", btn("ghost", "Decline", (e) => answer("deny", e.currentTarget))));
    } else {
      const row = h("div.kp-need-row");
      const yes = { command: "Approve", file_change: "Approve", permissions: "Allow", mac_step: "Let Kite do it", folder: "Allow access", browser_tab: "Allow" }[need.kind] || "Approve";
      row.appendChild(btn("primary", yes, (e) => answer("approve", e.currentTarget)));
      // Only where the backend offers it: never for a whole folder tree.
      const offered = !Array.isArray(need.options) || !need.options.length || need.options.includes("approve_always");
      if (kind.always && offered && ALWAYS[need.kind]) row.appendChild(btn("secondary", ALWAYS[need.kind][0], (e) => answer("approve_always", e.currentTarget), null, { title: ALWAYS[need.kind][1] }));
      row.appendChild(btn("ghost", need.kind === "mac_step" ? "I'll do it myself" : "Deny", (e) => answer("deny", e.currentTarget)));
      actions.appendChild(row);
    }
    card.append(actions, status);
    return card;
  }

  // Keep needs-you cards (and anything typed into them) across re-renders, keyed by request id.
  function needsInto(container, cache, jobsWithNeeds, api, opts) {
    const want = [];
    for (const j of jobsWithNeeds) for (const n of j.needs || []) want.push([j, n]);
    const keep = new Set(want.map(([j, n]) => `${j.id}/${n.request}`));
    for (const [k, el] of cache) if (!keep.has(k)) { el.remove(); cache.delete(k); }
    want.forEach(([j, n], i) => {
      const key = `${j.id}/${n.request}`;
      let el = cache.get(key);
      if (!el) { el = needCard(j, n, api, opts && opts(j)); cache.set(key, el); }
      if (container.children[i] !== el) container.insertBefore(el, container.children[i] || null);
    });
  }

  // ───────────── Page ─────────────
  function render(root, api) {
    const jobs = new Map();
    const logs = new Map();      // id → [lines] (detail view only)
    let view = { kind: "list", id: null };
    let query = "";
    let loaded = false;
    let paintQ = false;
    const offs = [];

    // Ask box (new job)
    const askInput = h("input", { type: "text", placeholder: "Ask an agent…", "aria-label": "Describe a task for a background agent", autocomplete: "off", spellcheck: "true" });
    const askBtn = h("button.btn.primary.icon-btn", { type: "submit", title: "Start agent", "aria-label": "Start agent" }, icon("arrowUp"));
    const askForm = h("form.ask.kp-ask", { autocomplete: "off", onsubmit: (e) => { e.preventDefault(); spawn(askInput.value); } }, h("span.kp-ask-ico", icon("spark")), askInput, askBtn);
    async function spawn(text) {
      const task = String(text || "").trim();
      if (!task) { askInput.focus(); return; }
      await busy(askBtn, async () => {
        await api.invoke("job_spawn", { title: titleFrom(task), task });
        askInput.value = "";
        K.toast("Agent started. It works in the background.");
        refresh();
      });
    }

    const listEl = h("div.kp-jobs-list");
    const detailEl = h("div.kp-job-detail.hidden");
    const listNeeds = new Map();
    const searchInput = h("input.field.kp-search-input", { type: "search", placeholder: "Search", "aria-label": "Search recent jobs", oninput: () => { query = searchInput.value.trim().toLowerCase(); paint(); } });
    const search = h("label.kp-search", icon("search"), searchInput);

    root.append(
      K.pageHead("Jobs", "Hand off bigger tasks. Agents work in the background in their own folder and ask before touching anything else."),
      askForm,
      h("p.kp-ask-hint", { text: "Results land in ~/Kite/Jobs. You can keep talking to Kite while agents work." }),
      listEl, detailEl);

    // ── List ──
    const sortActive = (a, b) => (ACTIVE.indexOf(a.status) - ACTIVE.indexOf(b.status)) || (toMs(b.created_at) - toMs(a.created_at));
    const sortRecent = (a, b) => (toMs(b.finished_at || b.created_at) || 0) - (toMs(a.finished_at || a.created_at) || 0);

    function jobRow(j) {
      const now = planNow(j);
      let line = j.status === "running" && now ? now.step
        : j.status === "done" && j.result && j.result.answer ? j.result.answer
        : j.status === "failed" && j.error ? j.error
        : j.status_line || "";
      if (line.trim().toLowerCase() === st(j).label.toLowerCase() || /^(stopped|done|cancelled)$/i.test(line.trim())) line = j.status === "cancelled" ? "You stopped it" : "";
      const meta = h("span.kp-job-meta");
      if (line) meta.appendChild(h("span.kp-job-line", { text: line }));
      const prog = isActive(j) && j.status !== "queued" ? progress(j) : null;
      const when = isActive(j) ? null : h("span.kp-when", { text: ago(j.finished_at || j.created_at) });
      return h("button.kp-job", { type: "button", dataset: { id: j.id }, onclick: () => open(j.id), "aria-label": `${j.title}, ${st(j).label}${line ? ", " + line : ""}` },
        statusIcon(j),
        h("span.kp-job-main", h("span.kp-job-title", { text: j.title || "Untitled job" }), meta, prog),
        h("span.kp-job-side", statusPill(j), isActive(j) ? elapsedEl(j) : when),
        icon("chevron", "kp-chev"));
    }

    function paintList() {
      const all = [...jobs.values()];
      const needs = all.filter((j) => j.status === "needs_you" && (j.needs || []).length).sort(sortActive);
      const active = all.filter(isActive).sort(sortActive);
      const recent = all.filter((j) => !isActive(j)).sort(sortRecent);
      const shown = query ? recent.filter((j) => `${j.title} ${j.status_line || ""} ${(j.result && j.result.answer) || ""}`.toLowerCase().includes(query)) : recent;

      // Needs-you cards persist across paints (typed answers survive).
      let needsWrap = listEl.querySelector(".kp-needs-list");
      if (!needsWrap) needsWrap = h("div.kp-needs-list");
      needsInto(needsWrap, listNeeds, needs, api, (j) => ({ showJob: true, onOpen: () => open(j.id) }));
      const searchFocused = document.activeElement === searchInput;

      clear(listEl);
      if (!loaded) { listEl.appendChild(h("div.card.kp-loading", K.spinner(), h("span", { text: "Loading jobs…" }))); return; }
      if (!all.length) {
        listEl.appendChild(h("div.card", K.empty("jobs", "No jobs yet", "Describe a task above, or hold your push-to-talk keys and say “take this off my plate…”.",
          EXAMPLES.map((x) => btn("secondary.kp-chip-btn", x, () => { askInput.value = x; askInput.focus(); })))));
        return;
      }
      if (needs.length) {
        listEl.appendChild(K.groupHead("Needs you", null, h("span.pill.warn.kp-count", { text: String(needs.reduce((n, j) => n + j.needs.length, 0)) })));
        listEl.appendChild(needsWrap);
      }
      const running = active.filter((j) => !(j.status === "needs_you" && (j.needs || []).length));
      if (running.length) {
        listEl.appendChild(K.groupHead("Working now"));
        listEl.appendChild(h("div.card.kp-jobs", running.map(jobRow)));
      }
      if (recent.length) {
        listEl.appendChild(K.groupHead("Recent", search));
        listEl.appendChild(shown.length ? h("div.card.kp-jobs", shown.map(jobRow)) : h("div.card", h("p.kp-none", { text: `No jobs match “${query}”.` })));
        if (searchFocused) searchInput.focus();
      }
    }

    // ── Detail ──
    const D = {};   // stable detail parts
    function buildDetail() {
      D.back = btn("ghost.kp-back", "Jobs", () => close(), "back");
      D.head = h("div.kp-dhead");
      D.task = h("div.kp-task");
      D.needsWrap = h("div.kp-needs-list");
      D.needs = new Map();
      D.result = h("div");
      D.plan = h("div");
      D.logPre = h("pre.kp-log", { tabindex: "0", "aria-label": "Agent log", role: "log", "aria-live": "off" });
      D.stick = true;
      D.logPre.addEventListener("scroll", () => { D.stick = D.logPre.scrollTop + D.logPre.clientHeight >= D.logPre.scrollHeight - 8; });
      D.copy = btn("ghost.kp-mini", "Copy", () => {
        const text = (logs.get(view.id) || []).join("\n");
        (navigator.clipboard ? navigator.clipboard.writeText(text) : Promise.reject()).then(() => K.toast("Log copied"), () => K.toast("Couldn't copy", true));
      }, "copy");
      D.logWrap = h("div", K.groupHead("Log", D.copy), h("div.card.kp-logcard", D.logPre));
      D.followInput = h("input", { type: "text", placeholder: "Tell the agent something…", "aria-label": "Follow-up message", autocomplete: "off" });
      D.followBtn = h("button.btn.primary.icon-btn", { type: "submit", title: "Send", "aria-label": "Send follow-up" }, icon("arrowUp"));
      D.follow = h("form.ask.kp-follow", { onsubmit: (e) => { e.preventDefault(); followUp(D.followInput.value, D.followBtn); } }, D.followInput, D.followBtn);
      D.followHint = h("p.kp-ask-hint");
      append(detailEl, [D.back, D.head, D.task, D.needsWrap, D.result, D.plan, D.logWrap, h("div.kp-follow-wrap", K.groupHead("Follow up"), D.follow, D.followHint)]);
    }
    const append = (el, kids) => kids.forEach((k) => el.appendChild(k));

    async function followUp(text, b) {
      const t = String(text || "").trim();
      if (!t || !view.id) { D.followInput.focus(); return; }
      await busy(b, async () => {
        await api.invoke("job_follow_up", { id: view.id, text: t });
        D.followInput.value = "";
        K.toast("Sent to the agent");
      });
    }

    function paintDetail() {
      const j = jobs.get(view.id);
      if (!j) { clear(D.head).appendChild(K.empty("jobs", "This job is gone", "It may have been deleted.")); [D.task, D.result, D.plan].forEach(clear); D.logWrap.classList.add("hidden"); return; }
      D.logWrap.classList.remove("hidden");
      // Head: icon, title, pill, meta, actions
      const actions = h("div.kp-dactions");
      if (j.folder) actions.appendChild(btn("secondary", "Show folder", (e) => busy(e.currentTarget, () => api.invoke("job_open", { id: j.id })), "folder"));
      if (j.status === "cut_off") actions.appendChild(btn("primary", "Resume", (e) => busy(e.currentTarget, () => api.invoke("job_resume", { id: j.id })), "resume"));
      if (isActive(j)) actions.appendChild(btn("secondary.kp-danger-text", "Cancel", async (e) => {
        const b = e.currentTarget;
        if (await K.confirm("Stop this job?", "The agent stops what it's doing now. Files it already made stay in the job folder.", "Stop job", true)) busy(b, () => api.invoke("job_cancel", { id: j.id }));
      }, "stop"));
      else actions.appendChild(btn("ghost.kp-danger-text", "Delete", async (e) => {
        const b = e.currentTarget;
        if (await K.confirm("Delete this job?", "It's removed from the list. The job folder and its files stay on your Mac.", "Delete", true)) busy(b, async () => { await api.invoke("job_delete", { id: j.id }); jobs.delete(j.id); close(); });
      }, "trash"));
      const start = toMs(j.started_at || j.created_at);
      const meta = h("div.kp-dmeta", statusPill(j),
        isFinite(start) ? h("span", { text: `Started ${ago(start)}` }) : null,
        j.status !== "queued" ? h("span.kp-dot-sep", elapsedEl(j)) : null,
        j.routine ? h("span.kp-dot-sep", { text: "From a routine" }) : null);
      const hadFocus = D.head.contains(document.activeElement) && document.activeElement.tagName === "H1";
      K.append(clear(D.head), [
        h("div.kp-dtitle", statusIcon(j), h("div.kp-dtitle-text", h("h1", { text: j.title || "Untitled job", tabindex: "-1" }), meta,
          j.status_line && isActive(j) ? h("p.kp-dline", { text: j.status_line }) : null)),
        actions]);
      if (hadFocus) D.head.querySelector("h1").focus({ preventScroll: true });

      const task = j.task;
      clear(D.task);
      if (task) D.task.append(h("span.kp-eyebrow", { text: "Task" }), h("p", { text: task }));

      needsInto(D.needsWrap, D.needs, j.status === "needs_you" ? [j] : [], api);

      // Result / error
      clear(D.result);
      if (j.error && (j.status === "failed" || j.status === "cut_off")) {
        D.result.appendChild(h("div.card.kp-alert.bad", icon("warn"), h("div", h("b", { text: j.status === "failed" ? "The job stopped with an error" : "Cut off" }), h("p", { text: j.error }))));
      } else if (j.status === "cut_off") {
        D.result.appendChild(h("div.card.kp-alert.warn", icon("pause"), h("div", h("b", { text: "Kite quit before this finished" }), h("p", { text: "Resume picks up where it left off, with the same folder and memory." }))));
      }
      const r = j.result;
      if (r && (r.answer || (r.artifacts || []).length || (r.next_actions || []).length)) {
        const card = h("div.card.kp-result");
        if (r.answer) card.appendChild(h("p.kp-answer", { text: r.answer }));
        if ((r.artifacts || []).length) {
          card.appendChild(h("ul.kp-artifacts", { "aria-label": "Files" }, r.artifacts.map((p) => {
            const path = typeof p === "string" ? p : p.path;
            return h("li.kp-artifact",
              h("span.kp-file-ico", icon("file")),
              h("span.kp-file-text", h("b", { text: basename(path) }), h("small.mono", { text: K.shortPath(path), title: tildify(path) })),
              h("span.kp-file-actions",
                btn("secondary", "Open", (e) => busy(e.currentTarget, () => api.invoke("job_open", { id: j.id, path })), null, { "aria-label": `Open ${basename(path)}` }),
                btn("ghost", "Show in Finder", (e) => busy(e.currentTarget, () => api.invoke("job_open", { id: j.id, path, reveal: true })), null, { "aria-label": `Show ${basename(path)} in Finder` })));
          })));
        }
        if ((r.next_actions || []).length) {
          card.appendChild(h("div.kp-next", h("span.kp-eyebrow", { text: "Next" }),
            h("div.kp-next-list", r.next_actions.map((a) => btn("secondary.kp-chip-btn", String(a), (e) => busy(e.currentTarget, async () => { await api.invoke("job_follow_up", { id: j.id, text: String(a) }); K.toast("Sent to the agent"); }), "arrowUp")))));
        }
        D.result.append(K.groupHead("Result"), card);
      }

      // Plan
      clear(D.plan);
      const plan = j.plan || [];
      if (plan.length) {
        D.plan.append(K.groupHead("Plan", h("span.muted.small", { text: `${planDone(j)} of ${plan.length} done` })),
          h("ol.card.kp-plan", plan.map((p) => h(`li.kp-step.${p.status || "pending"}`,
            h("span.kp-step-mark", { "aria-hidden": "true" }, p.status === "completed" ? icon("check") : p.status === "in_progress" && j.status === "running" ? K.spinner() : null),
            h("span.kp-step-text", { text: p.step }),
            h("span.sr-only", { text: p.status === "completed" ? " (done)" : p.status === "in_progress" ? " (in progress)" : "" })))));
      }

      // Follow-up
      const canFollow = j.status !== "queued";
      D.follow.classList.toggle("disabled", !canFollow);
      D.followInput.disabled = !canFollow;
      D.followBtn.disabled = !canFollow;
      D.followHint.textContent = j.status === "queued" ? "You can send a message once it starts."
        : isActive(j) ? "The agent reads it at its next step." : "Starts a new turn in the same folder, with what it already knows.";
    }

    function paintLog(reset) {
      const lines = logs.get(view.id) || [];
      if (reset) { D.logPre.textContent = ""; D.logCount = 0; D.stick = true; }
      if (!lines.length && !D.logCount) { D.logPre.textContent = "Nothing logged yet."; D.logPre.classList.add("empty"); return; }
      if (D.logPre.classList.contains("empty")) { D.logPre.textContent = ""; D.logPre.classList.remove("empty"); D.logCount = 0; }
      const frag = document.createDocumentFragment();
      for (let i = D.logCount || 0; i < lines.length; i++) {
        const t = String(lines[i]);
        const cls = /^\$ /.test(t) ? "cmd" : /^you:/i.test(t) ? "you" : /^(error|failed)/i.test(t) ? "err" : /^(ANSWER|Wrote )/.test(t) ? "good" : "";
        frag.appendChild(h(`span.kp-logline${cls ? "." + cls : ""}`, { text: t }));
      }
      D.logCount = lines.length;
      D.logPre.appendChild(frag);
      if (D.stick) D.logPre.scrollTop = D.logPre.scrollHeight;
    }

    function paint() {
      if (paintQ) return;
      paintQ = true;
      requestAnimationFrame(() => {
        paintQ = false;
        if (view.kind === "list") paintList(); else paintDetail();
      });
    }

    async function open(id, userAction) {
      view = { kind: "detail", id };
      if (!D.head) buildDetail();
      listEl.classList.add("hidden");
      askForm.classList.add("hidden");
      root.querySelector(".kp-ask-hint").classList.add("hidden");
      root.querySelector(".kp-head").classList.add("hidden");
      detailEl.classList.remove("hidden");
      D.needs.forEach((el) => el.remove()); D.needs.clear();
      logs.set(id, logs.get(id) || []);
      paintDetail(); paintLog(true);
      scrollTop();
      if (userAction !== false) { const h1 = D.head.querySelector("h1"); if (h1) h1.focus({ preventScroll: true }); }
      try {
        const d = await api.invoke("job_get", { id });
        if (d && view.id === id) {
          jobs.set(id, Object.assign({}, jobs.get(id) || {}, d));
          const lg = Array.isArray(d.log) ? d.log : typeof d.log === "string" ? d.log.split("\n").filter(Boolean) : [];
          logs.set(id, lg);
          paintDetail(); paintLog(true);
        }
      } catch (e) { console.error(e); }
    }
    function close() {
      const was = view.id;
      view = { kind: "list", id: null };
      detailEl.classList.add("hidden");
      [listEl, askForm, root.querySelector(".kp-ask-hint"), root.querySelector(".kp-head")].forEach((x) => x.classList.remove("hidden"));
      paintList();
      scrollTop();
      const row = was && listEl.querySelector(`.kp-job[data-id="${CSS.escape(was)}"]`);
      if (row) row.focus({ preventScroll: true });
    }
    root.addEventListener("keydown", (e) => {
      if (e.key !== "Escape" || view.kind !== "detail" || e.defaultPrevented) return;
      if (e.target.closest("input, textarea, dialog")) return;
      e.preventDefault();
      close();
    });
    function scrollTop() { const s = root.closest(".scroll") || document.getElementById("scroll"); if (s) s.scrollTop = 0; }

    async function refresh() {
      try {
        const list = await api.invoke("jobs_list");
        if (Array.isArray(list)) {
          const keepTask = new Map([...jobs].map(([id, j]) => [id, j.task]));
          jobs.clear();
          list.forEach((j) => jobs.set(j.id, Object.assign({ task: keepTask.get(j.id) }, j)));
        }
      } catch (e) { console.error(e); }
      loaded = true;
      paint();
    }

    // Live events
    offs.push(api.on("job", (ev) => {
      const j = ev.job;
      if (!j || !j.id) return;
      jobs.set(j.id, Object.assign({}, jobs.get(j.id) || {}, j));
      loaded = true;
      if (view.kind === "list" || view.id === j.id) paint();
    }));
    offs.push(api.on("jobs", (ev) => {
      const list = Array.isArray(ev.jobs) ? ev.jobs : Array.isArray(ev.list) ? ev.list : null;
      if (!list) return;
      const old = new Map(jobs);
      jobs.clear();
      list.forEach((j) => jobs.set(j.id, Object.assign({ task: old.get(j.id) && old.get(j.id).task }, j)));
      loaded = true;
      paint();
    }));
    offs.push(api.on("job_log", (ev) => {
      if (!ev.id || ev.text == null) return;
      if (!logs.has(ev.id)) return; // only kept for jobs that have been opened
      const arr = logs.get(ev.id);
      String(ev.text).split("\n").forEach((l) => arr.push(l));
      if (arr.length > 2000) arr.splice(0, arr.length - 2000);
      if (view.kind === "detail" && view.id === ev.id) paintLog(false);
    }));
    offs.push(api.on("open_job", (ev) => { if (ev.id) open(ev.id); }));

    // Live elapsed times
    let tick = 0;
    const startTick = () => { if (!tick) tick = setInterval(() => root.querySelectorAll("[data-since]").forEach((el) => (el.textContent = duration(Date.now() - Number(el.dataset.since)))), 1000); };
    const stopTick = () => { clearInterval(tick); tick = 0; };

    paint();
    refresh();
    startTick();
    if (window.__KITE_OPEN_JOB__) open(window.__KITE_OPEN_JOB__, false);

    return {
      show() { startTick(); refresh(); },
      hide() { stopTick(); },
      open,
      destroy() { stopTick(); offs.forEach((f) => f()); },
    };
  }

  window.KitePages.jobs = {
    title: "Jobs",
    icon: K.iconHTML("jobs"),
    render,
    _needCard: needCard,
    _titleFrom: titleFrom,
  };
})();
