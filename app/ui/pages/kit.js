// Kite settings pages: shared helpers (DOM builder, icons, time formatting, toast, dialogs).
// Every page builds its DOM with h(), which only ever sets text through textContent, so text that
// comes from events (job titles, logs, file names, MCP output…) can never inject markup.
(() => {
  "use strict";
  window.KitePages = window.KitePages || {};

  // ───────────── DOM ─────────────
  // h("div.row.stack", { onclick, "aria-label": "x", dataset: {id: 1} }, "text", child, [more])
  function h(sel, props, ...kids) {
    const m = String(sel).match(/^([a-z0-9-]+)?((?:[.#][\w-]+)*)$/i) || [];
    const el = document.createElement(m[1] || "div");
    (m[2] || "").replace(/([.#])([\w-]+)/g, (_, k, v) => { if (k === ".") el.classList.add(v); else el.id = v; return ""; });
    if (props && (typeof props !== "object" || props instanceof Node || Array.isArray(props))) { kids.unshift(props); props = null; }
    for (const [k, v] of Object.entries(props || {})) {
      if (v == null || v === false) continue;
      if (k === "class") String(v).split(/\s+/).filter(Boolean).forEach((c) => el.classList.add(c));
      else if (k === "text") el.textContent = String(v);
      else if (k === "dataset") Object.assign(el.dataset, v);
      else if (k === "style" && typeof v === "object") for (const [sk, sv] of Object.entries(v)) el.style.setProperty(sk.replace(/[A-Z]/g, (c) => "-" + c.toLowerCase()), sv);
      else if (k.startsWith("on") && typeof v === "function") el.addEventListener(k.slice(2), v);
      else if (k in el && typeof v !== "string" && k !== "list") el[k] = v;
      else el.setAttribute(k, v === true ? "" : String(v));
    }
    append(el, kids);
    return el;
  }
  function append(el, kids) {
    for (const k of kids.flat(Infinity)) {
      if (k == null || k === false || k === true) continue;
      el.appendChild(k instanceof Node ? k : document.createTextNode(String(k)));
    }
    return el;
  }
  const clear = (el) => { while (el.firstChild) el.removeChild(el.firstChild); return el; };
  const esc = (s) => String(s == null ? "" : s).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));

  // ───────────── Icons ─────────────
  // Static, stroke-only 24×24 paths matching the sidebar set (stroke-width 1.8, round caps).
  const P = {
    jobs: '<path d="M4 8.5 12 4.5l8 4-8 4z"/><path d="m4 12.5 8 4 8-4"/><path d="m4 16.5 8 4 8-4"/>',
    routines: '<path d="M20 12a8 8 0 1 1-2.34-5.66"/><path d="M20 4.5v4h-4"/><path d="M12 8v4.2l2.6 1.6"/>',
    memory: '<path d="M6 4.5h9.5L19 8v11a1.5 1.5 0 0 1-1.5 1.5h-11A1.5 1.5 0 0 1 5 19V6a1.5 1.5 0 0 1 1-1.5z"/><path d="M15 4.5V8.5h4"/><path d="M8.5 12.5h7M8.5 16h5"/>',
    connectors: '<rect x="3.5" y="3.5" width="7" height="7" rx="2"/><rect x="13.5" y="3.5" width="7" height="7" rx="2"/><rect x="3.5" y="13.5" width="7" height="7" rx="2"/><path d="M17 14v6M14 17h6"/>',
    browser: '<circle cx="12" cy="12" r="8.5"/><path d="M3.5 12h17"/><path d="M12 3.5c2.4 2.4 3.5 5.3 3.5 8.5s-1.1 6.1-3.5 8.5c-2.4-2.4-3.5-5.3-3.5-8.5s1.1-6.1 3.5-8.5z"/>',
    actions: '<path d="M7 4.2 18.2 12l-5 .9-2.8 4.6z"/><path d="m13.2 12.9 3.6 5.6"/><path d="M4 9.5 2.8 9M5.2 5.2 4.4 4.4M9.5 4 9 2.8"/>',
    back: '<path d="M15 5.5 8.5 12l6.5 6.5"/>',
    chevron: '<path d="m9.5 6 6 6-6 6"/>',
    arrowUp: '<path d="M12 19V5M5.5 11.5 12 5l6.5 6.5"/>',
    send: '<path d="M12 19V5M5.5 11.5 12 5l6.5 6.5"/>',
    plus: '<path d="M12 5v14M5 12h14"/>',
    check: '<path d="m5.5 12.5 4.2 4.2L18.5 7.8"/>',
    x: '<path d="M6.5 6.5l11 11M17.5 6.5l-11 11"/>',
    folder: '<path d="M3.5 7.5A1.5 1.5 0 0 1 5 6h4.2l1.8 2H19a1.5 1.5 0 0 1 1.5 1.5v8A1.5 1.5 0 0 1 19 19H5a1.5 1.5 0 0 1-1.5-1.5z"/>',
    file: '<path d="M7 3.5h7l4.5 4.5v11a1.5 1.5 0 0 1-1.5 1.5H7A1.5 1.5 0 0 1 5.5 19V5A1.5 1.5 0 0 1 7 3.5z"/><path d="M13.5 3.5V8.5h5"/>',
    open: '<path d="M14 4.5h5.5V10"/><path d="M19.5 4.5 11 13"/><path d="M18 14v4a1.5 1.5 0 0 1-1.5 1.5h-10A1.5 1.5 0 0 1 5 18V8a1.5 1.5 0 0 1 1.5-1.5h4"/>',
    trash: '<path d="M4.5 7h15M9.5 7V5a1 1 0 0 1 1-1h3a1 1 0 0 1 1 1v2"/><path d="M6.5 7l.8 11.6a1.5 1.5 0 0 0 1.5 1.4h6.4a1.5 1.5 0 0 0 1.5-1.4L17.5 7"/>',
    stop: '<rect x="6.5" y="6.5" width="11" height="11" rx="2"/>',
    play: '<path d="M7.5 5.5v13l10.5-6.5z"/>',
    resume: '<path d="M4.5 12a7.5 7.5 0 1 0 2.2-5.3"/><path d="M4.5 4.5v4h4"/>',
    pause: '<path d="M9 6v12M15 6v12"/>',
    clock: '<circle cx="12" cy="12" r="8.5"/><path d="M12 7.5V12l3 2"/>',
    terminal: '<rect x="3" y="4.5" width="18" height="15" rx="2.5"/><path d="m7 9.5 3 2.5-3 2.5M12.5 15h4.5"/>',
    edit: '<path d="M4.5 19.5h4l10-10a2.1 2.1 0 0 0-4-4l-10 10z"/><path d="m13.5 6.5 4 4"/>',
    question: '<circle cx="12" cy="12" r="8.5"/><path d="M9.6 9.4a2.5 2.5 0 0 1 4.8.9c0 1.7-2.4 2.2-2.4 3.7"/><path d="M12 17h.01"/>',
    hand: '<path d="M8 13V6.5a1.5 1.5 0 0 1 3 0V12"/><path d="M11 11.5V5a1.5 1.5 0 0 1 3 0v6.5"/><path d="M14 11.5V6.5a1.5 1.5 0 0 1 3 0v7c0 3.9-2.6 7-6.2 7-2.3 0-3.6-1-5-3l-2.2-3.4a1.4 1.4 0 0 1 2.2-1.7L8 14"/>',
    shield: '<path d="M12 3 19.5 6v5.6c0 4.4-3.1 8.2-7.5 9.4-4.4-1.2-7.5-5-7.5-9.4V6z"/><path d="m9 12 2.2 2.2L15.5 10"/>',
    lock: '<rect x="5" y="10.5" width="14" height="10" rx="2"/><path d="M8 10.5V8a4 4 0 0 1 8 0v2.5"/>',
    search: '<circle cx="11" cy="11" r="6.5"/><path d="m16 16 4.5 4.5"/>',
    spark: '<path d="M11 4.2c.3-.9 1.6-.9 1.9 0l1.2 3.4a3 3 0 0 0 1.9 1.9l3.4 1.2c.9.3.9 1.6 0 1.9L16 13.8a3 3 0 0 0-1.9 1.9l-1.2 3.4c-.3.9-1.6.9-1.9 0l-1.2-3.4a3 3 0 0 0-1.9-1.9l-3.4-1.2c-.9-.3-.9-1.6 0-1.9l3.4-1.2a3 3 0 0 0 1.9-1.9z"/>',
    user: '<circle cx="12" cy="8.5" r="3.8"/><path d="M4.8 20a7.2 7.2 0 0 1 14.4 0"/>',
    note: '<path d="M5 4.5h14v15H5z"/><path d="M8.5 9h7M8.5 12.5h7M8.5 16h4"/>',
    book: '<path d="M4.5 5.5A1.5 1.5 0 0 1 6 4h5.5v15.5H6a1.5 1.5 0 0 0-1.5 1.5z"/><path d="M19.5 5.5A1.5 1.5 0 0 0 18 4h-5.5v15.5H18a1.5 1.5 0 0 1 1.5 1.5z"/>',
    abc: '<path d="M3.5 16.5 6.5 8l3 8.5M4.6 13.5h3.8"/><path d="M12 8v8.5h2.6a2.2 2.2 0 0 0 0-4.4H12h2.2a2 2 0 0 0 0-4.1z"/><path d="M21 9.2a3 3 0 1 0 0 6.1"/>',
    calendar: '<rect x="3.5" y="5" width="17" height="15" rx="2.5"/><path d="M3.5 9.5h17M8 3v4M16 3v4"/>',
    plug: '<path d="M9 3v5M15 3v5"/><path d="M6.5 8h11v3.5a5.5 5.5 0 0 1-11 0z"/><path d="M12 17v4"/>',
    server: '<rect x="3.5" y="4" width="17" height="7" rx="2"/><rect x="3.5" y="13" width="17" height="7" rx="2"/><path d="M7.5 7.5h.01M7.5 16.5h.01"/>',
    puzzle: '<path d="M10 4.5a2 2 0 0 1 4 0V6h3.5A1.5 1.5 0 0 1 19 7.5V11h-1.5a2 2 0 0 0 0 4H19v3.5a1.5 1.5 0 0 1-1.5 1.5H14v-1.5a2 2 0 0 0-4 0V20H6.5A1.5 1.5 0 0 1 5 18.5V15h1.5a2 2 0 0 0 0-4H5V7.5A1.5 1.5 0 0 1 6.5 6H10z"/>',
    key: '<circle cx="8" cy="15" r="4"/><path d="m11 12 8.5-8.5M16.5 6.5l2.5 2.5M14 9l2 2"/>',
    copy: '<rect x="8.5" y="8.5" width="11" height="11" rx="2"/><path d="M15.5 8.5V6A1.5 1.5 0 0 0 14 4.5H6A1.5 1.5 0 0 0 4.5 6v8A1.5 1.5 0 0 0 6 15.5h2.5"/>',
    refresh: '<path d="M19.5 12a7.5 7.5 0 0 1-13 5.1M4.5 12a7.5 7.5 0 0 1 13-5.1"/><path d="M17.5 3v4h-4M6.5 21v-4h4"/>',
    mic: '<rect x="9" y="3" width="6" height="11" rx="3"/><path d="M18.5 11a6.5 6.5 0 0 1-13 0"/><path d="M12 17.5V21"/>',
    moon: '<path d="M19.5 14.5A8 8 0 0 1 9.5 4.5a8 8 0 1 0 10 10z"/>',
    keyboard: '<rect x="2.5" y="6" width="19" height="12" rx="2.5"/><path d="M6.5 10h.01M10 10h.01M14 10h.01M17.5 10h.01M8 14h8"/>',
    power: '<path d="M12 3.5V11"/><path d="M7 6.5a7 7 0 1 0 10 0"/>',
    eraser: '<path d="m8 20-4.2-4.2a1.5 1.5 0 0 1 0-2.1l9.5-9.5a1.5 1.5 0 0 1 2.1 0l4.3 4.3a1.5 1.5 0 0 1 0 2.1L12.5 20z"/><path d="M8 20h12M9 10.5l5 5"/>',
    warn: '<path d="M10.3 4.5a2 2 0 0 1 3.4 0l7.2 12.6a2 2 0 0 1-1.7 3H4.8a2 2 0 0 1-1.7-3z"/><path d="M12 9.5v4M12 16.8h.01"/>',
    dots: '<path d="M6 12h.01M12 12h.01M18 12h.01"/>',
  };
  function icon(name, cls) {
    const s = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    s.setAttribute("class", "ico" + (cls ? " " + cls : ""));
    s.setAttribute("viewBox", "0 0 24 24");
    s.setAttribute("aria-hidden", "true");
    s.innerHTML = P[name] || P.dots; // static strings only
    return s;
  }
  const iconHTML = (name) => `<svg class="ico" viewBox="0 0 24 24" aria-hidden="true">${P[name] || ""}</svg>`;

  // ───────────── Time ─────────────
  // Accepts epoch seconds, epoch ms, ISO strings or Date. Returns ms or NaN.
  function toMs(v) {
    if (v == null || v === "") return NaN;
    if (v instanceof Date) return v.getTime();
    if (typeof v === "number") return v < 1e12 ? v * 1000 : v;
    if (/^\d+(\.\d+)?$/.test(String(v))) return toMs(Number(v));
    return Date.parse(v);
  }
  function duration(ms) {
    if (!isFinite(ms) || ms < 0) ms = 0;
    const s = Math.floor(ms / 1000), m = Math.floor(s / 60), hr = Math.floor(m / 60);
    if (hr) return `${hr}h ${String(m % 60).padStart(2, "0")}m`;
    if (m) return `${m}m ${String(s % 60).padStart(2, "0")}s`;
    return `${s}s`;
  }
  const sameDay = (a, b) => a.getFullYear() === b.getFullYear() && a.getMonth() === b.getMonth() && a.getDate() === b.getDate();
  const clock = (d) => d.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
  function ago(v) {
    const t = toMs(v);
    if (!isFinite(t)) return "";
    const d = new Date(t), now = new Date(), diff = now - t;
    if (diff >= 0 && diff < 45e3) return "just now";
    if (diff >= 0 && diff < 3600e3) return `${Math.round(diff / 60e3)} min ago`;
    if (sameDay(d, now)) return `today ${clock(d)}`;
    const y = new Date(now); y.setDate(now.getDate() - 1);
    if (sameDay(d, y)) return `yesterday ${clock(d)}`;
    return d.toLocaleDateString(undefined, { month: "short", day: "numeric" }) + ` ${clock(d)}`;
  }
  // Future times: "in 4 min", "today 9:00", "tomorrow 9:00", "Mon 9:00".
  function when(v) {
    const t = toMs(v);
    if (!isFinite(t)) return "";
    const d = new Date(t), now = new Date(), diff = t - now;
    if (diff < 0) return ago(v);
    if (diff < 3600e3) return `in ${Math.max(1, Math.round(diff / 60e3))} min`;
    if (sameDay(d, now)) return `today ${clock(d)}`;
    const tm = new Date(now); tm.setDate(now.getDate() + 1);
    if (sameDay(d, tm)) return `tomorrow ${clock(d)}`;
    if (diff < 6 * 86400e3) return d.toLocaleDateString(undefined, { weekday: "short" }) + ` ${clock(d)}`;
    return d.toLocaleDateString(undefined, { month: "short", day: "numeric" }) + ` ${clock(d)}`;
  }

  // ───────────── Small controls ─────────────
  function pill(kind, text) { return h(`span.pill.${kind}`, { text }); }
  function sw(checked, onchange, label) {
    const input = h("input", { type: "checkbox", role: "switch", "aria-label": label || null });
    input.checked = !!checked;
    if (onchange) input.addEventListener("change", () => onchange(input.checked, input));
    return { el: h("label.switch", input, h("span")), input };
  }
  function select(options, value, onchange, label) {
    const s = h("select", { "aria-label": label || null });
    for (const [v, l] of options) s.appendChild(h("option", { value: String(v), text: l }));
    s.value = String(value);
    if (onchange) s.addEventListener("change", () => onchange(s.value, s));
    return { el: h("span.sel", s), input: s };
  }
  function btn(kind, label, onclick, ico, extra) {
    const b = h(`button.btn.${kind}`, Object.assign({ type: "button", onclick }, extra || {}));
    if (ico) b.appendChild(icon(ico));
    if (label) b.appendChild(document.createTextNode(label));
    return b;
  }
  // Run an async action with the button disabled and a spinner; errors become a toast.
  async function busy(button, fn) {
    if (button) { button.disabled = true; button.classList.add("kp-busy"); }
    try { return await fn(); }
    catch (e) { console.error(e); toast(errText(e), true); return undefined; }
    finally { if (button && button.isConnected) { button.disabled = false; button.classList.remove("kp-busy"); } }
  }
  const errText = (e) => (e && (e.message || e.error)) || String(e || "Something went wrong");
  function row(labelTitle, labelSmall, ctrl, extraCls) {
    return h(`div.row${extraCls ? "." + extraCls : ""}`,
      h("div.label", h("b", { text: labelTitle }), labelSmall ? h("small", labelSmall) : null),
      ctrl ? h("div.ctrl", ctrl) : null);
  }
  function pageHead(title, sub, actions) {
    return h("header.page-head.kp-head",
      h("div.kp-head-text", h("h1", { text: title }), sub ? h("p", { text: sub }) : null),
      actions ? h("div.kp-head-actions", actions) : null);
  }
  // Group title, an optional inline badge next to it, and optional controls pushed to the right.
  function groupHead(title, right, badge) {
    return h("div.group-head", h("h2.group-title", { text: title }), badge || null, right ? h("div.kp-gh-right", right) : null);
  }
  function empty(ico, title, body, actions) {
    return h("div.kp-empty", h("span.kp-empty-ico", icon(ico)), h("b", { text: title }), body ? h("p", { text: body }) : null,
      actions ? h("div.kp-empty-actions", actions) : null);
  }
  const spinner = (cls) => h("span.kp-spin" + (cls ? "." + cls : ""), { "aria-hidden": "true" });

  // ───────────── Toast ─────────────
  let toastTimer = 0;
  function toast(msg, isError) {
    let t = document.getElementById("toast");
    if (!t) { t = h("div.toast#toast", { role: "status", "aria-live": "polite" }); document.body.appendChild(t); }
    t.textContent = String(msg);
    t.classList.toggle("error", !!isError);
    t.classList.add("show");
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => t.classList.remove("show"), isError ? 4200 : 2200);
  }

  // ───────────── Dialogs ─────────────
  // modal({ title, body: Node, actions: [{label, kind, value, danger}], onOpen }) → Promise<value|null>
  // Uses <dialog>.showModal(): focus trap, Esc to close, inert background for free.
  function modal(o) {
    return new Promise((resolve) => {
      const d = h("dialog.kp-dialog", { "aria-labelledby": "kpDlgTitle" });
      const form = h("form.kp-dialog-form", { method: "dialog", novalidate: true });
      const foot = h("div.kp-dialog-foot");
      let result = null;
      (o.actions || [{ label: "OK", kind: "primary", value: true }]).forEach((a) => {
        const b = btn(a.danger ? "primary.kp-danger" : a.kind || "secondary", a.label, null, null, { type: a.submit ? "submit" : "button" });
        b.addEventListener("click", async (e) => {
          e.preventDefault();
          if (a.validate) {
            b.disabled = true; b.classList.add("kp-busy");
            let ok = false;
            try { ok = await a.validate(); } finally { b.disabled = false; b.classList.remove("kp-busy"); }
            if (!ok) return;
          }
          result = typeof a.value === "function" ? a.value() : a.value;
          d.close();
        });
        foot.appendChild(b);
      });
      form.append(h("h2.kp-dialog-title#kpDlgTitle", { text: o.title || "" }), o.body || null, foot);
      form.addEventListener("submit", (e) => { e.preventDefault(); const p = foot.querySelector("button[type=submit]"); if (p) p.click(); });
      d.appendChild(form);
      d.addEventListener("close", () => { d.remove(); resolve(result); });
      d.addEventListener("click", (e) => { if (e.target === d) d.close(); }); // click on the backdrop
      document.body.appendChild(d);
      d.showModal();
      if (o.onOpen) o.onOpen(d);
    });
  }
  function confirm(title, body, okLabel, danger) {
    return modal({
      title,
      body: body ? h("p.kp-dialog-body", { text: body }) : null,
      actions: [{ label: "Cancel", kind: "secondary", value: false }, { label: okLabel || "OK", kind: "primary", danger, value: true, submit: true }],
    }).then((v) => !!v);
  }

  // Pretty names for files and paths.
  const basename = (p) => String(p || "").split("/").filter(Boolean).pop() || String(p || "");
  const tildify = (p) => String(p || "").replace(/^\/Users\/[^/]+/, "~");
  // "~/Kite/Jobs/2026-11-26 Desks/output/desks.pdf" → "…/2026-11-26 Desks/output/desks.pdf" when long.
  function shortPath(p, max) {
    const t = tildify(p);
    if (t.length <= (max || 56)) return t;
    const parts = t.split("/");
    let out = parts.pop();
    while (parts.length && (parts[parts.length - 1].length + out.length + 3) <= (max || 56)) out = parts.pop() + "/" + out;
    return "…/" + out;
  }

  window.KitePagesKit = {
    h, append, clear, esc, icon, iconHTML, ICON_PATHS: P,
    toMs, duration, ago, when, clock,
    pill, sw, select, btn, busy, errText, row, pageHead, groupHead, empty, spinner,
    toast, modal, confirm, basename, tildify, shortPath,
  };
})();
