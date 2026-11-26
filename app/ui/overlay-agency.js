// Kite overlay: agency parts. Job chips + cards under the notch, the consent card, the drive glow and
// pill, and side cards (folder access, suggest-connect, daily suggestions), plus the meeting and quiet
// chips. Pure DOM; all text from events goes through textContent.
//
//   KiteAgency.mount(rootEl, invoke, opts?)   opts: { onHitsChanged(), onOpenJob(id), onWantsKeyboard(bool), sfx(name) }
//   KiteAgency.onEvent(ev)                    any "ra" event; ignores types it doesn't know
//   KiteAgency.hitRects() → [[x,y,w,h], …]    clickable rects (overlay-local CSS px) to merge into overlay_hit_rects
//
// The overlay window is click-through except where overlay.js reports hit rects, so every clickable
// thing here carries .ka-hit, and we call opts.onHitsChanged() whenever they move. See INTEGRATION.md.
(() => {
  "use strict";

  // ───────────── tiny DOM kit ─────────────
  function h(sel, props, ...kids) {
    const m = String(sel).match(/^([a-z0-9-]+)?((?:[.#][\w-]+)*)$/i) || [];
    const el = document.createElement(m[1] || "div");
    (m[2] || "").replace(/([.#])([\w-]+)/g, (_, k, v) => { if (k === ".") el.classList.add(v); else el.id = v; return ""; });
    if (props && (typeof props !== "object" || props instanceof Node || Array.isArray(props))) { kids.unshift(props); props = null; }
    for (const [k, v] of Object.entries(props || {})) {
      if (v == null || v === false) continue;
      if (k === "text") el.textContent = String(v);
      else if (k === "dataset") Object.assign(el.dataset, v);
      else if (k.startsWith("on") && typeof v === "function") el.addEventListener(k.slice(2), v);
      else el.setAttribute(k, v === true ? "" : String(v));
    }
    for (const c of kids.flat(Infinity)) if (c != null && c !== false && c !== true) el.appendChild(c instanceof Node ? c : document.createTextNode(String(c)));
    return el;
  }
  const clear = (el) => { while (el.firstChild) el.removeChild(el.firstChild); return el; };
  const ICONS = {
    check: '<path d="m5.5 12.5 4.2 4.2L18.5 7.8"/>',
    x: '<path d="M6.5 6.5l11 11M17.5 6.5l-11 11"/>',
    hand: '<path d="M8 13V6.5a1.5 1.5 0 0 1 3 0V12"/><path d="M11 11.5V5a1.5 1.5 0 0 1 3 0v6.5"/><path d="M14 11.5V6.5a1.5 1.5 0 0 1 3 0v7c0 3.9-2.6 7-6.2 7-2.3 0-3.6-1-5-3l-2.2-3.4a1.4 1.4 0 0 1 2.2-1.7L8 14"/>',
    clock: '<circle cx="12" cy="12" r="8.5"/><path d="M12 7.5V12l3 2"/>',
    folder: '<path d="M3.5 7.5A1.5 1.5 0 0 1 5 6h4.2l1.8 2H19a1.5 1.5 0 0 1 1.5 1.5v8A1.5 1.5 0 0 1 19 19H5a1.5 1.5 0 0 1-1.5-1.5z"/>',
    file: '<path d="M7 3.5h7l4.5 4.5v11a1.5 1.5 0 0 1-1.5 1.5H7A1.5 1.5 0 0 1 5.5 19V5A1.5 1.5 0 0 1 7 3.5z"/><path d="M13.5 3.5V8.5h5"/>',
    warn: '<path d="M10.3 4.5a2 2 0 0 1 3.4 0l7.2 12.6a2 2 0 0 1-1.7 3H4.8a2 2 0 0 1-1.7-3z"/><path d="M12 9.5v4M12 16.8h.01"/>',
    mic: '<rect x="9" y="3" width="6" height="11" rx="3"/><path d="M18.5 11a6.5 6.5 0 0 1-13 0"/><path d="M12 17.5V21"/>',
    calendar: '<rect x="3.5" y="5" width="17" height="15" rx="2.5"/><path d="M3.5 9.5h17M8 3v4M16 3v4"/>',
    moon: '<path d="M19.5 14.5A8 8 0 0 1 9.5 4.5a8 8 0 1 0 10 10z"/>',
    spark: '<path d="M11 4.2c.3-.9 1.6-.9 1.9 0l1.2 3.4a3 3 0 0 0 1.9 1.9l3.4 1.2c.9.3.9 1.6 0 1.9L16 13.8a3 3 0 0 0-1.9 1.9l-1.2 3.4c-.3.9-1.6.9-1.9 0l-1.2-3.4a3 3 0 0 0-1.9-1.9l-3.4-1.2c-.9-.3-.9-1.6 0-1.9l3.4-1.2a3 3 0 0 0 1.9-1.9z"/>',
    plug: '<path d="M9 3v5M15 3v5"/><path d="M6.5 8h11v3.5a5.5 5.5 0 0 1-11 0z"/><path d="M12 17v4"/>',
    terminal: '<rect x="3" y="4.5" width="18" height="15" rx="2.5"/><path d="m7 9.5 3 2.5-3 2.5M12.5 15h4.5"/>',
    question: '<circle cx="12" cy="12" r="8.5"/><path d="M9.6 9.4a2.5 2.5 0 0 1 4.8.9c0 1.7-2.4 2.2-2.4 3.7"/><path d="M12 17h.01"/>',
    edit: '<path d="M4.5 19.5h4l10-10a2.1 2.1 0 0 0-4-4l-10 10z"/><path d="m13.5 6.5 4 4"/>',
    shield: '<path d="M12 3 19.5 6v5.6c0 4.4-3.1 8.2-7.5 9.4-4.4-1.2-7.5-5-7.5-9.4V6z"/>',
    pause: '<path d="M9 6v12M15 6v12"/>',
    stop: '<rect x="6.5" y="6.5" width="11" height="11" rx="2"/>',
    send: '<path d="M12 19V5M5.5 11.5 12 5l6.5 6.5"/>',
    chevron: '<path d="m6 9.5 6 6 6-6"/>',
    open: '<path d="M14 4.5h5.5V10"/><path d="M19.5 4.5 11 13"/><path d="M18 14v4a1.5 1.5 0 0 1-1.5 1.5h-10A1.5 1.5 0 0 1 5 18V8a1.5 1.5 0 0 1 1.5-1.5h4"/>',
    cursor: '<path d="M7 4.2 18.2 12l-5 .9-2.8 4.6z"/>',
  };
  function icon(name, cls) {
    const s = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    s.setAttribute("class", "ka-ico" + (cls ? " " + cls : ""));
    s.setAttribute("viewBox", "0 0 24 24");
    s.setAttribute("aria-hidden", "true");
    s.innerHTML = ICONS[name] || ""; // static strings only
    return s;
  }
  const spin = () => h("span.ka-spin", { "aria-hidden": "true" });
  function btn(kind, label, onclick, ico) {
    const b = h(`button.ka-btn.${kind}`, { type: "button" });
    if (ico) b.appendChild(icon(ico));
    if (label) b.appendChild(document.createTextNode(label));
    b.addEventListener("click", (e) => { e.stopPropagation(); onclick && onclick(e, b); });
    return b;
  }
  const toMs = (v) => {
    if (v == null || v === "") return NaN;
    if (typeof v === "number") return v < 1e12 ? v * 1000 : v;
    if (/^\d+(\.\d+)?$/.test(String(v))) return toMs(Number(v));
    return Date.parse(v);
  };
  const basename = (p) => String(p || "").split("/").filter(Boolean).pop() || String(p || "");
  const clock = (t) => new Date(t).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
  const REDUCED = matchMedia("(prefers-reduced-motion: reduce)");
  // Same rule as overlay.js: built-in notched MacBook panels are ~1.54:1. ?notch=1/0 forces it.
  function hasNotch() {
    const q = location.search.match(/notch=([01])/);
    if (q) return q[1] === "1";
    const r = innerHeight / innerWidth;
    return r > 0.638 && r < 0.662;
  }

  // ───────────── state ─────────────
  let root = null, invoke = async () => null, opts = {};
  let topEl, chipsEl, panelEl, consentWrap, sideEl, glowEl, driveEl;
  const jobs = new Map();          // id → summary
  const shownUntil = new Map();    // id → ms timestamp (finished jobs stay visible briefly)
  const answered = new Set();      // "id/request" answered from here (hide buttons until the job updates)
  let expanded = null;             // job id whose card is open, or "#more"
  let hovering = false;
  let quiet = { on: false, reason: "" };
  let meeting = null;
  let drive = { state: "stopped" };
  let collapseT = 0, tickT = 0, hitsT = 0;

  const play = (name) => { if (quiet.on) return; const f = opts.sfx || window.sfx; if (typeof f === "function") try { f(name); } catch (_) {} };
  const call = (cmd, args) => Promise.resolve().then(() => invoke(cmd, args)).catch((e) => { console.error(`[agency] ${cmd}`, e); throw e; });

  // Clickable rects
  function hitRects() {
    if (!root) return [];
    const out = [];
    root.querySelectorAll(".ka-hit").forEach((el) => {
      if (el.closest(".ka-gone")) return;
      const r = el.getBoundingClientRect();
      if (r.width < 1 || r.height < 1) return;
      out.push([Math.round(r.left), Math.round(r.top), Math.round(r.width), Math.round(r.height)]);
    });
    return out;
  }
  function hitsChanged() {
    clearTimeout(hitsT);
    const fire = () => { if (opts.onHitsChanged) try { opts.onHitsChanged(); } catch (e) { console.error(e); } };
    requestAnimationFrame(fire);
    hitsT = setTimeout(fire, 360); // again once enter/leave transitions settle
  }

  // ───────────── job chips & card ─────────────
  const ACTIVE = new Set(["running", "queued", "needs_you"]);
  const planNow = (j) => (j.plan || []).find((p) => p.status === "in_progress");
  const planDone = (j) => (j.plan || []).filter((p) => p.status === "completed").length;
  const statusText = (j) => {
    if (j.status === "needs_you") {
      const n = (j.needs || [])[0];
      return n && (n.kind === "question" || n.kind === "elicitation") ? "Has a question" : "Needs you";
    }
    if (j.status === "queued") return j.launch && j.status_line ? j.status_line : "Queued";
    if (j.status === "done") return "Done";
    if (j.status === "failed") return "Stopped";
    if (j.status === "cancelled") return "Cancelled";
    const now = planNow(j);
    return (now && now.step) || j.status_line || "Working";
  };
  function visibleJobs() {
    const t = Date.now();
    return [...jobs.values()].filter((j) => ACTIVE.has(j.status) || (shownUntil.get(j.id) || 0) > t || expanded === j.id)
      .sort((a, b) => (a.status === "needs_you" ? 0 : 1) - (b.status === "needs_you" ? 0 : 1) || (toMs(a.created_at) || 0) - (toMs(b.created_at) || 0));
  }

  function chipFor(j) {
    const tone = { needs_you: "needs", done: "done", failed: "bad", cancelled: "muted", queued: "muted" }[j.status] || "run";
    const mark = j.status === "running" ? spin() : h(`span.ka-mark.${tone}`, icon({ needs: "hand", done: "check", bad: "x", muted: j.status === "queued" ? "clock" : "stop" }[tone]));
    const open = expanded === j.id;
    const c = h(`button.ka-chip.ka-hit.${tone}${open ? ".open" : ""}`, { type: "button", "aria-expanded": open ? "true" : "false", "aria-label": `${j.title}: ${statusText(j)}`, dataset: { id: j.id } },
      mark, h("span.ka-chip-title", { text: j.title || "Job" }), h("span.ka-chip-status", { text: statusText(j) }));
    c.addEventListener("click", () => toggle(j.id));
    return c;
  }

  function toggle(id) {
    expanded = expanded === id ? null : id;
    if (expanded && jobs.has(expanded)) { const j = jobs.get(expanded); if (!ACTIVE.has(j.status)) shownUntil.set(j.id, Math.max(shownUntil.get(j.id) || 0, Date.now() + 8000)); }
    paintJobs();
  }

  function needBlock(j, n) {
    const key = `${j.id}/${n.request}`;
    const kind = n.kind || "question";
    const d = n.detail && typeof n.detail === "object" ? n.detail : { text: n.detail };
    const command = d.command || (kind === "command" ? d.text : "");
    // An elicitation offering exactly approve / deny is a yes/no (an MCP tool-call approval).
    const opts0 = Array.isArray(n.options) ? n.options.map(String) : [];
    const yesNo = kind === "elicitation" && opts0.length === 2 && opts0.includes("approve") && opts0.includes("deny");
    const eyebrow = yesNo ? "Allow this?" : { command: "Run a command?", file_change: "Change files?", permissions: "Allow more access?", mac_step: "Use your screen?", folder: "Open a folder?", browser_tab: "Use your browser tab?", question: "Question", elicitation: "Question" }[kind] || "Needs you";
    const ico = yesNo ? "plug" : { command: "terminal", file_change: "edit", permissions: "shield", mac_step: "cursor", folder: "folder", browser_tab: "open" }[kind] || "question";
    const box = h("div.ka-need", h("div.ka-need-eyebrow", icon(ico), h("span", { text: eyebrow })), n.text ? h("p.ka-need-text", { text: n.text }) : null);
    if (command) box.appendChild(h("pre.ka-code", { text: `$ ${command}${d.cwd ? `\n  in ${String(d.cwd).replace(/^\/Users\/[^/]+/, "~")}` : ""}` }));
    else if (d.text && kind !== "question") box.appendChild(h("p.ka-need-detail", { text: d.text }));
    if (answered.has(key)) { box.appendChild(h("p.ka-sent", icon("check"), "Sent")); return box; }
    const send = (answer, b) => {
      box.querySelectorAll("button,input").forEach((x) => (x.disabled = true));
      if (b) b.classList.add("busy");
      call("job_answer", { id: j.id, request: n.request, answer }).then(() => { answered.add(key); paintJobs(); }, () => { box.querySelectorAll("button,input").forEach((x) => (x.disabled = false)); if (b) b.classList.remove("busy"); });
    };
    const row = h("div.ka-actions");
    if ((kind === "question" || kind === "elicitation") && !yesNo) {
      const options = Array.isArray(n.options) ? n.options : [];
      options.slice(0, 4).forEach((o) => { const v = typeof o === "object" ? o.value || o.label : String(o); row.appendChild(btn("secondary", typeof o === "object" ? o.label || v : v, (e, b) => send({ choice: String(v) }, b))); });
      const input = h("input.ka-input", { type: "text", placeholder: options.length ? "Or type an answer…" : "Type an answer…", "aria-label": "Your answer", dataset: { need: n.request } });
      wireKeyboard(input);
      const go = btn("primary.ka-icon", null, (e, b) => { const t = input.value.trim(); if (t) send({ text: t }, b); else input.focus(); }, "send");
      go.setAttribute("aria-label", "Send answer");
      input.addEventListener("keydown", (e) => { if (e.key === "Enter") go.click(); });
      if (options.length) box.appendChild(row);
      box.appendChild(h("div.ka-reply", input, go));
      if (kind === "elicitation") box.appendChild(h("div.ka-actions", btn("ghost", "Decline", (e, b) => send("deny", b))));
    } else {
      const yes = { mac_step: "Let Kite do it", folder: "Allow", permissions: "Allow", browser_tab: "Allow" }[kind] || "Approve";
      row.append(btn("primary", yes, (e, b) => send("approve", b)));
      // "Always" only where the backend offers it (never for a whole folder tree), and say what it covers.
      const always = (kind === "command" || kind === "file_change" || kind === "permissions") && (!opts0.length || opts0.includes("approve_always"));
      if (always) row.append(btn("secondary", { command: "Always this command", file_change: "Always these files", permissions: "For this whole job" }[kind], (e, b) => send("approve_always", b)));
      row.append(btn("ghost", kind === "mac_step" ? "I'll do it" : "Deny", (e, b) => send("deny", b)));
      box.appendChild(row);
      box.appendChild(h("p.ka-say", icon("mic"), "or just say “yes”"));
    }
    return box;
  }

  function cardFor(j) {
    const card = h("div.ka-card.ka-job.ka-hit", { role: "dialog", "aria-label": j.title || "Job", dataset: { job: j.id } });
    card.addEventListener("pointerenter", () => { hovering = true; });
    card.addEventListener("pointerleave", () => { hovering = false; scheduleCollapse(); });
    const tone = { needs_you: "needs", done: "done", failed: "bad", cancelled: "muted", queued: "muted" }[j.status] || "run";
    const head = h("div.ka-card-head",
      j.status === "running" ? h("span.ka-mark.run", spin()) : h(`span.ka-mark.${tone}`, icon({ needs: "hand", done: "check", bad: "x", muted: "clock" }[tone])),
      h("div.ka-card-titles", h("b", { text: j.title || "Job" }), h("small", { text: j.status === "done" ? "Done" : j.status === "failed" ? "Stopped" : j.status_line || statusText(j) })),
      btn("ghost.ka-close", null, () => { expanded = null; paintJobs(); }, "x"));
    head.lastChild.setAttribute("aria-label", "Close");
    card.appendChild(head);

    if (j.status === "needs_you") (j.needs || []).slice(0, 2).forEach((n) => card.appendChild(needBlock(j, n)));

    const plan = j.plan || [];
    if (plan.length && j.status !== "done") {
      const ol = h("ol.ka-plan", plan.slice(0, 7).map((p) => h(`li.${p.status || "pending"}`,
        h("span.ka-step", p.status === "completed" ? icon("check") : p.status === "in_progress" && j.status === "running" ? spin() : null),
        h("span", { text: p.step }))));
      card.appendChild(h("div.ka-plan-wrap", h("div.ka-label", { text: `Plan · ${planDone(j)} of ${plan.length}` }), ol));
    }

    if (j.status === "failed" && j.error) card.appendChild(h("p.ka-error", icon("warn"), h("span", { text: j.error })));

    const r = j.result;
    if (r && (r.answer || (r.artifacts || []).length)) {
      if (r.answer) card.appendChild(h("p.ka-answer", { text: r.answer }));
      const arts = (r.artifacts || []).slice(0, 3);
      if (arts.length) card.appendChild(h("ul.ka-files", arts.map((p) => {
        const path = typeof p === "string" ? p : p.path;
        const li = h("li.ka-file", icon("file"), h("span", { text: basename(path), title: path }));
        li.addEventListener("click", () => call("job_open", { id: j.id, path }).catch(() => {}));
        li.setAttribute("role", "button"); li.tabIndex = 0;
        return li;
      })));
    }

    // Footer
    const foot = h("div.ka-actions.ka-foot");
    if (j.status === "done") {
      const first = r && (r.artifacts || [])[0];
      if (first) foot.appendChild(btn("primary", "Open", () => call("job_open", { id: j.id, path: typeof first === "string" ? first : first.path }).catch(() => {}), "open"));
      foot.appendChild(btn("secondary", "Show folder", () => call("job_open", { id: j.id }).catch(() => {}), "folder"));
      foot.appendChild(btn("ghost", "Follow up", (e, b) => followUp(card, j, b)));
    } else if (ACTIVE.has(j.status)) {
      if (opts.onOpenJob) foot.appendChild(btn("ghost", "Details", () => opts.onOpenJob(j.id)));
      foot.appendChild(btn("ghost.ka-danger", "Stop", (e, b) => { b.classList.add("busy"); call("job_cancel", { id: j.id }).catch(() => b.classList.remove("busy")); }, "stop"));
    } else {
      if (opts.onOpenJob) foot.appendChild(btn("secondary", "Details", () => opts.onOpenJob(j.id)));
      foot.appendChild(btn("ghost", "Follow up", (e, b) => followUp(card, j, b)));
    }
    if ((r && (r.next_actions || []).length) && j.status === "done") {
      card.appendChild(h("div.ka-next", r.next_actions.slice(0, 3).map((a) => btn("chip", String(a), (e, b) => { b.classList.add("busy"); call("job_follow_up", { id: j.id, text: String(a) }).then(() => { expanded = null; paintJobs(); }, () => b.classList.remove("busy")); }))));
    }
    card.appendChild(foot);
    return card;
  }

  function followUp(card, j, b) {
    if (card.querySelector(".ka-reply.follow")) { card.querySelector(".ka-reply.follow input").focus(); return; }
    const input = h("input.ka-input", { type: "text", placeholder: "Tell the agent what's next…", "aria-label": "Follow-up" });
    wireKeyboard(input);
    const go = btn("primary.ka-icon", null, (e, bb) => {
      const t = input.value.trim();
      if (!t) { input.focus(); return; }
      bb.classList.add("busy");
      call("job_follow_up", { id: j.id, text: t }).then(() => { expanded = null; paintJobs(); }, () => bb.classList.remove("busy"));
    }, "send");
    go.setAttribute("aria-label", "Send");
    input.addEventListener("keydown", (e) => { if (e.key === "Enter") go.click(); if (e.key === "Escape") input.blur(); });
    card.insertBefore(h("div.ka-reply.follow", input, go), card.lastChild);
    if (b) b.remove();
    shownUntil.set(j.id, Date.now() + 60e3);
    hitsChanged();
    setTimeout(() => input.focus(), 30);
  }
  function wireKeyboard(input) {
    input.addEventListener("focus", () => { hovering = true; if (opts.onWantsKeyboard) opts.onWantsKeyboard(true); });
    input.addEventListener("blur", () => { if (opts.onWantsKeyboard) opts.onWantsKeyboard(false); });
    input.addEventListener("click", (e) => e.stopPropagation());
  }

  function moreCard(list) {
    const card = h("div.ka-card.ka-more.ka-hit");
    card.append(h("div.ka-label", { text: `${list.length} more job${list.length > 1 ? "s" : ""}` }),
      h("ul.ka-morelist", list.map((j) => { const li = h("li", { tabindex: "0", role: "button" }, h("b", { text: j.title }), h("span", { text: statusText(j) })); li.addEventListener("click", (e) => { e.stopPropagation(); toggle(j.id); }); return li; })));
    return card;
  }

  // An input in the open card the user is typing in (focused, or holding text).
  function typingInput(el) {
    if (!el) return null;
    for (const inp of el.querySelectorAll("input.ka-input")) if (inp === document.activeElement || inp.value) return inp;
    return null;
  }
  // Keep the open card (and what is being typed in it) across repaints from unrelated events:
  // only rebuild it once the thing the input answers is gone.
  function keepCard(card, j) {
    const inp = typingInput(card);
    if (!inp || !j || card.dataset.job !== j.id) return false;
    if (inp.dataset.need) return j.status === "needs_you" && (j.needs || []).some((n) => n.request === inp.dataset.need) && !answered.has(`${j.id}/${inp.dataset.need}`);
    return !ACTIVE.has(j.status); // a follow-up box on a finished job
  }
  function patchCard(card, j) {
    const small = card.querySelector(".ka-card-titles small");
    if (small) small.textContent = j.status === "done" ? "Done" : j.status === "failed" ? "Stopped" : j.status_line || statusText(j);
  }
  // Tell the backend which needs-you card is visible, so a spoken "yes" only answers a card the
  // user can see (and only shortly after it appeared).
  let lastVisible = "";
  function reportVisibleNeed() {
    const j = expanded && jobs.get(expanded);
    const shown = j && j.status === "needs_you" && panelEl.querySelector(`.ka-job[data-job="${CSS.escape(j.id)}"]`);
    const requests = shown ? (j.needs || []).slice(0, 2).map((n) => n.request).filter((r) => r && !answered.has(`${j.id}/${r}`)) : [];
    const key = requests.length ? `${j.id}|${requests.join(",")}` : "";
    if (key === lastVisible) return;
    lastVisible = key;
    call("need_visible", requests.length ? { job: j.id, requests } : {}).catch(() => {});
  }

  function paintJobs() {
    const list = visibleJobs();
    if (expanded && expanded !== "#more" && !list.some((j) => j.id === expanded)) expanded = null;
    clear(chipsEl);
    if (meeting) chipsEl.appendChild(meetingChip());
    const MAX = 3;
    const shown = list.slice(0, MAX), rest = list.slice(MAX);
    shown.forEach((j) => chipsEl.appendChild(chipFor(j)));
    if (rest.length) {
      const more = h(`button.ka-chip.ka-hit.more${expanded === "#more" ? ".open" : ""}`, { type: "button", "aria-label": `${rest.length} more jobs` }, h("span.ka-chip-title", { text: `+${rest.length}` }), icon("chevron"));
      more.addEventListener("click", () => toggle("#more"));
      chipsEl.appendChild(more);
    }
    if (quiet.on) chipsEl.appendChild(quietChip(shown.length + (meeting ? 1 : 0) >= 3));
    chipsEl.classList.toggle("compact", shown.length + (rest.length ? 1 : 0) + (meeting ? 1 : 0) > 3);
    const cur = panelEl.firstElementChild;
    if (cur && expanded && jobs.has(expanded) && keepCard(cur, jobs.get(expanded))) {
      patchCard(cur, jobs.get(expanded));
    } else {
      const hadFocus = panelEl.contains(document.activeElement) && document.activeElement.tagName === "INPUT";
      clear(panelEl);
      if (expanded === "#more" && rest.length) panelEl.appendChild(moreCard(rest));
      else if (expanded && jobs.has(expanded)) panelEl.appendChild(cardFor(jobs.get(expanded)));
      else if (expanded === "#more") expanded = null;
      // A removed input never fires blur: hand the keyboard back ourselves.
      if (hadFocus && opts.onWantsKeyboard) opts.onWantsKeyboard(false);
    }
    topEl.classList.toggle("has-chips", chipsEl.childElementCount > 0);
    reportVisibleNeed();
    hitsChanged();
    ensureTick();
  }

  function scheduleCollapse() {
    clearTimeout(collapseT);
    const t = Date.now();
    const next = Math.min(...[...shownUntil.values()].filter((v) => v > t), Infinity);
    if (next === Infinity) return;
    collapseT = setTimeout(() => {
      if (hovering) { collapseT = setTimeout(scheduleCollapse, 1500); return; }
      const now = Date.now();
      for (const [id, until] of shownUntil) if (until <= now) { shownUntil.delete(id); if (expanded === id) expanded = null; const j = jobs.get(id); if (j && !ACTIVE.has(j.status)) jobs.delete(id); }
      paintJobs();
      scheduleCollapse();
    }, Math.max(50, next - t + 20));
  }

  function onJob(j, fromList) {
    if (!j || !j.id) return;
    const prev = jobs.get(j.id);
    jobs.set(j.id, Object.assign({}, prev || {}, j));
    const was = prev && prev.status;
    // answered requests that are gone can be forgotten
    for (const k of [...answered]) if (k.startsWith(j.id + "/") && !(j.needs || []).some((n) => `${j.id}/${n.request}` === k)) answered.delete(k);
    if (j.status === "needs_you" && was !== "needs_you" && !fromList) {
      play("ping");
      // Never pop a card open under the notch while Kite drives: the drive model can't see the
      // overlay and could click its Approve button (review H4). The chip still shows and pings.
      const driving = drive.state === "driving" || drive.state === "paused";
      if (!expanded && !consentWrap.childElementCount && !driving) expanded = j.id;
    }
    if ((j.status === "done" || j.status === "failed") && was && was !== j.status && ACTIVE.has(was)) {
      play(j.status === "done" ? "done" : "error");
      // The result card stays a while: the user may be in another app when the job ends.
      shownUntil.set(j.id, Date.now() + (j.status === "done" ? 20000 : 12000));
      if (!expanded || expanded === j.id) expanded = j.id;
      scheduleCollapse();
    }
    if (j.status === "cancelled" && was && ACTIVE.has(was)) { shownUntil.set(j.id, Date.now() + 2500); if (expanded === j.id) expanded = null; scheduleCollapse(); }
    if (!ACTIVE.has(j.status) && !shownUntil.has(j.id) && expanded !== j.id) jobs.delete(j.id);
    paintJobs();
  }

  // ───────────── meeting & quiet chips ─────────────
  function meetingChip() {
    const start = toMs(meeting.starts_at), now = Date.now(), left = start - now;
    const live = isFinite(start) && left <= 60e3;
    const when = !isFinite(start) ? "" : left <= 0 ? "now" : left < 60e3 ? `in ${Math.ceil(left / 1000)} s` : left < 3600e3 ? `in ${Math.round(left / 60e3)} min` : `at ${clock(start)}`;
    const c = h(`div.ka-chip.meeting${live ? ".live" : ""}${meeting.join_url ? ".ka-hit" : ""}`, { role: "status", "aria-label": `${meeting.title || "Meeting"} ${when}` },
      h("span.ka-mark.cal", icon("calendar")),
      h("span.ka-chip-title", { text: meeting.title || "Meeting" }),
      h("span.ka-chip-status", { text: when }));
    if (meeting.join_url && /^https?:\/\//i.test(meeting.join_url)) c.appendChild(btn(live ? "primary.ka-join" : "secondary.ka-join", "Join", () => call("connector_open", { url: meeting.join_url }).catch(() => {})));
    return c;
  }
  function quietChip(iconOnly) {
    const why = { call: "on a call", calls: "on a call", on_call: "on a call", mic: "on a call", share: "sharing your screen", screen_share: "sharing your screen", screen_sharing: "sharing your screen", focus: "Focus is on", dnd: "Do Not Disturb" }[String(quiet.reason || "").toLowerCase()] || quiet.reason || "";
    const label = `Kite is quiet${why ? ": " + why : ""}`;
    return h(`div.ka-chip.quiet${iconOnly ? ".icon-only.ka-hit" : ""}`, { role: "status", "aria-label": label, title: `${label}. No voice or sounds; captions still show.` },
      h("span.ka-mark.moon", icon("moon")), iconOnly ? null : h("span.ka-chip-title", { text: "Quiet" }), !iconOnly && why ? h("span.ka-chip-status", { text: why }) : null);
  }
  function ensureTick() {
    const need = !!meeting;
    if (need && !tickT) tickT = setInterval(() => {
      if (!meeting) { clearInterval(tickT); tickT = 0; return; }
      const start = toMs(meeting.starts_at);
      if (isFinite(start) && Date.now() - start > 10 * 60e3) { meeting = null; paintJobs(); return; }
      const old = chipsEl.querySelector(".meeting");
      if (old) { const n = meetingChip(); old.replaceWith(n); if (old.classList.contains("live") !== n.classList.contains("live")) hitsChanged(); }
    }, 1000);
    if (!need && tickT) { clearInterval(tickT); tickT = 0; }
  }

  // ───────────── consent ─────────────
  const consents = new Map(); // id → { el, timer }
  function onConsent(ev) {
    if (!ev.id) return;
    endConsent(ev.id, null, true);
    const risky = !!ev.risky;
    const now = Date.now();
    const raw = Number(ev.expires_ms);
    const deadline = !isFinite(raw) || raw <= 0 ? now + 30e3 : raw > 1e12 ? raw : now + raw;
    const total = Math.max(1000, deadline - now);
    const bar = h("i");
    const answer = (a, b) => {
      card.querySelectorAll("button").forEach((x) => (x.disabled = true));
      if (b) b.classList.add("busy");
      call("consent_answer", { id: ev.id, answer: a }).then(() => endConsent(ev.id, a), () => { card.querySelectorAll("button").forEach((x) => (x.disabled = false)); if (b) b.classList.remove("busy"); });
    };
    const actions = h("div.ka-actions",
      btn(risky ? "danger" : "primary", risky ? "Yes, do it" : "Yes", (e, b) => answer("yes", b)),
      risky ? null : btn("secondary", "Always for 10 min", (e, b) => answer("always", b)),
      btn("ghost", "Not now", (e, b) => answer("no", b)));
    const card = h(`div.ka-card.ka-consent.ka-hit${risky ? ".risky" : ""}`, { role: "alertdialog", "aria-label": `Kite wants to: ${ev.title || ""}` },
      h("div.ka-consent-head", h(`span.ka-mark.${risky ? "bad" : "kite"}`, risky ? icon("warn") : h("span.ka-halo")), h("span.ka-eyebrow", { text: risky ? "Kite wants to do something that can't be undone" : "Kite wants to" })),
      h("b.ka-consent-title", { text: ev.title || "use your Mac" }),
      // The goal above is what will run; when the model wrote it, the user's own words follow (H3).
      ev.said ? h("p.ka-consent-detail", { text: `You asked: “${ev.said}”` }) : null,
      ev.detail ? h("p.ka-consent-detail", { text: ev.detail }) : null,
      actions,
      h("p.ka-say", icon("mic"), risky || ev.strict ? "or say “yes, do it”" : "or just say “yes”"),
      h("div.ka-countdown", bar));
    consentWrap.appendChild(card);
    requestAnimationFrame(() => {
      card.classList.add("on");
      bar.style.transition = "none";
      bar.style.transform = `scaleX(${Math.max(0, (deadline - Date.now()) / total)})`;
      requestAnimationFrame(() => { bar.style.transition = `transform ${Math.max(0, deadline - Date.now())}ms linear`; bar.style.transform = "scaleX(0)"; });
    });
    const timer = setTimeout(() => endConsent(ev.id, "timeout"), Math.max(0, deadline - Date.now()) + 1500);
    consents.set(ev.id, { el: card, timer });
    play("card");
    if (expanded && jobs.has(expanded) && jobs.get(expanded).status !== "needs_you") expanded = null, paintJobs();
    hitsChanged();
  }
  function endConsent(id, answer, instant) {
    const c = consents.get(id);
    if (!c) return;
    consents.delete(id);
    clearTimeout(c.timer);
    const el = c.el;
    if (instant || REDUCED.matches) { el.remove(); hitsChanged(); return; }
    el.classList.add("ka-gone", answer === "yes" || answer === "always" ? "yes" : "no");
    hitsChanged();
    setTimeout(() => { el.remove(); hitsChanged(); }, answer === "yes" || answer === "always" ? 520 : 260);
  }

  // ───────────── drive ─────────────
  let driveHideT = 0;
  function onDrive(ev) {
    const st = ev.state || "stopped";
    drive = { state: st, text: ev.text || "", step: ev.step, max: ev.max_steps };
    clearTimeout(driveHideT);
    root.classList.toggle("ka-driving", st === "driving" || st === "paused");
    glowEl.className = `ka-glow ${st === "driving" ? "on" : st === "paused" ? "on paused" : ""}`;
    clear(driveEl);
    if (st === "stopped") {
      if (!driveEl.classList.contains("on")) { hitsChanged(); return; }
      driveEl.className = `ka-drive on done${hasNotch() ? " notched" : ""}`;
      driveEl.append(h("div.ka-drive-row",
        h("div.ka-wing.l", h("span.ka-mark.done", icon("check")), h("span.ka-drive-label", { text: "Done" })),
        h("div.ka-drive-gap"),
        h("div.ka-wing.r", h("span.ka-drive-label.soft", { text: ev.text || "It's all yours" }))));
      driveHideT = setTimeout(() => { driveEl.className = "ka-drive"; root.classList.remove("ka-driving"); hitsChanged(); }, 1800);
      hitsChanged();
      return;
    }
    const paused = st === "paused";
    const step = Number(ev.step), max = Number(ev.max_steps);
    const stop = btn("stop.ka-hit", null, () => call("drive_stop", {}).catch(() => {}), "stop");
    stop.setAttribute("aria-label", "Stop driving"); stop.title = "Stop (esc)";
    const sub = paused ? (ev.text || "It goes on when the mouse rests") : ev.text;
    driveEl.className = `ka-drive on${paused ? " paused" : ""}${hasNotch() ? " notched" : ""}${sub ? " has-sub" : ""}`;
    driveEl.append(
      h("div.ka-drive-row",
        h("div.ka-wing.l", h("span.ka-drive-glyph", { "aria-hidden": "true" }), h("span.ka-drive-label", { text: ev.label || (paused ? "Paused — you moved the mouse" : "Kite is driving") })),
        h("div.ka-drive-gap"),
        h("div.ka-wing.r",
          isFinite(step) && step > 0 ? h("span.ka-drive-step", { text: isFinite(max) && max > 0 ? `${step}/${max}` : `step ${step}` }) : null,
          h("span.ka-drive-esc", h("kbd", { text: "esc" }), "to stop"),
          stop)),
      sub ? h("div.ka-drive-sub", { text: sub }) : ""); // raw append: null would print "null"
    driveEl.setAttribute("aria-label", ev.label ? `Kite: ${ev.label}` : paused ? "Kite paused. You moved the mouse." : `Kite is driving${ev.text ? ": " + ev.text : ""}. Press Escape to stop.`);
    hitsChanged();
  }

  // ───────────── side cards ─────────────
  const side = { folders: new Map(), suggest: null, ideas: [] };
  function sideCard(cls, ico, title, body, actions, onClose) {
    const close = onClose ? btn("ghost.ka-close", null, onClose, "x") : null;
    if (close) close.setAttribute("aria-label", "Dismiss");
    return h(`div.ka-card.ka-side-card.ka-hit.${cls}`, { role: "dialog", "aria-label": title },
      h("div.ka-card-head", h(`span.ka-mark.${cls}`, icon(ico)), h("div.ka-card-titles", h("b", { text: title })), close),
      body ? h("p.ka-side-body", { text: body }) : null,
      actions ? h("div.ka-actions", actions) : null);
  }
  function paintSide() {
    clear(sideEl);
    for (const [folder] of side.folders) {
      const name = basename(folder) || folder;
      sideEl.appendChild(sideCard("folder", "folder", `Kite needs your ${name} folder`, "So it can read and save files there for you. macOS will ask you once.",
        [btn("primary", "Allow access", (e, b) => { b.classList.add("busy"); call("folder_grant", { folder }).then(() => { side.folders.delete(folder); paintSide(); }, () => b.classList.remove("busy")); }),
          btn("ghost", "Not now", () => { side.folders.delete(folder); paintSide(); call("folder_deny", { folder }).catch(() => {}); })]));
    }
    if (side.suggest) {
      const s = side.suggest;
      const name = String(s.title || s.app_hint || s.key || "this app");
      const title = /^connect\b/i.test(name) ? name : `Connect ${name}?`;
      const answer = (a) => { side.suggest = null; paintSide(); call("suggest_answer", { key: s.key, answer: a }).catch(() => {}); };
      sideEl.appendChild(sideCard("plug", "plug", title, s.body || "Then Kite and its agents can read it and help with it. You can change this in Connectors.",
        [btn("primary", "Connect", () => answer("connect")), btn("secondary", "Not now", () => answer("not_now")), btn("ghost", "Never", () => answer("never"))]));
    }
    if (side.ideas.length) {
      const card = h("div.ka-card.ka-side-card.ka-ideas.ka-hit", { role: "region", "aria-label": "Ideas for today" },
        h("div.ka-card-head", h("span.ka-mark.idea", icon("spark")), h("div.ka-card-titles", h("b", { text: "Ideas for today" }), h("small", { text: "From what you've been working on" })),
          (() => { const b = btn("ghost.ka-close", null, () => { side.ideas = []; paintSide(); }, "x"); b.setAttribute("aria-label", "Not today"); b.title = "Not today"; return b; })()));
      side.ideas.slice(0, 3).forEach((it) => {
        const row = h("div.ka-idea", h("div.ka-idea-text", h("b", { text: it.title || it.task }), it.task && it.title ? h("small", { text: it.task }) : null));
        const doIt = btn(it.started ? "ghost.ka-started" : "secondary", it.started ? "Started" : "Do it", (e, b) => {
          if (it.started) return;
          b.classList.add("busy");
          call("job_spawn", { title: it.title || String(it.task).slice(0, 60), task: it.task || it.title }).then(() => {
            it.started = true; paintSide();
            setTimeout(() => { side.ideas = side.ideas.filter((x) => x !== it); paintSide(); }, 1600);
          }, () => b.classList.remove("busy"));
        }, it.started ? "check" : null);
        row.appendChild(doIt);
        card.appendChild(row);
      });
      sideEl.appendChild(card);
    }
    hitsChanged();
  }

  // ───────────── events ─────────────
  function onEvent(ev) {
    if (!root || !ev || typeof ev !== "object") return;
    switch (ev.type) {
      case "job": onJob(ev.job); break;
      case "jobs": {
        const list = Array.isArray(ev.jobs) ? ev.jobs : Array.isArray(ev.list) ? ev.list : [];
        const ids = new Set(list.map((j) => j.id));
        for (const id of [...jobs.keys()]) if (!ids.has(id)) jobs.delete(id);
        list.forEach((j) => onJob(j, true));
        paintJobs();
        break;
      }
      case "consent": onConsent(ev); break;
      case "consent_end": endConsent(ev.id, ev.answer); break;
      case "drive": onDrive(ev); break;
      case "folder_access": if (ev.folder) { side.folders.set(String(ev.folder), true); play("card"); paintSide(); } break;
      case "suggest_connect": if (ev.key) { side.suggest = { key: ev.key, title: ev.title, app_hint: ev.app_hint, body: ev.body }; play("pop"); paintSide(); } break;
      case "suggestions": {
        const items = Array.isArray(ev.items) ? ev.items : Array.isArray(ev.suggestions) ? ev.suggestions : Array.isArray(ev.list) ? ev.list : [];
        side.ideas = items.filter((x) => x && (x.title || x.task)).slice(0, 3).map((x) => ({ id: x.id, title: x.title, task: x.task }));
        if (side.ideas.length) play("pop");
        paintSide();
        break;
      }
      case "meeting": meeting = ev.title || ev.starts_at ? { title: ev.title, starts_at: ev.starts_at, join_url: ev.join_url } : null; paintJobs(); break;
      case "quiet": quiet = { on: !!ev.on, reason: ev.reason || "" }; paintJobs(); break;
      default: break;
    }
  }

  function mount(rootEl, inv, o) {
    opts = o || {};
    if (typeof inv === "function") invoke = inv;
    root = rootEl || document.getElementById("agency");
    if (!root) { root = h("div#agency"); document.body.appendChild(root); }
    clear(root);
    root.classList.add("ka");
    glowEl = h("div.ka-glow", { "aria-hidden": "true" }, h("i.t"), h("i.r"), h("i.b"), h("i.l"));
    driveEl = h("div.ka-drive", { role: "status", "aria-live": "polite" });
    consentWrap = h("div.ka-consents", { "aria-live": "assertive" });
    chipsEl = h("div.ka-chips", { role: "group", "aria-label": "Background jobs" });
    panelEl = h("div.ka-panel");
    topEl = h("div.ka-top", consentWrap, chipsEl, panelEl);
    sideEl = h("div.ka-side");
    root.append(glowEl, driveEl, topEl, sideEl);
    if ("ResizeObserver" in window) new ResizeObserver(hitsChanged).observe(topEl);
    paintJobs(); paintSide();
    // Initial job list (if the backend has one).
    call("jobs_list").then((list) => { if (Array.isArray(list)) onEvent({ type: "jobs", jobs: list }); }).catch(() => {});
    return window.KiteAgency;
  }

  window.KiteAgency = { mount, onEvent, hitRects, _state: () => ({ jobs: [...jobs.values()], expanded, drive, quiet, meeting }) };
})();
