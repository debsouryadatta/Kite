// Settings → Browser: the Kite Chrome extension (local bridge) status, install steps and limits.
// browser_status → {connected, browser, browser_version, ext_version, port, extension_path?}
// Commands: browser_status, browser_reveal_extension, browser_test (optional; see INTEGRATION.md).
(() => {
  "use strict";
  const K = window.KitePagesKit;
  const { h, icon, btn, busy, clear } = K;

  function render(root, api) {
    let st = null;
    let poll = 0;
    const statusCard = h("div.card");
    const testOut = h("div.kp-test-out", { role: "status", "aria-live": "polite" });
    const steps = h("ol.card.kp-steps", { "aria-label": "Install steps" });

    async function load() {
      try { st = await api.invoke("browser_status"); } catch (e) { st = { connected: false, error: K.errText(e) }; }
      paint();
    }

    async function test(b) {
      testOut.className = "kp-test-out"; testOut.textContent = "Testing…";
      try {
        const r = await api.invoke("browser_test");
        if (r && r.ok === false) throw new Error(r.error || "The test didn't pass.");
        testOut.classList.add("ok");
        testOut.textContent = `Works. Kite opened a tab in its group, read it and closed it${r && r.ms ? ` in ${(r.ms / 1000).toFixed(1)} s` : ""}.`;
      } catch (e) {
        testOut.classList.add("bad");
        testOut.textContent = `Test failed: ${K.errText(e)}`;
      }
      load();
      if (b) b.focus();
    }

    function paint() {
      clear(statusCard);
      if (!st) { statusCard.appendChild(h("div.kp-loading", K.spinner(), h("span", { text: "Checking…" }))); return; }
      const ok = !!st.connected;
      const name = st.browser || "Chrome";
      const detail = ok
        ? [st.browser_version ? `${name} ${st.browser_version}` : name, st.ext_version ? `extension ${st.ext_version}` : "", st.port ? `port ${st.port}` : ""].filter(Boolean).join(" · ")
        : st.error || "Install the extension below. Kite connects as soon as it's loaded.";
      const testBtn = btn("secondary", "Test", (e) => busy(e.currentTarget, () => test(e.currentTarget)), "play");
      testBtn.disabled = !ok;
      testBtn.title = ok ? "Open a tab, read it and close it" : "Connect the extension first";
      statusCard.append(
        h("div.kp-status-card",
          h(`span.kp-big-ico.${ok ? "ok" : "bad"}`, icon("browser")),
          h("div.kp-status-text", h("b", { text: ok ? `Connected to ${name}` : "Not connected" }), h("small", { text: detail })),
          h("div.kp-status-actions", K.pill(ok ? "ok" : "bad", ok ? "Connected" : "Not connected"), testBtn)),
        testOut);
      paintSteps(ok);
    }

    function paintSteps(ok) {
      clear(steps);
      const copyBtn = btn("secondary", "Copy", async (e) => {
        const b = e.currentTarget;
        try { await navigator.clipboard.writeText("chrome://extensions"); K.toast("Copied. Paste it into Chrome's address bar."); } catch (_) { K.toast("Couldn't copy", true); }
        b.focus();
      }, "copy", { "aria-label": "Copy chrome://extensions" });
      const reveal = btn(ok ? "secondary" : "primary", "Show extension folder", (e) => busy(e.currentTarget, async () => { await api.invoke("browser_reveal_extension"); clearInterval(poll); poll = setInterval(load, 2000); setTimeout(() => { clearInterval(poll); poll = setInterval(load, 5000); }, 60e3); }), "folder");
      const li = (done, content, ctrl) => h(`li${done ? ".done" : ""}`, h("span", content), ctrl || null);
      steps.append(
        li(ok, ["In Chrome (or Arc, Edge, Brave), open ", h("code", { text: "chrome://extensions" })], copyBtn),
        li(ok, [h("b", { text: "Turn on Developer mode" }), " with the switch in the top-right corner."]),
        li(ok, ["Click ", h("b", { text: "Load unpacked" }), " and choose Kite's extension folder."], reveal),
        li(ok, ["Pin Kite to the toolbar if you like. The status above turns green on its own."]));
    }

    const can = ["Open pages and read them, in a “Kite” tab group", "Click, type and scroll on pages for you", "Use the sites you're already signed in to", "Save a page as PDF or take a screenshot", "Upload a file from a job folder when you ask"];
    const cannot = ["Fill in passwords, one-time codes or card numbers", "Touch your other tabs unless you point it at one", "Sign in, pay or post without asking you first", "Run when Kite is closed"];

    root.append(
      K.pageHead("Browser", "Kite's own extension lets agents and Kite use your real browser, with your sign-ins, right here on this Mac."),
      statusCard,
      K.groupHead("Install the extension"), steps,
      h("p.footnote", { text: "The extension only talks to Kite on this Mac (127.0.0.1). It never sends your pages anywhere else." }),
      K.groupHead("What it can do"),
      h("div.card.kp-cando",
        h("div.yes", h("h3", { text: "Can" }), h("ul", can.map((t) => h("li", icon("check"), h("span", { text: t }))))),
        h("div.no", h("h3", { text: "Never" }), h("ul", cannot.map((t) => h("li", icon("x"), h("span", { text: t })))))));

    const start = () => { clearInterval(poll); poll = setInterval(load, 5000); };
    // Live: the backend says when the extension connects or disconnects.
    api.on("browser_status", (ev) => { if (ev && ev.status) { st = ev.status; paint(); } });
    paint();
    load();
    start();
    return { show() { load(); start(); }, hide() { clearInterval(poll); }, destroy() { clearInterval(poll); } };
  }

  window.KitePages.browser = { title: "Browser", icon: K.iconHTML("browser"), render };
})();
