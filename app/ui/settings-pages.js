// Mounts the agency pages (pages/*.js) into settings.html and marks the ones whose backend is
// not wired yet with a "coming in a later update" note. The backend says what is ready in
// get_settings().features; a page listed there as false gets the note under its header.
(() => {
  "use strict";
  if (!window.KitePagesHost) return;
  KitePagesHost.autoMount();

  // Pages whose backend isn't wired yet (none since I3): name → [title, body].
  const SOON = {};
  const ready = {};
  const K = window.KitePagesKit;

  function mark() {
    const name = (location.hash || "#home").slice(1).split("/")[0];
    // A page whose backend has a caveat (e.g. jobs need Codex on the API-key route).
    const caveat = ready[`${name}_note`];
    const soon = SOON[name] && ready[name] === false ? SOON[name] : caveat ? ["Needs Codex", caveat] : null;
    if (!soon) return;
    const sec = document.querySelector(`section.page[data-page="${CSS.escape(name)}"]`);
    if (!sec || sec.querySelector(".kp-soon")) return;
    const head = sec.querySelector(".kp-head");
    if (!head) return;
    const [title, body] = soon;
    const note = K.h("div.card.kp-alert.info.kp-soon", { role: "note" }, K.icon(caveat ? "plug" : "clock"), K.h("div", K.h("b", { text: title }), K.h("p", { text: body })));
    head.after(note);
  }

  const T = window.__TAURI__;
  const load = T && T.core ? T.core.invoke("get_settings") : Promise.resolve(null);
  load.then((s) => { Object.assign(ready, (s && s.features) || {}); mark(); }).catch(() => {});
  window.addEventListener("hashchange", () => setTimeout(mark, 0));

  // ---- Home: ideas for today (B11), from the daily suggestions ----
  const home = document.querySelector('section.page[data-page="home"]');
  const anchor = home && home.querySelector("#chips");
  if (home && anchor && T && T.core) {
    const box = K.h("div.kp-ideas.hidden");
    anchor.after(box);
    const paint = (items) => {
      K.clear(box);
      items = (Array.isArray(items) ? items : []).filter((x) => x && (x.title || x.task)).slice(0, 3);
      box.classList.toggle("hidden", !items.length);
      if (!items.length) return;
      box.append(K.h("h2.group-title", { text: "Ideas for today" }),
        K.h("div.card", items.map((it) => {
          const go = K.btn("secondary", "Do it", (e) => { const b = e.currentTarget; K.busy(b, async () => {
            await T.core.invoke("job_spawn", { title: it.title || String(it.task).slice(0, 60), task: it.task || it.title });
            K.toast("Started. See Jobs.");
            setTimeout(() => { b.disabled = true; b.textContent = "Started"; }, 0);
          }); }, "play");
          return K.h("div.row", K.h("div.label", K.h("b", { text: it.title || it.task }), it.title && it.task ? K.h("small", { text: it.task }) : null), K.h("div.ctrl", go));
        })));
    };
    T.core.invoke("suggestions_get").then(paint).catch(() => {});
    if (T.event && T.event.listen) T.event.listen("ra", (e) => { const p = e.payload; if (p && p.type === "suggestions") paint(p.items || p.suggestions || p.list); }).catch(() => {});
  }
})();
