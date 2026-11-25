// Kite drawing vocabulary. Runs inside a sandboxed QuickJS context with no I/O.
// Every call records an op; the host drains them after each statement and renders them
// (screen coordinates are screenshot pixels; cards lay their contents out automatically).
"use strict";
var __ops = [];
var __line = -1;
var __ids = { card: 0, photo: 0, mark: 0 };
var __MAX_OPS = 2000;

function __num(v, d) { v = Number(v); return isFinite(v) ? v : (d === undefined ? 0 : d); }
function __str(v, max) { v = (v === undefined || v === null) ? "" : String(v); return v.length > (max || 2000) ? v.slice(0, max || 2000) + "…" : v; }
function __opts(o) { return (o && typeof o === "object") ? o : {}; }
function __color(c) {
  var ok = { gold: 1, blue: 1, red: 1, green: 1, pink: 1, purple: 1, orange: 1, ink: 1, gray: 1, teal: 1 };
  c = __str(c, 20).toLowerCase();
  return ok[c] ? c : undefined;
}
function __push(op) {
  if (__ops.length >= __MAX_OPS) return;
  op.line = __line < 0 ? 0 : __line;
  __ops.push(op);
}
// Boxes are given by their CENTER (cx, cy) and size, the same way point() takes a center.
// The renderer wants the top-left corner, so convert here.
function __box(cx, cy, w, h) { w = Math.max(1, __num(w, 1)); h = Math.max(1, __num(h, 1)); return { x: __num(cx) - w / 2, y: __num(cy) - h / 2, w: w, h: h }; }
function __card(c) {
  if (typeof c === "string" && c.indexOf("card") === 0) return c;
  if (c && typeof c === "object" && typeof c.id === "string") return c.id;
  return __ids.card > 0 ? "card" + __ids.card : null;
}
function __isCard(v) { return (typeof v === "string" && /^card\d+$/.test(v)) || (v && typeof v === "object" && typeof v.id === "string" && v.id.indexOf("card") === 0); }
function __word(c, kind, word, o, dflt) { o = __opts(o); __push({ t: "cardmark", kind: kind, card: __card(c), word: __str(word, 80), color: __color(o.color) || dflt }); }
function __drain() { var o = __ops; __ops = []; return JSON.stringify(o); }

// ---- speech ------------------------------------------------------------------------
function say(text) {
  __line += 1;
  __ops.push({ t: "say", line: __line, text: __str(text, 400) });
}

// ---- marks on the real screen (screenshot pixel coordinates) --------------------------
function point(x, y, label, o) { o = __opts(o); __push({ t: "point", x: __num(x), y: __num(y), label: __str(label, 60), color: __color(o.color) }); }
function ring(x, y, w, h, o) { if (__isCard(x)) return __word(x, "ring", y, w, "red"); o = __opts(o); var b = __box(x, y, w, h); b.t = "ring"; b.color = __color(o.color) || "gold"; b.label = __str(o.label, 60); __push(b); }
function box(x, y, w, h, o) { o = __opts(o); var b = __box(x, y, w, h); b.t = "box"; b.color = __color(o.color) || "blue"; b.label = __str(o.label, 60); __push(b); }
function highlight(x, y, w, h, o) { if (__isPart(x)) return glow(x, y); if (__isCard(x)) return __word(x, "highlight", y, w, "gold"); o = __opts(o); var b = __box(x, y, w, h); b.t = "highlight"; b.color = __color(o.color) || "gold"; __push(b); }
function underline(x1, y, x2, o) { if (__isCard(x1)) return __word(x1, "underline", y, x2, "red"); o = __opts(o); __push({ t: "underline", x1: __num(x1), y: __num(y), x2: __num(x2), color: __color(o.color) || "red" }); }
function arrow(x1, y1, x2, y2, o) { o = __opts(o); __push({ t: "arrow", x1: __num(x1), y1: __num(y1), x2: __num(x2), y2: __num(y2), color: __color(o.color) || "red", label: __str(o.label, 60) }); }
function label(x, y, text, o) {
  o = __opts(o);
  var to = Array.isArray(o.to) && o.to.length >= 2 ? [__num(o.to[0]), __num(o.to[1])] : null;
  __push({ t: "label", x: __num(x), y: __num(y), text: __str(text, 120), color: __color(o.color) || "ink", to: to });
}
// check(x, y) / cross(x, y) on the screen; check(c, "text") / cross(c, "text") adds a ticked / crossed line to a card.
function __mark(ok, a, b, o) {
  if (__isCard(a)) { __push({ t: "checkline", card: __card(a), text: __str(b, 200), ok: ok }); return; }
  o = __opts(o);
  __push({ t: ok ? "check" : "cross", x: __num(a), y: __num(b), color: __color(o.color) || (ok ? "green" : "red"), size: o.size ? __num(o.size) : null });
}
function check(a, b, o) { __mark(true, a, b, o); }
function cross(a, b, o) { __mark(false, a, b, o); }
function sticky(x, y, text, o) { o = __opts(o); __push({ t: "sticky", x: __num(x), y: __num(y), text: __str(text, 160), color: __color(o.color) || "gold" }); }

// ---- cards (a whiteboard panel; contents flow top to bottom) ---------------------------
// o.near = [cx, cy, w, h] (center + size) of the thing on screen it explains; o.side = "right"|"left"|"center";
// o.board = true for a full whiteboard (blank background) for teaching without a screen subject.
// o.paper = "grid" (default) | "dots" | "plain"; o.full = true opens it full screen.
function card(o) {
  o = __opts(o);
  __ids.card += 1;
  var id = "card" + __ids.card;
  var near = Array.isArray(o.near) && o.near.length === 4 ? (function (b) { return [b.x, b.y, b.w, b.h]; })(__box(o.near[0], o.near[1], o.near[2], o.near[3])) : null;
  var paper = { grid: 1, dots: 1, plain: 1 }[o.paper] ? o.paper : "grid";
  __push({ t: "card", id: id, title: __str(o.title, 80), near: near, side: __str(o.side, 10) || null, w: o.w ? __num(o.w) : null, board: !!o.board, paper: paper, full: !!o.full });
  return id;
}
function heading(c, text, o) { o = __opts(o); __push({ t: "heading", card: __card(c), text: __str(text, 120), sub: __str(o.sub, 140) }); }
function text(c, s, o) { o = __opts(o); __push({ t: "text", card: __card(c), text: __str(s, 600), color: __color(o.color), size: o.size ? __num(o.size) : null }); }
function row(c, items, o) {
  o = __opts(o);
  items = Array.isArray(items) ? items.slice(0, 8).map(function (v) { return __str(v, 60); }) : [__str(items, 60)];
  __push({ t: "row", card: __card(c), items: items, arrows: o.arrows !== false, colors: Array.isArray(o.colors) ? o.colors.map(__color) : null });
}
function list(c, items, o) {
  o = __opts(o);
  items = Array.isArray(items) ? items.slice(0, 12).map(function (v) { return __str(v, 160); }) : [];
  __push({ t: "list", card: __card(c), items: items, numbered: !!o.numbered });
}
function flow(c, steps, o) {
  o = __opts(o);
  steps = Array.isArray(steps) ? steps.slice(0, 8).map(function (v) { return __str(v, 60); }) : [];
  var icons = Array.isArray(o.icons) ? o.icons.slice(0, 8).map(function (v) { return __str(v, 20).toLowerCase(); }) : null;
  __push({ t: "flow", card: __card(c), steps: steps, dir: o.dir === "down" ? "down" : "right", loop: !!o.loop, icons: icons, colors: Array.isArray(o.colors) ? o.colors.map(__color) : null });
}
function code(c, s, o) { o = __opts(o); __push({ t: "code", card: __card(c), text: __str(s, 1200), lang: __str(o.lang, 20) }); }
function math(c, s) { __push({ t: "math", card: __card(c), text: __str(s, 300) }); }
function table(c, rows, o) {
  rows = Array.isArray(rows) ? rows.slice(0, 10).map(function (r) { return Array.isArray(r) ? r.slice(0, 6).map(function (v) { return __str(v, 40); }) : [__str(r, 40)]; }) : [];
  __push({ t: "table", card: __card(c), rows: rows, header: !(o && o.header === false) });
}
function bars(c, data, o) {
  o = __opts(o);
  data = Array.isArray(data) ? data.slice(0, 10).map(function (d) { return [__str(d[0], 30), __num(d[1])]; }) : [];
  __push({ t: "bars", card: __card(c), data: data, unit: __str(o.unit, 12) });
}
function divider(c) { __push({ t: "divider", card: __card(c) }); }
// A real photo from the web (Wikipedia, else web search). Shows a placeholder until it arrives.
function photo(c, query, o) {
  o = __opts(o);
  __ids.photo += 1;
  __push({ t: "photo", id: "photo" + __ids.photo, card: __card(c), query: __str(query, 200), caption: __str(o.caption, 80) });
}

// ---- 3D (in a card, or floating over the screen) --------------------------------------------
// scene3d(c, {view: "iso"|"front"|"top"|"side", look: "studio"|"toon", spin, tilt, h}) → scene id;
// scene3d({float: true, near: [cx, cy, w, h], side}) floats over the screen with no card.
// shape(s, kind, {at, size, color, mat, label, rotate, axis, parent, repeat, around, mirror, …}) → part id;
// group(s, {at, rotate, label, parent}) → part id; link(s, from, to, {color, label, arrow}).
// Motions (run on the line that owns them): move, rotate, spin, explode, assemble, glow, focus.
// y is up; units are arbitrary (the camera fits the scene).
function __vec3(v) { return Array.isArray(v) ? [__num(v[0]), __num(v[1]), __num(v[2])] : null; }
function __isPart(v) { return typeof v === "string" && /^part\d+$/.test(v); }
var __partScene = {};
function __scene(s) {
  if (__isPart(s) && __partScene[s]) return __partScene[s];
  if (typeof s === "string" && s.indexOf("scene") === 0) return s;
  return __ids.scene > 0 ? "scene" + __ids.scene : null;
}
__ids.scene = 0;
__ids.part = 0;
var __K3 = { box: 1, roundbox: 1, sphere: 1, cylinder: 1, cone: 1, torus: 1, plane: 1, capsule: 1, tube: 1, gear: 1, spring: 1, pipe: 1, ribbon: 1, lathe: 1, extrude: 1 };
var __MAT3 = { plastic: 1, paint: 1, matte: 1, rubber: 1, black: 1, metal: 1, steel: 1, alu: 1, titanium: 1, chrome: 1, brass: 1, copper: 1, gold: 1, glass: 1, pcb: 1, ceramic: 1, wood: 1, glow: 1 };
function __color3(c) {
  var x = __color(c);
  if (x) return x;
  c = __str(c, 20).toLowerCase();
  return { white: 1, black: 1, silver: 1, brown: 1, tan: 1, cream: 1, sky: 1, mint: 1 }[c] ? c : undefined;
}
function __axis(a) { a = __str(a, 3).toLowerCase(); return { x: 1, y: 1, z: 1, "-x": 1, "-y": 1, "-z": 1 }[a] ? a : null; }
function __pts(v, dim) {
  if (!Array.isArray(v)) return null;
  var out = [];
  for (var i = 0; i < v.length && out.length < 64; i++) {
    if (!Array.isArray(v[i])) continue;
    var p = [];
    for (var k = 0; k < dim; k++) p.push(__num(v[i][k]));
    out.push(p);
  }
  return out.length >= 2 ? out : null;
}
function __pos(v, d) { v = Number(v); return isFinite(v) && v > 0 ? v : d; }
function __newPart(s, parent) {
  __ids.part += 1;
  var id = "part" + __ids.part;
  __partScene[id] = (__isPart(parent) && __partScene[parent]) || __scene(s);
  return id;
}
function scene3d(c, o) {
  if (c && typeof c === "object" && !Array.isArray(c) && typeof c.id !== "string") { o = c; c = null; }
  o = __opts(o);
  __ids.scene += 1;
  var id = "scene" + __ids.scene;
  var fl = !!o.float || (c === "float");
  var near = Array.isArray(o.near) && o.near.length === 4 ? (function (b) { return [b.x, b.y, b.w, b.h]; })(__box(o.near[0], o.near[1], o.near[2], o.near[3])) : null;
  __push({ t: "scene3d", id: id, card: fl ? null : __card(c), float: fl, near: near, side: __str(o.side, 10) || null,
    spin: o.spin === false ? false : (typeof o.spin === "number" ? __num(o.spin, 12) : true), view: __str(o.view, 8) || "iso",
    look: o.look === "toon" ? "toon" : "studio", tilt: o.tilt !== undefined ? __num(o.tilt, 20) : null, h: o.h ? __num(o.h) : null });
  return id;
}
function shape(s, kind, o) {
  o = __opts(o);
  kind = __str(kind, 12).toLowerCase();
  var parent = __isPart(o.parent) ? o.parent : null;
  var id = __newPart(s, parent);
  var size = Array.isArray(o.size) ? o.size.slice(0, 3).map(function (v) { return __num(v, 1); }) : (o.size !== undefined ? __num(o.size, 1) : null);
  var mat = __str(o.mat, 12).toLowerCase();
  var mir = Array.isArray(o.mirror) ? o.mirror.map(__axis).filter(Boolean).slice(0, 3) : (__axis(o.mirror) ? [__axis(o.mirror)] : null);
  var pts = kind === "extrude" ? __pts(o.points, 2) : __pts(o.points, 3);
  __push({ t: "shape", scene: __partScene[id], id: id, kind: __K3[kind] ? kind : "box", at: __vec3(o.at) || [0, 0, 0], size: size,
    color: __color3(o.color) || null, mat: __MAT3[mat] ? mat : null, label: __str(o.label, 40), rotate: __vec3(o.rotate), axis: __axis(o.axis),
    opacity: o.opacity !== undefined ? Math.min(1, Math.max(0.1, __num(o.opacity, 1))) : 1, parent: parent,
    repeat: Array.isArray(o.repeat) ? [Math.min(40, Math.max(1, Math.floor(__num(o.repeat[0], 1)))), __vec3(o.repeat[1]) || [1, 0, 0]] : null,
    around: o.around ? Math.min(48, Math.max(2, Math.floor(__num(o.around, 2)))) : null, aroundAxis: __axis(o.aroundAxis), mirror: mir,
    teeth: o.teeth ? __num(o.teeth) : null, hole: o.hole !== undefined ? __num(o.hole) : null, coils: o.coils ? __num(o.coils) : null,
    wire: __pos(o.wire, null), inner: __pos(o.inner, null), top: o.top !== undefined ? Math.max(0, __num(o.top)) : null, tube: __pos(o.tube, null),
    r: __pos(o.r, null), depth: __pos(o.depth, null), points: pts, profile: __pts(o.profile, 2), closed: !!o.closed });
  return id;
}
function group(s, o) {
  o = __opts(o);
  var parent = __isPart(o.parent) ? o.parent : null;
  var id = __newPart(s, parent);
  __push({ t: "group3d", scene: __partScene[id], id: id, at: __vec3(o.at) || [0, 0, 0], rotate: __vec3(o.rotate), label: __str(o.label, 40), parent: parent });
  return id;
}
function link(s, from, to, o) {
  o = __opts(o);
  var id = __newPart(s, null);
  __push({ t: "link", scene: __partScene[id], id: id, from: __vec3(from) || [0, 0, 0], to: __vec3(to) || [1, 0, 0], color: __color3(o.color) || "ink", label: __str(o.label, 40), arrow: o.arrow !== false });
  return id;
}
function __motion(p, act, extra) {
  var op = { t: "motion3d", scene: __scene(p), part: __isPart(p) ? p : null, act: act };
  for (var k in extra) op[k] = extra[k];
  __push(op);
}
function __secs(o) { return o.secs !== undefined ? Math.min(6, Math.max(0.15, __num(o.secs, 0.9))) : null; }
// move(part, [x, y, z], {by: true}) glides to a spot (or by an offset); rotate(part, "x", 90, {pivot}) turns it.
function move(p, to, o) { o = __opts(o); if (__isPart(p)) __motion(p, "move", { to: __vec3(to) || [0, 0, 0], by: !!o.by, secs: __secs(o) }); }
function rotate(p, axis, deg, o) {
  if (typeof axis === "number") { o = deg; deg = axis; axis = "y"; }
  o = __opts(o);
  if (__isPart(p)) __motion(p, "rotate", { axis: __axis(axis) || "y", deg: __num(deg, 90), pivot: __vec3(o.pivot), secs: __secs(o) });
}
// spin(part, axis, turnsPerSecond) keeps turning (0 stops it).
function spin(p, axis, speed) {
  if (typeof axis === "number") { speed = axis; axis = "y"; }
  if (__isPart(p)) __motion(p, "spin", { axis: __axis(axis) || "y", speed: Math.max(-6, Math.min(6, __num(speed, 1))) });
}
function explode(s, k) { __motion(s, "explode", { k: Math.max(0, Math.min(3, __num(k, 1))) }); }
function assemble(s) { __motion(s, "assemble", {}); }
function glow(p, o) { o = __opts(o); if (__isPart(p)) __motion(p, "glow", { color: __color3(o.color) || null, secs: __secs(o) }); }
// focus(s, part) turns the camera onto a part; focus(s) zooms back out.
function focus(s, p) { if (__isPart(s) && p === undefined) { p = s; } __motion(s, "focus", { part: __isPart(p) ? p : null }); }

// ---- memory (local Markdown files; the host saves/removes, nothing is drawn) -------------------
// remember(text, kind): kind "note" (default) | "profile" | "dictionary" | "howto". forget(query).
function remember(text, kind) {
  var k = __str(kind, 12).toLowerCase();
  __push({ t: "remember", text: __str(text, 300), kind: { note: 1, profile: 1, dictionary: 1, howto: 1 }[k] ? k : "note" });
}
function forget(query) { __push({ t: "forget", query: __str(query, 120) }); }

// ---- background jobs (the host starts an agent job after a short cancel window) -------------
// job(title, task): title is a short card label; task is the full instruction for the agent.
function job(title, task) {
  if (task === undefined) { task = title; title = ""; }
  __push({ t: "job", title: __str(title, 80), task: __str(task, 2000) });
}

// ---- acting on the Mac (the host checks and announces; drive() asks the user first) -------
// open_url(url) / open_app(name): quick, low-risk opens the user asked for.
function open_url(url) { __push({ t: "open_url", url: __str(url, 2000).trim() }); }
function open_app(name) { __push({ t: "open_app", name: __str(name, 120).trim() }); }
// quit_app(name) / hide_app(name): quit (asks the app politely, like ⌘Q) or hide a running app.
function quit_app(name) { __push({ t: "quit_app", name: __str(name, 120).trim() }); }
function hide_app(name) { __push({ t: "hide_app", name: __str(name, 120).trim() }); }
// music(cmd, query, {app}): cmd play | pause | toggle | next | previous | search ("search" plays a
// search: Spotify opens its search, Apple Music plays the best match from the library).
function music(cmd, query, o) {
  o = __opts(query && typeof query === "object" ? query : o);
  if (query && typeof query === "object") query = "";
  var c = __str(cmd, 20).toLowerCase().replace(/[^a-z]/g, "");
  var map = { play: "play", resume: "play", pause: "pause", stop: "pause", toggle: "toggle", playpause: "toggle", next: "next", skip: "next",
    nexttrack: "next", previous: "previous", prev: "previous", back: "previous", previoustrack: "previous", search: "search", playsearch: "search", find: "search" };
  c = map[c] || "play";
  var q = __str(query, 300).trim();
  if (c === "play" && q) c = "search";
  var app = __str(o.app, 20).toLowerCase();
  __push({ t: "music", cmd: c, query: q, app: app === "spotify" || app === "music" ? app : "" });
}
// drive(goal): take the mouse and keyboard to do something on the screen for the user.
function drive(goal) { __push({ t: "drive", goal: __str(goal, 600).trim() }); }

// ---- the drive loop (DRIVE prompt only): one action per reply, then done() or ask() ----------
function __pt(v) { return Array.isArray(v) && v.length >= 2 ? [__num(v[0]), __num(v[1])] : (v && typeof v === "object" ? [__num(v.x), __num(v.y)] : null); }
function act(o) {
  if (typeof o === "string") o = { t: o };
  o = __opts(o);
  var a = { t: __str(o.t || o.type || o.action, 20).toLowerCase() };
  ["x", "y", "dx", "dy", "count", "ms"].forEach(function (k) { if (o[k] !== undefined && o[k] !== null) a[k] = __num(o[k]); });
  ["label", "button", "combo", "url", "name"].forEach(function (k) { if (o[k] !== undefined && o[k] !== null) a[k] = __str(o[k], k === "url" ? 2000 : 200); });
  if (o.keys !== undefined && a.combo === undefined) a.combo = Array.isArray(o.keys) ? o.keys.map(function (k) { return __str(k, 20); }).join("+") : __str(o.keys, 60);
  if (o.key !== undefined && a.combo === undefined) a.combo = __str(o.key, 60);
  if (o.text !== undefined && o.text !== null) a.text = __str(o.text, 4000);
  if (Array.isArray(o.path)) a.path = o.path.slice(0, 64).map(__pt).filter(Boolean);
  if (o.risky) a.risky = true;
  __push({ t: "act", a: a });
}
function done(summary) { __push({ t: "drive_done", text: __str(summary, 300) }); }
function ask(question) { __push({ t: "drive_ask", text: __str(question, 300) }); }

// ---- flow control ------------------------------------------------------------------
function next(questions) {
  var q = Array.isArray(questions) ? questions.slice(0, 4).map(function (v) { return __str(v, 80); }) : [];
  __push({ t: "pills", items: q });
}
function clear() { __push({ t: "clear" }); }
function step(n, x, y, label) { __push({ t: "step", n: __num(n), x: __num(x), y: __num(y), label: __str(label, 80) }); }

// Determinism: seeded random so replays draw the same thing.
(function () {
  var s = 1234567;
  Math.random = function () { s = (s * 1103515245 + 12345) & 0x7fffffff; return s / 0x7fffffff; };
})();
function range(n) { var a = []; n = Math.min(200, Math.max(0, Math.floor(__num(n)))); for (var i = 0; i < n; i++) a.push(i); return a; }
var PI = Math.PI;
