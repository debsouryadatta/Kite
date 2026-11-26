// Settings → Connectors: Codex apps (ChatGPT connectors), plugins and MCP servers.
// connectors_state → { signed_in?, error?, apps:[AppInfo], plugins:[…], mcp:[{name,kind,status,auth,…}], kite_mcp:[names|entries] }
// Commands: connector_open{url}, app_set_enabled{id,enabled}, plugin_install{id}, mcp_add{entry},
//           mcp_remove{name}, mcp_login{name}. Events: connectors_changed (optional) → reload.
(() => {
  "use strict";
  const K = window.KitePagesKit;
  const { h, icon, btn, busy, clear } = K;

  const PALETTE = ["#3b7cd7", "#7c4ddb", "#0c9488", "#e0457b", "#f08c00", "#2f9e44", "#e5484d", "#5b6b7f"];
  const colorFor = (s) => { let n = 0; for (const c of String(s)) n = (n * 31 + c.charCodeAt(0)) >>> 0; return PALETTE[n % PALETTE.length]; };
  const safeImg = (u) => typeof u === "string" && /^(https:\/\/|data:image\/(png|jpeg|gif|webp);)/i.test(u);

  // Normalize the different shapes Codex/our backend may send.
  const appOf = (a) => ({
    id: a.id || a.name,
    name: a.name || a.id || "App",
    description: a.description || "",
    logo: (matchMedia("(prefers-color-scheme: dark)").matches && (a.logoUrlDark || a.logo_url_dark)) || a.logoUrl || a.logo_url || a.logo || null,
    installUrl: a.installUrl || a.install_url || a.url || null,
    connected: !!(a.connected ?? a.isAccessible ?? a.is_accessible ?? a.installed),
    enabled: a.enabled ?? a.isEnabled ?? a.is_enabled ?? true,
  });
  const STATUS = {
    connected: ["ok", "Running"], ready: ["ok", "Running"], ok: ["ok", "Running"], running: ["ok", "Running"],
    starting: ["warn", "Starting"], connecting: ["warn", "Starting"],
    failed: ["bad", "Error"], error: ["bad", "Error"],
    disabled: ["muted", "Off"], stopped: ["muted", "Off"],
    // The user's own Codex servers: Kite leaves them to Codex (jobs switch them off).
    configured: ["muted", "Codex only"],
  };

  function logo(name, url, ico) {
    if (ico) return h("span.kp-logo.ico-logo", icon(ico));
    const el = h("span.kp-logo", { style: { "--c": colorFor(name) }, "aria-hidden": "true" });
    if (safeImg(url)) {
      const img = h("img", { alt: "", src: url, referrerpolicy: "no-referrer", loading: "lazy" });
      img.addEventListener("error", () => { img.remove(); el.textContent = String(name).trim().charAt(0).toUpperCase(); });
      el.appendChild(img);
    } else el.textContent = String(name).trim().charAt(0).toUpperCase() || "?";
    return el;
  }

  // ── Add-server dialog ──
  function parseLines(text, sep) {
    const out = {}, bad = [];
    String(text || "").split("\n").map((l) => l.trim()).filter(Boolean).forEach((l) => {
      const i = l.indexOf(sep);
      if (i <= 0) { bad.push(l); return; }
      out[l.slice(0, i).trim()] = l.slice(i + 1).trim();
    });
    return { out, bad };
  }
  // Split a command line into words, honoring simple quotes.
  function splitArgs(s) {
    const out = []; let cur = "", q = null, any = false;
    for (const c of String(s)) {
      if (q) { if (c === q) q = null; else cur += c; continue; }
      if (c === '"' || c === "'") { q = c; any = true; continue; }
      if (/\s/.test(c)) { if (cur || any) out.push(cur); cur = ""; any = false; continue; }
      cur += c;
    }
    if (cur || any) out.push(cur);
    return out;
  }

  async function addServerDialog(api, existing) {
    const fld = (label, input, hint) => h("label.kp-fld", h("span", { text: label }), input, hint ? h("small", { text: hint }) : null);
    const name = h("input.field", { type: "text", placeholder: "e.g. sentry", autocomplete: "off", spellcheck: "false" });
    let type = "stdio";
    const seg = h("div.seg", { role: "radiogroup", "aria-label": "Server type" }, [["stdio", "Command (stdio)"], ["http", "URL (HTTP)"]].map(([v, l]) => {
      const i = h("input", { type: "radio", name: "kpMcpType", value: v });
      i.checked = v === type;
      i.addEventListener("change", () => { type = v; syncType(); });
      return h("label", i, h("span", { text: l }));
    }));
    const command = h("input.field.mono", { type: "text", placeholder: "npx -y @modelcontextprotocol/server-filesystem ~/Notes", autocomplete: "off", spellcheck: "false" });
    const env = h("textarea.field.mono", { rows: "2", placeholder: "API_KEY=…", spellcheck: "false" });
    const url = h("input.field.mono", { type: "url", placeholder: "https://mcp.example.com/mcp", autocomplete: "off", spellcheck: "false" });
    const headers = h("textarea.field.mono", { rows: "2", placeholder: "X-Team: design", spellcheck: "false" });
    const token = h("input.field.mono", { type: "password", placeholder: "Optional", autocomplete: "off", spellcheck: "false" });
    const err = h("div.kp-fld-err", { role: "alert" });
    const stdioBox = h("div.kp-form-sub", fld("Command", command, "The program and its arguments, as you'd type it in Terminal."), fld("Environment", env, "One KEY=value per line."));
    const httpBox = h("div.kp-form-sub", fld("URL", url), fld("Headers", headers, "One Header: value per line."), fld("Bearer token", token, "Sent as an Authorization: Bearer header. Leave it empty if the server uses Sign in."));
    function syncType() { stdioBox.classList.toggle("hidden", type !== "stdio"); httpBox.classList.toggle("hidden", type !== "http"); err.textContent = ""; }
    syncType();
    const body = h("div.kp-form",
      h("p.kp-dialog-sub", { text: "Agents can use the server's tools in every job. Kite stores it in its own settings, not in Codex's config." }),
      fld("Name", name, "Letters, numbers, - and _."), h("div.kp-fld", h("span", { text: "Type" }), seg), stdioBox, httpBox, err);

    let entry = null;
    const validate = () => {
      const n = name.value.trim();
      const fail = (m, el) => { err.textContent = m; if (el) el.focus(); return false; };
      if (!/^[A-Za-z0-9_-]{1,40}$/.test(n)) return fail("Use a short name with letters, numbers, - or _.", name);
      if ((existing || []).includes(n)) return fail(`There's already a server called “${n}”.`, name);
      if (type === "stdio") {
        const words = splitArgs(command.value.trim());
        if (!words.length) return fail("Enter the command that starts the server.", command);
        const e = parseLines(env.value, "=");
        if (e.bad.length) return fail(`Environment lines need KEY=value: “${e.bad[0]}”.`, env);
        entry = { name: n, enabled: true, transport: "stdio", command: words[0], args: words.slice(1), env: e.out };
      } else {
        let u;
        try { u = new URL(url.value.trim()); } catch (_) { return fail("Enter a full URL, starting with https://", url); }
        if (!/^https?:$/.test(u.protocol)) return fail("The URL must start with https:// (or http://localhost).", url);
        if (u.protocol === "http:" && !/^(localhost|127\.0\.0\.1|\[::1\])$/.test(u.hostname)) return fail("Use https:// for servers that aren't on this Mac.", url);
        const hd = parseLines(headers.value, ":");
        if (hd.bad.length) return fail(`Header lines need Name: value: “${hd.bad[0]}”.`, headers);
        entry = { name: n, enabled: true, transport: "http", url: u.toString(), headers: hd.out };
        if (token.value.trim()) entry.bearer_token = token.value.trim();
      }
      err.textContent = "";
      return true;
    };
    const go = await K.modal({
      title: "Add an MCP server",
      body,
      onOpen: () => name.focus(),
      actions: [{ label: "Cancel", kind: "secondary", value: false },
        { label: "Add server", kind: "primary", submit: true, value: true, validate: async () => {
          if (!validate()) return false;
          try { await api.invoke("mcp_add", { entry }); return true; }
          catch (e) { err.textContent = K.errText(e); return false; }
        } }],
    });
    return go ? entry : null;
  }

  function render(root, api) {
    let state = null;
    let appQuery = "";
    const body = h("div");
    const refreshBtn = btn("secondary.kp-icon-btn", null, (e) => busy(e.currentTarget, load), "refresh", { title: "Refresh", "aria-label": "Refresh connectors" });
    root.append(K.pageHead("Connectors", "Let agents work with your apps and tools. Connections go through your ChatGPT sign-in in Codex.", refreshBtn), body);

    async function load() {
      try { state = await api.invoke("connectors_state"); }
      catch (e) { state = { error: K.errText(e), apps: [], plugins: [], mcp: [] }; }
      paint();
    }

    function appsSection() {
      const apps = (state.apps || []).map(appOf).sort((a, b) => (b.connected - a.connected) || a.name.localeCompare(b.name));
      const q = appQuery.toLowerCase();
      const shown = q ? apps.filter((a) => `${a.name} ${a.description}`.toLowerCase().includes(q)) : apps;
      const search = apps.length > 6 ? (() => {
        const i = h("input.field.kp-search-input", { type: "search", placeholder: "Search apps", "aria-label": "Search apps", value: appQuery });
        i.addEventListener("input", () => { appQuery = i.value.trim(); const pos = i.selectionStart; paint(); const ni = root.querySelector(".kp-apps-search input"); if (ni) { ni.focus(); ni.setSelectionRange(pos, pos); } });
        return h("label.kp-search.kp-apps-search", icon("search"), i);
      })() : null;
      const frag = [K.groupHead("Apps", search)];
      if (!apps.length) { frag.push(h("div.card", h("p.kp-none", { text: "No apps are available for this account yet." }))); return frag; }
      if (!shown.length) { frag.push(h("div.card", h("p.kp-none", { text: `No apps match “${appQuery}”.` }))); return frag; }
      frag.push(h("div.card.kp-conns", shown.map((a) => {
        const ctrl = [];
        if (a.connected) {
          const s = K.sw(a.enabled, async (on, input) => {
            const r = await busy(null, () => api.invoke("app_set_enabled", { id: a.id, enabled: on }).then(() => true));
            if (!r) input.checked = !on; else K.toast(on ? `${a.name} on for agents` : `${a.name} off for agents`);
          }, `Let agents use ${a.name}`);
          ctrl.push(K.pill("ok", "Connected"), s.el);
        } else {
          ctrl.push(btn("secondary", "Connect", (e) => busy(e.currentTarget, async () => {
            if (!a.installUrl) throw new Error("This app can't be connected from here yet.");
            await api.invoke("connector_open", { url: a.installUrl });
            K.toast(`Finish connecting ${a.name} in your browser, then come back.`);
          }), "open"));
        }
        return h("div.row.kp-conn", h("div.label", logo(a.name, a.logo), h("div", h("b", { text: a.name }), a.description ? h("small", { text: a.description }) : null)), h("div.ctrl", ctrl));
      })));
      frag.push(h("p.footnote", { text: "Connect opens ChatGPT in your browser. When an app is on, agents can read from it and draft for you; they still ask before sending, posting or deleting anything." }));
      return frag;
    }

    function pluginsSection() {
      const list = state.plugins || [];
      if (!list.length) return [];
      return [K.groupHead("Plugins"), h("div.card.kp-conns", list.map((p) => {
        const id = p.id || p.name, name = p.name || p.id;
        const installed = !!(p.installed ?? p.isInstalled ?? p.enabled);
        const ctrl = installed ? K.pill("ok", "Installed") : btn("secondary", "Install", (e) => busy(e.currentTarget, async () => { await api.invoke("plugin_install", { id }); K.toast(`${name} installed`); await load(); }), "plus");
        return h("div.row.kp-conn", h("div.label", logo(name, p.logoUrl || p.logo, "puzzle"), h("div", h("b", { text: name }), p.description ? h("small", { text: p.description }) : null)), h("div.ctrl", ctrl));
      }))];
    }

    function mcpSection() {
      const list = state.mcp || [];
      const own = new Set((state.kite_mcp || []).map((x) => (typeof x === "string" ? x : x && x.name)));
      const addBtn = btn("secondary.kp-mini", "Add server", async () => {
        const e = await addServerDialog(api, list.map((m) => m.name));
        if (e) { K.toast(`Added ${e.name}`); load(); }
      }, "plus");
      const frag = [K.groupHead("MCP servers", addBtn)];
      if (!list.length) {
        frag.push(h("div.card", K.empty("server", "No MCP servers", "Add a server to give agents extra tools, like your database, error tracker or notes folder.", [btn("primary", "Add server", () => addBtn.click(), "plus")])));
        return frag;
      }
      frag.push(h("div.card.kp-conns", list.map((m) => {
        const [tone, label] = STATUS[String(m.status || "").toLowerCase()] || ["muted", m.status ? String(m.status) : "Unknown"];
        const where = m.url || m.command || "";
        const auth = String(m.auth || "").toLowerCase();
        const ctrl = [];
        if (/needs|login|required|unauth|expired/.test(auth)) {
          ctrl.push(btn("primary", "Sign in", (e) => busy(e.currentTarget, async () => {
            const r = await api.invoke("mcp_login", { name: m.name });
            const u = r && (r.url || r.auth_url || r.authorizationUrl);
            if (u) await api.invoke("connector_open", { url: u });
            K.toast("Finish signing in in your browser.");
            setTimeout(load, 1500);
          }), "key"));
        } else ctrl.push(K.pill(tone, auth === "ok" || auth === "signed_in" ? "Signed in" : label));
        if (own.has(m.name)) ctrl.push(btn("ghost.kp-icon-btn.kp-danger-text", null, async (e) => {
          const b = e.currentTarget;
          if (!(await K.confirm(`Remove ${m.name}?`, "Agents won't be able to use its tools anymore.", "Remove", true))) return;
          busy(b, async () => { await api.invoke("mcp_remove", { name: m.name }); K.toast(`Removed ${m.name}`); load(); });
        }, "trash", { title: "Remove", "aria-label": `Remove ${m.name}` }));
        const tools = Number(m.tools) > 0 && tone === "ok" ? `${m.tools} tool${m.tools === 1 ? "" : "s"}` : "";
        const sub = [m.kind === "http" || m.url ? "URL" : "Command", tools, own.has(m.name) ? "" : "from Codex config, not used by Kite's jobs"].filter(Boolean).join(" · ");
        return h("div.row.kp-conn",
          h("div.label", logo(m.name, null, m.kind === "http" || m.url ? "browser" : "terminal"),
            h("div", h("b", { text: m.name }), h("small", { text: sub }), where ? h("span.kp-mono-line", { text: where, title: where }) : null, m.error ? h("span.kp-err-line", { text: m.error }) : null)),
          h("div.ctrl", ctrl));
      })));
      return frag;
    }

    // C5: the next-meeting chip reads the Calendar app (only while it's open). If macOS refused
    // Kite's request to read it, say so once here; Kite doesn't ask again.
    function calendarSection() {
      const c = state.calendar;
      if (!c || !c.enabled) return [];
      if (c.denied) return [K.groupHead("Calendar"), h("div.card.kp-alert.warn", icon("calendar"), h("div", h("b", { text: "Kite can't read your Calendar" }),
        h("p", { text: "macOS blocked it, so the next-meeting chip is off. To turn it on, allow Kite under System Settings → Privacy & Security → Automation → Calendar, then restart Kite." })))];
      return [K.groupHead("Calendar"), h("div.card", h("div.row.kp-conn", h("div.label", logo("Calendar", null, "calendar"),
        h("div", h("b", { text: "Next meeting" }), h("small", { text: c.next && c.next.title ? `Up next: ${c.next.title}` : "Shown under the notch 15 minutes before a meeting, with a Join button. Read from the Calendar app while it's open." }))),
        h("div.ctrl", K.pill(c.next && c.next.title ? "ok" : "muted", c.next && c.next.title ? "Soon" : "On"))))];
    }

    function paint() {
      clear(body);
      if (!state) { body.appendChild(h("div.card.kp-loading", K.spinner(), h("span", { text: "Checking connectors…" }))); return; }
      if (state.signed_in === false) {
        body.appendChild(h("div.card", K.empty("plug", "Sign in to ChatGPT in Kite first", "Apps, plugins and MCP servers run through Codex with your ChatGPT sign-in.",
          [btn("primary", "Open Connection", () => api.go("connection")), btn("secondary", "Try again", (e) => busy(e.currentTarget, load), "refresh")])));
        return;
      }
      if (state.error && !(state.apps || []).length && !(state.mcp || []).length) {
        body.appendChild(h("div.card.kp-alert.bad", icon("warn"), h("div", h("b", { text: "Couldn't load connectors" }), h("p", { text: state.error })),
          btn("secondary", "Try again", (e) => busy(e.currentTarget, load), "refresh")));
        return;
      }
      if (state.error) body.appendChild(h("div.card.kp-alert.warn", icon("warn"), h("div", h("b", { text: "Some connectors didn't load" }), h("p", { text: state.error }))));
      [...appsSection(), ...pluginsSection(), ...mcpSection(), ...calendarSection()].forEach((x) => body.appendChild(x));
    }

    const offs = [api.on("connectors_changed", load)];
    paint();
    load().then(() => { if (/dialog=mcp/.test(location.search)) { const b = [...root.querySelectorAll("button")].find((x) => x.textContent === "Add server"); if (b) b.click(); } });
    return { show() { load(); }, destroy() { offs.forEach((f) => f()); } };
  }

  window.KitePages.connectors = { title: "Connectors", icon: K.iconHTML("connectors"), render, _splitArgs: splitArgs };
})();
