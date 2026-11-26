// Kite UI sounds. Every sound is synthesized here with WebAudio. There are no audio files.
// Each one-shot has 2–3 variants, pre-rendered once into AudioBuffers with an
// OfflineAudioContext. Playback picks a variant (never the same one twice in a row), adds a
// little pitch and level jitter, and keeps a minimum gap so bursts don't stack. Pen strokes
// play a looped scratch texture whose level and pitch follow the stroke's real speed.
// Levels sit well under the voice.
//
// API (all no-ops when UI sounds are off or in fast-forward previews):
//   sfx(name, { delay ms, gain, dur ms (sustained sounds) })
//   sfxStroke(pathEl | null, durMs, { delay, kind: "felt"|"pencil"|"writing", length px, easing })
//   sfxPen("start"|"move"|"stop", speedPxPerSec, kind)   live pen texture (one voice)
//   sfxSettings({ ui_sounds, ui_sound_volume, draw_sound: "soft"|"marker"|"off" })
(() => {
  "use strict";
  const SR = 48000;
  const OAC = window.OfflineAudioContext || window.webkitOfflineAudioContext;
  const AC = window.AudioContext || window.webkitAudioContext;
  const FAST = !!window.__RA_FAST__;
  const TAURI = window.__TAURI__;
  const log = (msg) => { try { TAURI && TAURI.core.invoke("overlay_log", { msg: `sounds: ${msg}` }); } catch (_) {} };
  const db = (d) => Math.pow(10, d / 20);
  const clamp = (v, a, b) => Math.min(b, Math.max(a, v));
  const cfg = { on: true, volume: 0.7, draw: "off" };
  // Slider 0–1 → master gain. Squared for an even feel; 0.7 ≈ −3 dB, 1.0 = +3 dB.
  const masterGain = () => cfg.volume * cfg.volume * 1.41;

  function rng(seed) { let s = (seed >>> 0) || 1; return () => { s = (Math.imul(s, 1664525) + 1013904223) >>> 0; return s / 4294967296; }; }

  // ---------- synthesis kit (runs inside an OfflineAudioContext) ----------
  // Raised-cosine (Hann-like) envelope: attack a, decay d (seconds).
  function hannEnv(param, t0, a, d, peak) {
    const n = 128, cur = new Float32Array(n), T = a + d;
    for (let i = 0; i < n; i++) {
      const t = (i / (n - 1)) * T;
      cur[i] = peak * (t < a ? 0.5 - 0.5 * Math.cos((Math.PI * t) / a) : 0.5 + 0.5 * Math.cos((Math.PI * (t - a)) / d));
    }
    param.value = 0;
    param.setValueCurveAtTime(cur, t0, T);
    return t0 + T;
  }
  // Linear attack, optional hold, exponential tail (time constant tau).
  function decayEnv(param, t0, a, tau, peak, hold) {
    param.setValueAtTime(0, t0);
    param.linearRampToValueAtTime(peak, t0 + a);
    if (hold) param.setValueAtTime(peak, t0 + a + hold);
    param.setTargetAtTime(0, t0 + a + (hold || 0), tau);
    return t0 + a + (hold || 0) + tau * 9;
  }
  function envelope(g, o) {
    return o.hann ? hannEnv(g.gain, o.t || 0, o.hann[0], o.hann[1], o.gain ?? 1)
      : decayEnv(g.gain, o.t || 0, o.a ?? 0.003, o.tau ?? 0.05, o.gain ?? 1, o.hold);
  }
  function filterChain(c, node, filters, t) {
    for (const f of filters || []) {
      const b = c.createBiquadFilter();
      b.type = f.type;
      b.frequency.setValueAtTime(f.f, t);
      if (f.f1) b.frequency.exponentialRampToValueAtTime(f.f1, t + (f.glide || 0.1));
      if (f.Q != null) b.Q.value = f.Q;
      if (f.gain != null) b.gain.value = f.gain;
      node.connect(b); node = b;
    }
    return node;
  }
  // A tone: { type, f, f1, glide (s), lin, t, a, tau, hold | hann:[a,d], gain, filters }
  function tone(c, out, o) {
    const t = o.t || 0, osc = c.createOscillator();
    osc.type = o.type || "sine";
    if (o.freqCurve) osc.frequency.value = o.f; // a curve may not overlap another event
    else osc.frequency.setValueAtTime(o.f, t);
    if (o.f1) {
      if (o.lin) osc.frequency.linearRampToValueAtTime(o.f1, t + o.glide);
      else osc.frequency.exponentialRampToValueAtTime(o.f1, t + o.glide);
    }
    if (o.freqCurve) osc.frequency.setValueCurveAtTime(o.freqCurve, t, o.freqCurveDur);
    const g = c.createGain();
    const end = envelope(g, o);
    filterChain(c, osc, o.filters, t).connect(g);
    g.connect(out);
    osc.start(t); osc.stop(end + 0.01);
  }
  function noiseBuffer(c, sec, R, pink) {
    const n = Math.ceil(sec * SR), buf = c.createBuffer(1, n, SR), d = buf.getChannelData(0);
    let b0 = 0, b1 = 0, b2 = 0;
    for (let i = 0; i < n; i++) {
      const w = R() * 2 - 1;
      if (!pink) { d[i] = w; continue; }
      b0 = 0.99765 * b0 + w * 0.099046; b1 = 0.963 * b1 + w * 0.2965164; b2 = 0.57 * b2 + w * 1.0526913;
      d[i] = (b0 + b1 + b2 + w * 0.1848) * 0.25;
    }
    return buf;
  }
  // A noise burst: { t, dur, pink, filters, a, tau, hold | hann, gain }
  function noise(c, out, R, o) {
    const t = o.t || 0, src = c.createBufferSource();
    src.buffer = noiseBuffer(c, (o.dur || 0.2) + 0.05, R, o.pink);
    const g = c.createGain();
    const end = envelope(g, o);
    filterChain(c, src, o.filters, t).connect(g);
    g.connect(out);
    src.start(t); src.stop(Math.min(end, t + (o.dur || 0.2)) + 0.05);
  }
  const bp = (f, Q, f1, glide) => ({ type: "bandpass", f, Q, f1, glide });
  const hp = (f, Q) => ({ type: "highpass", f, Q: Q ?? 0.7 });
  const lp = (f, Q) => ({ type: "lowpass", f, Q: Q ?? 0.7 });
  const pick = (arr, v) => arr[v % arr.length];

  // ---------- pen textures (looped beds) ----------
  // Measured strokes are short friction bursts: <5 ms attack, 20–30 ms decay, centroid 6–7 kHz
  // on screen, 4.6–6 kHz inside a card. The bed is those grains over a faint friction floor.
  const BEDS = {
    felt: { rate: 8, gmin: 0.025, gmax: 0.042, floor: 0.1, hp: 2800, pk: 6500, pkG: 6, lp: 9000, squeak: 720 },
    pencil: { rate: 11, gmin: 0.018, gmax: 0.032, floor: 0.08, hp: 2400, pk: 5200, pkG: 4, lp: 7500 },
    writing: { rate: 13, gmin: 0.015, gmax: 0.028, floor: 0.07, hp: 2800, pk: 6000, pkG: 4, lp: 8500 },
    soft: { soft: true },
  };
  // Soft brush on paper: a smooth, low hush (no grains, no squeak, nothing above ~2.5 kHz),
  // with a slow wobble like a moving hand. The default pen sound.
  function makeSoftBed(c, out, R) {
    const len = 3 * SR, buf = c.createBuffer(1, len, SR), d = buf.getChannelData(0);
    let w = 0.8, wt = 0.8, b0 = 0, b1 = 0, b2 = 0;
    for (let i = 0; i < len; i++) {
      if (i % 2400 === 0) wt = 0.6 + 0.4 * R(); // new wobble target every 50 ms
      w += (wt - w) * 0.0006;
      const x = R() * 2 - 1; // pink-ish noise (Paul Kellet, light)
      b0 = 0.99765 * b0 + x * 0.099; b1 = 0.963 * b1 + x * 0.2965; b2 = 0.57 * b2 + x * 1.0526;
      const fade = Math.min(1, i / 2400, (len - i) / 2400);
      d[i] = (b0 + b1 + b2 + x * 0.1848) * 0.25 * w * (0.25 + 0.75 * fade);
    }
    const src = c.createBufferSource(); src.buffer = buf; src.loop = true;
    filterChain(c, src, [hp(260), { type: "peaking", f: 1100, Q: 0.8, gain: 3 }, lp(2300, 0.5), lp(3200, 0.5)], 0).connect(out);
    src.start(0);
  }
  function makeBed(c, out, R, P) {
    if (P.soft) return makeSoftBed(c, out, R);
    const len = 3 * SR, buf = c.createBuffer(1, len, SR), d = buf.getChannelData(0);
    const env = new Float32Array(len).fill(P.floor);
    let t = 0.03 + R() * 0.08;
    while (t < 2.93) {
      const n = ((P.gmin + R() * (P.gmax - P.gmin)) * SR) | 0, at = (0.003 * SR) | 0, amp = 0.4 + 0.6 * R(), i0 = (t * SR) | 0;
      for (let k = 0; k < n && i0 + k < len; k++) {
        const e = (k < at ? k / at : Math.exp(-(k - at) / (n * 0.3))) * amp;
        if (e > env[i0 + k]) env[i0 + k] = e;
      }
      t += (1 / P.rate) * (0.45 + R() * 1.1);
    }
    for (let i = 0; i < len; i++) d[i] = (R() * 2 - 1) * env[i];
    const src = c.createBufferSource(); src.buffer = buf;
    filterChain(c, src, [hp(P.hp), { type: "peaking", f: P.pk, Q: 1, gain: P.pkG }, lp(P.lp)], 0).connect(out);
    if (P.squeak) { const g = c.createGain(); g.gain.value = db(4); filterChain(c, src, [bp(P.squeak, 6)], 0).connect(g); g.connect(out); }
    src.start(0);
  }

  // ---------- the sound bank ----------
  // peak: dBFS the variant is normalised to (before the master gain). len: render seconds.
  // gap: minimum ms between plays; defer: how long a too-early play may wait instead of dropping.
  const DEFS = {
    // S1, key press: falling sine chirp 430→355 Hz, ~120 ms, soft Hann-like envelope, dry.
    keyDown: { peak: -11, len: 0.2, n: 3, gap: 80, jitter: 0.015, make(c, o, v) {
      const f = pick([430, 441, 452], v);
      tone(c, o, { f, f1: f * 0.826, glide: 0.118, hann: [0.015, 0.105] });
      tone(c, o, { f: f * 2, f1: f * 2 * 0.826, glide: 0.118, hann: [0.015, 0.09], gain: db(-26) });
    } },
    // S2, key release: rising sine chirp 264→560 Hz, ~123 ms, symmetric Hann-like.
    keyUp: { peak: -11, len: 0.2, n: 3, gap: 80, jitter: 0.015, make(c, o, v) {
      const [f, f1] = pick([[264, 560], [258, 538], [270, 505]], v);
      tone(c, o, { f, f1, glide: 0.123, hann: [0.04, 0.083] });
      tone(c, o, { f: f * 2, f1: f1 * 2, glide: 0.123, hann: [0.04, 0.07], gain: db(-28) });
    } },
    // S4, card lands: woody pop/thud, 55–70 ms, body 300–540 Hz with a slight fall, 250 Hz thump.
    card: { peak: -13, len: 0.25, n: 3, gap: 120, make(c, o, v, R) {
      const f = pick([540, 320, 430], v);
      tone(c, o, { f, f1: f * 0.8, glide: 0.04, a: 0.006, tau: 0.012 });
      tone(c, o, { f: 250, f1: 200, glide: 0.03, a: 0.004, tau: 0.01, gain: db(-9) });
      tone(c, o, { f: f * 2.6, a: 0.002, tau: 0.008, gain: db(-5) });
      noise(c, o, R, { dur: 0.04, filters: [bp(1800, 0.8)], a: 0.001, tau: 0.009, gain: db(5) });
    } },
    // Highlighter swipe: felt squeak, noise around 3.5 kHz plus a wandering ~1.05 kHz tone.
    // Rendered as a sustained texture; playback shapes it to the swipe's length.
    highlight: { peak: -21, len: 1.5, n: 3, gap: 90, sustain: true, make(c, o, v, R) {
      const fc = pick([3500, 3100, 3900], v), ft = pick([1050, 980, 1120], v);
      const len = 1.5, n = len * SR, buf = c.createBuffer(1, n, SR), d = buf.getChannelData(0);
      let w = 0.8;
      for (let i = 0; i < n; i++) {
        if (i % 480 === 0) w = clamp(w + (R() - 0.5) * 0.25, 0.55, 1);
        d[i] = (R() * 2 - 1) * w * Math.min(1, i / 480, (n - i) / 480);
      }
      const src = c.createBufferSource(); src.buffer = buf;
      filterChain(c, src, [bp(fc, 1.2)], 0).connect(o); src.start(0);
      const fq = new Float32Array(40); let x = ft;
      for (let i = 0; i < 40; i++) { x = clamp(x + (R() - 0.5) * 12, ft - 20, ft + 20); fq[i] = x; }
      tone(c, o, { f: ft, freqCurve: fq, freqCurveDur: len - 0.02, a: 0.01, hold: len - 0.06, tau: 0.01, gain: db(-12) });
    } },
    // Soft-pen versions of the highlighter swipe and arrowhead flick (no squeak, low band).
    highlightSoft: { peak: -25, len: 1.5, n: 3, gap: 90, sustain: true, make(c, o, v, R) {
      noise(c, o, R, { dur: 1.48, filters: [bp(pick([1300, 1150, 1450], v), 0.7), lp(2600)], a: 0.02, hold: 1.4, tau: 0.02 });
    } },
    flickSoft: { peak: -25, len: 0.22, n: 3, gap: 80, make(c, o, v, R) {
      const [f, f1] = pick([[1400, 2300], [1550, 2500], [1300, 2150]], v);
      noise(c, o, R, { dur: 0.18, filters: [bp(f, 1, f1, 0.07), lp(3000)], a: 0.03, tau: 0.03 });
    } },
    // Arrowhead flick: a quick high noise swish whose band rises.
    flick: { peak: -19, len: 0.22, n: 3, gap: 80, make(c, o, v, R) {
      const [f, f1] = pick([[4500, 7000], [5000, 7600], [4200, 6600]], v);
      noise(c, o, R, { dur: 0.2, filters: [bp(f, 1.3, f1, 0.07)], a: 0.035, tau: 0.022 });
    } },
    // S5, target ping: two partials, 861 + 1248 Hz (ratio 1.45), sharp attack, ~150 ms ring.
    ping: { peak: -15, len: 0.5, n: 3, gap: 140, defer: 300, jitter: 0.01, make(c, o, v) {
      const f = pick([861, 838, 884], v);
      tone(c, o, { f, a: 0.002, tau: 0.036 });
      tone(c, o, { f: f * 1.4495, a: 0.002, tau: 0.03, gain: db(-2) });
    } },
    // S6, 3D part seats: a 20–25 ms mechanical tick, centroid ~2.5 kHz, 1.8–4 kHz spread.
    build: { peak: -16, len: 0.08, n: 3, gap: 100, defer: 1200, make(c, o, v, R) {
      const f = pick([2500, 2700, 2350], v);
      noise(c, o, R, { dur: 0.03, filters: [bp(f, 2.5)], a: 0.0005, tau: 0.0035 });
      tone(c, o, { type: "triangle", f: f * 0.97, a: 0.0005, tau: 0.0045, gain: db(-4) });
      tone(c, o, { f: 1100, a: 0.0008, tau: 0.004, gain: db(-14) });
      if (v === 1) noise(c, o, R, { t: 0.009, dur: 0.02, filters: [bp(f * 1.15, 3)], a: 0.0005, tau: 0.003, gain: db(-9) });
    } },
    // Photo drops into its frame: low 260–500 Hz body plus a short 2–5 kHz smack.
    photo: { peak: -16, len: 0.35, n: 3, gap: 120, make(c, o, v, R) {
      const f = pick([330, 280, 470], v);
      tone(c, o, { f, f1: f * 0.9, glide: 0.05, a: 0.003, tau: 0.04 });
      noise(c, o, R, { dur: 0.03, filters: [hp(2200), lp(5000)], a: 0.001, tau: 0.005, gain: db(-6) });
    } },
    // Pill / label / button: a soft up-blip f → 1.8f in 60 ms.
    pop: { peak: -18, len: 0.25, n: 3, gap: 45, defer: 400, make(c, o, v) {
      const f = pick([440, 490, 680], v);
      tone(c, o, { f, f1: f * 1.8, glide: 0.06, a: 0.004, tau: 0.025, filters: [lp(4000)] });
      tone(c, o, { f: f * 2, f1: f * 3.6, glide: 0.06, a: 0.004, tau: 0.02, gain: 0.15, filters: [lp(4000)] });
    } },
    // Sticky note pressed on: a tiny high tick, then a soft thump.
    sticky: { peak: -18, len: 0.3, n: 3, gap: 90, make(c, o, v, R) {
      noise(c, o, R, { dur: 0.02, filters: [hp(6000)], a: 0.001, tau: 0.004 });
      tone(c, o, { t: 0.06, f: pick([250, 220, 280], v), a: 0.003, tau: 0.02, gain: db(-3) });
    } },
    // Heard nothing: descending "uh-uh" plucks.
    nope: { peak: -16, len: 0.45, n: 3, gap: 300, make(c, o, v) {
      const notes = pick([[1195, 1030, 865], [930, 815], [1050, 900, 780]], v);
      notes.forEach((f, i) => tone(c, o, { type: "triangle", t: i * 0.07, f, a: 0.003, tau: 0.026, filters: [lp(2600)] }));
    } },
    // Answer finished: two soft bell-ish notes a fourth apart.
    done: { peak: -18, len: 0.9, n: 3, gap: 1500, make(c, o, v) {
      const [a, b] = pick([[587.3, 784], [523.25, 698.5], [659.3, 880]], v);
      [[a, 0, 0.07], [b, 0.095, 0.15]].forEach(([f, t, tau]) => {
        tone(c, o, { t, f, a: 0.004, tau });
        tone(c, o, { t, f: f * 2, a: 0.003, tau: tau * 0.6, gain: db(-20) });
        tone(c, o, { t, f: f * 3, a: 0.003, tau: tau * 0.4, gain: db(-30) });
      });
    } },
    // Background job launched: a soft upward lift, like a kite catching the wind (G4 → D5).
    agentLaunch: { peak: -18, len: 0.6, n: 3, gap: 600, make(c, o, v) {
      const k = pick([1, 1.0595, 0.9439], v);
      tone(c, o, { f: 392 * k, f1: 523.25 * k, glide: 0.09, a: 0.006, tau: 0.05, filters: [lp(3200)] });
      tone(c, o, { t: 0.08, f: 587.3 * k, a: 0.005, tau: 0.12 });
      tone(c, o, { t: 0.08, f: 1174.7 * k, a: 0.004, tau: 0.05, gain: db(-24) });
    } },
    // A job needs you: two gentle, even taps on one bell note (asks, doesn't alarm).
    agentNeedsYou: { peak: -16, len: 0.6, n: 3, gap: 900, defer: 400, make(c, o, v) {
      const f = pick([740, 698.5, 784], v);
      [0, 0.16].forEach((t) => {
        tone(c, o, { t, f, a: 0.003, tau: 0.06 });
        tone(c, o, { t, f: f * 2.01, a: 0.002, tau: 0.03, gain: db(-18) });
      });
    } },
    // A job finished: a warm rising major arpeggio (C5 E5 G5), softer and longer than "done".
    agentDone: { peak: -17, len: 1.3, n: 3, gap: 1500, make(c, o, v) {
      const k = pick([1, 0.8909, 1.1225], v);
      [[523.25, 0, 0.09], [659.3, 0.1, 0.1], [784, 0.2, 0.22]].forEach(([f, t, tau]) => {
        tone(c, o, { t, f: f * k, a: 0.005, tau });
        tone(c, o, { t, f: f * k * 2, a: 0.004, tau: tau * 0.5, gain: db(-22) });
        tone(c, o, { t, f: f * k * 3, a: 0.004, tau: tau * 0.3, gain: db(-32) });
      });
    } },
    // Talk mode on (rising) and off (falling).
    talkOn: { peak: -14, len: 0.7, n: 3, gap: 400, make(c, o, v) {
      const k = pick([1, 1.0595, 0.9439], v);
      tone(c, o, { f: 440 * k, f1: 460 * k, glide: 0.05, a: 0.004, tau: 0.05 });
      tone(c, o, { t: 0.07, f: 659.3 * k, a: 0.004, tau: 0.11 });
      tone(c, o, { t: 0.07, f: 1318.5 * k, a: 0.003, tau: 0.05, gain: db(-22) });
    } },
    talkOff: { peak: -15, len: 0.7, n: 3, gap: 400, make(c, o, v) {
      const k = pick([1, 1.0595, 0.9439], v);
      tone(c, o, { f: 659.3 * k, a: 0.004, tau: 0.05 });
      tone(c, o, { t: 0.07, f: 440 * k, f1: 425 * k, glide: 0.12, a: 0.004, tau: 0.11 });
    } },
    // Error: two low, muted notes falling a fourth.
    error: { peak: -14, len: 0.8, n: 2, gap: 800, make(c, o, v) {
      const k = pick([1, 0.9439], v);
      tone(c, o, { type: "triangle", f: 311 * k, a: 0.005, tau: 0.07, filters: [lp(1800)] });
      tone(c, o, { type: "triangle", t: 0.11, f: 233 * k, a: 0.005, tau: 0.12, filters: [lp(1600)] });
    } },
  };
  Object.keys(BEDS).forEach((k) => { DEFS["bed:" + k] = { peak: -17, len: 3, n: 2, bed: true, make(c, o, v, R) { makeBed(c, o, R, BEDS[k]); } }; });

  // ---------- rendering ----------
  function renderRaw(name, v) {
    const def = DEFS[name];
    const c = new OAC(1, Math.ceil(def.len * SR), SR);
    const out = c.createGain(); out.connect(c.destination);
    def.make(c, out, v, rng(0x9e3779b1 ^ (v * 7919 + name.length * 104729 + name.charCodeAt(0))));
    const p = c.startRendering();
    return (p && p.then) ? p : new Promise((res) => { c.oncomplete = (e) => res(e.renderedBuffer); });
  }
  function finish(def, buf) {
    const d = buf.getChannelData(0);
    let peak = 0;
    for (let i = 0; i < d.length; i++) { const a = Math.abs(d[i]); if (a > peak) peak = a; }
    if (!peak) return buf;
    const k = db(def.peak) / peak;
    let last = d.length - 1;
    if (!def.bed && !def.sustain) { while (last > 0 && Math.abs(d[last]) * k < 3e-5) last--; last = Math.min(d.length - 1, last + 240); }
    const fade = def.bed ? 0 : 240;
    for (let i = 0; i <= last; i++) d[i] *= k * (fade && i > last - fade ? (last - i) / fade : 1);
    if (last === d.length - 1) return buf;
    const out = new AudioBuffer({ length: last + 1, sampleRate: SR, numberOfChannels: 1 });
    out.copyToChannel(d.subarray(0, last + 1), 0);
    return out;
  }
  const banks = {};
  function bank(name) {
    if (!banks[name]) {
      const def = DEFS[name];
      banks[name] = Promise.all(Array.from({ length: def.n }, (_, v) => renderRaw(name, v).then((b) => finish(def, b))));
      banks[name].catch((e) => log(`render ${name} failed: ${e}`));
    }
    return banks[name];
  }

  // ---------- realtime playback ----------
  let ctx = null, master = null, idleTimer = 0, loggedState = false;
  const IDLE_MS = 20000; // suspend when quiet so the audio device can sleep
  function ensure() {
    if (!AC) return Promise.reject(new Error("no AudioContext"));
    if (!ctx) {
      try { ctx = new AC({ latencyHint: "interactive" }); } catch (_) { ctx = new AC(); }
      master = ctx.createGain(); master.gain.value = masterGain(); master.connect(ctx.destination);
      log(`context created state=${ctx.state} sr=${ctx.sampleRate}`);
    }
    clearTimeout(idleTimer);
    idleTimer = setTimeout(sleep, IDLE_MS);
    if (ctx.state === "running") return Promise.resolve(ctx);
    return ctx.resume().then(() => {
      if (!loggedState) { loggedState = true; log(`context resumed state=${ctx.state}`); }
      return ctx;
    });
  }
  function sleep() {
    if (!ctx || pen.src || activeBeds.size) { idleTimer = setTimeout(sleep, IDLE_MS); return; }
    if (ctx.state === "running") ctx.suspend().catch(() => {});
  }
  const whenFor = (c, at) => c.currentTime + Math.max(0, at - performance.now()) / 1000 + 0.005;
  const state = {};
  function pickVariant(st, n) {
    if (n <= 1) return 0;
    let v = Math.floor(Math.random() * (n - 1));
    if (v >= st.lastVar) v++;
    st.lastVar = v;
    return v;
  }

  function sfx(name, opts) {
    opts = opts || {};
    if (FAST || ((!cfg.on || cfg.quiet) && !opts.force)) return;
    if (name === "highlight" || name === "flick") {
      if (cfg.draw === "off") return;
      if (cfg.draw === "soft") name += "Soft";
    }
    const def = DEFS[name];
    if (!def || def.bed) return;
    const st = state[name] || (state[name] = { lastVar: -1, next: 0 });
    let at = performance.now() + (opts.delay || 0);
    if (at < st.next) {
      if (def.defer && st.next - at <= def.defer) at = st.next;
      else return;
    }
    st.next = at + (def.gap || 60);
    const v = pickVariant(st, def.n);
    Promise.all([bank(name), ensure()]).then(([bufs, c]) => {
      const when = whenFor(c, at);
      const src = c.createBufferSource();
      src.buffer = bufs[v];
      src.playbackRate.value = 1 + (Math.random() * 2 - 1) * (def.jitter ?? 0.03);
      const g = c.createGain();
      const lvl = (opts.gain ?? 1) * db((Math.random() * 2 - 1) * 1);
      src.connect(g); g.connect(master);
      if (def.sustain) {
        const dur = clamp((opts.dur || 350) / 1000, 0.12, 4);
        src.loop = dur > bufs[v].duration - 0.1;
        g.gain.setValueAtTime(0, when);
        g.gain.linearRampToValueAtTime(lvl, when + 0.015);
        g.gain.setTargetAtTime(lvl * 0.45, when + 0.015, dur / 2.5);
        g.gain.setTargetAtTime(0, when + dur, 0.03);
        src.start(when, Math.random() * 0.2);
        src.stop(when + dur + 0.25);
      } else {
        g.gain.value = lvl;
        src.start(when);
      }
    }).catch(() => {});
  }

  // CSS easing ("cubic-bezier(a,b,c,d)", a keyword, or [a,b,c,d]) → bezier control points.
  const EASES = { linear: [0, 0, 1, 1], ease: [0.25, 0.1, 0.25, 1], "ease-in": [0.42, 0, 1, 1], "ease-out": [0, 0, 0.58, 1], "ease-in-out": [0.42, 0, 0.58, 1] };
  function parseEase(e) {
    if (Array.isArray(e) && e.length === 4) return e;
    if (typeof e === "string") {
      if (EASES[e]) return EASES[e];
      const m = e.match(/cubic-bezier\(([^)]+)\)/);
      if (m) { const v = m[1].split(",").map(Number); if (v.length === 4 && v.every(isFinite)) return v; }
    }
    return STROKE_EASE;
  }
  // Cubic-bezier easing → progress samples at even times (for the pen speed curve).
  function easeSamples(e, n) {
    const [x1, y1, x2, y2] = parseEase(e);
    const bz = (a, b, u) => 3 * a * u * (1 - u) * (1 - u) + 3 * b * u * u * (1 - u) + u * u * u;
    const out = new Float32Array(n);
    for (let i = 0; i < n; i++) {
      const t = i / (n - 1);
      let lo = 0, hi = 1;
      for (let k = 0; k < 24; k++) { const m = (lo + hi) / 2; if (bz(x1, x2, m) < t) lo = m; else hi = m; }
      out[i] = bz(y1, y2, (lo + hi) / 2);
    }
    return out;
  }
  const STROKE_EASE = [0.4, 0.1, 0.3, 1]; // default pen easing (sketch.js EASE_PAPER)
  const activeBeds = new Set();
  const bedLevel = { felt: 1, pencil: 0.8, writing: 0.55, soft: 0.8 };
  // The pen texture to use for a stroke kind, given the "Drawing sound" setting.
  const bedFor = (kind) => (cfg.draw === "soft" ? "soft" : BEDS[kind] && kind !== "soft" ? kind : "felt");

  // Scratch texture for one drawn stroke, shaped by its real speed: starts, swells and stops with
  // the ink. Strokes under 220 ms (arrowheads) are left to their own one-shots.
  function sfxStroke(path, durMs, opts) {
    opts = opts || {};
    if (FAST || !cfg.on || !(durMs >= 220)) return;
    let len = opts.length || 0, kind = opts.kind;
    if (path) {
      try { if (!len) len = path.getTotalLength(); } catch (_) {}
      if (!kind) kind = path.closest && path.closest("#cards") ? "pencil" : "felt";
    }
    kind = BEDS[kind] ? kind : "felt";
    if (cfg.draw === "off" && !opts.force) return;
    const bed = bedFor(kind);
    if (path && len < 12) return;
    const at = performance.now() + (opts.delay || 0);
    Promise.all([bank("bed:" + bed), ensure()]).then(([bufs, c]) => {
      // Faint helper lines (card connectors) stay quiet. Checked here, after the caller has
      // styled the path it got back from strokePath.
      const op = path && parseFloat((path.style && path.style.opacity) || (path.getAttribute && path.getAttribute("opacity")));
      if (op && op < 0.7) return;
      const dur = durMs / 1000, when = whenFor(c, at), N = 48;
      // At most two textures overlapping in time (strokes are often scheduled ahead).
      const busy = [...activeBeds].filter((b) => b.t0 < when + dur && b.t1 > when).length;
      if (busy >= 2) return;
      const gainC = new Float32Array(N), rateC = new Float32Array(N);
      const prog = path || len ? easeSamples(opts.easing || STROKE_EASE, N) : null;
      for (let i = 0; i < N; i++) {
        let s;
        if (prog) {
          const a = prog[Math.max(0, i - 1)], b = prog[Math.min(N - 1, i + 1)];
          const speed = (len * (b - a)) / ((Math.min(N - 1, i + 1) - Math.max(0, i - 1)) / (N - 1) * dur);
          s = clamp(speed / 1400, 0, 1);
        } else s = 0.6; // handwriting: steady
        gainC[i] = Math.pow(s, 0.7) * bedLevel[kind] * (bed === "soft" ? 0.9 : 1);
        rateC[i] = 0.85 + 0.3 * s;
      }
      gainC[0] = 0; gainC[N - 1] = 0; // de-click both ends
      const src = c.createBufferSource(), g = c.createGain();
      src.buffer = bufs[Math.floor(Math.random() * bufs.length)];
      src.loop = true;
      g.gain.value = 0;
      g.gain.setValueCurveAtTime(gainC, when, dur);
      src.playbackRate.value = rateC[0];
      src.playbackRate.setValueCurveAtTime(rateC, when, dur);
      src.connect(g); g.connect(master);
      src.start(when, Math.random() * 2.5);
      src.stop(when + dur + 0.05);
      const rec = { src, t0: when, t1: when + dur };
      activeBeds.add(rec);
      src.onended = () => activeBeds.delete(rec);
    }).catch(() => {});
  }

  // Live pen texture driven by a speed you measure yourself (one voice).
  const pen = { src: null, g: null };
  function sfxPen(action, speed, kind) {
    if (FAST || !cfg.on || cfg.draw === "off") { if (pen.src) stopPen(); return; }
    if (action === "stop") return stopPen();
    const s = clamp((speed || 0) / 1400, 0, 1);
    const k = bedFor(BEDS[kind] ? kind : "felt");
    if (action === "start" && !pen.src) {
      pen.src = "pending";
      Promise.all([bank("bed:" + k), ensure()]).then(([bufs, c]) => {
        if (pen.src !== "pending") return;
        const src = c.createBufferSource(), g = c.createGain();
        src.buffer = bufs[0]; src.loop = true; g.gain.value = 0;
        src.connect(g); g.connect(master); src.start(0, Math.random() * 2.5);
        pen.src = src; pen.g = g; pen.kind = k;
        sfxPen("move", speed, k);
      }).catch(() => { pen.src = null; });
      return;
    }
    if (pen.src && pen.src !== "pending" && ctx) {
      const t = ctx.currentTime, target = Math.pow(s, 0.7) * bedLevel[pen.kind];
      pen.g.gain.setTargetAtTime(target, t, target > pen.g.gain.value ? 0.015 : 0.04);
      pen.src.playbackRate.setTargetAtTime(0.85 + 0.3 * s, t, 0.03);
    }
  }
  function stopPen() {
    const { src, g } = pen;
    pen.src = null; pen.g = null;
    if (!src || src === "pending" || !ctx) return;
    g.gain.setTargetAtTime(0, ctx.currentTime, 0.04);
    src.stop(ctx.currentTime + 0.25);
  }

  function sfxSettings(s) {
    if (!s) return;
    if ("ui_sounds" in s) cfg.on = s.ui_sounds !== false;
    if (s.ui_sound_volume != null && isFinite(+s.ui_sound_volume)) cfg.volume = clamp(+s.ui_sound_volume, 0, 1);
    if (typeof s.draw_sound === "string") cfg.draw = s.draw_sound;
    if (master && ctx) master.gain.setTargetAtTime(masterGain(), ctx.currentTime, 0.02);
    if (!cfg.on || cfg.draw === "off") { stopPen(); activeBeds.forEach((b) => { try { b.src.stop(); } catch (_) {} }); }
  }

  window.sfx = sfx;
  window.sfxStroke = sfxStroke;
  window.sfxPen = sfxPen;
  window.sfxSettings = sfxSettings;
  window.__sfx = { names: Object.keys(DEFS), defs: DEFS, render: (name, v) => renderRaw(name, v).then((b) => finish(DEFS[name], b)), bank, cfg };

  if (TAURI && !FAST) {
    try {
      TAURI.core.invoke("get_settings").then(sfxSettings).catch(() => {});
      TAURI.event.listen("ra", (e) => {
        const p = e.payload;
        if (p && p.type === "settings") sfxSettings(p.settings);
        // Quiet mode (on a call, sharing the screen, Focus): no UI sounds until it ends.
        if (p && p.type === "quiet") { cfg.quiet = !!p.on; if (cfg.quiet) { stopPen(); activeBeds.forEach((b) => { try { b.src.stop(); } catch (_) {} }); } }
      });
    } catch (_) {}
  }
  // Pre-render the bank shortly after load (well under 100 ms of work) so first plays are instant.
  if (OAC && !FAST) setTimeout(() => Object.keys(DEFS).forEach(bank), 400);
})();
