// Kite sketch kit: hand-drawn geometry, the pen-stroke animation, little line icons, pastel
// tones and the inline text markup used by whiteboard cards and screen marks.
// Pure helpers only (no app state); overlay.js decides what to draw and when.
(() => {
  "use strict";
  const SVGNS = "http://www.w3.org/2000/svg";
  const TAU = Math.PI * 2;

  function rng(seed) { let s = (seed >>> 0) || 1; return () => { s = (Math.imul(s, 1664525) + 1013904223) >>> 0; return s / 4294967296; }; }
  function hash(str) { str = String(str); let h = 2166136261; for (let i = 0; i < str.length; i++) { h ^= str.charCodeAt(i); h = Math.imul(h, 16777619); } return h >>> 0; }
  const jit = (r, a) => (r() - 0.5) * 2 * a;
  const f1 = (v) => v.toFixed(1);

  // Catmull-Rom through points → cubic Béziers.
  function smooth(pts, closed) {
    if (pts.length < 2) return "";
    let d = `M${f1(pts[0][0])},${f1(pts[0][1])}`;
    for (let i = 0; i < pts.length - 1; i++) {
      const p0 = pts[i - 1] || (closed ? pts[pts.length - 2] : pts[i]);
      const p1 = pts[i], p2 = pts[i + 1];
      const p3 = pts[i + 2] || (closed ? pts[1] : p2);
      d += ` C${f1(p1[0] + (p2[0] - p0[0]) / 6)},${f1(p1[1] + (p2[1] - p0[1]) / 6)} ${f1(p2[0] - (p3[0] - p1[0]) / 6)},${f1(p2[1] - (p3[1] - p1[1]) / 6)} ${f1(p2[0])},${f1(p2[1])}`;
    }
    return d;
  }

  // One continuous loop around a box, like a pen circling something: a superellipse (n = squareness;
  // 2 = ellipse, 3 = hugs a rectangle's corners, 7+ = rounded box) with a gentle two-sine wobble, a random
  // start, and an overshoot past the start that spirals out a little so the tail doesn't sit on the head.
  function loop(cx, cy, w, h, r, o) {
    o = o || {};
    const a = w / 2 + (o.padX === undefined ? 12 : o.padX), b = h / 2 + (o.padY === undefined ? 9 : o.padY);
    const n = o.n || 3, over = o.over === undefined ? 1.06 + r() * 0.04 : o.over, spiral = o.spiral === undefined ? 0.04 : o.spiral;
    const wob = o.wobble === undefined ? 1 : o.wobble;
    const N = Math.round(Math.min(72, Math.max(28, (a + b) / 6)));
    const start = (o.start === undefined ? -2.3 : o.start) + jit(r, 0.35), ph1 = r() * TAU, ph2 = r() * TAU, e = 2 / n;
    const pts = [];
    for (let i = 0; i <= N; i++) {
      const u = i / N, t = start + u * TAU * over, c = Math.cos(t), s = Math.sin(t);
      const k = 1 + wob * (0.016 * Math.sin(2 * t + ph1) + 0.011 * Math.sin(3 * t + ph2)) + u * spiral;
      pts.push([cx + Math.sign(c) * Math.pow(Math.abs(c), e) * a * k, cy + Math.sign(s) * Math.pow(Math.abs(s), e) * b * k]);
    }
    return smooth(pts, false);
  }
  // A hand-drawn rounded box (for token boxes, nodes): a square superellipse that closes with a tiny overrun.
  const box = (x, y, w, h, r, o) => loop(x + w / 2, y + h / 2, w, h, r, Object.assign({ n: 8, padX: 0, padY: 0, over: 1.025 + r() * 0.02, spiral: 0.012, wobble: 0.5, start: -2.6 }, o || {}));

  // A straight-ish stroke that bows once to one side (bend = fraction of length).
  function line(x1, y1, x2, y2, r, bend) {
    const dx = x2 - x1, dy = y2 - y1, len = Math.hypot(dx, dy) || 1, nx = -dy / len, ny = dx / len;
    const k = bend === undefined ? jit(r, Math.min(6, len * 0.03)) : bend * len;
    const mx = (x1 + x2) / 2 + nx * k, my = (y1 + y2) / 2 + ny * k;
    return { d: `M${f1(x1 + jit(r, 0.8))},${f1(y1 + jit(r, 0.8))} Q${f1(mx)},${f1(my)} ${f1(x2)},${f1(y2)}`, cx: mx, cy: my };
  }
  // Arrow = shaft + chevron head aligned with the shaft's end tangent. Two strokes, drawn in order.
  function arrow(x1, y1, x2, y2, r, o) {
    o = o || {};
    const sh = line(x1, y1, x2, y2, r, o.bend);
    const L = o.head || 14, spread = o.spread || 0.46;
    const a = Math.atan2(y2 - sh.cy, x2 - sh.cx);
    const p = (da) => [x2 - Math.cos(a + da) * L, y2 - Math.sin(a + da) * L];
    const h1 = p(spread + jit(r, 0.06)), h2 = p(-spread + jit(r, 0.06));
    return { shaft: sh.d, head: `M${f1(h1[0])},${f1(h1[1])} L${f1(x2)},${f1(y2)} L${f1(h2[0])},${f1(h2[1])}` };
  }
  function tick(x, y, s, r) { // centered on (x, y), size s
    return `M${f1(x - s * 0.45)},${f1(y + jit(r, 1))} Q${f1(x - s * 0.25)},${f1(y + s * 0.15)} ${f1(x - s * 0.1)},${f1(y + s * 0.38)} Q${f1(x + s * 0.12)},${f1(y - s * 0.1)} ${f1(x + s * 0.5)},${f1(y - s * 0.45 + jit(r, 1))}`;
  }
  function cross(x, y, s, r) {
    const q = s * 0.42;
    return [line(x - q, y - q, x + q, y + q, r, 0.04).d, line(x + q, y - q, x - q, y + q, r, -0.04).d];
  }
  // Highlighter swipe: a slightly bowed quadrilateral (top bows up, bottom bows down).
  function swipe(x, y, w, h, r) {
    const x2 = x + w, y2 = y + h, m = x + w / 2;
    return `M${f1(x + jit(r, 1.5))},${f1(y + 1)} Q${f1(m)},${f1(y - 3)} ${f1(x2 + jit(r, 2))},${f1(y + jit(r, 1))} L${f1(x2 + jit(r, 2))},${f1(y2 + jit(r, 1))} Q${f1(m)},${f1(y2 + 2.5)} ${f1(x + jit(r, 1.5))},${f1(y2 - 1)} Z`;
  }

  // ---- the pen ----
  const EASE_SCREEN = "cubic-bezier(.35,.2,.55,.95)", EASE_PAPER = "cubic-bezier(.4,.1,.3,1)", EASE_ERASE = "cubic-bezier(.455,.03,.515,.955)";
  function el(tag, attrs, parent) {
    const e = document.createElementNS(SVGNS, tag);
    for (const k in attrs || {}) e.setAttribute(k, attrs[k]);
    if (parent) parent.appendChild(e);
    return e;
  }
  function svg(w, h, cls, parent) {
    const s = el("svg", { width: w, height: h, viewBox: `0 0 ${w} ${h}` }, parent);
    if (cls) s.setAttribute("class", cls);
    s.style.overflow = "visible";
    return s;
  }
  // Stroke a path on with the pen. Returns the path element.
  function pen(parent, d, o) {
    o = o || {};
    const p = el("path", { d, fill: "none", stroke: o.color || "#2c3437", "stroke-width": o.width || 2.2, "stroke-linecap": "round", "stroke-linejoin": "round", pathLength: 1 }, parent);
    if (o.opacity !== undefined) p.setAttribute("opacity", o.opacity);
    p.style.strokeDasharray = "1 1";
    p.style.strokeDashoffset = "1";
    const a = p.animate([{ strokeDashoffset: 1 }, { strokeDashoffset: 0 }], { duration: Math.max(1, o.dur || 400), delay: o.delay || 0, easing: o.easing || EASE_PAPER, fill: "forwards" });
    if (o.fast) a.finish();
    else if (window.sfxStroke) window.sfxStroke(p, o.dur || 400, { delay: o.delay, easing: o.easing || EASE_PAPER }); // pen scratch (sounds.js)
    return p;
  }
  // A fill that washes in after its outline starts (+180 ms by default).
  function wash(parent, d, color, o) {
    o = o || {};
    const p = el("path", { d, fill: color, stroke: "none" }, parent);
    p.style.opacity = 0;
    const a = p.animate([{ opacity: 0 }, { opacity: o.opacity || 1 }], { duration: o.dur || 350, delay: o.delay || 0, easing: "ease-out", fill: "forwards" });
    if (o.fast) a.finish();
    return p;
  }
  // Erase: run the pen backwards on strokes, fade everything else. Resolves when done.
  function unpen(node, delay, dur) {
    dur = dur || 400;
    const anims = [];
    const paths = node.tagName && node.tagName.toLowerCase() === "path" ? [node] : [...node.querySelectorAll("path,rect,ellipse,circle,text")];
    paths.forEach((p) => {
      const stroked = p.getAttribute("fill") === "none" && p.getAttribute("pathLength");
      if (stroked) {
        const cur = parseFloat(getComputedStyle(p).strokeDashoffset) || 0;
        p.getAnimations().forEach((a) => a.cancel());
        anims.push(p.animate([{ strokeDashoffset: cur }, { strokeDashoffset: 1 }], { duration: dur, delay, easing: EASE_ERASE, fill: "forwards" }));
      } else {
        anims.push(p.animate([{ opacity: getComputedStyle(p).opacity }, { opacity: 0 }], { duration: dur * 0.8, delay, easing: "ease-out", fill: "forwards" }));
      }
    });
    return Promise.all(anims.map((a) => a.finished.catch(() => {})));
  }

  // ---- pastel tones for boxes on paper: stroke + fill ----
  const TONES = {
    blue: ["#4f8fd6", "#e6f0fa"], pink: ["#df7a8a", "#fbe9ec"], red: ["#dd5b57", "#fde8e5"], green: ["#3d9f68", "#e3f4e9"],
    purple: ["#8466c8", "#eee9fa"], orange: ["#e3922c", "#fdf0dc"], gold: ["#cf9f22", "#fcf2cf"], teal: ["#2a9a8c", "#ddf2ef"],
    gray: ["#8a8f96", "#f0f0ec"], ink: ["#2c3437", "#f1f0eb"],
  };
  const tone = (name) => TONES[name] || TONES.blue;

  // ---- small line icons (24×24, our own drawings; each string is one pen stroke) ----
  const C = (cx, cy, r) => `M${cx - r},${cy} a${r},${r} 0 1,0 ${2 * r},0 a${r},${r} 0 1,0 ${-2 * r},0`;
  const ICONS = {
    question: ["M8.6 8.8a3.5 3.5 0 1 1 4.9 3.3c-1 .5-1.5 1.2-1.5 2.4v.6", "M12 18.6v.2"],
    check: ["M5 12.6l4.4 4.4L19.2 7"],
    cross: ["M6.5 6.5l11 11", "M17.5 6.5l-11 11"],
    compare: ["M12 4v15.5", "M7 20h10", "M4.5 7.5h15", "M4.5 7.5L2 13.5h5z", "M19.5 7.5L17 13.5h5z"],
    adjust: ["M4 7.5h16", "M4 16.5h16", "M9 4.5v6", "M15 13.5v6"],
    gear: [C(12, 12, 3.2), "M12 3.5v2.6", "M12 17.9v2.6", "M3.5 12h2.6", "M17.9 12h2.6", "M6 6l1.8 1.8", "M16.2 16.2L18 18", "M18 6l-1.8 1.8", "M7.8 16.2L6 18", C(12, 12, 6.4)],
    loop: ["M19.2 12a7.2 7.2 0 1 1-2.1-5.1", "M19.4 3.8v4h-4"],
    doc: ["M7 3h7l4 4v14H7z", "M14 3v4h4", "M9.6 12h6", "M9.6 15.6h6"],
    docs: ["M5 6.5h10.5v14H5z", "M8.5 3.5H19v14", "M7.8 11h5", "M7.8 14.5h5"],
    net: [C(5, 6.5, 2), C(5, 17.5, 2), C(12, 12, 2.2), C(19, 6.5, 2), C(19, 17.5, 2), "M6.8 7.4l3.3 3.3", "M6.8 16.6l3.3-3.3", "M13.9 10.7l3.3-3.3", "M13.9 13.3l3.3 3.3"],
    brain: ["M12 5.2c-1-1.6-3.6-1.8-4.8-.2-1.8-.2-3.1 1.5-2.6 3.2-1.6 1-1.6 3.4 0 4.4-.5 1.9 1 3.6 2.8 3.4.8 1.8 3.3 2.1 4.6.6z", "M12 5.2c1-1.6 3.6-1.8 4.8-.2 1.8-.2 3.1 1.5 2.6 3.2 1.6 1 1.6 3.4 0 4.4.5 1.9-1 3.6-2.8 3.4-.8 1.8-3.3 2.1-4.6.6z", "M12 5.2v11.4"],
    bolt: ["M13.2 2.8L5.8 13h5.4l-1.2 8.2L17.4 11h-5.3z"],
    search: [C(10.5, 10.5, 5.6), "M14.6 14.6l5.4 5.4"],
    chat: ["M4 5.5h16v10.5h-9.5l-4.5 4v-4H4z"],
    user: [C(12, 8, 3.6), "M5 20.2c.9-3.9 3.8-5.6 7-5.6s6.1 1.7 7 5.6"],
    db: ["M5 6c0-1.7 3.1-3 7-3s7 1.3 7 3-3.1 3-7 3-7-1.3-7-3z", "M5 6v12c0 1.7 3.1 3 7 3s7-1.3 7-3V6", "M5 12c0 1.7 3.1 3 7 3s7-1.3 7-3"],
    cloud: ["M7.2 18.5h9.9a4 4 0 0 0 .6-8 5.6 5.6 0 0 0-10.8 1.4 3.4 3.4 0 0 0 .3 6.6z"],
    lock: ["M6 11h12v9.5H6z", "M8.6 11V8.2a3.4 3.4 0 0 1 6.8 0V11"],
    code: ["M8 7l-5 5 5 5", "M16 7l5 5-5 5", "M13.6 5l-3.2 14"],
    chart: ["M4 20.5h16.5", "M7 20.5v-6", "M12 20.5V8", "M17 20.5v-10"],
    key: [C(7.5, 12, 3.6), "M11.1 12h9.4", "M17.4 12v3.2", "M20.4 12v2.4"],
    eye: ["M2.5 12s3.5-6 9.5-6 9.5 6 9.5 6-3.5 6-9.5 6-9.5-6-9.5-6z", C(12, 12, 2.6)],
    star: ["M12 3.3l2.6 5.4 5.9.8-4.3 4.1 1 5.8-5.2-2.8-5.2 2.8 1-5.8-4.3-4.1 5.9-.8z"],
    clock: [C(12, 12, 8.5), "M12 7.3V12l3.2 2"],
    idea: ["M12 3a6 6 0 0 0-3.6 10.8c.7.6 1.1 1.3 1.1 2.2h5c0-.9.4-1.6 1.1-2.2A6 6 0 0 0 12 3z", "M9.4 18.6h5.2", "M10.4 21.2h3.2"],
    globe: [C(12, 12, 8.6), "M3.4 12h17.2", "M12 3.4c2.6 2.6 2.6 14.6 0 17.2", "M12 3.4c-2.6 2.6-2.6 14.6 0 17.2"],
    chip: ["M7 7h10v10H7z", "M10.2 10.2h3.6v3.6h-3.6z", "M10 3.5V7", "M14 3.5V7", "M10 17v3.5", "M14 17v3.5", "M3.5 10H7", "M3.5 14H7", "M17 10h3.5", "M17 14h3.5"],
    warn: ["M12 3.5L2.8 19.8h18.4z", "M12 9.5v5", "M12 17.2v.2"],
    heart: ["M12 19.6S3.8 14.8 3.8 9.1A4.3 4.3 0 0 1 12 7.3a4.3 4.3 0 0 1 8.2 1.8c0 5.7-8.2 10.5-8.2 10.5z"],
    target: [C(12, 12, 8.4), C(12, 12, 4.6), C(12, 12, 1)],
    money: ["M3.5 7h17v10h-17z", C(12, 12, 2.6), "M6.5 9.8v4.4", "M17.5 9.8v4.4"],
    send: ["M3.5 11.5L20.5 4l-7.5 17-2.4-7.1z", "M10.6 13.9L20.5 4"],
    home: ["M4 11l8-7 8 7", "M6.5 9v11h11V9"],
    photo: ["M3.5 5.5h17v13h-17z", "M3.5 16l5-5 4 4 2.5-2.5 5.5 5.5", C(15.5, 9, 1.4)],
  };
  // Draw an icon at (x, y) (top-left) scaled to size s. Strokes follow one another over dur.
  function icon(parent, name, x, y, s, o) {
    o = o || {};
    const strokes = ICONS[name];
    if (!strokes) return null;
    const g = el("g", { transform: `translate(${f1(x)},${f1(y)}) scale(${(s / 24).toFixed(3)})` }, parent);
    const per = (o.dur || 500) / strokes.length;
    strokes.forEach((d, i) => pen(g, d, { color: o.color, width: (o.width || 2) * (24 / s), dur: per * 1.2, delay: (o.delay || 0) + per * i, fast: o.fast }));
    return g;
  }

  // ---- inline markup for card text: **bold** ==highlight== __underline__ ~~strike~~ ----
  function markup(s) {
    const out = [], re = /(\*\*|==|__|~~)(.+?)\1/g;
    const kinds = { "**": "b", "==": "hl", "__": "u", "~~": "s" };
    let last = 0, m;
    s = String(s || "");
    while ((m = re.exec(s))) {
      if (m.index > last) out.push({ text: s.slice(last, m.index), k: null });
      out.push({ text: m[2], k: kinds[m[1]] });
      last = re.lastIndex;
    }
    if (last < s.length) out.push({ text: s.slice(last), k: null });
    return out;
  }

  window.KiteSketch = { SVGNS, rng, hash, jit, smooth, loop, box, line, arrow, tick, cross, swipe, el, svg, pen, wash, unpen,
    tone, TONES, ICONS, icon, markup, EASE_SCREEN, EASE_PAPER, EASE_ERASE };
})();
