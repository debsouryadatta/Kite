// Settings → Memory: Kite's local Markdown memory files, with a plain editor and a "Forget…" box.
// Commands: memory_files → [{name, size, modified}], memory_read{name} → text, memory_write{name,text},
//           memory_forget{query} → [removed lines]. Event: memory_changed {file}.
(() => {
  "use strict";
  const K = window.KitePagesKit;
  const { h, icon, btn, busy, clear, ago } = K;

  const FILES = [
    { name: "profile.md", label: "About you", desc: "Preferences and details you've shared", ico: "user" },
    { name: "notes.md", label: "Things to remember", desc: "What you asked Kite to remember", ico: "note" },
    { name: "howtos.md", label: "How-tos", desc: "Steps Kite and its agents have learned", ico: "book" },
    { name: "dictionary.md", label: "Dictionary", desc: "Names and words to help speech recognition", ico: "abc" },
  ];
  const DAYS_SHOWN = 7;
  const isHistory = (n) => /^history\/\d{4}-\d{2}-\d{2}\.md$/.test(n);
  const dayLabel = (n) => {
    const iso = n.slice(8, 18), d = new Date(`${iso}T12:00:00`), now = new Date();
    const diff = Math.round((new Date(now.toDateString()) - new Date(d.toDateString())) / 86400e3);
    if (diff === 0) return "Today";
    if (diff === 1) return "Yesterday";
    return d.toLocaleDateString(undefined, diff < 7 ? { weekday: "short", month: "short", day: "numeric" } : { month: "short", day: "numeric", year: d.getFullYear() === now.getFullYear() ? undefined : "numeric" });
  };
  const labelFor = (n) => (FILES.find((f) => f.name === n) || {}).label || (isHistory(n) ? `History · ${dayLabel(n)}` : n);
  const sizeText = (b) => (b == null ? "" : b < 1024 ? `${b} B` : `${(b / 1024).toFixed(1)} KB`);

  function render(root, api) {
    let files = [];
    let cur = null;          // { name, saved: text }
    let showAllDays = false;
    const listEl = h("div.card.kp-files", { role: "list" });
    const edEl = h("div");

    // Editor parts (stable)
    const text = h("textarea.kp-ed-text", { spellcheck: "true", "aria-label": "File contents" });
    const edTitle = h("b"), edPath = h("small"), edState = h("span", { "aria-live": "polite" });
    const changed = h("div.kp-ed-changed.hidden", { role: "status" }, h("span", { text: "This file changed outside the editor." }),
      btn("secondary", "Load new version", () => openFile(cur.name, true)));
    const revert = btn("secondary", "Revert", () => { if (!cur) return; text.value = cur.saved; sync(); text.focus(); });
    const save = btn("primary", "Save", () => doSave());
    const card = h("div.card.kp-ed.hidden",
      h("div.kp-ed-head", h("span.kp-file-ico", icon("file")), h("div.kp-ed-title", edTitle, edPath), edState),
      changed, text,
      h("div.kp-ed-foot", h("small", { text: "One fact per line. ⌘S saves." }), h("span.spacer"), revert, save));
    edEl.append(card);
    text.addEventListener("input", () => sync());
    text.addEventListener("keydown", (e) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "s") { e.preventDefault(); doSave(); }
    });
    const dirty = () => !!cur && text.value !== cur.saved;
    function sync() {
      const d = dirty();
      revert.disabled = !d; save.disabled = !d;
      clear(edState);
      if (d) edState.appendChild(h("span.kp-unsaved", { text: "Unsaved" }));
    }
    async function doSave() {
      if (!cur || !dirty()) return;
      const name = cur.name, value = text.value;
      await busy(save, async () => {
        await api.invoke("memory_write", { name, text: value });
        if (cur && cur.name === name) { cur.saved = value; changed.classList.add("hidden"); }
        sync();
        clear(edState).appendChild(h("span.kp-saved", { text: "Saved" }));
        setTimeout(() => { if (!dirty()) clear(edState); }, 1800);
        loadFiles();
      });
    }

    async function openFile(name, force) {
      if (!force && cur && cur.name === name) { text.focus(); return; }
      if (!force && dirty() && !(await K.confirm("Discard your changes?", `Your edits to “${labelFor(cur.name)}” haven't been saved.`, "Discard", true))) return;
      try {
        const t = await api.invoke("memory_read", { name });
        cur = { name, saved: String(t == null ? "" : t) };
        text.value = cur.saved;
        edTitle.textContent = labelFor(name);
        edPath.textContent = `memory/${name}`;
        changed.classList.add("hidden");
        card.classList.remove("hidden");
        sync();
        paintList();
        if (!force) { card.scrollIntoView({ block: "nearest", behavior: "smooth" }); text.focus({ preventScroll: true }); }
      } catch (e) { K.toast(K.errText(e), true); }
    }

    function fileRow(f, info) {
      const on = cur && cur.name === f.name;
      return h("button.kp-file", { type: "button", role: "listitem", "aria-current": on ? "true" : "false", onclick: () => openFile(f.name) },
        h("span.kp-file-ico", icon(f.ico)),
        h("span.kp-file-text", h("b", { text: f.label }), h("small", { text: f.desc })),
        info ? h("span.kp-when", { text: [info.modified ? ago(info.modified) : "", sizeText(info.size)].filter(Boolean).join(" · ") }) : h("span.kp-when", { text: "Empty" }),
        icon("chevron", "kp-chev"));
    }

    function paintList() {
      clear(listEl);
      const by = new Map(files.map((f) => [f.name, f]));
      FILES.forEach((f) => listEl.appendChild(fileRow(f, by.get(f.name))));
      const days = files.filter((f) => isHistory(f.name)).sort((a, b) => (a.name < b.name ? 1 : -1));
      const hist = h("div.kp-history", { role: "listitem" },
        h("div.kp-history-head", h("span.kp-file-ico", icon("calendar")),
          h("span.kp-file-text", h("b", { text: "History by day" }), h("small", { text: days.length ? "What you asked and what Kite said, one file per day" : "Nothing yet. Conversations are logged here." }))));
      if (days.length) {
        const shown = showAllDays ? days : days.slice(0, DAYS_SHOWN);
        const chips = h("div.kp-days", { role: "group", "aria-label": "History days" }, shown.map((d) =>
          h("button.kp-day", { type: "button", "aria-current": cur && cur.name === d.name ? "true" : "false", onclick: () => openFile(d.name), title: d.name.slice(8, 18) }, dayLabel(d.name))));
        if (days.length > DAYS_SHOWN) chips.appendChild(h("button.kp-day.more", { type: "button", onclick: () => { showAllDays = !showAllDays; paintList(); } }, showAllDays ? "Fewer" : `${days.length - DAYS_SHOWN} more…`));
        hist.appendChild(chips);
      }
      listEl.appendChild(hist);
    }

    async function loadFiles() {
      try { const r = await api.invoke("memory_files"); if (Array.isArray(r)) files = r.map((f) => (typeof f === "string" ? { name: f } : f)); }
      catch (e) { console.error(e); }
      paintList();
    }

    // Forget box
    const fq = h("input.field", { type: "text", placeholder: "e.g. my old address", "aria-label": "What should Kite forget?", autocomplete: "off" });
    const fbtn = btn("secondary.kp-danger-text", "Forget", null, "eraser", { type: "submit" });
    const fout = h("div.kp-forget-out", { "aria-live": "polite" });
    const forget = h("form.kp-forget", { onsubmit: async (e) => {
      e.preventDefault();
      const q = fq.value.trim();
      if (!q) { fq.focus(); return; }
      if (!(await K.confirm(`Forget “${q}”?`, "Kite removes every remembered line that mentions it (history files are kept). This can't be undone.", "Forget", true))) return;
      await busy(fbtn, async () => {
        const removed = await api.invoke("memory_forget", { query: q });
        clear(fout);
        const list = Array.isArray(removed) ? removed : [];
        if (!list.length) fout.appendChild(h("p", { text: `Nothing mentioned “${q}”.` }));
        else {
          fout.append(h("p.ok", { text: `Forgot ${list.length} line${list.length > 1 ? "s" : ""}:` }), h("ul", list.slice(0, 12).map((l) => h("li", { text: String(l) }))));
          fq.value = "";
        }
        loadFiles();
        if (cur && !dirty()) openFile(cur.name, true);
      });
    } }, fq, fbtn);

    root.append(
      K.pageHead("Memory", "What Kite knows about you, in plain text you can read and edit."),
      h("div.card.kp-local", icon("lock"), h("div",
        h("p", { text: "Memory stays on this Mac, as Markdown files in Kite's folder. Nothing is synced or uploaded on its own." }),
        h("p", { text: "The relevant parts are sent along with your questions so answers fit you. Kite only saves your name if you type it in Actions." }))),
      K.groupHead("Files"), listEl,
      edEl,
      K.groupHead("Forget something"),
      h("div.card", h("p.kp-dialog-body.kp-forget-intro", { text: "Or just say “forget my old address” while holding your push-to-talk keys." }), forget, fout));

    const offs = [api.on("memory_changed", (ev) => {
      loadFiles();
      if (!cur || (ev.file && ev.file !== cur.name)) return;
      if (dirty()) changed.classList.remove("hidden"); else openFile(cur.name, true);
    })];

    loadFiles().then(() => { const q = new URLSearchParams(location.search).get("mem"); if (q) openFile(q); });
    return {
      show() { loadFiles(); },
      destroy() { offs.forEach((f) => f()); },
    };
  }

  window.KitePages.memory = { title: "Memory", icon: K.iconHTML("memory"), render };
})();
