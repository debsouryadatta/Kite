// Kite settings pages: the api object pages talk through, and lazy mounting into settings.html.
//
//   api.invoke(cmd, args)  → Promise           (Tauri core.invoke, or the mock backend in a browser)
//   api.on(type, fn)       → unsubscribe()     (events on the "ra" channel, filtered by ev.type; "*" = all)
//   api.emit(ev)                                (dispatch an event locally, e.g. forwarded by settings.js)
//   api.go(page)                                (navigate to another settings page)
//   api.toast(msg, isError)
//
// KitePagesHost.autoMount() renders window.KitePages.<name> into <section class="page" data-page="<name>">
// the first time that page is shown, and calls the page's show()/hide() hooks on navigation.
(() => {
  "use strict";
  const K = window.KitePagesKit;

  function createApi() {
    const T = window.__TAURI__;
    const subs = new Map(); // type → Set(fn)
    const emit = (ev) => {
      if (!ev || typeof ev !== "object") return;
      for (const key of [ev.type, "*"]) {
        const set = subs.get(key);
        if (set) [...set].forEach((fn) => { try { fn(ev); } catch (e) { console.error("[pages] listener", e); } });
      }
    };
    let invoke;
    let mock = null;
    if (T && T.core && T.core.invoke) {
      invoke = (cmd, args) => T.core.invoke(cmd, args || {});
      // One listener for the whole window; settings.js does not need to forward anything.
      if (T.event && T.event.listen) T.event.listen("ra", (e) => emit(e.payload)).catch((e) => console.error(e));
    } else if (window.KitePagesMock) {
      mock = window.KitePagesMock.create(emit);
      invoke = mock.invoke;
    } else {
      invoke = async (cmd, args) => { console.info("[pages] invoke (no backend)", cmd, args || ""); return null; };
    }
    return {
      invoke,
      on(type, fn) {
        if (!subs.has(type)) subs.set(type, new Set());
        subs.get(type).add(fn);
        return () => subs.get(type) && subs.get(type).delete(fn);
      },
      emit,
      go(page) { location.hash = page; },
      toast: K.toast,
      mock,
    };
  }

  const mounted = new Map(); // name → { handle, el }
  let api = null;
  let current = "";
  const getApi = () => api || (api = createApi());

  function mount(name, el) {
    const page = window.KitePages && window.KitePages[name];
    if (!page || !el) return null;
    if (mounted.has(name)) return mounted.get(name).handle;
    el.classList.add("kp-page");
    let handle = null;
    try { handle = page.render(el, getApi()) || {}; }
    catch (e) { console.error(`[pages] ${name} render failed`, e); el.appendChild(K.empty("warn", "This page couldn't load", K.errText(e))); handle = {}; }
    mounted.set(name, { handle, el });
    return handle;
  }

  function sync(sectionFor) {
    const name = (location.hash || "#home").slice(1).split("/")[0];
    if (name === current) return;
    const prev = mounted.get(current);
    if (prev && prev.handle.hide) try { prev.handle.hide(); } catch (e) { console.error(e); }
    current = name;
    if (!window.KitePages || !window.KitePages[name]) return;
    const el = sectionFor(name);
    if (!el) return;
    const fresh = !mounted.has(name);
    const handle = mount(name, el);
    if (!fresh && handle && handle.show) try { handle.show(); } catch (e) { console.error(e); }
  }

  // Badge on the Jobs nav item: number of jobs waiting for the user.
  function trackJobsBadge(badgeId) {
    const a = getApi();
    const needs = new Map();
    const paint = () => {
      const b = document.getElementById(badgeId);
      if (!b) return;
      const n = [...needs.values()].filter(Boolean).length;
      b.textContent = String(n);
      b.classList.toggle("hidden", !n);
      b.title = n ? `${n} job${n > 1 ? "s" : ""} need${n > 1 ? "" : "s"} you` : "";
    };
    a.on("job", (ev) => { if (ev.job && ev.job.id) { needs.set(ev.job.id, ev.job.status === "needs_you"); paint(); } });
    a.on("jobs", (ev) => {
      const list = Array.isArray(ev.jobs) ? ev.jobs : Array.isArray(ev.list) ? ev.list : [];
      needs.clear(); list.forEach((j) => needs.set(j.id, j.status === "needs_you")); paint();
    });
    a.invoke("jobs_list").then((list) => { if (Array.isArray(list)) { list.forEach((j) => needs.set(j.id, j.status === "needs_you")); paint(); } }).catch(() => {});
  }

  function autoMount(opts) {
    opts = opts || {};
    const sectionFor = opts.sectionFor || ((name) => document.querySelector(`section.page[data-page="${CSS.escape(name)}"]`));
    const run = () => sync(sectionFor);
    window.addEventListener("hashchange", run);
    run();
    if (opts.jobsBadge !== false) trackJobsBadge(opts.jobsBadge || "navJobsBadge");
  }

  window.KitePagesHost = { api: getApi, mount, autoMount, mounted };
})();
