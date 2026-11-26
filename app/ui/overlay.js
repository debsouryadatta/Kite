// Kite overlay: renders the buddy cursor, hand-drawn marks, whiteboard cards and
// captions, and plays the voice. All events arrive on the "ra" channel from Rust.
(() => {
  "use strict";
  const TAURI = window.__TAURI__;
  const invoke = TAURI ? TAURI.core.invoke : async () => null;
  const fileSrc = (p) => (TAURI ? TAURI.core.convertFileSrc(p) : p);
  const $ = (id) => document.getElementById(id);
  const ink = $("ink"), cardsEl = $("cards"), notesEl = $("notes"), pillsEl = $("pills");
  const mistEl = $("mist"), trailsEl = $("trails");
  const buddy = $("buddy"), bubble = buddy.querySelector(".bubble"), caption = $("caption"), hud = $("hud"), toastEl = $("toast");
  const SVGNS = "http://www.w3.org/2000/svg";
  const K = window.KiteSketch; // hand-drawn geometry, pen, icons, markup (sketch.js)
  const COLORS = { gold: "#e8a400", blue: "#2f6fe4", red: "#e5484d", green: "#2f9e44", pink: "#e0457b", purple: "#7c4ddb",
    orange: "#f08c00", teal: "#0c9488", ink: "#1f2328", gray: "#868e96" };
  const col = (c, d) => COLORS[c] || COLORS[d] || COLORS.gold;
  const sfx = window.sfx || (() => {}), sfxStroke = window.sfxStroke || (() => {}); // UI sounds (sounds.js)
  const log = (msg) => { try { invoke("overlay_log", { msg }); } catch (_) {} };
  window.addEventListener("error", (e) => log(`js error: ${e.message} @${e.lineno}`));
  window.addEventListener("unhandledrejection", (e) => log(`js rejection: ${e.reason}`));
  // Fast-forward (static previews/tests): no waiting, animations jump to their end.
  const FAST = !!window.__RA_FAST__;
  const raf = FAST ? (f) => f() : requestAnimationFrame.bind(window);
  const later = FAST ? (f) => f() : (f, ms) => setTimeout(f, ms);
  const anim = (el, kf, opts) => { const a = el.animate(kf, opts); if (FAST) a.finish(); return a; };

  let frame = { x: 0, y: 0, w: innerWidth, h: innerHeight };
  let settings = { debug_hud: false, buddy_always: false };
  let cursor = { x: -100, y: -100 };
  let mode = "idle"; // idle | listening | thinking | speaking
  let talkOn = false;
  let walkTurn = null;
  // I3: quiet mode (no voice or sounds; captions stay), Kite driving the screen, dictation pill.
  let quietOn = false, driving = false, dictating = null;
  let presentingUntil = 0;
  let turn = null;
  let placed = []; // card rects for placement
  const cards = new Map();
  const scenes = new Map(); // 3D scene id → Promise<scene api>
  let threeMod = null;

  // ---------- seeded randomness (same program → same drawing) ----------
  function rng(seed) { let s = (seed >>> 0) || 1; return () => { s = (Math.imul(s, 1664525) + 1013904223) >>> 0; return s / 4294967296; }; }
  function hash(str) { let h = 2166136261; for (let i = 0; i < str.length; i++) { h ^= str.charCodeAt(i); h = Math.imul(h, 16777619); } return h >>> 0; }
  const jit = (r, a) => (r() - 0.5) * 2 * a;

  // ---------- coordinates ----------
  function toLocal(x, y) {
    if (turn && turn.image && turn.display) {
      const sx = turn.display.w / turn.image.w, sy = turn.display.h / turn.image.h;
      return { x: turn.display.x - frame.x + x * sx, y: turn.display.y - frame.y + y * sy, s: sx };
    }
    return { x, y, s: 1 };
  }
  const globalToLocal = (x, y) => ({ x: x - frame.x, y: y - frame.y });

  // ---------- strokes (hand-drawn geometry lives in sketch.js) ----------
  // A screen-pen or paper-pen stroke that draws itself on. Screen marks get a soft glow in their own
  // colour plus a hairline white halo so they read on light and dark apps; their speed follows the
  // stroke's length (0.25 s + length / 1400 px/s, 0.3–1.4 s) but never runs much past the line's budget.
  function strokePath(d, color, width, dur, parent) {
    const p = document.createElementNS(SVGNS, "path");
    p.setAttribute("d", d);
    p.setAttribute("fill", "none");
    p.setAttribute("stroke", color);
    p.setAttribute("stroke-width", width);
    p.setAttribute("stroke-linecap", "round");
    p.setAttribute("stroke-linejoin", "round");
    p.setAttribute("pathLength", "1");
    p.style.strokeDasharray = "1 1";
    p.style.strokeDashoffset = "1";
    const host = parent || ink, onPaper = !!(host.closest && host.closest(".card"));
    if (!onPaper) {
      const glow = /^#[0-9a-f]{6}$/i.test(color) ? `${color}8c` : "rgba(232,164,0,.5)";
      p.style.filter = `drop-shadow(0 0 0.8px rgba(255,255,255,.95)) drop-shadow(0 0 5px ${glow}) drop-shadow(0 1px 1px rgba(0,0,0,.16))`;
      p.setAttribute("opacity", "0.94");
    }
    host.appendChild(p);
    let ms = dur;
    if (!onPaper) {
      let L = 300; try { L = p.getTotalLength(); } catch (_) {}
      ms = Math.min(Math.max(300, 250 + L / 1.4), 1400, Math.max(dur, 320));
    }
    p._ms = ms;
    anim(p, [{ strokeDashoffset: 1 }, { strokeDashoffset: 0 }], { duration: ms, easing: onPaper ? K.EASE_PAPER : K.EASE_SCREEN, fill: "forwards" });
    sfxStroke(p, ms, { easing: onPaper ? K.EASE_PAPER : K.EASE_SCREEN });
    return p;
  }
  function group(kind) {
    const g = document.createElementNS(SVGNS, "g");
    g.dataset.kind = kind;
    g.dataset.turn = turn ? turn.id : 0;
    ink.appendChild(g);
    return g;
  }
  // A gel name pill on the screen, in the mark's colour. center = (x, y) is the pill's centre.
  function tagAt(x, y, text, color, delay, center) {
    if (!text) return null;
    const t = document.createElement("div");
    t.className = "tag";
    t.textContent = text;
    t.style.setProperty("--c", color);
    t.dataset.turn = turn ? turn.id : 0;
    t.dataset.kind = "mark";
    notesEl.appendChild(t);
    const w = t.offsetWidth, h = t.offsetHeight;
    if (center) { x -= w / 2; y -= h / 2; }
    t.style.left = `${Math.max(6, Math.min(x, frame.w - w - 6))}px`;
    t.style.top = `${Math.max(6, Math.min(y, frame.h - h - 6))}px`;
    later(() => raf(() => t.classList.add("on")), delay || 0);
    sfx("pop", { delay: (delay || 0) + 60 });
    return t;
  }

  // ---------- highlighter trail ----------
  // While the keys are held, the pointer lays down a translucent gold marker stroke so you can circle
  // what you mean ("this one"); the same path is sent to the model. It's drawn like a real marker: the
  // ink goes on opaque in an offscreen buffer (so segment joints never stack into beads), with a
  // slightly darker rim where ink pools, then lands on screen at one translucency. The oldest ink
  // tapers away from the tail, and the whole stroke lifts off when the keys are released.
  const hl = $("hl"), hctx = hl.getContext("2d");
  const hlBuf = document.createElement("canvas"), hbx = hlBuf.getContext("2d");
  const HL = { life: 2600, taper: 900, width: 9, alpha: 0.6, rim: "#d9ae3c", ink: "#e9c862", lift: 380 };
  let hlPts = [], hlRaf = 0, holdingKeys = false, hlLift = 0;
  function hlResize() {
    const d = devicePixelRatio || 1;
    [[hl, hctx], [hlBuf, hbx]].forEach(([c, x]) => { c.width = Math.round(innerWidth * d); c.height = Math.round(innerHeight * d); x.setTransform(d, 0, 0, d, 0, 0); });
  }
  addEventListener("resize", hlResize); hlResize();
  function hlPush(p) {
    if (hl.width !== Math.round(innerWidth * (devicePixelRatio || 1))) hlResize(); // moved to a display with another scale
    const last = hlPts[hlPts.length - 1];
    if (last && Math.hypot(p.x - last.x, p.y - last.y) < 1.5) return;
    hlLift = 0;
    hlPts.push({ x: p.x, y: p.y, t: performance.now() });
    if (!hlRaf) hlRaf = requestAnimationFrame(hlDraw);
  }
  // One pass of the stroke: tapered tail segments one by one, then the full-width body as one path.
  function hlStroke(pts, split, w, color, now) {
    const mid = (a, b) => ({ x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 });
    hbx.strokeStyle = color;
    for (let i = 1; i < split && i < pts.length - 1; i++) {
      const k = Math.min(1, (HL.life - (now - pts[i].t)) / HL.taper), ww = w * k * k * (3 - 2 * k);
      if (ww < 0.4) continue;
      const m0 = mid(pts[i - 1], pts[i]), m1 = mid(pts[i], pts[i + 1]);
      hbx.lineWidth = ww; hbx.beginPath(); hbx.moveTo(m0.x, m0.y); hbx.quadraticCurveTo(pts[i].x, pts[i].y, m1.x, m1.y); hbx.stroke();
    }
    const s = Math.max(1, split);
    if (s > pts.length - 1) return;
    hbx.lineWidth = w; hbx.beginPath();
    let m = mid(pts[s - 1], pts[s]);
    if (split === 0) { hbx.moveTo(pts[0].x, pts[0].y); hbx.lineTo(m.x, m.y); } else hbx.moveTo(m.x, m.y);
    for (let i = s; i < pts.length - 1; i++) { m = mid(pts[i], pts[i + 1]); hbx.quadraticCurveTo(pts[i].x, pts[i].y, m.x, m.y); }
    const h = pts[pts.length - 1]; hbx.lineTo(h.x, h.y); hbx.stroke();
  }
  function hlDraw() {
    const now = performance.now();
    hlPts = hlPts.filter((q) => now - q.t < HL.life);
    if (!holdingKeys && hlPts.length && !hlLift) hlLift = now;
    const lift = hlLift ? 1 - Math.min(1, (now - hlLift) / HL.lift) : 1;
    if (lift <= 0) hlPts = [];
    hctx.clearRect(0, 0, innerWidth, innerHeight);
    if (hlPts.length > 1) {
      let split = 0; // points older than this are in the tapering tail
      while (split < hlPts.length && now - hlPts[split].t > HL.life - HL.taper) split++;
      hbx.clearRect(0, 0, innerWidth, innerHeight);
      hbx.lineCap = "round"; hbx.lineJoin = "round";
      hlStroke(hlPts, split, HL.width, HL.rim, now);
      hlStroke(hlPts, split, HL.width - 2.6, HL.ink, now);
      hctx.globalAlpha = HL.alpha * lift * lift;
      hctx.drawImage(hlBuf, 0, 0, innerWidth, innerHeight);
      hctx.globalAlpha = 1;
    }
    hlRaf = hlPts.length ? requestAnimationFrame(hlDraw) : 0;
    if (!hlRaf) { hctx.clearRect(0, 0, innerWidth, innerHeight); hlLift = 0; }
  }

  // ---------- buddy ----------
  // One rAF loop animates the buddy. A critically damped spring rides it beside the pointer (that
  // smooths the 60 Hz cursor events without feeling late); flights to targets follow a gentle arc with
  // the arrow turning to face where it's going; an underdamped spring settles it upright on arrival.
  // The same loop drives the listening waveform at the pointer, the comet trail and the notch pill.
  const buddySvg = buddy.querySelector("svg"), cbars = [...buddy.querySelectorAll(".cwave i")];
  const fx = $("fx"), fctx = fx.getContext("2d");
  const REDUCED = matchMedia("(prefers-reduced-motion: reduce)");
  function fxResize() { const d = devicePixelRatio || 1; fx.width = Math.round(innerWidth * d); fx.height = Math.round(innerHeight * d); fctx.setTransform(d, 0, 0, d, 0, 0); }
  addEventListener("resize", fxResize); fxResize();
  // Where the arrow's tip sits inside the 26px #buddy box, and how far the buddy rides beside
  // the real mouse pointer when it's just following (its tip lands ~20 px right, ~15 px below).
  const TIP = { x: 5.6, y: 5 }, FOLLOW = { x: 14, y: 10 };
  const REST = -133; // the way the arrow's tip points at rest, in screen degrees (up-left)
  const B = { x: -100, y: -100, vx: 0, vy: 0, tx: -100, ty: -100, rot: 0, vr: 0, vis: 0, vv: 0, fl: null, follow: true,
    first: false, press: -1e9, trail: [], fxDirty: false, lvl: 0, lvlT: 0, lvlAt: 0, raf: 0, lt: 0 };
  const clamp = (v, a, b) => Math.max(a, Math.min(b, v));
  const smoothstep = (a, b, v) => { const t = clamp((v - a) / (b - a), 0, 1); return t * t * (3 - 2 * t); };
  const easeInOutCubic = (t) => (t < 0.5 ? 4 * t * t * t : 1 - Math.pow(-2 * t + 2, 3) / 2);
  const wrapDeg = (a) => ((((a + 180) % 360) + 360) % 360) - 180;
  // Critically damped spring, solved exactly so any frame time stays stable.
  function crit(x, v, target, w, dt) {
    const c1 = x - target, c2 = v + w * c1, e = Math.exp(-w * dt);
    return [target + (c1 + c2 * dt) * e, (c2 - w * (c1 + c2 * dt)) * e];
  }
  // Underdamped spring (a touch of overshoot, for settles and pops), sub-stepped.
  function wobble(x, v, target, w, z, dt) {
    const n = Math.ceil(dt / 0.006), h = dt / n;
    for (let i = 0; i < n; i++) { v += (w * w * (target - x) - 2 * z * w * v) * h; x += v * h; }
    return [x, v];
  }
  function buddyPos() { return { x: B.x, y: B.y }; }
  function kick() { if (!B.raf && !FAST) B.raf = requestAnimationFrame(tick); }
  function renderBuddy(scale) {
    buddy.style.transform = `translate(${B.x.toFixed(2)}px, ${B.y.toFixed(2)}px)`;
    buddy.style.opacity = clamp(B.vis, 0, 1).toFixed(3);
    buddySvg.style.transform = `rotate(${B.rot.toFixed(2)}deg) scale(${scale.toFixed(4)})`;
  }
  function snapBuddy(to) {
    B.x = B.tx = to.x; B.y = B.ty = to.y; B.vx = B.vy = 0; B.fl = null; B.follow = true; B.trail = [];
    renderBuddy(0.55 + 0.45 * clamp(B.vis, 0, 1.1));
  }
  // Pen-flight timing: 0.2 s + distance / 2400 px/s, at most 0.55 s; an answer's first flight takes 0.45 s.
  function fly(to, opts) {
    if (fx.width !== Math.round(innerWidth * (devicePixelRatio || 1))) fxResize();
    const from = { x: B.x, y: B.y }, dx = to.x - from.x, dy = to.y - from.y, d = Math.hypot(dx, dy);
    if (d < 2) { B.x = to.x; B.y = to.y; B.fl = null; land(opts); kick(); return; }
    let ms = Math.min(550, 200 + d / 2.4);
    if (B.first && !opts.home) { ms = Math.max(ms, 450); B.first = false; }
    // Bow the path sideways by 18% of its length: a little hop upward, unless that leaves the screen.
    const nx = -dy / d, ny = dx / d, bow = REDUCED.matches ? 0 : Math.min(0.18 * d, 150);
    const ctl = (k) => ({ x: (from.x + to.x) / 2 + nx * bow * k, y: (from.y + to.y) / 2 + ny * bow * k });
    let c = ctl(ny <= 0 ? 1 : -1);
    if (c.y < 12 || c.x < 12 || c.x > innerWidth - 12 || c.y > innerHeight - 12) c = ctl(ny <= 0 ? -1 : 1);
    const chord = (Math.atan2(dy, dx) * 180) / Math.PI;
    // The turn is chosen once from the chord so it never flips sides mid-flight.
    B.fl = { from, c, to, t0: performance.now(), ms, d, chord, turn: wrapDeg(chord - REST), click: !!opts.click, home: !!opts.home };
    B.follow = false;
    kick();
  }
  function land(f) {
    if (f.click) ripple(B.x + TIP.x, B.y + TIP.y);
    if (f.home) B.follow = true;
  }
  // Click ripple where the tip lands: two soft rings and a little press of the arrow.
  function ripple(x, y) {
    if (FAST) return;
    B.press = performance.now(); kick();
    (REDUCED.matches ? [0] : [0, 1]).forEach((k) => {
      const r = document.createElement("div");
      r.className = k ? "ripple r2" : "ripple"; r.style.left = `${x}px`; r.style.top = `${y}px`;
      trailsEl.appendChild(r);
      r.animate([{ transform: "scale(.35)", opacity: 0.95 }, { transform: `scale(${k ? 2.3 : 3.1})`, opacity: 0 }],
        { duration: k ? 560 : 680, delay: k ? 110 : 0, easing: "cubic-bezier(.2,.7,.3,1)", fill: "backwards" }).onfinish = () => r.remove();
    });
  }
  // Comet: a tapered ribbon along the last ~170 ms of the tip's flight path, fading toward the tail.
  function drawComet(now) {
    B.trail = B.trail.filter((p) => now - p.t < 170);
    if (B.fxDirty) { fctx.clearRect(0, 0, innerWidth, innerHeight); B.fxDirty = false; }
    const P = B.trail, n = P.length;
    if (n < 3) return;
    const a = P[0], h = P[n - 1];
    if (Math.hypot(h.x - a.x, h.y - a.y) < 30) return;
    const L = [], R = [];
    for (let i = 0; i < n; i++) {
      const p0 = P[Math.max(0, i - 1)], p1 = P[Math.min(n - 1, i + 1)];
      const dx = p1.x - p0.x, dy = p1.y - p0.y, l = Math.hypot(dx, dy) || 1;
      const k = Math.pow(i / (n - 1), 1.4), w = 0.3 + 2.4 * k * (1 - (now - P[i].t) / 340);
      L.push([P[i].x - (dy / l) * w, P[i].y + (dx / l) * w]); R.push([P[i].x + (dy / l) * w, P[i].y - (dx / l) * w]);
    }
    const ribbon = (scale) => {
      fctx.beginPath();
      L.forEach(([x, y], i) => { const m = P[i]; const fx_ = m.x + (x - m.x) * scale, fy = m.y + (y - m.y) * scale; i ? fctx.lineTo(fx_, fy) : fctx.moveTo(fx_, fy); });
      for (let i = n - 1; i >= 0; i--) { const m = P[i], [x, y] = R[i]; fctx.lineTo(m.x + (x - m.x) * scale, m.y + (y - m.y) * scale); }
      fctx.closePath(); fctx.fill();
    };
    let g = fctx.createLinearGradient(a.x, a.y, h.x, h.y);
    g.addColorStop(0, "rgba(59,124,215,0)"); g.addColorStop(1, "rgba(86,148,232,.62)");
    fctx.fillStyle = g; fctx.shadowColor = "rgba(59,124,215,.55)"; fctx.shadowBlur = 9; ribbon(1);
    g = fctx.createLinearGradient(a.x, a.y, h.x, h.y);
    g.addColorStop(0.35, "rgba(255,255,255,0)"); g.addColorStop(1, "rgba(255,255,255,.75)");
    fctx.fillStyle = g; fctx.shadowBlur = 0; ribbon(0.38);
    B.fxDirty = true;
  }
  function tick(now) {
    B.raf = 0;
    const dt = B.lt ? clamp((now - B.lt) / 1000, 0.001, 0.05) : 1 / 60; B.lt = now;
    const reduced = REDUCED.matches, want = buddy.classList.contains("on") ? 1 : 0;
    [B.vis, B.vv] = wobble(B.vis, B.vv, want, want ? 16 : 20, want && !reduced ? 0.6 : 1, dt);
    if (!want && B.vis < 0.003) { B.vis = 0; B.vv = 0; }
    let rotT = 0, scale = 1;
    const f = B.fl;
    if (f) {
      if (f.home) f.to = { x: B.tx, y: B.ty }; // flying home: keep aiming at the live pointer
      const u = clamp((now - f.t0) / f.ms, 0, 1), t = easeInOutCubic(u), it = 1 - t;
      const x = it * it * f.from.x + 2 * it * t * f.c.x + t * t * f.to.x;
      const y = it * it * f.from.y + 2 * it * t * f.c.y + t * t * f.to.y;
      B.vx = (x - B.x) / dt; B.vy = (y - B.y) / dt; B.x = x; B.y = y;
      if (!reduced && f.d > 70) {
        const gx = 2 * it * (f.c.x - f.from.x) + 2 * t * (f.to.x - f.c.x), gy = 2 * it * (f.c.y - f.from.y) + 2 * t * (f.to.y - f.c.y);
        const bend = wrapDeg((Math.atan2(gy, gx) * 180) / Math.PI - f.chord), far = Math.min(1, f.d / 240);
        rotT = (f.turn + bend) * smoothstep(0, 0.22, u) * (1 - smoothstep(0.58, 1, u)) * far;
        scale = 1 + 0.15 * Math.sin(Math.PI * u) * far;
        B.trail.push({ x: x + TIP.x, y: y + TIP.y, t: now });
      }
      if (u >= 1) { B.fl = null; B.vx = B.vy = 0; land(f); }
    } else if (B.follow) {
      [B.x, B.vx] = crit(B.x, B.vx, B.tx, 34, dt);
      [B.y, B.vy] = crit(B.y, B.vy, B.ty, 34, dt);
      if (!reduced) rotT = clamp(B.vx / 110, -9, 9); // a small lean into fast sideways moves
    }
    [B.rot, B.vr] = reduced ? [0, 0] : wobble(B.rot, B.vr, rotT, 19, 0.5, dt);
    const pk = (now - B.press) / 200;
    if (pk >= 0 && pk < 1) scale *= 1 - 0.2 * Math.sin(Math.PI * pk);
    renderBuddy(scale * (0.55 + 0.45 * Math.max(0, B.vis)));
    // Mic level, eased (fast attack, slower release); it falls back to quiet if level events stop.
    if (now - B.lvlAt > 300) B.lvlT = 0;
    B.lvl += (B.lvlT - B.lvl) * (1 - Math.exp(-dt / (B.lvlT > B.lvl ? 0.04 : 0.16)));
    const listening = mode === "listening" && B.vis > 0.01;
    if (listening) {
      const T = now / 1000, W5 = [0.55, 0.85, 1, 0.8, 0.6];
      cbars.forEach((b, i) => {
        const n = 0.62 + 0.38 * Math.sin(T * (8.3 + i * 1.7) + i * 2.1);
        const breath = reduced ? 0 : 1.8 * (0.5 + 0.5 * Math.sin(T * 3.6 - i * 0.8)) * (1 - B.lvl);
        b.style.height = `${(3 + breath + B.lvl * 11 * W5[i] * n).toFixed(1)}px`;
      });
    }
    if (B.trail.length || B.fxDirty) drawComet(now);
    const wave = notchTick(now, dt);
    const busy = B.fl || B.trail.length || B.fxDirty || Math.abs(B.vis - want) > 0.002 || Math.abs(B.vv) > 0.01 ||
      (B.follow && (Math.abs(B.tx - B.x) > 0.05 || Math.abs(B.ty - B.y) > 0.05 || Math.abs(B.vx) + Math.abs(B.vy) > 0.5)) ||
      Math.abs(B.rot) > 0.05 || Math.abs(B.vr) > 0.05 || pk < 1.05 || listening || wave;
    if (busy) B.raf = requestAnimationFrame(tick); else B.lt = 0;
  }
  // exact = put the arrow's tip right on (x, y) (pointing); otherwise ride beside the mouse.
  // animate = fly there (any truthy value; the flight time follows the distance law above).
  function placeBuddy(x, y, animate, click, exact) {
    const o = exact ? { x: -TIP.x, y: -TIP.y } : FOLLOW;
    const to = { x: x + o.x, y: y + o.y };
    if (FAST || !buddy.classList.contains("on") || B.vis < 0.05) { snapBuddy(to); if (animate) B.follow = false; return; }
    if (animate) { fly(to, { click }); return; }
    B.tx = to.x; B.ty = to.y;
    // Parked at a mark and the pointer is far: fly home along the same arc law instead of springing across.
    if (!B.follow && !B.fl) { if (Math.hypot(to.x - B.x, to.y - B.y) > 90) fly(to, { home: true }); else B.follow = true; }
    kick();
  }
  function setBubble(html, on) {
    if (html !== null) bubble.innerHTML = html;
    bubble.classList.toggle("on", !!on);
  }
  function setMode(m) {
    mode = m;
    buddy.dataset.mode = m;
    mistEl.dataset.state = m;
    mistEl.classList.toggle("on", m !== "idle" || talkOn || walkTurn !== null);
    // The buddy shows only while Kite is active: keys held, answering, talk mode or a walkthrough.
    const on = settings.buddy_always || m !== "idle" || talkOn || walkTurn !== null || driving;
    // Appearing: start right beside the pointer (never fly in from wherever it was last hidden).
    if (on && !buddy.classList.contains("on") && B.vis < 0.05) snapBuddy({ x: cursor.x + FOLLOW.x, y: cursor.y + FOLLOW.y });
    buddy.classList.toggle("on", on);
    if (FAST) { B.vis = on ? 1 : 0; renderBuddy(1); }
    // Listening and thinking show at the pointer (waveform, orbiting dots) and in the notch, not as text.
    if (m === "listening" || m === "thinking" || m === "idle") setBubble(null, false);
    notchSync();
    kick();
  }
  function setLevel(v) {
    // Mic RMS → 0..1 on a dB scale (about -48 dB room noise … -12 dB loud speech); eased per frame.
    const db = 20 * Math.log10(Math.max(1e-6, v));
    B.lvlT = clamp((db + 48) / 36, 0, 1); B.lvlAt = performance.now();
    kick();
  }

  // ---------- notch status pill ----------
  // A black pill at the top centre that grows out of the MacBook notch (or hangs from the top edge on
  // screens without one) and morphs between Listening (live wave + what you're saying), Thinking (dots),
  // Speaking (a calmer wave) and talk mode, then folds back up when Kite goes idle.
  const notch = $("notch"), nLabel = notch.querySelector(".nlabel"), nText = notch.querySelector(".ntext");
  const nBars = [...notch.querySelectorAll(".nwave i")];
  const N = { state: "idle", label: "", partial: "", heard: "", note: null, hintUntil: 0, talkSpeaking: false, amp: 0 };
  const NOTE_MS = 1600;
  // Built-in notched MacBook panels are all ~1.54:1 (1512×982, 1728×1117, 1470×956, 1710×1112 …);
  // 16:10 and 16:9 screens have no notch. ?notch=1 / ?notch=0 force it in previews.
  function hasNotch() {
    const q = location.search.match(/notch=([01])/);
    if (q) return q[1] === "1";
    const r = frame.h / frame.w;
    return r > 0.638 && r < 0.662;
  }
  function notchNote(text) { N.note = { text, until: performance.now() + NOTE_MS }; notchSync(); setTimeout(notchSync, NOTE_MS + 20); }
  function notchSync() {
    const now = performance.now();
    let st = "idle", text = "";
    if (N.note && now < N.note.until) { st = "note"; text = N.note.text; }
    else if (dictating === "listening" || dictating === "inserting") { st = "dictating"; text = dictating === "inserting" ? "Typing…" : N.partial; }
    else if (mode === "listening") {
      st = talkOn ? (N.talkSpeaking ? "speaking" : "talk") : "listening";
      text = talkOn ? (now < N.hintUntil ? "Just talk · Esc to stop" : "") : N.partial;
    } else if (mode === "thinking") { st = "thinking"; text = N.heard || N.partial; }
    else if (mode === "speaking") st = "speaking";
    else if (talkOn) st = N.talkSpeaking ? "speaking" : "talk";
    const label = { listening: "Listening", talk: "Talk mode", thinking: "Thinking", speaking: "Speaking", dictating: "Dictating…" }[st] || "";
    notch.classList.toggle("notched", hasNotch());
    if (st !== N.state || label !== N.label) {
      N.state = st; notch.dataset.state = st;
      if (label && label !== N.label) {
        nLabel.textContent = label;
        anim(nLabel, [{ opacity: 0, transform: "translateY(5px)", filter: "blur(3px)" }, { opacity: 1, transform: "none", filter: "none" }],
          { duration: 260, easing: "cubic-bezier(.2,.8,.2,1)" });
      }
      N.label = label;
    }
    const t = String(text || "").trim(), shown = t.length > 62 ? "…" + t.slice(-61).trimStart() : t;
    if (shown && shown !== nText.textContent) nText.textContent = shown;
    notch.classList.toggle("has-text", !!shown && st !== "idle");
    document.body.classList.toggle("notch-open", st !== "idle");
    kick();
  }
  // Is a line being spoken right now (between line_start and line_end)?
  const speakingNow = () => (talkOn && N.talkSpeaking) || !!(turn && turn.lines.some((l) => l.started && !l.ended));
  function notchTick(now, dt) {
    const st = N.state;
    if (st !== "listening" && st !== "talk" && st !== "speaking" && st !== "dictating") return false;
    const spk = st === "speaking", target = spk ? (speakingNow() ? 0.7 : 0.1) : B.lvl;
    N.amp += (target - N.amp) * (1 - Math.exp(-dt / (spk ? 0.14 : 0.05)));
    const T = now / 1000, n = nBars.length, still = REDUCED.matches;
    nBars.forEach((b, i) => {
      const c = 1 - Math.abs(i - (n - 1) / 2) / n;                       // fuller in the middle
      const j = still ? 0.8 : 0.5 + 0.5 * Math.sin(T * (5.1 + ((i * 7) % 5) * 1.35) + i * 2.4) * Math.sin(T * (1.9 + (i % 3) * 0.7) + i);
      const idle = still ? 0 : 2.4 * (0.5 + 0.5 * Math.sin(T * 3.2 - i * 0.6));
      b.style.height = `${(2.5 + idle * (1 - N.amp) + N.amp * 15.5 * (0.3 + 0.7 * c) * (0.25 + 0.75 * Math.abs(j))).toFixed(1)}px`;
    });
    return true;
  }
  function showCaption(text) {
    caption.textContent = text;
    caption.classList.toggle("on", !!text);
  }
  function toast(text, ms) {
    toastEl.textContent = text;
    // Below the job chips / cards under the notch when they're showing, never on top of them.
    let y = document.body.classList.contains("notch-open") ? 76 : 46;
    const ka = document.querySelector(".ka-top");
    const r = ka && ka.getBoundingClientRect();
    if (r && r.height > 2 && r.top < y + 40) y = Math.max(y, Math.round(r.bottom + 8));
    toastEl.style.top = `${y}px`;
    toastEl.classList.add("on");
    clearTimeout(toast.t);
    toast.t = setTimeout(() => toastEl.classList.remove("on"), ms || 4500);
  }

  // ---------- cards ----------
  // A card is a little Mac window: a 28px title bar (red close, green full screen, a lowercase title)
  // over a paper board (grid / dots / plain). It lands with a quick fade-scale (~0.2 s) and its height
  // grows smoothly to fit what's drawn. Green (or a double-click on the bar) scales it up to fill the
  // screen over a dimmed backdrop; the bar drags it.
  const BAR = 28, EDGE = 20, TOP_MIN = 44;
  let scrim = null, hitsT = 0;
  const scheduleHits = () => { clearTimeout(hitsT); hitsT = setTimeout(reportHits, FAST ? 0 : 380); };
  const bodyWatch = "ResizeObserver" in window ? new ResizeObserver(() => { if (!relayout.q) { relayout.q = true; raf(() => { relayout.q = false; relayout(); }); } }) : null;
  if (document.fonts && document.fonts.load) document.fonts.load('20px "Kite Hand"').then(() => relayout()).catch(() => {});
  function cardWidth(op) {
    const W = frame.w;
    if (op.w) return Math.max(240, Math.min(op.w, W - 40));
    return op.board ? Math.round(Math.min(860, Math.max(560, W * 0.56))) : Math.round(Math.min(500, Math.max(400, W * 0.31)));
  }
  function placeCard(op, w) {
    const W = frame.w, H = frame.h, margin = 18;
    let x, y;
    if (op.board) {
      x = (W - w) / 2;
      y = Math.max(64, H * 0.09);
    } else if (op.near) {
      const a = toLocal(op.near[0], op.near[1]), b = toLocal(op.near[0] + op.near[2], op.near[1] + op.near[3]);
      const side = op.side || "right";
      // leave room for the ring drawn around the thing (it pads ~20px past the box)
      if (side !== "left" && b.x + 44 + w < W - margin) x = b.x + 44;
      else if (a.x - 44 - w > margin) x = a.x - 44 - w;
      else x = side === "left" ? margin : W - w - margin;
      y = Math.min(Math.max(a.y - 20, 56), H - 260);
    } else {
      x = op.side === "left" ? 40 : op.side === "center" ? (W - w) / 2 : W - w - 40;
      y = 80;
    }
    return { x: Math.max(2, Math.min(x, W - w - 2)), y, w };
  }
  function makeCard(op) {
    const w = cardWidth(op);
    const pos = placeCard(op, w);
    const el = document.createElement("div");
    el.className = `card ${op.paper || "grid"}` + (op.board ? " board" : "");
    el.style.left = `${pos.x}px`;
    el.style.top = `${pos.y}px`;
    el.style.width = `${pos.w}px`;
    el.style.height = `${BAR + 64}px`;
    el.dataset.turn = turn ? turn.id : 0;
    el.dataset.card = op.id;
    const bar = document.createElement("div");
    bar.className = "bar";
    const close = document.createElement("button");
    close.className = "tl close"; close.title = "Close";
    const full = document.createElement("button");
    full.className = "tl full"; full.title = "Full screen whiteboard";
    const title = document.createElement("span");
    title.className = "title";
    title.textContent = op.title || "";
    bar.append(close, full, title);
    const sheet = document.createElement("div");
    sheet.className = "sheet";
    const body = document.createElement("div");
    body.className = "body";
    sheet.appendChild(body);
    el.append(bar, sheet);
    cardsEl.appendChild(el);
    raf(() => raf(() => el.classList.add("on")));
    const rec = { id: op.id, el, body, sheet, home: pos.y, full: false, dragged: false, rect: { x: pos.x, y: pos.y, w: pos.w, h: BAR + 64 } };
    placed.push(rec.rect);
    cards.set(op.id, rec);
    close.onclick = (e) => { e.stopPropagation(); removeCard(op.id); };
    full.onclick = (e) => { e.stopPropagation(); toggleFull(rec); };
    bar.addEventListener("dblclick", () => toggleFull(rec));
    bar.addEventListener("pointerdown", (e) => dragCard(rec, e));
    if (bodyWatch) bodyWatch.observe(body);
    if (op.near && !op.board) {
      // A faint pencil lead from the card to what it explains, ending in a small dot.
      const a = toLocal(op.near[0] + op.near[2] / 2, op.near[1] + op.near[3] / 2);
      const cx = pos.x < a.x ? pos.x + pos.w - 4 : pos.x + 4, cy = pos.y + BAR + 18;
      const g = group("mark");
      g.dataset.card = op.id;
      const p = strokePath(K.line(cx, cy, a.x, a.y, rng(hash(op.id)), 0.08).d, col("gold"), 1.6, 520, g);
      p.style.opacity = "0.5"; p.style.filter = "none";
      K.wash(g, `M${a.x - 3},${a.y} a3,3 0 1,0 6,0 a3,3 0 1,0 -6,0`, col("gold"), { delay: 420, opacity: 0.7, fast: FAST });
    }
    relayout();
    if (op.full) later(() => toggleFull(rec, true), 240);
    return rec;
  }
  const overlapX = (a, b) => a.x < b.x + b.w && a.x + a.w > b.x;
  // Lay cards out in order: each grows to fit its content, sits below any earlier card it would
  // overlap, and slides up (not off the screen) when it runs out of room; only then does it scroll.
  function relayout() {
    const list = [...cards.values()], H = frame.h;
    list.forEach((c, i) => {
      const want = BAR + c.body.offsetHeight;
      if (c.full) { applyFull(c, want); return; }
      let floor = TOP_MIN;
      if (!c.dragged) for (let j = 0; j < i; j++) { const p = list[j]; if (!p.full && overlapX(c.rect, p.rect)) floor = Math.max(floor, p.rect.y + p.rect.h + 16); }
      let y = Math.max(floor, c.home);
      if (y + want > H - EDGE) y = Math.max(c.dragged ? 2 : floor, H - EDGE - want);
      if (floor > H - 200) y = Math.max(TOP_MIN, Math.min(c.home, H - EDGE - want)); // no room below: overlap rather than vanish
      const h = Math.max(BAR + 40, Math.min(want, H - EDGE - y));
      if (y !== c.rect.y) { c.rect.y = y; c.el.style.top = `${y}px`; }
      if (h !== c.rect.h) { c.rect.h = h; c.el.style.height = `${h}px`; }
      const over = want - h;
      if (over > 0 && Math.abs(c.sheet.scrollTop - over) > 2) c.sheet.scrollTo({ top: over, behavior: FAST ? "auto" : "smooth" });
    });
    scheduleHits();
  }
  function applyFull(c, want) {
    want = want || BAR + c.body.offsetHeight;
    c.el.style.height = `${want}px`;
    c.sheet.scrollTop = 0;
    const W = frame.w, H = frame.h, k = Math.max(0.5, Math.min((W - 140) / c.rect.w, (H - 170) / want, 2.1));
    const dx = (W - c.rect.w * k) / 2 - c.rect.x, dy = Math.max(44, (H - 64 - want * k) / 2) - c.rect.y; // leave room below for pills
    c.el.style.transformOrigin = "0 0";
    c.el.style.transform = `translate(${dx.toFixed(1)}px, ${dy.toFixed(1)}px) scale(${k.toFixed(4)})`;
  }
  function toggleFull(c, on) {
    on = on === undefined ? !c.full : !!on;
    if (on === c.full || !cards.has(c.id)) return;
    if (on) cards.forEach((o) => { if (o !== c && o.full) toggleFull(o, false); });
    if (!scrim) {
      scrim = document.createElement("div");
      scrim.id = "scrim";
      scrim.onclick = () => cards.forEach((o) => o.full && toggleFull(o, false));
      cardsEl.prepend(scrim);
    }
    c.full = on;
    const ease = "cubic-bezier(.455,.03,.515,.955)";
    c.el.style.transition = `opacity .21s ease-out, transform .34s ${ease}, height .34s ${ease}, top .34s ${ease}`;
    c.el.classList.toggle("full", on);
    const anyFull = [...cards.values()].some((o) => o.full);
    scrim.classList.toggle("on", anyFull);
    document.body.classList.toggle("board-full", anyFull);
    if (on) applyFull(c);
    else { c.el.style.transform = ""; setTimeout(() => { if (!c.full) { c.el.style.transformOrigin = ""; c.el.style.transition = ""; } }, 360); relayout(); }
    scheduleHits();
  }
  function dragCard(c, e) {
    if (e.button !== 0 || e.target.closest(".tl") || c.full) return;
    e.preventDefault();
    const sx = e.clientX, sy = e.clientY, x0 = c.rect.x, y0 = c.rect.y;
    let moved = false;
    // Hold pointer events for the whole screen while dragging so a fast flick can't outrun the hit rect.
    invoke("overlay_hit_rects", { rects: [[0, 0, frame.w, frame.h]] });
    const move = (ev) => {
      const dx = ev.clientX - sx, dy = ev.clientY - sy;
      if (!moved && Math.hypot(dx, dy) < 3) return;
      if (!moved) { moved = true; c.el.classList.add("dragging"); }
      c.rect.x = Math.max(60 - c.rect.w, Math.min(x0 + dx, frame.w - 60));
      c.rect.y = Math.max(2, Math.min(y0 + dy, frame.h - BAR - 2));
      c.home = c.rect.y; c.dragged = true;
      c.el.style.left = `${c.rect.x}px`; c.el.style.top = `${c.rect.y}px`;
    };
    const up = () => {
      removeEventListener("pointermove", move); removeEventListener("pointerup", up); removeEventListener("pointercancel", up);
      c.el.classList.remove("dragging");
      reportHits();
    };
    addEventListener("pointermove", move); addEventListener("pointerup", up); addEventListener("pointercancel", up);
  }
  function cardFor(id) {
    if (id && cards.has(id)) return cards.get(id);
    if (cards.size) return [...cards.values()].pop();
    return makeCard({ id: "auto" + Date.now(), title: "", board: true });
  }
  function removeCard(id) {
    const c = cards.get(id);
    if (!c) return;
    if (c.full) toggleFull(c, false);
    if (bodyWatch) bodyWatch.unobserve(c.body);
    c.el.classList.add("fade");
    setTimeout(() => c.el.remove(), 280);
    ink.querySelectorAll(`[data-card="${id}"]`).forEach((g) => K.unpen(g, 0, 300).then(() => g.remove()));
    placed = placed.filter((p) => p !== c.rect);
    cards.delete(id);
    setTimeout(relayout, 300);
  }
  function addEl(card, el) {
    el.classList.add("el");
    card.body.appendChild(el);
    raf(() => el.classList.add("on"));
    relayout();
    return el;
  }
  // Handwriting reveal: letters in order over 0.4 s + 15 ms per letter (capped by the line's budget).
  // Understands **bold**, ==highlight==, __underline__ and ~~strike~~; a highlight swipes on once its words are written.
  function writeText(el, text, dur, plain) {
    const segs = plain ? [{ text: String(text || ""), k: null }] : K.markup(text);
    const cls = { hl: "hlm", u: "ulm", s: "stm" };
    const spans = segs.map((s) => { const sp = document.createElement(s.k === "b" ? "b" : "span"); if (cls[s.k]) sp.className = cls[s.k]; el.appendChild(sp); return sp; });
    const n = segs.reduce((a, s) => a + s.text.length, 0);
    const finish = () => { segs.forEach((s, i) => { spans[i].textContent = s.text; if (cls[s.k]) raf(() => spans[i].classList.add("on")); }); delete el.dataset.typing; };
    if (FAST || !n) { finish(); el._typed = Promise.resolve(); return el._typed; }
    const total = Math.min(400 + 15 * n, Math.max(dur || 0, 500));
    sfxStroke(null, total, { kind: "writing" });
    const t0 = performance.now();
    el.dataset.typing = "1";
    el._typed = new Promise((res) => {
      const step = () => {
        if (!el.isConnected) return res();
        const k = Math.min(n, Math.ceil(((performance.now() - t0) / total) * n));
        let left = k;
        segs.forEach((s, i) => {
          const take = Math.max(0, Math.min(s.text.length, left)); left -= take;
          if (spans[i].textContent.length !== take) spans[i].textContent = s.text.slice(0, take);
          if (take === s.text.length && cls[s.k] && !spans[i].classList.contains("on")) spans[i].classList.add("on");
        });
        if (k < n) requestAnimationFrame(step); else { delete el.dataset.typing; res(); }
      };
      step();
    });
    return el._typed;
  }
  const typeText = (el, text, dur) => writeText(el, text, dur, true);
  // A hand-drawn pastel box behind a DOM element (token box, flow node): outline first, then the wash.
  function sketchBox(host, tn, delay, dur, r) {
    const w = host.offsetWidth, h = host.offsetHeight;
    const [stroke, fill] = K.tone(tn);
    const s = K.svg(w, h, "sk");
    host.prepend(s);
    const d = K.box(1.2, 1.2, w - 2.4, h - 2.4, r);
    K.wash(s, d, fill, { delay: delay + 180, fast: FAST });
    K.pen(s, d, { color: stroke, width: 2.1, dur, delay, fast: FAST });
    return stroke;
  }
  // A small arrow between boxes, drawn shaft then head.
  function arrowSvg(len, down, delay, dur, r) {
    const w = down ? 22 : len, h = down ? len : 22;
    const s = K.svg(w, h, "arr");
    const a = down ? K.arrow(11, 3, 11, h - 3, r, { head: 7.5, bend: 0.05 }) : K.arrow(4, 11, w - 4, 11, r, { head: 7.5, bend: 0.07 });
    s._draw = (t, d) => {
      K.pen(s, a.shaft, { color: "#3a4246", width: 2.1, dur: d * 0.65, delay: t, fast: FAST });
      K.pen(s, a.head, { color: "#3a4246", width: 2.1, dur: d * 0.35, delay: t + d * 0.65, fast: FAST });
    };
    return s;
  }
  function markSvg(ok, size, color) {
    const s = K.svg(size, size, "");
    s._draw = (t, d, r) => {
      const c = color || (ok ? K.tone("green")[0] : K.tone("red")[0]);
      if (ok) K.pen(s, K.tick(size / 2, size / 2, size * 0.8, r), { color: c, width: 2.8, dur: d, delay: t, fast: FAST });
      else K.cross(size / 2, size / 2, size * 0.75, r).forEach((dd, i) => K.pen(s, dd, { color: c, width: 2.8, dur: d / 2, delay: t + (i * d) / 2, fast: FAST }));
    };
    return s;
  }
  // Wrap the most recent occurrence of a word inside a card so it can be marked.
  function wrapWord(root, word) {
    if (!word) return null;
    const needle = word.toLowerCase(), walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
    let found = null;
    while (walker.nextNode()) {
      const n = walker.currentNode;
      if (!n.parentElement || n.parentElement.closest("svg")) continue;
      const i = n.data.toLowerCase().lastIndexOf(needle);
      if (i >= 0) found = [n, i];
    }
    if (!found) return null;
    const range = document.createRange();
    range.setStart(found[0], found[1]); range.setEnd(found[0], found[1] + word.length);
    const span = document.createElement("span");
    try { range.surroundContents(span); } catch (_) { return null; }
    return span;
  }
  function markWord(op, dur) {
    const c = cardFor(op.card);
    const busy = [...c.body.querySelectorAll("[data-typing]")].map((e) => e._typed).filter(Boolean);
    Promise.all(busy).then(() => {
      const span = wrapWord(c.body, op.word);
      if (!span) return;
      if (op.kind === "highlight") { span.className = `hlm c-${op.color || "gold"}`; raf(() => raf(() => span.classList.add("on"))); }
      else if (op.kind === "underline") { span.className = "ulm"; raf(() => raf(() => span.classList.add("on"))); }
      else {
        span.className = "wordmark";
        const w = span.offsetWidth, h = span.offsetHeight, s = K.svg(w, h, "");
        span.appendChild(s);
        K.pen(s, K.loop(w / 2, h / 2, w, h, rng(hash(op.word)), { padX: 9, padY: 4 }), { color: K.tone(op.color || "red")[0], width: 2.4, dur: Math.min(700, Math.max(380, dur)), fast: FAST });
      }
    });
  }
  const isArrow = (s) => /^(→|->|=>|⟶|←|<-|↔|↓|↑)$/.test(String(s).trim());
  const isMark = (s) => /^(✓|✔|✗|✘|×)$/.test(String(s).trim());
  const FLOW_TONES = ["blue", "purple", "green", "orange", "teal", "pink"];
  // Hand-drawn sticky paper colours.
  const STICKY = { gold: "#ffe27a", orange: "#ffd0bc", red: "#ffd0bc", pink: "#ffd6e3", green: "#bfefcf", teal: "#c4ede6", blue: "#cfe6ff", purple: "#d9d1fb", gray: "#f1f1ee", ink: "#f1f1ee" };

  // ---------- drawing one op ----------
  function drawOp(op, dur) {
    const r = rng(hash(JSON.stringify(op)));
    switch (op.t) {
      case "ring": {
        const a = toLocal(op.x, op.y), b = toLocal(op.x + op.w, op.y + op.h);
        const w = b.x - a.x, h = b.y - a.y, cx = (a.x + b.x) / 2, cy = (a.y + b.y) / 2;
        // One thing (a word, number, button) gets a loop that hugs it; a big area gets a rounded box.
        const big = Math.min(w, h) > 110;
        const d = K.loop(cx, cy, w, h, r, big ? { n: 6, padX: 10, padY: 10 } : { n: 3, padX: 10 + w * 0.05, padY: 7 + h * 0.12 });
        const color = col(op.color, "gold");
        strokePath(d, color, 4, dur, group("mark"));
        tagAt(cx + Math.min(w * 0.22, 70), cy - h / 2 - (big ? 26 : 24 + h * 0.12), op.label, color, dur * 0.8, true);
        return { x: cx + w / 2 + 8, y: cy - h / 2 };
      }
      case "box": {
        const a = toLocal(op.x, op.y), b = toLocal(op.x + op.w, op.y + op.h);
        const color = col(op.color, "blue");
        strokePath(K.box(a.x - 6, a.y - 6, b.x - a.x + 12, b.y - a.y + 12, r, { wobble: 1.2, n: 10 }), color, 3.4, dur, group("mark"));
        tagAt(b.x - 30, a.y - 26, op.label, color, dur * 0.8, true);
        return { x: b.x, y: a.y };
      }
      case "underline": {
        const a = toLocal(op.x1, op.y), b = toLocal(op.x2, op.y);
        strokePath(K.line(a.x - 2, a.y + 4, b.x + 4, b.y + 3, r).d, col(op.color, "red"), 3.6, dur, group("mark"));
        return { x: b.x, y: b.y };
      }
      case "arrow": {
        const a = toLocal(op.x1, op.y1), b = toLocal(op.x2, op.y2), g = group("mark"), color = col(op.color, "red");
        const ar = K.arrow(a.x, a.y, b.x, b.y, r, { bend: (r() < 0.5 ? -1 : 1) * 0.1, head: 16, spread: 0.45 });
        const shaft = strokePath(ar.shaft, color, 3.8, dur * 0.8, g);
        later(() => strokePath(ar.head, color, 3.8, 160, g), (shaft._ms || dur * 0.8) * 0.92);
        sfx("flick", { delay: (shaft._ms || dur * 0.8) * 0.92 - 20 });
        tagAt(a.x, a.y + (b.y > a.y ? -22 : 22), op.label, color, 0, true);
        return { x: b.x, y: b.y };
      }
      case "highlight": {
        // Marker swipe from the left: a bowed band, translucent so the text stays readable.
        const a = toLocal(op.x, op.y), b = toLocal(op.x + op.w, op.y + op.h), g = group("mark");
        const fill = op.color === "gold" || !op.color ? "#ffd43b" : col(op.color, "gold");
        const p = K.el("path", { d: K.swipe(a.x - 4, a.y - 2, b.x - a.x + 8, b.y - a.y + 4, r), fill, opacity: 0.42 }, g);
        p.style.transformOrigin = `${a.x - 4}px ${a.y}px`;
        anim(p, [{ transform: "scaleX(0)" }, { transform: "scaleX(1)" }], { duration: Math.min(dur, 420), easing: "cubic-bezier(.2,.7,.3,1)", fill: "forwards" });
        sfx("highlight", { dur: Math.min(dur, 420) });
        return { x: b.x, y: a.y };
      }
      case "check": case "cross": {
        const a = toLocal(op.x, op.y), g = group("mark"), s = Math.max(18, Math.min(80, op.size || 30)), color = col(op.color, op.t === "check" ? "green" : "red");
        if (op.t === "check") strokePath(K.tick(a.x, a.y, s, r), color, 4.2, Math.min(dur, 420), g);
        else K.cross(a.x, a.y, s, r).forEach((d, i) => later(() => strokePath(d, color, 4.2, Math.min(dur, 420) / 2, g), (i * Math.min(dur, 420)) / 2));
        return { x: a.x + s / 2, y: a.y - s / 2 };
      }
      case "label": {
        const a = toLocal(op.x, op.y), color = col(op.color, "ink");
        if (op.to) {
          // A callout: a pencil leader from the pill to the spot, ending in a dot.
          const t = toLocal(op.to[0], op.to[1]), g = group("mark");
          const lead = strokePath(K.line(a.x, a.y, t.x, t.y, r, 0.06).d, color, 2.2, Math.min(dur, 500), g);
          lead.style.opacity = "0.85";
          K.wash(g, `M${t.x - 3.5},${t.y} a3.5,3.5 0 1,0 7,0 a3.5,3.5 0 1,0 -7,0`, color, { delay: Math.min(dur, 500), fast: FAST });
        }
        tagAt(a.x, a.y, op.text, color, op.to ? Math.min(dur, 400) : 0, true);
        return a;
      }
      case "sticky": {
        const a = toLocal(op.x, op.y);
        const el = document.createElement("div");
        el.className = "sticky";
        el.textContent = op.text;
        el.style.setProperty("--sticky", STICKY[op.color] || STICKY.gold);
        el.style.left = `${Math.min(a.x, frame.w - 186)}px`; el.style.top = `${Math.min(a.y, frame.h - 170)}px`;
        el.dataset.turn = turn ? turn.id : 0;
        el.dataset.kind = "note";
        notesEl.appendChild(el);
        raf(() => raf(() => el.classList.add("on")));
        sfx("sticky");
        return a;
      }
      case "point": {
        const a = toLocal(op.x, op.y);
        if (op.snapped) {
          const w = op.snapped.w * a.s + 10, h = op.snapped.h * a.s + 8;
          const p = strokePath(K.box(a.x - w / 2, a.y - h / 2, w, h, r, { wobble: 1.2, n: 10 }), col(op.color, "gold"), 2.6, dur, group("mark"));
          p.style.opacity = "0.9";
        }
        presentingUntil = performance.now() + 2600;
        placeBuddy(a.x, a.y, 520, true, true);
        sfx("ping", { delay: 440 }); // as the buddy lands
        if (op.label) setBubble(escapeHtml(op.label), true);
        return null;
      }
      case "card": makeCard(op); sfx("card", { delay: 40 }); return null;
      case "heading": case "text": {
        const c = cardFor(op.card), el = document.createElement(op.t === "heading" ? "h2" : "p");
        if (op.color) el.style.color = col(op.color);
        if (op.size) el.style.fontSize = `${Math.min(40, Math.max(12, op.size))}px`;
        addEl(c, el);
        const typed = writeText(el, op.text, dur);
        if (op.t === "heading" && op.sub) {
          const sub = document.createElement("div"); sub.className = "sub";
          addEl(c, sub); typed.then(() => writeText(sub, op.sub, dur * 0.6));
        }
        return null;
      }
      case "row": case "flow": {
        const c = cardFor(op.card), el = document.createElement("div");
        const flow = op.t === "flow", down = flow && op.dir === "down";
        const items = (flow ? op.steps : op.items) || [];
        el.className = flow ? `flow${down ? " down" : ""}${op.loop ? " looped" : ""}` : "row";
        const hasArrow = items.some(isArrow), lastArrow = items.map(isArrow).lastIndexOf(true);
        const seq = []; // what to draw, in order
        let step = 0;
        items.forEach((it, i) => {
          if (isArrow(it)) { seq.push({ k: "arrow" }); return; }
          if (i > 0 && !isArrow(items[i - 1]) && (flow || (op.arrows && !hasArrow))) seq.push({ k: "arrow" });
          if (isMark(it)) { seq.push({ k: "mark", ok: /✓|✔/.test(it) }); return; }
          // A trailing ✓ / ✗ on an item draws a tick or cross beside its box.
          const m = String(it).match(/^(.*\S)\s*(✓|✔|✗|✘)$/);
          const text = m ? m[1] : String(it);
          let tn = op.colors && op.colors[i];
          if (!tn) tn = flow ? FLOW_TONES[step % FLOW_TONES.length]
            : hasArrow ? (i > lastArrow ? "pink" : "blue")
            : (op.arrows && items.length > 1 && i === items.length - 1 ? "pink" : "blue");
          seq.push({ k: "chip", text, tone: tn, icon: flow && op.icons ? op.icons[step] : null });
          if (m) seq.push({ k: "mark", ok: /✓|✔/.test(m[2]), small: true });
          step++;
        });
        const nodes = seq.map((s) => {
          if (s.k === "arrow") return arrowSvg(down ? 24 : 32, down, 0, 0, r);
          if (s.k === "mark") { const sv = markSvg(s.ok, s.small ? 22 : 26); const w = document.createElement("span"); w.className = "chip mark"; w.appendChild(sv); w._mk = sv; return w; }
          const chip = document.createElement("span");
          chip.className = "chip" + (s.icon && K.ICONS[s.icon] ? " node" : "");
          if (s.icon && K.ICONS[s.icon]) { const ic = K.svg(26, 26, "ico"); chip.appendChild(ic); chip._ico = ic; }
          const lab = document.createElement("span"); lab.textContent = s.text; lab.style.opacity = 0;
          chip.appendChild(lab); chip._lab = lab;
          return chip;
        });
        nodes.forEach((n) => el.appendChild(n));
        addEl(c, el);
        const per = Math.max(110, Math.min(420, dur / Math.max(1, seq.length)));
        let t = 0;
        seq.forEach((s, i) => {
          const n = nodes[i];
          if (s.k === "arrow") { n._draw(t, per * 0.9); t += per * 0.8; return; }
          if (s.k === "mark") { n._mk._draw(t, per, r); t += per * 0.8; return; }
          const stroke = sketchBox(n, s.tone, t, per * 0.95, r);
          if (n._ico) K.icon(n._ico, s.icon, 1, 1, 24, { color: stroke, width: 1.9, dur: per * 0.9, delay: t + per * 0.2, fast: FAST });
          anim(n._lab, [{ opacity: 0, transform: "translateY(2px)" }, { opacity: 1, transform: "none" }], { duration: 220, delay: t + per * 0.35, easing: "ease-out", fill: "forwards" });
          t += per;
        });
        if (op.loop) {
          // The cycle closes with a curved return arrow under the row (or beside a column).
          const chips = nodes.filter((n, i) => seq[i].k === "chip");
          const f = chips[0], l = chips[chips.length - 1];
          const s = K.svg(el.offsetWidth, el.offsetHeight, "sk");
          el.appendChild(s);
          if (f && l && f !== l && (down || f.offsetTop === l.offsetTop)) {
            let d, hd;
            if (!down) {
              const lx = l.offsetLeft + l.offsetWidth / 2, ly = l.offsetTop + l.offsetHeight, fx = f.offsetLeft + f.offsetWidth / 2, fy = f.offsetTop + f.offsetHeight;
              d = `M${lx},${ly + 3} C${lx},${ly + 30} ${fx},${fy + 30} ${fx},${fy + 5}`;
              hd = K.arrow(fx, fy + 20, fx, fy + 5, r, { head: 8, bend: 0 }).head;
            } else {
              const lx = l.offsetLeft + l.offsetWidth, ly = l.offsetTop + l.offsetHeight / 2, fx = f.offsetLeft + f.offsetWidth, fy = f.offsetTop + f.offsetHeight / 2;
              const ox = Math.max(lx, ...chips.map((ch) => ch.offsetLeft + ch.offsetWidth)) + 30;
              d = `M${lx + 3},${ly} C${ox},${ly} ${ox},${fy} ${fx + 5},${fy}`;
              hd = K.arrow(fx + 20, fy, fx + 5, fy, r, { head: 8, bend: 0 }).head;
            }
            K.pen(s, d, { color: "#8466c8", width: 2.1, dur: per * 1.4, delay: t, fast: FAST });
            K.pen(s, hd, { color: "#8466c8", width: 2.1, dur: per * 0.4, delay: t + per * 1.4, fast: FAST });
          } else if (l) {
            el.classList.remove("looped");
            K.icon(s, "loop", l.offsetLeft + l.offsetWidth + 6, l.offsetTop + l.offsetHeight / 2 - 11, 22, { color: "#8466c8", width: 2, dur: per, delay: t, fast: FAST });
          }
        }
        return null;
      }
      case "list": {
        const c = cardFor(op.card), el = document.createElement("ul");
        el.className = "list";
        const rows = op.items.map((it, i) => {
          const li = document.createElement("li"), mk = document.createElement("span"), txt = document.createElement("span");
          mk.className = "mk"; txt.className = "txt";
          const s = K.svg(24, 24, ""); mk.appendChild(s);
          if (op.numbered) { const n = document.createElement("span"); n.textContent = String(i + 1); n.style.color = "#2c5f9e"; n.style.opacity = 0; mk.appendChild(n); mk._n = n; }
          li.append(mk, txt); li.style.opacity = 0; el.appendChild(li);
          return { li, mk, txt, s, it };
        });
        addEl(c, el);
        const per = Math.max(160, dur / Math.max(1, rows.length));
        rows.forEach((o, i) => {
          const t = i * per, rr = rng(hash(o.it) + i);
          later(() => {
            o.li.style.transition = "opacity .15s"; o.li.style.opacity = 1;
            if (op.numbered) {
              const d = K.loop(12, 12, 20, 20, rr, { n: 2, padX: 0, padY: 0, over: 1.08 });
              K.wash(o.s, d, "#e6f0fa", { delay: 150, fast: FAST });
              K.pen(o.s, d, { color: "#4f8fd6", width: 2, dur: 260, fast: FAST });
              anim(o.mk._n, [{ opacity: 0 }, { opacity: 1 }], { duration: 200, delay: 120, fill: "forwards" });
            } else {
              K.wash(o.s, K.loop(12, 13, 7, 7, rr, { n: 2, padX: 0, padY: 0 }), "#2c3437", { dur: 200, fast: FAST });
            }
            writeText(o.txt, o.it, per * 0.9);
          }, t);
        });
        return null;
      }
      case "checkline": {
        const c = cardFor(op.card), el = document.createElement("div");
        el.className = "checkline" + (op.ok ? "" : " no");
        const mk = document.createElement("span"), txt = document.createElement("span");
        mk.className = "mk"; txt.className = "txt";
        const sv = markSvg(op.ok, 24); mk.appendChild(sv);
        el.append(mk, txt); addEl(c, el);
        sv._draw(0, Math.min(380, dur * 0.4), r);
        later(() => writeText(txt, op.text, dur * 0.7), Math.min(300, dur * 0.3));
        return null;
      }
      case "cardmark": markWord(op, dur); return null;
      case "code": { const c = cardFor(op.card), el = document.createElement("pre"); addEl(c, el); typeText(el, op.text, Math.min(dur, 900)); return null; }
      case "math": { const c = cardFor(op.card), el = document.createElement("div"); el.className = "math"; addEl(c, el); typeText(el, op.text, dur); return null; }
      case "divider": {
        const c = cardFor(op.card), el = document.createElement("div"); el.className = "divider";
        addEl(c, el);
        const w = el.offsetWidth || c.rect.w - 44, s = K.svg(w, 8, "");
        el.appendChild(s);
        K.pen(s, K.line(4, 4, w - 4, 4, r, 0.004).d, { color: "#b4b8bb", width: 1.8, dur: Math.min(dur, 500), fast: FAST });
        return null;
      }
      case "table": {
        const c = cardFor(op.card), t = document.createElement("table");
        const trs = op.rows.map((row, i) => { const tr = document.createElement("tr"); row.forEach((cell) => { const td = document.createElement(i === 0 && op.header ? "th" : "td"); td.textContent = cell; tr.appendChild(td); }); tr.style.opacity = 0; t.appendChild(tr); return tr; });
        addEl(c, t);
        const per = Math.max(90, dur / Math.max(1, trs.length));
        trs.forEach((tr, i) => anim(tr, [{ opacity: 0 }, { opacity: 1 }], { duration: 220, delay: i * per, fill: "forwards", easing: "ease-out" }));
        return null;
      }
      case "bars": {
        const c = cardFor(op.card), wrap = document.createElement("div");
        wrap.className = "bars-el";
        addEl(c, wrap);
        const W = Math.max(220, Math.min(560, wrap.offsetWidth || c.rect.w - 44)), rowH = 34, max = Math.max(...op.data.map((d) => d[1]), 1);
        const labW = Math.min(130, Math.max(60, ...op.data.map((d) => String(d[0]).length * 8.5 + 10)));
        const s = K.svg(W, op.data.length * rowH + 4, "");
        wrap.appendChild(s);
        const per = Math.max(140, dur / Math.max(1, op.data.length));
        op.data.forEach((d, i) => {
          const y = i * rowH + 4, bw = Math.max(6, ((W - labW - 70) * d[1]) / max), t = i * per;
          const [stroke, fill] = K.tone(FLOW_TONES[i % FLOW_TONES.length]);
          const lab = K.el("text", { x: 0, y: y + 19, "font-size": 18 }, s); lab.textContent = d[0];
          const bd = K.box(labW, y + 3, bw, rowH - 12, r);
          K.wash(s, bd, fill, { delay: t + 160, fast: FAST });
          K.pen(s, bd, { color: stroke, width: 2, dur: per * 0.9, delay: t, fast: FAST });
          const val = K.el("text", { x: labW + bw + 8, y: y + 19, "font-size": 16, fill: "#6c7176" }, s);
          val.textContent = `${d[1]}${op.unit ? " " + op.unit : ""}`;
          anim(val, [{ opacity: 0 }, { opacity: 1 }], { duration: 200, delay: t + per * 0.8, fill: "forwards" });
        });
        return null;
      }
      case "photo": {
        const c = cardFor(op.card), el = document.createElement("div"); el.className = "photo"; el.dataset.photo = op.id;
        const box = document.createElement("div"); box.className = "img";
        const wait = document.createElement("div"); wait.className = "wait"; wait.textContent = "finding a photo…";
        box.appendChild(wait);
        const cap = document.createElement("div"); cap.className = "cap";
        el.append(box, cap); addEl(c, el);
        if (op.caption) writeText(cap, op.caption, dur);
        return null;
      }
      case "scene3d": {
        // 3D lives in a card, or floats over the screen (op.float: no card, clear background).
        let c = null, host = document.createElement("div");
        if (op.float) {
          cardsEl.querySelectorAll(".float3d").forEach((el) => el.remove());
          let x, y, w, h;
          if (op.near) { const a = toLocal(op.near[0], op.near[1]), b = toLocal(op.near[0] + op.near[2], op.near[1] + op.near[3]); x = a.x; y = a.y; w = b.x - a.x; h = b.y - a.y; }
          else { w = Math.min(680, frame.w * 0.46); h = Math.min(frame.h * 0.66, w * 0.78); x = op.side === "left" ? 40 : op.side === "center" ? (frame.w - w) / 2 : frame.w - w - 48; y = (frame.h - h) / 2; }
          // Room for the model plus two label columns, even if the model asked for a tiny box.
          const cx0 = x + w / 2, cy0 = y + h / 2;
          w = Math.max(Math.min(560, frame.w * 0.42), Math.min(w, frame.w - 16)); h = Math.max(Math.min(380, frame.h * 0.5), Math.min(h, frame.h - 16));
          if (op.near) { x = cx0 - w / 2; y = cy0 - h / 2; }
          x = Math.max(8, Math.min(x, frame.w - w - 8)); y = Math.max(8, Math.min(y, frame.h - h - 8));
          host.className = "float3d";
          Object.assign(host.style, { left: `${x}px`, top: `${y}px`, width: `${w}px`, height: `${h}px` });
          host.dataset.turn = turn ? turn.id : 0;
          const x3 = document.createElement("button"); x3.className = "x3d"; x3.title = "Close"; x3.onclick = () => { host.remove(); reportHits(); };
          host.appendChild(x3);
          cardsEl.appendChild(host);
        } else {
          c = cardFor(op.card);
          // 3D needs room for the model plus label columns: widen narrow cards.
          const want = Math.min(580, frame.w * 0.46);
          if (!c.el.classList.contains("board") && c.el.offsetWidth < want) {
            const left = Math.max(18, Math.min(c.el.offsetLeft, frame.w - want - 18));
            c.el.style.width = `${want}px`; c.el.style.left = `${left}px`;
            if (c.rect) { c.rect.w = want; c.rect.x = left; }
          }
          addEl(c, host);
        }
        const p = (threeMod || (threeMod = import("./three-card.js"))).then((m) => {
          const sc = m.createScene(host, op, (name) => col(name, "blue"), FAST);
          if (c) c.rect.h = c.el.offsetHeight;
          setTimeout(reportHits, 50);
          return sc;
        }).catch((e) => { log(`3d: ${e}`); host.textContent = "(3D unavailable)"; return null; });
        scenes.set(op.id, p);
        return null;
      }
      case "shape": case "link": case "group3d": case "motion3d": {
        const id = op.scene && scenes.has(op.scene) ? op.scene : [...scenes.keys()].pop();
        const p = id && scenes.get(id);
        if (p) p.then((sc) => sc && sc.apply(op, dur));
        if (p && op.t === "shape") p.then((sc) => sc && sfx("build"));
        return null;
      }
      case "pills": if (turn) turn.pills = op.items; return null;
      case "clear": clearAll(); return null;
      case "step": {
        const a = toLocal(op.x, op.y), g = group("mark");
        const w = op.snapped ? op.snapped.w * a.s + 14 : 56, h = op.snapped ? op.snapped.h * a.s + 12 : 56;
        if (op.snapped) strokePath(K.box(a.x - w / 2, a.y - h / 2, w, h, r, { wobble: 1.2, n: 10 }), col("gold"), 3, dur, g);
        else strokePath(K.loop(a.x, a.y, w, h, r, { n: 2.2, padX: 0, padY: 0 }), col("gold"), 3.2, dur, g);
        const badge = document.createElement("div");
        badge.className = "stepnum"; badge.textContent = String(op.n);
        badge.style.left = `${a.x - w / 2 - 14}px`; badge.style.top = `${a.y - h / 2 - 14}px`;
        badge.dataset.turn = turn ? turn.id : 0; badge.dataset.kind = "mark";
        notesEl.appendChild(badge); raf(() => badge.classList.add("on"));
        placeBuddy(a.x, a.y, 520, true, true); presentingUntil = performance.now() + 8000;
        sfx("ping", { delay: 440 });
        setBubble(escapeHtml(`${op.n}. ${op.label || ""}`), true); return null;
      }
      default: return null;
    }
  }
  const escapeHtml = (s) => String(s).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" }[c]));

  // ---------- pacer: each spoken line owns the ops after it ----------
  function newTurn(ev) {
    // A new answer silences the old one completely (no leftover Mac-voice lines or timers).
    if (turn) { turn.finished = true; turn.lines.forEach((l) => clearTimeout(l.fallbackTimer)); }
    stopVoices();
    // Earlier screen marks fade when a new answer starts; cards stay.
    fadeMarks(null);
    turn = { id: ev.turn, image: ev.image, display: ev.display, voice: ev.voice, lines: [], drawing: Promise.resolve(),
      speakingLine: -1, done: false, pills: null, localVoice: ev.local_voice, rate: ev.local_rate || 1.0, audio: {}, t0: performance.now(),
      lastVoice: performance.now() };
    pillsEl.innerHTML = "";
  }
  function lineObj(i) {
    if (!turn) return null;
    while (turn.lines.length <= i) turn.lines.push({ text: null, ops: [], started: false, ended: false, t0: 0, dur: 0 });
    return turn.lines[i];
  }
  const estimate = (text, rate) => Math.max(900, (String(text || "").split(/\s+/).length / (2.7 * (rate || 1))) * 1000);

  function onSay(ev) {
    if (!turn || ev.turn !== turn.id) return;
    const L = lineObj(ev.line);
    L.text = ev.text;
    L.dur = estimate(ev.text, turn.rate);
    if (turn.voice === "local") speakLocalQueue();
    else if (turn.voice === "talk") speakTimedQueue();
    else {
      // OpenAI voice: wait for audio; fall back to the local voice if nothing plays soon.
      // Only fall back if this is still the same answer and the voice has actually gone quiet
      // (long answers queue lines, so an earlier line may still be playing: wait for it).
      const tid = turn.id;
      const check = () => {
        if (L.started || !turn || turn.id !== tid || turn.finished) return;
        const busy = turn.lines.some((l, k) => k < ev.line && l.text && l.started && !l.ended);
        const quietMs = performance.now() - turn.lastVoice;
        if (busy || quietMs < 6000) { L.fallbackTimer = setTimeout(check, 3000); return; }
        log(`live voice silent for line ${ev.line}; using Mac voice`); speakLocal(ev.line);
      };
      L.fallbackTimer = setTimeout(check, ev.line === 0 ? 6000 : 15000);
    }
  }
  function onOp(ev) {
    if (!turn || ev.turn !== turn.id) return;
    const L = lineObj(ev.line);
    if (L.started) queueDraw(ev.op, L);
    else L.ops.push(ev.op);
    // If no line has text yet and this is the opening line, show structure early (cards).
    if (ev.op.t === "card" && !L.started) { L.ops = L.ops.filter((o) => o !== ev.op); drawOp(ev.op, 300); }
  }
  function startLine(i) {
    const L = lineObj(i);
    if (!L || L.started) return;
    L.started = true;
    L.t0 = performance.now();
    if (turn) turn.lastVoice = L.t0;
    clearTimeout(L.fallbackTimer);
    for (let k = 0; k < i; k++) { const P = turn.lines[k]; if (P && !P.started) { P.started = true; P.ops.forEach((o) => queueDraw(o, P)); P.ops = []; } }
    showCaption(L.text || "");
    setMode("speaking");
    setBubble(null, false);
    const ops = L.ops; L.ops = [];
    ops.forEach((o) => queueDraw(o, L));
  }
  function queueDraw(op, L) {
    const t = turn;
    t.drawing = t.drawing.then(() => new Promise((res) => {
      if (turn !== t) return res();
      const elapsed = performance.now() - L.t0, remaining = Math.max(250, (L.dur || 2000) - elapsed - 120);
      const pending = Math.max(1, L.ops.length + 1);
      const dur = Math.min(1100, Math.max(260, remaining / pending));
      let hit = null;
      try { hit = drawOp(op, dur); } catch (e) { log(String(e)); }
      if (hit && op.t !== "point" && performance.now() > presentingUntil - 2000) {
        // Moving on to another mark: drop the previous point's label so it doesn't follow along.
        if (op.t !== "step") setBubble(null, false);
        placeBuddy(hit.x, hit.y, 380); presentingUntil = performance.now() + 1600;
      }
      if (FAST) res(); else setTimeout(res, Math.min(dur, 700));
    }));
  }
  function endLine(i) {
    const L = lineObj(i);
    if (L) L.ended = true;
    if (turn) turn.lastVoice = performance.now();
    if (turn && turn.done && turn.lines.every((l) => !l.text || l.ended)) finishTurn();
  }
  function finishTurn() {
    if (!turn || turn.finished) return;
    turn.finished = true;
    // Tell Rust the answer has been fully presented (hands-free talk mode listens again).
    try { invoke("turn_finished", { turn: turn.id }); } catch (_) {}
    log(`turn ${turn.id} finished: lines=${turn.lines.filter((l) => l.text).length} started=${turn.lines.filter((l) => l.started).length} marks=${ink.children.length} cards=${cards.size} +${Math.round(performance.now() - turn.t0)}ms`);
    turn.lines.forEach((L) => { if (!L.started) { L.started = true; L.ops.forEach((o) => queueDraw(o, L)); L.ops = []; } });
    turn.drawing.then(() => {
      showCaption("");
      setMode("idle");
      if (turn && !(turn.pills && turn.pills.length) && (cards.size || ink.querySelector(`[data-turn="${turn.id}"]`))) sfx("done");
      if (turn && turn.pills && turn.pills.length) showPills(turn.pills);
      const id = turn && turn.id;
      setTimeout(() => { if (walkTurn !== id) fadeMarks(id); }, 9000);
    });
  }

  // ---------- voices ----------
  let voices = [];
  function loadVoices() { try { voices = speechSynthesis.getVoices(); } catch (_) { voices = []; } }
  if ("speechSynthesis" in window) { loadVoices(); speechSynthesis.onvoiceschanged = loadVoices; }
  function pickVoice(name) {
    if (!voices.length) loadVoices();
    if (name) { const v = voices.find((v) => v.name === name); if (v) return v; }
    const lang = (navigator.language || "en-US").slice(0, 2);
    const pref = voices.filter((v) => v.lang && v.lang.startsWith(lang));
    return pref.find((v) => /premium|enhanced/i.test(v.name)) || pref.find((v) => /samantha|ava|zoe|evan|daniel/i.test(v.name)) || pref[0] || voices[0] || null;
  }
  function speakLocalQueue() {
    if (!turn || turn.speakingLocal) return;
    const i = turn.lines.findIndex((L) => L.text && !L.started && !L.queuedLocal);
    if (i < 0) return;
    speakLocal(i);
  }
  function speakLocal(i, text) {
    const t = turn;
    if (!t) return;
    const L = lineObj(i);
    L.queuedLocal = true;
    // No voice (or quiet mode began mid-answer): captions paced on the line's estimate.
    if (quietOn || !("speechSynthesis" in window)) { t.speakingLocal = true; startLine(i); setTimeout(() => { if (turn !== t) return; endLine(i); t.speakingLocal = false; speakLocalQueue(); }, L.dur); return; }
    const u = new SpeechSynthesisUtterance(text || L.text);
    const v = pickVoice(t.localVoice);
    if (v) u.voice = v;
    u.rate = t.rate || 1.0;
    t.speakingLocal = true;
    let started = false;
    const safety = setTimeout(() => { if (!started) { startLine(i); } }, 700);
    u.onstart = () => { started = true; clearTimeout(safety); if (turn === t) startLine(i); if (i === 0) log(`tts line0 started +${Math.round(performance.now() - t.t0)}ms voice=${u.voice ? u.voice.name : "default"}`); };
    const done = () => { clearTimeout(safety); if (turn !== t) return; if (!started) startLine(i); endLine(i); t.speakingLocal = false; speakLocalQueue(); };
    u.onend = done;
    u.onerror = (e) => { log(`tts error line ${i}: ${e.error}`); done(); };
    speechSynthesis.speak(u);
  }
  // Talk mode: the live voice speaks the answer later; pace the drawing on estimates.
  function speakTimedQueue() {
    const t = turn;
    if (!t || t.timing) return;
    const i = t.lines.findIndex((L) => L.text && !L.started);
    if (i < 0) return;
    t.timing = true;
    startLine(i);
    setTimeout(() => { if (turn !== t) return; endLine(i); t.timing = false; speakTimedQueue(); }, lineObj(i).dur);
  }
  function speakAck(text) {
    if (quietOn) { setBubble(escapeHtml(text), true); return; }
    if (!("speechSynthesis" in window)) return;
    const u = new SpeechSynthesisUtterance(text);
    const v = pickVoice(settings.local_voice); if (v) u.voice = v;
    u.rate = settings.local_rate || 1.05;
    speechSynthesis.speak(u);
    setBubble(escapeHtml(text), true);
  }
  function speakAnnounce(text) {
    if (quietOn || !("speechSynthesis" in window) || (turn && !turn.finished)) return;
    const u = new SpeechSynthesisUtterance(text);
    const v = pickVoice(settings.local_voice); if (v) u.voice = v;
    u.rate = settings.local_rate || 1.05;
    speechSynthesis.speak(u);
  }
  // A drive's short lines (outside any turn), in the Mac voice when the natural voice isn't used.
  function speakPlain(text) {
    if (quietOn || !("speechSynthesis" in window) || !text) return;
    const u = new SpeechSynthesisUtterance(text);
    const v = pickVoice(settings.local_voice); if (v) u.voice = v;
    u.rate = settings.local_rate || 1.05;
    speechSynthesis.speak(u);
  }
  function stopVoices() {
    try { speechSynthesis.cancel(); } catch (_) {}
    Object.values(audioEls).forEach((a) => { try { a.pause(); } catch (_) {} });
  }

  // Route B audio clips (mp3 per line), played in order.
  const audioEls = {};
  function onAudio(ev) {
    if (!turn || ev.turn !== turn.id) return;
    const L = lineObj(ev.line);
    clearTimeout(L.fallbackTimer);
    turn.audio[ev.line] = `data:${ev.mime};base64,${ev.b64}`;
    playAudioQueue();
  }
  function playAudioQueue() {
    const t = turn;
    if (!t || t.playingAudio) return;
    const i = t.lines.findIndex((L, k) => !L.started && t.audio[k]);
    if (i < 0) return;
    if (t.lines.slice(0, i).some((L) => L.text && !L.started)) return; // keep order
    if (quietOn) { speakLocal(i); return; } // quiet mode: the caption, paced, no audio
    const a = new Audio(t.audio[i]);
    audioEls[i] = a;
    t.playingAudio = true;
    a.onplay = () => startLine(i);
    a.onended = a.onerror = () => { t.playingAudio = false; endLine(i); playAudioQueue(); };
    a.play().catch(() => { t.playingAudio = false; speakLocal(i); });
  }

  // Route A OpenAI live voice runs natively in the app; it reports line_start/line_end.
  const live = { audio: null };

  // ---------- pills, hit rects, clearing ----------
  // Follow-up pills: shiny gel capsules under the last card, popping in 150 ms after the answer's
  // last beat is drawn, one after another.
  function showPills(items) {
    pillsEl.innerHTML = "";
    const all = [...cards.values()], fullCard = all.find((c) => c.full), last = all.filter((c) => !c.full).pop();
    items.forEach((q, i) => {
      const b = document.createElement("button"); b.textContent = q;
      b.onclick = () => { pillsEl.innerHTML = ""; reportHits(); invoke("ask", { text: q }); };
      pillsEl.appendChild(b);
      later(() => b.classList.add("on"), 150 + 90 * i); sfx("pop", { delay: 150 + 90 * i });
    });
    let x, y;
    if (fullCard) { const r = fullCard.el.getBoundingClientRect(); x = (frame.w - pillsEl.offsetWidth) / 2; y = Math.min(frame.h - 56, r.bottom + 14); }
    else if (last) { const r = last.rect; x = r.x + 2; y = r.y + r.h + 12; if (y > frame.h - 52) y = Math.max(8, r.y - 50); }
    else { x = Math.min(frame.w - 420, cursor.x + 24); y = Math.min(frame.h - 60, cursor.y + 34); }
    pillsEl.style.left = `${Math.max(12, Math.min(x, frame.w - pillsEl.offsetWidth - 12))}px`; pillsEl.style.top = `${y}px`;
    setTimeout(reportHits, FAST ? 0 : 150 + 90 * items.length + 350);
  }
  function showWalkPills(ev) {
    pillsEl.innerHTML = "";
    const r = buddy.getBoundingClientRect();
    pillsEl.style.left = `${Math.max(12, Math.min(frame.w - 260, r.left + 18))}px`;
    pillsEl.style.top = `${Math.min(frame.h - 60, r.top + 64)}px`;
    [["Next step ▸", "next"], ["Do it for me", "do"], ["Stop", "stop"]].forEach(([label, what], i) => {
      const b = document.createElement("button"); b.textContent = label;
      if (what === "do") b.className = "do";
      b.onclick = () => {
        pillsEl.innerHTML = ""; reportHits();
        if (what === "do") invoke("walk_do", {}).catch((e) => toast(String(e)));
        else invoke("walk", { next: what === "next" });
      };
      pillsEl.appendChild(b); later(() => b.classList.add("on"), 80 * i); sfx("pop", { delay: 80 * i });
    });
    setTimeout(reportHits, 400);
  }
  function reportHits() {
    const rects = [];
    pillsEl.querySelectorAll("button").forEach((b) => { const r = b.getBoundingClientRect(); rects.push([r.left, r.top, r.width, r.height]); });
    // Whole cards take the pointer (hover shows the buttons; the bar drags); a full-screen card takes
    // the whole screen so a click on the dimmed backdrop puts it back.
    let full = false;
    cards.forEach((c) => { if (c.full) full = true; const r = c.el.getBoundingClientRect(); rects.push([r.left, r.top, r.width, r.height]); });
    if (full) rects.push([0, 0, frame.w, frame.h]);
    // 3D scenes can be dragged to orbit.
    cardsEl.querySelectorAll(".scene3d").forEach((el) => { const r = el.getBoundingClientRect(); rects.push([r.left, r.top, r.width, r.height]); });
    // Agency chips and cards (jobs, consent, folder access, suggestions) take clicks too.
    if (window.KiteAgency) rects.push(...window.KiteAgency.hitRects());
    invoke("overlay_hit_rects", { rects });
  }
  // Erase marks: the pen runs backwards on strokes and fills fade, staggered 50 ms apart (spread
  // ≤ 0.5 s), about 0.4 s per mark. Pills and badges shrink away.
  function fadeMarks(turnId) {
    let k = 0;
    [...ink.children, ...notesEl.children].forEach((el) => {
      if (turnId !== null && String(el.dataset.turn) !== String(turnId)) return;
      if (el.dataset.kind === "note" && turnId === null) return;
      if (el.dataset.erasing) return;
      el.dataset.erasing = "1";
      if (FAST) { el.remove(); return; }
      const delay = Math.min(500, 50 * k++);
      if (el instanceof SVGElement) { K.unpen(el, delay, 400).then(() => el.remove()); return; }
      const from = getComputedStyle(el);
      el.style.transition = "none";
      el.animate([{ opacity: from.opacity, transform: from.transform === "none" ? "scale(1)" : from.transform }, { opacity: 0, transform: "scale(.8)" }],
        { duration: 280, delay, easing: K.EASE_ERASE, fill: "forwards" }).finished.then(() => el.remove(), () => el.remove());
    });
  }
  function clearAll() {
    fadeMarks(null);
    [...notesEl.children].forEach((el) => el.remove());
    [...cards.keys()].forEach(removeCard);
    cardsEl.querySelectorAll(".float3d").forEach((el) => el.remove());
    pillsEl.innerHTML = "";
    placed = [];
    reportHits();
  }

  // ---------- events ----------
  function handle(ev) {
    if (window.KiteAgency) window.KiteAgency.onEvent(ev);
    switch (ev.type) {
      case "frame": frame = { x: ev.x, y: ev.y, w: ev.w, h: ev.h }; break;
      case "cursor": {
        const p = globalToLocal(ev.x, ev.y); cursor = p;
        if (holdingKeys) hlPush(p);
        if (performance.now() > presentingUntil) placeBuddy(p.x, p.y, 0);
        break;
      }
      case "listening":
        stopVoices(); walkTurn = null;
        if (turn) { turn.done = true; turn.finished = true; }
        pillsEl.innerHTML = ""; reportHits();
        presentingUntil = 0; placeBuddy(cursor.x, cursor.y, 0);
        holdingKeys = ev.press !== undefined; hlPts = [];
        if (holdingKeys) sfx("keyDown");
        N.partial = ""; N.heard = ""; N.note = null; B.first = true;
        setMode("listening"); showCaption("");
        break;
      case "level": setLevel(ev.v); break;
      case "partial": if (mode === "listening" || dictating) { N.partial = ev.text; notchSync(); } break;
      case "thinking": if (holdingKeys) sfx("keyUp"); holdingKeys = false; setMode("thinking"); break;
      case "transcript": N.heard = ev.text; notchSync(); break;
      case "heard_nothing": sfx("nope"); notchNote(ev.reason === "dictation" ? "Turn on Dictation" : "Didn't catch that"); setTimeout(() => setMode("idle"), 1400); break;
      // A tap too short to be a question: just go back to idle.
      case "idle": if (holdingKeys) sfx("keyUp"); holdingKeys = false; if (mode === "listening" && !talkOn) setMode("idle"); break;
      case "turn_begin":
        newTurn(ev);
        break;
      case "ack": if (ev.spoken) setBubble(escapeHtml(ev.text), true); else speakAck(ev.text); break;
      case "say": onSay(ev); break;
      case "op": onOp(ev); break;
      case "audio": onAudio(ev); break;
      case "line_start": if (turn && ev.turn === turn.id) { if (ev.line === 0) log(`live line0 started +${Math.round(performance.now() - turn.t0)}ms`); startLine(ev.line); } break;
      case "line_end": if (turn && ev.turn === turn.id) endLine(ev.line); break;
      case "toast": toast(ev.message); break;
      // A drive's spoken line: the natural voice says it in Rust (spoken: true), else the Mac voice.
      case "speak": if (!ev.spoken) speakPlain(ev.text); break;
      case "quiet":
        quietOn = !!ev.on;
        if (quietOn) stopVoices();
        log(`quiet ${quietOn ? "on" : "off"} ${ev.reason || ""}`);
        break;
      case "drive": {
        const was = driving;
        driving = ev.state === "driving" || ev.state === "paused";
        if (driving !== was) setMode(mode);
        break;
      }
      case "dictation": {
        const st = ev.state;
        dictating = st === "listening" || st === "inserting" ? st : null;
        if (st === "listening") { N.partial = ""; sfx("keyDown"); }
        if (st === "done") { sfx("keyUp"); notchNote("Typed"); }
        else if (st === "refused") { sfx("nope"); notchNote("Password field: not typing"); }
        else if (st === "off" && ev.note) notchNote(ev.note);
        notchSync();
        break;
      }
      case "talk_paused": if (talkOn && ev.on) notchNote("Talk mode paused"); break;
      case "sfx": if (ev.name) sfx(String(ev.name)); break;
      // One line outside a turn (a job finished): the backend's natural voice says it
      // (spoken: true), otherwise the Mac voice does. Shown as a caption either way.
      case "announce": if (ev.text) { toast(ev.text, 6000); if (!ev.spoken) speakAnnounce(ev.text); } break;
      case "talk":
        if (!!ev.on !== talkOn) sfx(ev.on ? "talkOn" : "talkOff");
        talkOn = !!ev.on; N.talkSpeaking = false; buddy.dataset.talk = "";
        N.hintUntil = talkOn ? performance.now() + 3200 : 0; if (talkOn) setTimeout(notchSync, 3250);
        setMode(talkOn ? "listening" : "idle"); setBubble(null, false); break;
      case "talk_speaking": if (talkOn) { N.talkSpeaking = !!ev.on; buddy.dataset.talk = ev.on ? "speaking" : ""; notchSync(); } break;
      case "voice_fallback": if (turn && ev.turn === turn.id) { const L = lineObj(ev.line); clearTimeout(L.fallbackTimer); if (!L.started) speakLocal(ev.line); } break;
      case "turn_end":
        if (turn && ev.turn === turn.id) {
          turn.done = true;
          if (settings.debug_hud && ev.stats) { hud.textContent = Object.entries(ev.stats).map(([k, v]) => `${k.padEnd(15)} ${v}`).join("\n"); hud.classList.add("on"); }
          if (!turn.lines.some((L) => L.text)) finishTurn();
          else if (turn.lines.every((L) => !L.text || L.ended)) finishTurn();
          // Safety: never leave a turn hanging if audio events go missing.
          const t = turn; setTimeout(() => { if (turn === t && !t.finished) finishTurn(); }, 4000 + t.lines.reduce((a, L) => a + (L.started ? 0 : L.dur || 0), 0));
        }
        break;
      case "walk_wait": {
        // Keep the step's marks until the user clicks it; offer Next / Stop.
        walkTurn = ev.turn;
        presentingUntil = performance.now() + 600000;
        mistEl.classList.add("on");
        const t = turn;
        const show = () => {
          if (walkTurn !== ev.turn) return;
          setBubble(escapeHtml(`${ev.n}. ${ev.label || "Click here"}`) + '<small>click it · or Next ▸</small>', true);
          showWalkPills(ev);
        };
        if (t && t.id === ev.turn && !t.finished) t.drawing.then(() => setTimeout(show, 300)); else show();
        break;
      }
      case "walk_next": walkTurn = null; presentingUntil = 0; pillsEl.innerHTML = ""; reportHits(); setMode("thinking"); break;
      case "walk_end": if (walkTurn === ev.turn) { walkTurn = null; presentingUntil = 0; pillsEl.innerHTML = ""; reportHits(); setBubble(null, false); fadeMarks(ev.turn); setMode(mode); } break;
      case "photo_ready": {
        const box = document.querySelector(`[data-photo="${ev.id}"]`);
        const el = box && box.querySelector(".img");
        if (el) {
          const img = new Image();
          img.onload = () => { sfx("photo"); log(`photo ${ev.id} shown via ${ev.via} (${img.naturalWidth}x${img.naturalHeight})`); el.innerHTML = ""; el.appendChild(img); img.animate([{ opacity: 0, transform: "scale(.96)" }, { opacity: 1, transform: "none" }], { duration: 260, easing: "ease-out" }); };
          img.onerror = () => { log(`photo ${ev.id} failed to load`); const w = el.querySelector(".wait"); if (w) w.textContent = "(couldn't load the photo)"; };
          img.src = fileSrc(ev.path);
          if (ev.source && ev.source !== "cache") { const s = document.createElement("div"); s.className = "src"; s.textContent = ev.source; box.appendChild(s); }
        }
        break;
      }
      case "photo_failed": {
        // No photo found: fold the placeholder away instead of leaving an empty frame.
        const box = document.querySelector(`[data-photo="${ev.id}"]`);
        if (box) { box.style.transition = "opacity .3s"; box.style.opacity = "0"; setTimeout(() => { box.remove(); relayout(); }, 320); }
        break;
      }
      case "live_status": log("live status " + ev.state + " " + (ev.message || "")); if (ev.state !== "ok") { try { live.pc && live.pc.close(); } catch (_) {} live.pc = null; } break;
      case "cancel": holdingKeys = false; walkTurn = null; stopVoices(); pillsEl.innerHTML = ""; if (turn) { turn.done = true; turn.finished = true; } fadeMarks(null); showCaption(""); setMode("idle"); break;
      case "clear": clearAll(); break;
      case "error": sfx("error"); toast(ev.message); setMode("idle"); showCaption(""); break;
      case "warning": break;
      case "settings": settings = Object.assign(settings, ev.settings || {}); setMode(mode); break;
    }
  }

  async function init() {
    try { const s = await invoke("get_settings"); if (s) settings = s; } catch (_) {}
    setMode("idle");
    if (TAURI) TAURI.event.listen("ra", (e) => handle(e.payload));
    if (window.KiteAgency) window.KiteAgency.mount($("agency"), invoke, {
      onHitsChanged: reportHits,                       // re-report rects whenever chips/cards move
      onOpenJob: (id) => invoke("open_settings", { page: "jobs", job: id }),
      onWantsKeyboard: (on) => invoke("overlay_keyboard", { on }),
      // Background jobs get their own chimes (the answer "done" stays for turns).
      sfx: (name) => sfx({ done: "agentDone", ping: "agentNeedsYou" }[name] || name),
    });
    setTimeout(() => { loadVoices(); log(`ready: voices=${voices.length} speechSynthesis=${"speechSynthesis" in window} rtc=${"RTCPeerConnection" in window} size=${innerWidth}x${innerHeight}`); }, 1500);
  }
  window.__ra = { handle, drawOp, state: () => ({ turn, cards: cards.size, mode }) };
  init();

  // Demo for previews outside the app: overlay.html?demo
  if (!TAURI && (window.__RA_DEMO__ || /demo/.test(location.search))) {
    settings.buddy_always = true;
    const W = innerWidth, H = innerHeight;
    const evs = [
      { type: "frame", x: 0, y: 0, w: W, h: H }, { type: "cursor", x: W * 0.3, y: H * 0.4 },
      { type: "turn_begin", turn: 1, voice: "none", image: { w: W, h: H }, display: { x: 0, y: 0, w: W, h: H } },
      ...(/demoboard/.test(location.search) ? [
      { type: "say", turn: 1, line: 0, text: "Here's how a request reaches a web server." },
      { type: "op", turn: 1, line: 0, op: { t: "card", id: "card1", title: "how a request travels", board: true, paper: "dots" } },
      { type: "op", turn: 1, line: 0, op: { t: "heading", card: "card1", text: "From your browser to a server", sub: "Four hops, each one fast" } },
      { type: "op", turn: 1, line: 0, op: { t: "flow", card: "card1", steps: ["You", "DNS", "Server", "Database"], icons: ["user", "globe", "chip", "db"] } },
      { type: "say", turn: 1, line: 1, text: "First the name becomes an address, then the server answers." },
      { type: "op", turn: 1, line: 1, op: { t: "list", card: "card1", items: ["Look up the **IP address**", "Open a secure connection", "Send the request, get ==HTML== back"], numbered: true } },
      { type: "op", turn: 1, line: 1, op: { t: "checkline", card: "card1", text: "Cached pages skip most hops", ok: true } },
      { type: "op", turn: 1, line: 1, op: { t: "checkline", card: "card1", text: "Every request hits the database", ok: false } },
      { type: "say", turn: 1, line: 2, text: "Most of the wait is the round trips." },
      { type: "op", turn: 1, line: 2, op: { t: "table", card: "card1", rows: [["Step", "Typical time"], ["DNS", "20 ms"], ["TLS", "50 ms"], ["Server", "80 ms"]], header: true } },
      { type: "op", turn: 1, line: 2, op: { t: "bars", card: "card1", data: [["DNS", 20], ["TLS", 50], ["Server", 80]], unit: "ms" } },
      { type: "op", turn: 1, line: 2, op: { t: "cardmark", kind: "ring", card: "card1", word: "80 ms", color: "red" } },
      { type: "say", turn: 1, line: 3, text: "That's the whole trip." },
      { type: "op", turn: 1, line: 3, op: { t: "code", card: "card1", text: "fetch(\"https://example.com\")\n  .then(r => r.text())" } },
      { type: "op", turn: 1, line: 3, op: { t: "math", card: "card1", text: "total ≈ DNS + TLS + server" } },
      { type: "op", turn: 1, line: 3, op: { t: "cardmark", kind: "highlight", card: "card1", word: "secure", color: "gold" } },
      { type: "op", turn: 1, line: 3, op: { t: "pills", items: ["What is TLS?", "Why is DNS cached?"] } },
      ] : [
      { type: "say", turn: 1, line: 0, text: "That tensor turns text into practice questions." },
      { type: "op", turn: 1, line: 0, op: { t: "ring", x: 150, y: 86, w: 154, h: 24, color: "gold", label: "the numbers" } },
      { type: "op", turn: 1, line: 0, op: { t: "card", id: "card1", title: "Tensors and targets", near: [150, 86, 154, 24], side: "right", full: /demofull/.test(location.search) } },
      { type: "op", turn: 1, line: 0, op: { t: "heading", card: "card1", text: "Make a question and its answer", sub: "Each number's answer is the next one" } },
      { type: "say", turn: 1, line: 1, text: "Each input is paired with the next number as its answer." },
      { type: "op", turn: 1, line: 1, op: { t: "row", card: "card1", items: ["[18]", "→", "47"], arrows: true } },
      { type: "op", turn: 1, line: 1, op: { t: "row", card: "card1", items: ["[18, 47]", "→", "56"], arrows: true } },
      { type: "op", turn: 1, line: 1, op: { t: "row", card: "card1", items: ["[18, 47, 56]", "→", "57 ✓"], arrows: true } },
      { type: "say", turn: 1, line: 2, text: "The model guesses, compares, and adjusts, millions of times." },
      { type: "op", turn: 1, line: 2, op: { t: "flow", card: "card1", steps: ["Guess", "Compare", "Adjust"], icons: ["question", "compare", "adjust"], loop: true } },
      { type: "op", turn: 1, line: 2, op: { t: "underline", x1: 62, y: 181, x2: 276, color: "red" } },
      { type: "say", turn: 1, line: 3, text: "So this code just prepares the practice examples." },
      { type: "op", turn: 1, line: 3, op: { t: "text", card: "card1", text: "This code prepares the ==practice examples==." } },
      { type: "op", turn: 1, line: 3, op: { t: "label", x: 330, y: 300, text: "targets", color: "blue", to: [200, 212] } },
      { type: "op", turn: 1, line: 3, op: { t: "check", x: 320, y: 178 } },
      { type: "op", turn: 1, line: 3, op: { t: "pills", items: ["How does this lead to ChatGPT?", "Show me the training loop"] } },
      ]),
      { type: "turn_end", turn: 1, stats: {} },
    ];
    if (/demo3d/.test(location.search)) {
      // 3D showcase: a camera connector assembly in a card, and an F-35B lift system floating over the screen.
      let pid = 0;
      const T = { type: "turn_begin", turn: 1, voice: "none", image: { w: W, h: H }, display: { x: 0, y: 0, w: W, h: H } };
      const say = (line, text) => ({ type: "say", turn: 1, line, text });
      const op = (line, o) => ({ type: "op", turn: 1, line, op: o });
      const part = (line, scene, kind, o) => op(line, { t: "shape", scene, id: o.id || `part${++pid}`, kind, at: [0, 0, 0], opacity: 1, ...o });
      const grp = (line, scene, id, o) => op(line, { t: "group3d", scene, id, at: [0, 0, 0], ...o });
      const mo = (line, scene, act, o) => op(line, { t: "motion3d", scene, act, ...o });
      const pi = "scene1", jet = "scene2";
      const show = [
        { type: "frame", x: 0, y: 0, w: W, h: H }, { type: "cursor", x: W * 0.5, y: H * 0.5 }, T,
        say(0, "Here's the camera connector on a Raspberry Pi."),
        op(0, { t: "card", id: "card1", title: "camera connector", side: "left" }),
        op(0, { t: "scene3d", id: pi, card: "card1", spin: true, view: "iso", look: /toon/.test(location.search) ? "toon" : "studio" }),
        part(0, pi, "roundbox", { size: [3.4, 0.08, 2.3], r: 0.04, mat: "pcb", label: "Board" }),
        part(0, pi, "roundbox", { at: [-0.35, 0.09, -0.05], size: [0.7, 0.1, 0.7], r: 0.03, mat: "alu", label: "Processor" }),
        part(0, pi, "box", { at: [0.6, 0.08, -0.15], size: [0.55, 0.07, 0.42], mat: "black", label: "RAM" }),
        part(0, pi, "box", { at: [-0.17, 0.09, -0.89], size: [2.7, 0.1, 0.27], mat: "black", label: "GPIO" }),
        part(0, pi, "box", { at: [-1.4, 0.2, -0.95], size: [0.05, 0.2, 0.05], mat: "gold", repeat: [20, [0.13, 0, 0]] }),
        part(0, pi, "box", { at: [-1.4, 0.2, -0.83], size: [0.05, 0.2, 0.05], mat: "gold", repeat: [20, [0.13, 0, 0]] }),
        part(0, pi, "roundbox", { at: [1.45, 0.11, 0.75], size: [0.3, 0.14, 0.36], r: 0.05, mat: "alu", label: "Power" }),
        say(1, "The connector has a little latch on top."),
        grp(1, pi, "conn", { at: [0.15, 0.04, 0.88], label: "22-pin connector" }),
        part(1, pi, "box", { parent: "conn", size: [0.95, 0.12, 0.2], mat: "black" }),
        part(1, pi, "box", { id: "latch", parent: "conn", at: [0, 0.085, 0.02], size: [0.97, 0.04, 0.13], color: "brown", mat: "plastic" }),
        say(2, "Gently lift the latch first."),
        mo(2, pi, "rotate", { part: "latch", axis: "x", deg: -80, pivot: [0, 0.085, -0.045], secs: 0.9 }),
        mo(2, pi, "glow", { part: "latch" }),
        say(3, "Then the ribbon slides down into the slot."),
        grp(3, pi, "cam", { at: [0, 0.45, 0], label: "Camera" }),
        part(3, pi, "ribbon", { parent: "cam", points: [[0.15, 0.1, 0.88], [0.15, 0.55, 0.9], [0.15, 0.95, 1.55], [0.15, 1.05, 2.0]], size: [0.8, 0.02] }),
        part(3, pi, "roundbox", { parent: "cam", at: [0.15, 1.5, 2.05], size: [0.95, 0.95, 0.05], r: 0.02, mat: "pcb" }),
        part(3, pi, "cylinder", { parent: "cam", at: [0.15, 1.55, 2.14], size: [0.36, 0.14], axis: "z", mat: "black" }),
        part(3, pi, "cylinder", { parent: "cam", at: [0.15, 1.55, 2.22], size: [0.2, 0.03], axis: "z", mat: "glass" }),
        mo(3, pi, "move", { part: "cam", to: [0, 0, 0], secs: 1.2 }),
        say(4, "And here's how an F-35B hovers."),
        op(4, { t: "scene3d", id: jet, float: true, side: "right", spin: true, view: "iso", look: /toon/.test(location.search) ? "toon" : "studio" }),
        grp(4, jet, "fan", { at: [-2.3, 0, 0], label: "Lift fan" }),
        part(4, jet, "tube", { parent: "fan", size: [1.5, 0.42], inner: 1.32, mat: "alu" }),
        part(4, jet, "cylinder", { parent: "fan", size: [0.34, 0.3], mat: "steel" }),
        part(4, jet, "box", { id: "blades", parent: "fan", at: [0, 0, 0.4], size: [0.1, 0.025, 0.56], rotate: [28, 0, 0], mat: "titanium", around: 14 }),
        say(5, "The engine turns it through a long drive shaft."),
        part(5, jet, "cylinder", { at: [-1.15, 0, 0], size: [0.13, 1.7], axis: "x", mat: "chrome", label: "Drive shaft" }),
        grp(5, jet, "engine", { at: [0.9, 0, 0], label: "Engine" }),
        part(5, jet, "lathe", { parent: "engine", profile: [[0.42, -1.45], [0.58, -1.2], [0.62, -0.4], [0.6, 0.6], [0.46, 1.3]], axis: "x", mat: "titanium" }),
        part(5, jet, "torus", { parent: "engine", at: [-1.45, 0, 0], size: [0.86, 0.09], axis: "x", mat: "chrome" }),
        part(5, jet, "gear", { parent: "engine", at: [-1.3, 0, 0], size: [0.78, 0.05], teeth: 28, axis: "x", mat: "steel" }),
        say(6, "The nozzle swivels down, so both push air down."),
        part(6, jet, "pipe", { id: "nozzle", points: [[2.15, 0, 0], [2.7, 0, 0], [3.05, -0.35, 0], [3.1, -0.9, 0]], size: [0.72], mat: "titanium", label: "Swivel nozzle" }),
        part(6, jet, "pipe", { points: [[0.6, 0, 0.5], [0.6, 0, 1.3], [0.6, -0.35, 1.5]], size: [0.14], mat: "steel", mirror: ["z"], label: "Roll posts" }),
        op(6, { t: "link", scene: jet, id: "air1", from: [-2.3, -0.4, 0], to: [-2.3, -1.6, 0], color: "sky", label: "Air down" }),
        op(6, { t: "link", scene: jet, id: "air2", from: [3.1, -1.2, 0], to: [3.1, -2.2, 0], color: "sky" }),
        mo(6, jet, "spin", { part: "blades", axis: "y", speed: 1.5 }),
        mo(6, jet, "glow", { part: "nozzle" }),
        op(6, { t: "pills", items: ["Explode the engine", "How fast does the fan spin?"] }),
        { type: "turn_end", turn: 1, stats: {} },
      ];
      evs.splice(0, evs.length, ...show);
    }
    if (FAST) {
      evs.forEach(handle);
      const n = evs.filter((e) => e.type === "say").length;
      for (let i = 0; i < n; i++) startLine(i);
      turn.drawing.then(() => { for (let i = 0; i < n; i++) endLine(i); });
    } else {
      let k = 0;
      const tick = () => { if (k < evs.length) { handle(evs[k++]); setTimeout(tick, 70); } };
      tick();
      // No voice in previews: start lines on a timer.
      const n = evs.filter((e) => e.type === "say").length, gap = /slow/.test(location.search) ? 3200 : 1700;
      for (let i = 0; i < n; i++) setTimeout(() => { if (i) endLine(i - 1); startLine(i); }, 300 + gap * i);
      setTimeout(() => endLine(n - 1), 300 + gap * n);
    }
  }
})();
