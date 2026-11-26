// 3D scenes for Kite: a "studio" turntable (PBR metals, soft environment, contact shadow) or a toon look,
// both with ink silhouettes. Parts land one at a time as they are spoken, labels sit in left/right columns
// with leader lines that track their part while the model turns, and the program can animate parts
// (move, rotate, spin, explode/assemble, glow, focus). Lives in a card or floats over the screen.
// Loaded on demand (three.js is ~700 KB). Own implementation; only the general ideas come from research.
import * as THREE from "./vendor/three.module.min.js";

const V = (x = 0, y = 0, z = 0) => new THREE.Vector3(x, y, z);
const vec = (a, d) => (Array.isArray(a) ? V(+a[0] || 0, +a[1] || 0, +a[2] || 0) : d.clone());
const num = (v, d) => (isFinite(+v) && +v > 0 ? +v : d);
const clamp = (v, a, b) => Math.max(a, Math.min(b, v));
const RAD = Math.PI / 180;
const easeInOut = (k) => (k < 0.5 ? 4 * k * k * k : 1 - Math.pow(-2 * k + 2, 3) / 2);
const easeOut = (k) => 1 - Math.pow(1 - k, 3);
function backOut(k) { const c1 = 1.5, c3 = c1 + 1; return 1 + c3 * Math.pow(k - 1, 3) + c1 * Math.pow(k - 1, 2); }
const AXES = { x: V(1, 0, 0), y: V(0, 1, 0), z: V(0, 0, 1), "-x": V(-1, 0, 0), "-y": V(0, -1, 0), "-z": V(0, 0, -1) };
const axisOf = (a) => (AXES[a] || AXES.y).clone();

// A desaturated "real" palette: candy colours read as toys in 3D.
const REAL = {
  gold: "#d6a83c", blue: "#5b84b1", red: "#b0463b", green: "#4f7f52", pink: "#c7848f", purple: "#8a7bb8",
  orange: "#c9692e", ink: "#2c2e33", gray: "#8b8e93", teal: "#4e9a97", white: "#e8e6e1", black: "#2a2c30",
  silver: "#b9c1c9", brown: "#6d4a2f", tan: "#b9946f", cream: "#e4d9c2", sky: "#8aafcc", mint: "#94bca2",
};
const CYCLE = ["#8aafcc", "#e0c477", "#94bca2", "#d8a287", "#9e92c0", "#c7848f", "#a3a7ad"];
const MATS = {
  plastic: { metalness: 0, roughness: 0.42, clearcoat: 0.2 },
  paint: { metalness: 0, roughness: 0.32, clearcoat: 0.8, clearcoatRoughness: 0.18 },
  matte: { metalness: 0, roughness: 0.85 },
  rubber: { metalness: 0, roughness: 0.92, color: "#2b2c2f" },
  black: { metalness: 0.15, roughness: 0.38, color: "#25272b", clearcoat: 0.3 },
  metal: { metalness: 1, roughness: 0.3, color: "#a9b5c1" },
  steel: { metalness: 1, roughness: 0.3, color: "#9aa7b3" },
  alu: { metalness: 1, roughness: 0.4, color: "#c6cdd4" },
  titanium: { metalness: 0.95, roughness: 0.34, color: "#9ba3a9" },
  chrome: { metalness: 1, roughness: 0.08, color: "#e2e6ea" },
  brass: { metalness: 1, roughness: 0.3, color: "#c9a45a" },
  copper: { metalness: 1, roughness: 0.3, color: "#c27a4f" },
  gold: { metalness: 1, roughness: 0.22, color: "#dcb45c" },
  glass: { metalness: 0, roughness: 0.04, opacity: 0.3, color: "#dce9f2", clearcoat: 1 },
  pcb: { metalness: 0, roughness: 0.5, clearcoat: 0.6, clearcoatRoughness: 0.3, color: "#2f6b48" },
  ceramic: { metalness: 0, roughness: 0.2, clearcoat: 0.6, color: "#ecebe6" },
  wood: { metalness: 0, roughness: 0.7, color: "#a87a4f" },
  glow: { metalness: 0, roughness: 0.5, emissive: 0.9 },
};

// ---------- shared textures (made once per page) ----------
let RAMP = null, BLOB = null, STRIPES = null;
function ramp() {
  if (RAMP) return RAMP;
  RAMP = new THREE.DataTexture(new Uint8Array([150, 150, 150, 255, 255, 255, 255, 255]), 2, 1, THREE.RGBAFormat);
  RAMP.minFilter = RAMP.magFilter = THREE.NearestFilter;
  RAMP.needsUpdate = true;
  return RAMP;
}
function blobTexture() {
  if (BLOB) return BLOB;
  const c = document.createElement("canvas"); c.width = c.height = 128;
  const g = c.getContext("2d"), r = g.createRadialGradient(64, 64, 0, 64, 64, 64);
  r.addColorStop(0, "rgba(0,0,0,0.55)"); r.addColorStop(0.45, "rgba(0,0,0,0.25)"); r.addColorStop(1, "rgba(0,0,0,0)");
  g.fillStyle = r; g.fillRect(0, 0, 128, 128);
  BLOB = new THREE.CanvasTexture(c);
  return BLOB;
}
function stripesTexture() {
  if (STRIPES) return STRIPES;
  const c = document.createElement("canvas"); c.width = 128; c.height = 4;
  const g = c.getContext("2d");
  g.fillStyle = "#f4f3ef"; g.fillRect(0, 0, 128, 4);
  g.fillStyle = "#9aa3ab";
  for (let i = 0; i < 15; i++) g.fillRect(10 + i * 7.4, 0, 2.6, 4);
  STRIPES = new THREE.CanvasTexture(c);
  STRIPES.colorSpace = THREE.SRGBColorSpace;
  return STRIPES;
}

// A small white "photo studio" (softboxes in a grey room) baked into an environment map.
function studioEnv(renderer) {
  const pm = new THREE.PMREMGenerator(renderer);
  const sc = new THREE.Scene();
  const geos = [], mats = [];
  const add = (geo, color, k, pos, look) => {
    const m = new THREE.MeshBasicMaterial({ color: new THREE.Color(color).multiplyScalar(k), side: THREE.DoubleSide });
    const mesh = new THREE.Mesh(geo, m); mesh.position.copy(pos); if (look) mesh.lookAt(look);
    geos.push(geo); mats.push(m); sc.add(mesh);
  };
  add(new THREE.BoxGeometry(24, 14, 24), 0x9ba1a9, 1, V(0, 2, 0));
  add(new THREE.PlaneGeometry(24, 24), 0x4a5058, 1, V(0, -4.9, 0), V(0, 0, 0));
  add(new THREE.PlaneGeometry(9, 9), 0xffffff, 3.2, V(0, 8.8, 0), V(0, 0, 0));
  add(new THREE.PlaneGeometry(4, 7), 0xffffff, 5.5, V(9, 3, 6), V(0, 0, 0));
  add(new THREE.PlaneGeometry(5, 5), 0xf2f6ff, 2.2, V(-10, 2, 3), V(0, 0, 0));
  add(new THREE.PlaneGeometry(10, 2.2), 0xdfeaff, 4, V(0, 3, -11), V(0, 0, 0));
  const rt = pm.fromScene(sc, 0.035);
  geos.forEach((g) => g.dispose()); mats.forEach((m) => m.dispose()); pm.dispose();
  return rt;
}

// ---------- ink outline: an inverted hull pushed out a constant number of pixels ----------
function hullMaterial(widthPx, color, opacity) {
  return new THREE.ShaderMaterial({
    uniforms: { uRes: { value: new THREE.Vector2(1, 1) }, uWidth: { value: widthPx }, uColor: { value: new THREE.Color(color) }, uOpacity: { value: opacity } },
    vertexShader: `attribute vec3 hullN; uniform vec2 uRes; uniform float uWidth;
      void main() {
        vec4 c = projectionMatrix * modelViewMatrix * vec4(position, 1.0);
        vec3 n = normalize(normalMatrix * hullN);
        vec2 d = (projectionMatrix * vec4(n, 0.0)).xy * uRes;
        float l = length(d);
        d = l > 1e-6 ? d / l : vec2(0.0);
        c.xy += d * uWidth * 2.0 / uRes * c.w;
        c.z += 0.0006 * c.w;
        gl_Position = c;
      }`,
    fragmentShader: `uniform vec3 uColor; uniform float uOpacity;
      void main() { gl_FragColor = vec4(uColor, uOpacity);
      #include <colorspace_fragment>
      }`,
    side: THREE.BackSide,
    transparent: opacity < 1,
  });
}
// Smooth normals shared by coincident vertices, so the hull doesn't crack at hard corners.
function addHullNormals(geo) {
  const pos = geo.attributes.position, nor = geo.attributes.normal;
  if (!nor) geo.computeVertexNormals();
  const n = geo.attributes.normal, acc = new Map(), keys = new Array(pos.count);
  for (let i = 0; i < pos.count; i++) {
    const k = `${pos.getX(i).toFixed(3)},${pos.getY(i).toFixed(3)},${pos.getZ(i).toFixed(3)}`;
    keys[i] = k;
    const a = acc.get(k) || [0, 0, 0];
    a[0] += n.getX(i); a[1] += n.getY(i); a[2] += n.getZ(i);
    acc.set(k, a);
  }
  const out = new Float32Array(pos.count * 3);
  for (let i = 0; i < pos.count; i++) {
    const a = acc.get(keys[i]), l = Math.hypot(a[0], a[1], a[2]) || 1;
    out[i * 3] = a[0] / l; out[i * 3 + 1] = a[1] / l; out[i * 3 + 2] = a[2] / l;
  }
  geo.setAttribute("hullN", new THREE.BufferAttribute(out, 3));
}

// ---------- parametric parts (all stand along +y unless `axis` says otherwise) ----------
function roundBox(w, h, d, r) {
  r = Math.min(r, w / 2, h / 2, d / 2) * 0.999;
  const N = 12, K = 4, geo = new THREE.BoxGeometry(2, 2, 2, N, N, N);
  const pos = geo.attributes.position, nor = geo.attributes.normal;
  const half = [w / 2, h / 2, d / 2], inner = half.map((v) => v - r);
  const remap = (t, ax) => {
    const i = Math.round(((t + 1) * N) / 2);
    if (i <= K) return -half[ax] + (r * i) / K;
    if (i >= N - K) return inner[ax] + (r * (i - (N - K))) / K;
    return -inner[ax] + (2 * inner[ax] * (i - K)) / (N - 2 * K);
  };
  const p = V(), c = V(), nn = V();
  for (let i = 0; i < pos.count; i++) {
    p.set(remap(pos.getX(i), 0), remap(pos.getY(i), 1), remap(pos.getZ(i), 2));
    c.set(clamp(p.x, -inner[0], inner[0]), clamp(p.y, -inner[1], inner[1]), clamp(p.z, -inner[2], inner[2]));
    nn.subVectors(p, c);
    if (nn.lengthSq() < 1e-12) nn.set(nor.getX(i), nor.getY(i), nor.getZ(i)); else nn.normalize();
    p.copy(c).addScaledVector(nn, r);
    pos.setXYZ(i, p.x, p.y, p.z); nor.setXYZ(i, nn.x, nn.y, nn.z);
  }
  return geo;
}
function annulus(ro, ri, h) {
  const s = new THREE.Shape(); s.absarc(0, 0, ro, 0, Math.PI * 2, false);
  if (ri > 0.001) { const hole = new THREE.Path(); hole.absarc(0, 0, Math.min(ri, ro * 0.97), 0, Math.PI * 2, true); s.holes.push(hole); }
  const g = new THREE.ExtrudeGeometry(s, { depth: h, bevelEnabled: false, curveSegments: 48 });
  g.translate(0, 0, -h / 2); g.rotateX(-Math.PI / 2);
  return g;
}
function gearGeo(d, t, teeth, hole) {
  const R = d / 2, depth = Math.min(R * 0.22, (Math.PI * d) / teeth / 2.2), r0 = R - depth, step = (Math.PI * 2) / teeth;
  const s = new THREE.Shape();
  for (let i = 0; i < teeth; i++) {
    const a = i * step, pts = [[r0, a], [R, a + 0.2 * step], [R, a + 0.45 * step], [r0, a + 0.65 * step], [r0, a + 0.83 * step]];
    pts.forEach(([rr, aa], k) => { const x = rr * Math.cos(aa), y = rr * Math.sin(aa); if (i === 0 && k === 0) s.moveTo(x, y); else s.lineTo(x, y); });
  }
  s.closePath();
  if (hole > 0) { const h = new THREE.Path(); h.absarc(0, 0, Math.min(hole / 2, r0 * 0.8), 0, Math.PI * 2, true); s.holes.push(h); }
  const bev = Math.min(t * 0.12, depth * 0.25);
  const g = new THREE.ExtrudeGeometry(s, { depth: Math.max(0.01, t - 2 * bev), bevelEnabled: true, bevelThickness: bev, bevelSize: bev, bevelSegments: 1, curveSegments: 24 });
  g.translate(0, 0, -(t - 2 * bev) / 2); g.rotateX(-Math.PI / 2);
  return g;
}
class Helix extends THREE.Curve {
  constructor(r, h, coils) { super(); this.r = r; this.h = h; this.c = coils; }
  getPoint(t, out = new THREE.Vector3()) { const a = t * Math.PI * 2 * this.c; return out.set(this.r * Math.cos(a), this.h * t - this.h / 2, this.r * Math.sin(a)); }
}
function ribbonGeo(points, w, t) {
  const curve = new THREE.CatmullRomCurve3(points.map((p) => vec(p, V())), false, "centripetal");
  const n = Math.max(32, points.length * 24), P = curve.getSpacedPoints(n);
  const side = V(1, 0, 0);
  const pn = V().subVectors(P[n >> 1], P[0]).cross(V().subVectors(P[n], P[0]));
  if (pn.lengthSq() > 1e-8) side.copy(pn.normalize());
  const pos = [], nor = [], uv = [], idx = [];
  const T = V(), B = V(), N = V(), tmp = V();
  const frames = P.map((p, i) => {
    T.subVectors(P[Math.min(n, i + 1)], P[Math.max(0, i - 1)]).normalize();
    B.copy(side).addScaledVector(T, -side.dot(T)).normalize();
    N.crossVectors(B, T).normalize();
    return [p, B.clone(), N.clone()];
  });
  const faces = [[[-1, 1], [1, 1], "N", 1], [[1, -1], [-1, -1], "N", -1], [[1, 1], [1, -1], "B", 1], [[-1, -1], [-1, 1], "B", -1]];
  faces.forEach(([e0, e1, nk, sg], f) => {
    const base = pos.length / 3;
    frames.forEach(([p, b, nn], i) => {
      [e0, e1].forEach(([sb, sn], k) => {
        tmp.copy(p).addScaledVector(b, (sb * w) / 2).addScaledVector(nn, (sn * t) / 2);
        pos.push(tmp.x, tmp.y, tmp.z);
        const fn = nk === "N" ? nn : b;
        nor.push(fn.x * sg, fn.y * sg, fn.z * sg);
        uv.push(f < 2 ? k : 0.02, i / n);
      });
      if (i < n) { const a = base + i * 2; idx.push(a, a + 1, a + 2, a + 1, a + 3, a + 2); }
    });
  });
  const g = new THREE.BufferGeometry();
  g.setAttribute("position", new THREE.Float32BufferAttribute(pos, 3));
  g.setAttribute("normal", new THREE.Float32BufferAttribute(nor, 3));
  g.setAttribute("uv", new THREE.Float32BufferAttribute(uv, 2));
  g.setIndex(idx);
  return g;
}

const DEFAULT_SIZE = {
  box: [1, 1, 1], roundbox: [1, 1, 1], sphere: [1, 1, 1], cylinder: [1, 1, 1], cone: [1, 1, 1], torus: [1, 0.2, 1], plane: [2, 2, 2],
  capsule: [0.5, 1.2, 0.5], tube: [1, 1, 1], gear: [1, 0.2, 1], spring: [0.6, 1.2, 0.6], pipe: [0.12, 0.12, 0.12], ribbon: [0.5, 0.03, 0.5],
  lathe: [1, 1, 1], extrude: [0.2, 0.2, 0.2],
};
function sizeOf(op) {
  const d = DEFAULT_SIZE[op.kind] || [1, 1, 1];
  if (Array.isArray(op.size)) return [num(op.size[0], d[0]), num(op.size[1], op.size.length > 1 ? d[1] : num(op.size[0], d[0])), num(op.size[2], num(op.size[0], d[2]))];
  if (op.size != null && num(op.size, 0)) {
    const s = +op.size;
    // A single number scales the kind's default proportions.
    if (["gear", "torus", "capsule", "spring", "ribbon"].includes(op.kind)) return d.map((v) => (v / d[0]) * s);
    return [s, s, s];
  }
  return d.slice();
}
function buildGeometry(op) {
  const s = sizeOf(op);
  let g;
  switch (op.kind) {
    case "sphere": g = new THREE.SphereGeometry(s[0] / 2, 48, 32); break;
    case "cylinder": g = new THREE.CylinderGeometry(num(op.top, s[0]) / 2, s[0] / 2, s[1], 56); break;
    case "cone": g = new THREE.ConeGeometry(s[0] / 2, s[1], 56); break;
    case "torus": g = new THREE.TorusGeometry(s[0] / 2, num(op.tube, s[1]) / 2, 20, 64); g.rotateX(Math.PI / 2); break;
    case "plane": g = new THREE.BoxGeometry(s[0], 0.04, Array.isArray(op.size) ? (op.size.length > 2 ? s[2] : s[1]) : s[0]); break;
    case "capsule": g = new THREE.CapsuleGeometry(s[0] / 2, Math.max(0.01, s[1] - s[0]), 12, 40); break;
    case "roundbox": g = roundBox(s[0], s[1], s[2], num(op.r, Math.min(s[0], s[1], s[2]) * 0.18)); break;
    case "tube": g = annulus(s[0] / 2, num(op.inner, s[0] * 0.78) / 2, s[1]); break;
    case "gear": g = gearGeo(s[0], s[1], Math.round(clamp(num(op.teeth, 14), 5, 80)), num(op.hole, s[0] * 0.22)); break;
    case "spring": {
      const coils = clamp(num(op.coils, 6), 1, 40);
      g = new THREE.TubeGeometry(new Helix(s[0] / 2, s[1], coils), Math.round(coils * 28), num(op.wire, s[0] * 0.09) / 2, 12, false);
      break;
    }
    case "pipe": {
      const pts = Array.isArray(op.points) && op.points.length >= 2 ? op.points : [[0, 0, 0], [0, 1, 0]];
      const curve = new THREE.CatmullRomCurve3(pts.map((p) => vec(p, V())), !!op.closed, "centripetal");
      g = new THREE.TubeGeometry(curve, Math.min(400, pts.length * 28), s[0] / 2, 16, !!op.closed);
      break;
    }
    case "ribbon": {
      const pts = Array.isArray(op.points) && op.points.length >= 2 ? op.points : [[0, 0, 0], [0, 1, 0]];
      g = ribbonGeo(pts, s[0], s[1]);
      break;
    }
    case "lathe": {
      let prof = (Array.isArray(op.profile) && op.profile.length >= 2 ? op.profile : [[0.5, -0.5], [0.3, 0.5]]).map((p) => new THREE.Vector2(Math.max(0, +p[0] || 0), +p[1] || 0));
      if (prof[0].y > prof[prof.length - 1].y) prof = prof.reverse();
      g = new THREE.LatheGeometry(prof, 64);
      break;
    }
    case "extrude": {
      const pts = Array.isArray(op.points) && op.points.length >= 3 ? op.points : [[-0.5, -0.5], [0.5, -0.5], [0, 0.5]];
      const shape = new THREE.Shape(pts.map((p) => new THREE.Vector2(+p[0] || 0, +p[1] || 0)));
      const depth = num(op.depth, s[0]), bev = Math.min(0.02, depth * 0.15);
      g = new THREE.ExtrudeGeometry(shape, { depth: Math.max(0.005, depth - 2 * bev), bevelEnabled: true, bevelThickness: bev, bevelSize: bev, bevelSegments: 2, curveSegments: 16 });
      g.translate(0, 0, -(depth - 2 * bev) / 2);
      break;
    }
    default: g = new THREE.BoxGeometry(s[0], s[1], s[2]);
  }
  switch (op.axis) {
    case "x": g.rotateZ(-Math.PI / 2); break;
    case "-x": g.rotateZ(Math.PI / 2); break;
    case "z": g.rotateX(Math.PI / 2); break;
    case "-z": g.rotateX(-Math.PI / 2); break;
    case "-y": g.rotateX(Math.PI); break;
  }
  g.computeBoundingBox(); g.computeBoundingSphere();
  addHullNormals(g);
  return g;
}

// ---------- the scene ----------
export function createScene(host, op, colorOf, fast) {
  const float = !!op.float;
  const wrap = document.createElement("div");
  wrap.className = "scene3d" + (float ? " float" : "");
  if (!float) wrap.style.height = `${Math.min(460, Math.max(200, op.h || 320))}px`;
  host.appendChild(wrap);
  let W = Math.max(200, wrap.clientWidth || 420), H = Math.max(160, wrap.clientHeight || 320);
  let renderer;
  try {
    renderer = new THREE.WebGLRenderer({ antialias: true, alpha: true, powerPreference: "low-power" });
  } catch (e) {
    wrap.textContent = "(3D isn't available here)";
    return { add() {}, link() {}, apply() {}, dispose() {}, el: wrap };
  }
  const look = op.look === "toon" ? "toon" : "studio";
  const PR = Math.min(2, window.devicePixelRatio || 1);
  renderer.setPixelRatio(PR);
  renderer.setSize(W, H);
  renderer.setClearColor(0x000000, 0);
  renderer.toneMapping = THREE.NeutralToneMapping;
  renderer.toneMappingExposure = 1.05;
  const shadows = !float;
  if (shadows) { renderer.shadowMap.enabled = true; renderer.shadowMap.type = THREE.VSMShadowMap; }
  wrap.appendChild(renderer.domElement);
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("class", "leaders3d");
  wrap.appendChild(svg);
  const labels = document.createElement("div");
  labels.className = "labels3d";
  wrap.appendChild(labels);

  const scene = new THREE.Scene();
  let envRT = null;
  if (look === "studio") {
    try { envRT = studioEnv(renderer); scene.environment = envRT.texture; scene.environmentIntensity = 0.75; } catch (e) { envRT = null; }
  }
  const pivot = new THREE.Group(), root = new THREE.Group();
  pivot.add(root); scene.add(pivot);
  scene.add(new THREE.HemisphereLight(0xffffff, 0x3a4658, look === "toon" ? 1.6 : 1.1));
  const key = new THREE.DirectionalLight(0xffffff, look === "toon" ? 1.6 : 2.1);
  key.position.set(3, 5, 4);
  scene.add(key, key.target);
  const rim = new THREE.DirectionalLight(0x9fc4ff, 0.9);
  rim.position.set(-4, 2, -4);
  scene.add(rim);
  if (shadows) {
    key.castShadow = true;
    key.shadow.mapSize.set(1024, 1024);
    key.shadow.radius = 9; key.shadow.blurSamples = 16; key.shadow.bias = -0.0005;
  }
  const floor = new THREE.Mesh(new THREE.PlaneGeometry(1, 1), new THREE.ShadowMaterial({ opacity: 0.16, transparent: true }));
  floor.rotation.x = -Math.PI / 2; floor.receiveShadow = true; floor.visible = shadows;
  const blob = new THREE.Mesh(new THREE.PlaneGeometry(1, 1), new THREE.MeshBasicMaterial({ map: blobTexture(), transparent: true, depthWrite: false, opacity: float ? 0.32 : 0.5, toneMapped: false }));
  blob.rotation.x = -Math.PI / 2; blob.renderOrder = -1;
  scene.add(floor, blob);

  const hullMat = hullMaterial((look === "toon" ? 1.6 : 1.15) * PR, 0x1d2126, look === "toon" ? 1 : 0.92);
  const edgeMat = new THREE.LineBasicMaterial({ color: 0x1d2126, transparent: true, opacity: look === "toon" ? 0.75 : 0.42 });
  const camera = new THREE.PerspectiveCamera(35, W / H, 0.05, 1000);

  const views = { iso: [20, -35], front: [8, 0], side: [10, -90], top: [68, -20] };
  const v0 = views[op.view] || views.iso;
  let tilt = (isFinite(+op.tilt) ? clamp(+op.tilt, -10, 80) : v0[0]) * RAD, wantTilt = tilt;
  let yaw = v0[1] * RAD;
  const spinRate = op.spin === false ? 0 : clamp(isFinite(+op.spin) && op.spin !== true ? +op.spin : 12, 3, 40) * RAD;
  let spinK = 1, resumeAt = 0, dragging = false, last = null, zoom = 1;
  let dist = 8, wantDist = 8, target = V(), wantTarget = V(), bounds = null, focusIt = null;
  let alive = true, rafId = 0, tPrev = performance.now(), visible = true, lastInteract = performance.now();
  let lastLayout = 0, layoutDirty = true, nextBirth = 0, partIndex = 0;

  const items = new Map();
  const geoCache = new Map(), owned = new Set();
  const tmpV = V(), tmpM = new THREE.Matrix4();

  function geometry(op) {
    const keyStr = JSON.stringify([op.kind, op.size, op.axis, op.teeth, op.hole, op.coils, op.wire, op.inner, op.top, op.tube, op.r, op.depth, op.points, op.profile, op.closed]);
    let g = geoCache.get(keyStr);
    if (!g) { g = buildGeometry(op); geoCache.set(keyStr, g); owned.add(g); }
    return g;
  }
  function material(op) {
    const m = MATS[op.mat] || MATS.plastic;
    const hex = op.color ? REAL[op.color] || colorOf(op.color) : op.kind === "ribbon" && !op.mat ? "#ffffff" : m.color || CYCLE[partIndex++ % CYCLE.length];
    const opacity = op.opacity < 1 ? op.opacity : m.opacity || 1;
    const common = {
      color: new THREE.Color(hex), transparent: opacity < 1, opacity, depthWrite: opacity > 0.6,
      side: ["lathe", "pipe", "ribbon", "plane"].includes(op.kind) || opacity < 1 ? THREE.DoubleSide : THREE.FrontSide,
      polygonOffset: true, polygonOffsetFactor: 1, polygonOffsetUnits: 1,
      map: op.kind === "ribbon" && (!op.mat || op.mat === "plastic") ? stripesTexture() : null,
    };
    let mat;
    if (look === "toon") mat = new THREE.MeshToonMaterial({ ...common, gradientMap: ramp() });
    else mat = new THREE.MeshPhysicalMaterial({ ...common, metalness: m.metalness, roughness: m.roughness, clearcoat: m.clearcoat || 0, clearcoatRoughness: m.clearcoatRoughness || 0.25, envMapIntensity: m.metalness > 0.5 ? 1.15 : 0.8 });
    mat.emissive = new THREE.Color(m.emissive ? hex : 0x000000);
    mat.emissiveIntensity = m.emissive || 0;
    mat.userData.baseEmissive = m.emissive || 0;
    mat.userData.baseColor = mat.emissive.clone();
    owned.add(mat);
    return mat;
  }

  function newItem(id, kind, obj, parent, o) {
    const it = {
      id, kind, obj, parent, children: [], meshes: [], wrappers: [], pts: [], mats: [],
      pos: obj.position.clone(), quat: obj.quaternion.clone(), homePos: obj.position.clone(), homeQuat: obj.quaternion.clone(),
      toPos: obj.position.clone(), toQuat: obj.quaternion.clone(), twPos: null, twRot: null,
      spinAxis: null, spinSpeed: 0, spinCur: 0, spinAngle: 0, glow: null, born: 0, anchorLocal: V(),
      label: o.label || "", tag: null, line: null, dot: null, side: null, lx: 0, ly: 0, cx: null, cy: 0, shown: false,
    };
    if (parent) parent.children.push(it);
    items.set(id, it);
    return it;
  }
  function makeLabel(it) {
    if (!it.label) return;
    it.tag = document.createElement("div");
    it.tag.className = "tag3d";
    it.tag.textContent = it.label;
    labels.appendChild(it.tag);
    it.line = document.createElementNS("http://www.w3.org/2000/svg", "polyline");
    it.dot = document.createElementNS("http://www.w3.org/2000/svg", "circle");
    it.dot.setAttribute("r", "3");
    svg.append(it.line, it.dot);
    layoutDirty = true;
  }
  function birth(it) {
    const now = performance.now();
    if (fast) { it.born = now - 5000; return; }
    // Parts that arrive together still land in a quick 120 ms rhythm.
    it.born = Math.max(now, nextBirth);
    nextBirth = it.born + 120;
  }
  const corners = (b, m) => [0, 1, 2, 3, 4, 5, 6, 7].map((i) => V(i & 1 ? b.max.x : b.min.x, i & 2 ? b.max.y : b.min.y, i & 4 ? b.max.z : b.min.z).applyMatrix4(m));
  const parentObj = (pid) => { const p = pid && items.get(pid); return p ? p : null; };
  const eulerQ = (r) => new THREE.Quaternion().setFromEuler(new THREE.Euler(...(Array.isArray(r) ? r.slice(0, 3).map((d) => (+d || 0) * RAD) : [0, 0, 0])));

  function addShape(s) {
    const parent = parentObj(s.parent);
    const outer = new THREE.Group();
    const at = vec(s.at, V()), rq = eulerQ(s.rotate);
    // Copies are built in parent space: repeat (a row), around (a ring about the parent's axis), mirror.
    const P0 = new THREE.Matrix4().compose(at, rq, V(1, 1, 1));
    let copies = [P0];
    if (Array.isArray(s.repeat) && s.repeat[0] > 1) {
      const n = Math.min(40, s.repeat[0] | 0), step = vec(s.repeat[1], V(1, 0, 0));
      copies = [];
      for (let i = 0; i < n; i++) copies.push(new THREE.Matrix4().makeTranslation(step.x * i, step.y * i, step.z * i).multiply(P0));
    }
    const ring = s.around > 1;
    if (ring) {
      const n = Math.min(48, s.around | 0), ax = axisOf(s.aroundAxis), list = [];
      for (let i = 0; i < n; i++) {
        const R = new THREE.Matrix4().makeRotationAxis(ax, (i * Math.PI * 2) / n);
        copies.forEach((c) => list.push(R.clone().multiply(c)));
      }
      copies = list;
    }
    (Array.isArray(s.mirror) ? s.mirror : s.mirror ? [s.mirror] : []).forEach((a) => {
      const S = new THREE.Matrix4().makeScale(a === "x" ? -1 : 1, a === "y" ? -1 : 1, a === "z" ? -1 : 1);
      copies = copies.concat(copies.map((c) => S.clone().multiply(c)));
    });
    // A ring of copies turns about the parent's origin (so spin() spins the whole fan); anything else about its own spot.
    if (!ring) { outer.position.copy(at); outer.quaternion.copy(rq); }
    const outerInv = new THREE.Matrix4().compose(outer.position, outer.quaternion, V(1, 1, 1)).invert();
    copies = copies.map((c) => outerInv.clone().multiply(c));
    (parent ? parent.obj : root).add(outer);
    const it = newItem(s.id || `anon${items.size}`, s.kind, outer, parent, s);
    const geo = geometry(s), mat = material(s);
    it.mats.push(mat);
    copies.slice(0, 96).forEach((m, i) => {
      const w = new THREE.Group();
      w.matrixAutoUpdate = false; w.matrix.copy(m); w.userData.base = m.clone(); w.userData.delay = Math.min(400, i * 30);
      const mesh = new THREE.Mesh(geo, mat);
      mesh.castShadow = shadows && !(mat.opacity < 0.6);
      mesh.userData.part = it.id;
      mesh.add(new THREE.Mesh(geo, hullMat));
      const edges = edgeGeo(geo);
      if (edges) mesh.add(new THREE.LineSegments(edges, edgeMat));
      w.add(mesh); outer.add(w);
      it.wrappers.push(w); it.meshes.push(mesh);
      it.pts.push(...corners(geo.boundingBox, m));
    });
    it.anchorLocal.copy(geo.boundingBox.getCenter(V())).applyMatrix4(copies[0]);
    it.drop = Math.min(0.6, geo.boundingSphere.radius * 0.6);
    birth(it);
    makeLabel(it);
    refit();
    return it;
  }
  const edgeCache = new Map();
  function edgeGeo(geo) {
    if (edgeCache.has(geo)) return edgeCache.get(geo);
    let e = null;
    if (geo.attributes.position.count < 60000) { e = new THREE.EdgesGeometry(geo, 33); owned.add(e); }
    edgeCache.set(geo, e);
    return e;
  }
  function addGroup(g) {
    const parent = parentObj(g.parent);
    const obj = new THREE.Group();
    obj.position.copy(vec(g.at, V()));
    obj.quaternion.copy(eulerQ(g.rotate));
    (parent ? parent.obj : root).add(obj);
    const it = newItem(g.id, "group", obj, parent, g);
    it.born = performance.now() - 5000;
    makeLabel(it);
    return it;
  }
  function addLink(l) {
    const a = vec(l.from, V()), b = vec(l.to, V(1, 0, 0));
    const color = new THREE.Color(REAL[l.color] || colorOf(l.color || "ink"));
    const len = Math.max(0.01, a.distanceTo(b)), dir = b.clone().sub(a).normalize();
    const r = clamp(len * 0.018, 0.012, 0.05), head = l.arrow === false ? 0 : clamp(len * 0.14, 0.08, 0.35);
    const outer = new THREE.Group(); outer.position.copy(a);
    root.add(outer);
    const it = newItem(l.id || `link${items.size}`, "link", outer, null, l);
    const mat = new THREE.MeshStandardMaterial({ color, roughness: 0.5, metalness: 0 });
    mat.userData.baseEmissive = 0; mat.userData.baseColor = new THREE.Color(0);
    owned.add(mat); it.mats.push(mat);
    const w = new THREE.Group(); w.matrixAutoUpdate = false; w.userData.base = new THREE.Matrix4(); w.userData.delay = 0;
    const q = new THREE.Quaternion().setFromUnitVectors(V(0, 1, 0), dir);
    const shaftG = new THREE.CylinderGeometry(r, r, Math.max(0.01, len - head), 12); owned.add(shaftG);
    const shaft = new THREE.Mesh(shaftG, mat);
    shaft.position.copy(dir.clone().multiplyScalar((len - head) / 2)); shaft.quaternion.copy(q);
    w.add(shaft);
    if (head) {
      const hg = new THREE.ConeGeometry(r * 3, head, 20); owned.add(hg);
      const hm = new THREE.Mesh(hg, mat);
      hm.position.copy(dir.clone().multiplyScalar(len - head / 2)); hm.quaternion.copy(q);
      w.add(hm);
    }
    outer.add(w); it.wrappers.push(w);
    it.pts.push(V(), dir.clone().multiplyScalar(len));
    it.anchorLocal.copy(dir.clone().multiplyScalar(len / 2));
    it.drop = 0;
    birth(it);
    makeLabel(it);
    refit();
    return it;
  }

  // ---------- motions ----------
  function descendants(it, out = []) { out.push(it); it.children.forEach((c) => descendants(c, out)); return out; }
  function tweenPos(it, to, secs) { it.twPos = { t0: performance.now(), dur: secs * 1000, from: it.pos.clone(), to: to.clone() }; it.toPos.copy(to); }
  function tweenRot(it, toQ, secs) { it.twRot = { t0: performance.now(), dur: secs * 1000, from: it.quat.clone(), to: toQ.clone() }; it.toQuat.copy(toQ); }
  function motion(m) {
    const it = m.part ? items.get(m.part) : null;
    const secs = clamp(num(m.secs, 0.9), 0.15, 6);
    switch (m.act) {
      case "move": if (it) tweenPos(it, m.by ? it.toPos.clone().add(vec(m.to, V())) : vec(m.to, V()), secs); break;
      case "rotate": {
        if (!it) break;
        const deg = isFinite(+m.deg) ? +m.deg : 90, ax = axisOf(m.axis);
        const s2 = num(m.secs, clamp(Math.abs(deg) / 150, 0.6, 2.4));
        it.twRot = { t0: performance.now(), dur: s2 * 1000, from: it.quat.clone(), axis: ax, deg, pivot: m.pivot ? vec(m.pivot, V()) : null, pos0: it.pos.clone() };
        const R = new THREE.Quaternion().setFromAxisAngle(ax, deg * RAD);
        it.toQuat.copy(R.clone().multiply(it.quat));
        if (m.pivot) { const pv = vec(m.pivot, V()); it.toPos.copy(it.pos.clone().sub(pv).applyQuaternion(R).add(pv)); it.twPos = null; }
        break;
      }
      case "spin": if (it) { it.spinAxis = axisOf(m.axis); it.spinSpeed = clamp(isFinite(+m.speed) ? +m.speed : 1, -6, 6) * Math.PI * 2; } break;
      case "explode": {
        const k = clamp(isFinite(+m.k) ? +m.k : 1, 0, 3);
        const b = computeBounds(null, true);
        if (!b) break;
        const tops = [...items.values()].filter((x) => !x.parent && x.kind !== "link");
        tops.forEach((x, i) => {
          const d = x.homePos.clone().sub(b.center);
          if (d.lengthSq() < 1e-6) d.set(0, 1, 0).applyAxisAngle(V(0, 0, 1), (i % 2 ? 1 : -1) * 0.4 * i);
          const len = d.length(); d.normalize();
          tweenPos(x, x.homePos.clone().addScaledVector(d, k * (b.R * 0.35 + len * 0.6)), 1.1);
        });
        break;
      }
      case "assemble":
        items.forEach((x) => { if (x.kind !== "link") { tweenPos(x, x.homePos, 1.0); tweenRot(x, x.homeQuat, 1.0); } });
        break;
      case "glow": if (it) {
        const c = new THREE.Color(m.color ? REAL[m.color] || colorOf(m.color) : "#ffb43a");
        descendants(it).forEach((x) => { x.glow = { t0: performance.now(), dur: clamp(num(m.secs, 2.4), 0.6, 8) * 1000, color: c }; });
        if (it.tag) { it.tag.classList.add("hot"); setTimeout(() => it.tag && it.tag.classList.remove("hot"), clamp(num(m.secs, 2.4), 0.6, 8) * 1000); }
      } break;
      case "focus": focusIt = it || null; refit(); break;
    }
    layoutDirty = true;
    lastInteract = performance.now();
    wake();
  }

  function updateItem(it, now, dt) {
    let busy = false;
    if (it.twPos) {
      const k = clamp((now - it.twPos.t0) / it.twPos.dur, 0, 1);
      it.pos.lerpVectors(it.twPos.from, it.twPos.to, easeInOut(k));
      if (k >= 1) { it.twPos = null; layoutDirty = true; } else busy = true;
    }
    if (it.twRot) {
      const tw = it.twRot, k = clamp((now - tw.t0) / tw.dur, 0, 1), e = easeInOut(k);
      if (tw.axis) {
        const R = new THREE.Quaternion().setFromAxisAngle(tw.axis, tw.deg * RAD * e);
        it.quat.copy(R).multiply(tw.from);
        if (tw.pivot) it.pos.copy(tw.pos0).sub(tw.pivot).applyQuaternion(R).add(tw.pivot);
      } else it.quat.slerpQuaternions(tw.from, tw.to, e);
      if (k >= 1) { it.twRot = null; layoutDirty = true; } else busy = true;
    }
    it.obj.position.copy(it.pos);
    it.obj.quaternion.copy(it.quat);
    if (it.spinAxis) {
      it.spinCur += (it.spinSpeed - it.spinCur) * Math.min(1, dt * 1.6);
      it.spinAngle += it.spinCur * dt;
      it.obj.quaternion.multiply(new THREE.Quaternion().setFromAxisAngle(it.spinAxis, it.spinAngle));
      if (Math.abs(it.spinCur) > 1e-3) busy = true;
    }
    if (it.born) {
      let growing = false;
      it.wrappers.forEach((w) => {
        if (w.userData.done) return;
        const k = clamp((now - it.born - w.userData.delay) / 650, 0, 1);
        if (k >= 1) { w.matrix.copy(w.userData.base); w.userData.done = true; w.visible = true; return; }
        growing = true;
        w.visible = k > 0;
        const sc = Math.max(0.001, backOut(k));
        tmpM.makeScale(sc, sc, sc);
        w.matrix.copy(w.userData.base).multiply(tmpM);
        w.matrix.elements[13] += (1 - easeOut(k)) * it.drop;
      });
      it.grown = clamp((now - it.born) / 650, 0, 1);
      if (growing) busy = true;
    }
    if (it.glow) {
      const g = it.glow, t = now - g.t0;
      it.mats.forEach((m) => {
        if (t >= g.dur) { m.emissive.copy(m.userData.baseColor); m.emissiveIntensity = m.userData.baseEmissive; return; }
        const fade = 1 - clamp((t - (g.dur - 400)) / 400, 0, 1);
        m.emissive.copy(g.color);
        m.emissiveIntensity = Math.max(m.userData.baseEmissive, 0.85 * (0.5 - 0.5 * Math.cos((t / 700) * Math.PI * 2)) * fade + 0.15 * fade);
      });
      if (t >= g.dur) it.glow = null; else busy = true;
    }
    return busy;
  }

  // ---------- framing ----------
  function restMatrix(it) {
    const m = new THREE.Matrix4().compose(it.toPos, it.toQuat, V(1, 1, 1));
    return it.parent ? restMatrix(it.parent).multiply(m) : m;
  }
  function computeBounds(only, home) {
    const list = only ? descendants(only) : [...items.values()];
    const S = [];
    list.forEach((it) => {
      if (!it.pts.length) return;
      const m = home && !it.parent ? new THREE.Matrix4().compose(it.homePos, it.homeQuat, V(1, 1, 1)) : restMatrix(it);
      it.pts.forEach((p) => S.push(p.clone().applyMatrix4(m)));
    });
    if (!S.length) return null;
    const box = new THREE.Box3().setFromPoints(S);
    const center = box.getCenter(V());
    let R = 0.2;
    S.forEach((p) => { R = Math.max(R, Math.hypot(p.x - center.x, p.z - center.z)); });
    return { center, R, y0: box.min.y, y1: box.max.y };
  }
  const colW = () => clamp(W * 0.22, 72, 160);
  const hasLabels = () => [...items.values()].some((it) => it.tag);
  function refit() {
    const all = computeBounds(null);
    if (!all) return;
    bounds = all;
    const b = (focusIt && computeBounds(focusIt)) || all;
    wantTarget.copy(b.center);
    const tanH = Math.tan((camera.fov * RAD) / 2), aspect = W / H;
    const fitDist = (b, fracW, fracH) => {
      const dW = b.R / (fracW * tanH * aspect) + b.R * 0.3;
      const h2 = ((b.y1 - b.y0) / 2) * Math.cos(wantTilt) + b.R * Math.sin(Math.abs(wantTilt));
      return Math.max(0.8, dW, h2 / (fracH * tanH) + b.R * 0.3);
    };
    const full = fitDist(all, hasLabels() ? Math.max(0.45, (W - 2 * colW() + 10) / W) : 0.86, 0.82);
    // A focused part fills about a third of the view, but the camera never dives inside the model.
    wantDist = b === all ? full : Math.max(full * 0.5, fitDist(b, 0.32, 0.38));
    if (fast || dist === 8) { dist = wantDist; target.copy(wantTarget); }
    layoutDirty = true;
    wake();
  }

  // ---------- labels in side columns ----------
  const proj = V();
  function anchorScreen(it, out) {
    proj.copy(it.anchorLocal);
    it.obj.localToWorld(proj);
    proj.project(camera);
    out.x = (proj.x * 0.5 + 0.5) * W; out.y = (-proj.y * 0.5 + 0.5) * H; out.z = proj.z;
    return out;
  }
  function groupAnchor(it) {
    const box = new THREE.Box3();
    descendants(it).forEach((d) => d.meshes.forEach((m) => box.expandByObject(m)));
    if (!box.isEmpty()) it.anchorLocal.copy(it.obj.worldToLocal(box.getCenter(V())));
  }
  function layoutLabels() {
    lastLayout = performance.now(); layoutDirty = false;
    scene.updateMatrixWorld();
    const focusSet = focusIt ? descendants(focusIt) : null;
    const list = [...items.values()].filter((it) => it.tag && it.grown > 0.5 && (it.kind !== "group" || it.children.length) && (!focusSet || focusSet.includes(it)));
    const a = {};
    list.forEach((it) => {
      if (it.kind === "group") groupAnchor(it);
      anchorScreen(it, a); it.ax = a.x; it.ay = a.y;
      const want = a.x < W / 2 ? "L" : "R";
      if (!it.side || (it.side === "L" && a.x > W * 0.64) || (it.side === "R" && a.x < W * 0.36)) it.side = want;
    });
    // Keep the two columns roughly balanced.
    for (let guard = 0; guard < list.length; guard++) {
      const L = list.filter((i) => i.side === "L"), R = list.filter((i) => i.side === "R");
      const big = L.length > R.length + 1 ? L : R.length > L.length + 1 ? R : null;
      if (!big) break;
      big.sort((p, q) => Math.abs(p.ax - W / 2) - Math.abs(q.ax - W / 2))[0].side = big === L ? "R" : "L";
    }
    const cw = colW(), pad = float ? 6 : 10, gap = 8, top = float ? 8 : 12, bottom = H - (float ? 8 : 12);
    ["L", "R"].forEach((side) => {
      const col = list.filter((i) => i.side === side).sort((p, q) => p.ay - q.ay);
      col.forEach((it) => { it.tag.style.width = `${cw}px`; it.tag.style.textAlign = side === "L" ? "right" : "left"; it.h = it.tag.offsetHeight || 20; it.wy = it.ay - it.h / 2; });
      for (let i = 1; i < col.length; i++) col[i].wy = Math.max(col[i].wy, col[i - 1].wy + col[i - 1].h + gap);
      if (col.length) {
        const over = col[col.length - 1].wy + col[col.length - 1].h - bottom;
        if (over > 0) col.forEach((it) => (it.wy -= over));
        for (let i = 0; i < col.length; i++) col[i].wy = Math.max(col[i].wy, i ? col[i - 1].wy + col[i - 1].h + gap : top);
      }
      col.forEach((it) => {
        // Floating labels are chips sized to their text (CSS); right-align left-column chips.
        it.w = float ? Math.min(cw, it.tag.offsetWidth || cw) : cw;
        it.lx = side === "L" ? pad + cw - it.w : W - pad - cw; it.ly = it.wy;
        if (it.cx === null) { it.cx = it.lx; it.cy = it.ly; }
      });
    });
  }
  function updateLabels(dt, now) {
    if (layoutDirty || now - lastLayout > 2500) layoutLabels();
    let busy = false;
    const a = {}, k = 1 - Math.exp(-dt * 7);
    items.forEach((it) => {
      if (!it.tag) return;
      anchorScreen(it, a);
      const inView = a.x > -4 && a.x < W + 4 && a.y > -4 && a.y < H + 4 && a.z < 1;
      const inFocus = !focusIt || descendants(focusIt).includes(it);
      const show = !!it.side && it.grown > 0.5 && it.obj.visible && inView && inFocus;
      if (show !== it.shown) { it.shown = show; it.tag.classList.toggle("on", show); it.line.style.opacity = it.dot.style.opacity = show ? "1" : "0"; }
      if (!show) return;
      if (Math.abs(it.cx - it.lx) + Math.abs(it.cy - it.ly) > 0.3) { it.cx += (it.lx - it.cx) * k; it.cy += (it.ly - it.cy) * k; busy = true; }
      it.tag.style.transform = `translate(${it.cx.toFixed(1)}px, ${it.cy.toFixed(1)}px)`;
      const cw = colW(), my = it.cy + Math.min(it.h || 20, 26) / 2;
      const ex = it.side === "L" ? it.cx + (it.w || cw) + 5 : it.cx - 5, sx = it.side === "L" ? ex + 10 : ex - 10;
      it.line.setAttribute("points", `${ex.toFixed(1)},${my.toFixed(1)} ${sx.toFixed(1)},${my.toFixed(1)} ${a.x.toFixed(1)},${a.y.toFixed(1)}`);
      it.dot.setAttribute("cx", a.x.toFixed(1)); it.dot.setAttribute("cy", a.y.toFixed(1));
    });
    return busy;
  }

  // ---------- interaction ----------
  const el = renderer.domElement;
  el.addEventListener("pointerdown", (e) => { dragging = true; last = [e.clientX, e.clientY]; el.setPointerCapture(e.pointerId); lastInteract = performance.now(); wake(); });
  el.addEventListener("pointermove", (e) => {
    if (!dragging) return;
    yaw += (e.clientX - last[0]) * 0.01;
    wantTilt = tilt = clamp(tilt + (e.clientY - last[1]) * 0.008, -0.2, 1.35);
    last = [e.clientX, e.clientY];
    lastInteract = performance.now();
    wake();
  });
  const up = () => { if (!dragging) return; dragging = false; resumeAt = performance.now() + 900; layoutDirty = true; wake(); };
  el.addEventListener("pointerup", up);
  el.addEventListener("pointercancel", up);
  el.addEventListener("wheel", (e) => { zoom = clamp(zoom * (1 + e.deltaY * 0.001), 0.45, 2.5); e.preventDefault(); lastInteract = performance.now(); wake(); }, { passive: false });
  wrap.addEventListener("pointerenter", () => { lastInteract = performance.now(); wake(); });
  const ro = typeof ResizeObserver !== "undefined" ? new ResizeObserver(() => {
    const w = Math.max(200, wrap.clientWidth), h = Math.max(160, wrap.clientHeight);
    if (Math.abs(w - W) < 1 && Math.abs(h - H) < 1) return;
    W = w; H = h; renderer.setSize(W, H); camera.aspect = W / H; camera.updateProjectionMatrix(); refit();
  }) : null;
  if (ro) ro.observe(wrap);
  const io = typeof IntersectionObserver !== "undefined" ? new IntersectionObserver((es) => { visible = es.some((x) => x.isIntersecting); if (visible) wake(); }) : null;
  if (io) io.observe(wrap);
  const onVis = () => { if (!document.hidden) wake(); };
  document.addEventListener("visibilitychange", onVis);

  // ---------- render loop (stops when nothing moves, offscreen, or idle for 3 minutes) ----------
  function wake() { if (!rafId && alive && visible && !document.hidden) { tPrev = performance.now(); rafId = requestAnimationFrame(loop); } }
  function loop() {
    rafId = 0;
    if (!alive) return;
    if (!wrap.isConnected) { dispose(); return; }
    if (!visible || document.hidden) return;
    const now = performance.now(), dt = Math.min(0.05, (now - tPrev) / 1000);
    tPrev = now;
    let busy = dragging;
    const idle = now - lastInteract > 180000;
    const want = dragging || now < resumeAt || idle ? 0 : focusIt ? 0.35 : 1;
    spinK += (want - spinK) * Math.min(1, dt * (want > spinK ? 1.2 : 6));
    if (spinRate && spinK > 0.002) { yaw += dt * spinRate * spinK; busy = true; }
    if (spinRate && Math.abs(want - spinK) > 0.002) busy = true;
    const kk = Math.min(1, dt * 3.5);
    const dWant = wantDist * zoom;
    if (Math.abs(dWant - dist) > 1e-3 * dist || target.distanceToSquared(wantTarget) > 1e-7) busy = true;
    dist += (dWant - dist) * kk;
    target.lerp(wantTarget, kk);
    tilt += (wantTilt - tilt) * kk;
    pivot.rotation.y = yaw;
    root.position.copy(target).negate();
    items.forEach((it) => { if (updateItem(it, now, dt)) busy = true; });
    camera.position.set(0, dist * Math.sin(tilt), dist * Math.cos(tilt));
    camera.lookAt(0, 0, 0);
    if (bounds) {
      const fy = bounds.y0 - target.y - 0.005, R = bounds.R;
      const off = bounds.center.clone().sub(target);
      floor.position.set(off.x, fy, off.z); floor.scale.setScalar(R * 8);
      blob.position.set(off.x, fy + 0.002, off.z); blob.scale.setScalar(R * (float ? 2.1 : 2.6));
      if (shadows) {
        key.position.set(3, 5, 4).normalize().multiplyScalar(R * 6);
        const sc = key.shadow.camera;
        sc.left = sc.bottom = -R * 1.6; sc.right = sc.top = R * 1.6; sc.near = R * 2; sc.far = R * 12;
        sc.updateProjectionMatrix();
      }
    }
    hullMat.uniforms.uRes.value.set(W * PR, H * PR);
    renderer.render(scene, camera);
    if (updateLabels(dt, now)) busy = true;
    if (busy) rafId = requestAnimationFrame(loop);
  }

  function apply(o, dur) {
    lastInteract = performance.now();
    try {
      if (o.t === "shape") addShape(o);
      else if (o.t === "link") addLink(o);
      else if (o.t === "group3d") addGroup(o);
      else if (o.t === "motion3d") motion(o);
    } catch (e) { console.warn("3d", e); }
    wake();
  }

  function dispose() {
    if (!alive) return;
    alive = false;
    if (rafId) cancelAnimationFrame(rafId);
    if (ro) ro.disconnect();
    if (io) io.disconnect();
    document.removeEventListener("visibilitychange", onVis);
    owned.forEach((x) => x.dispose());
    [hullMat, edgeMat, floor.geometry, floor.material, blob.geometry, blob.material].forEach((x) => x.dispose());
    if (envRT) envRT.dispose();
    renderer.dispose();
    renderer.forceContextLoss();
    items.clear();
  }
  wake();
  return { add: (s) => apply({ ...s, t: "shape" }), link: (l) => apply({ ...l, t: "link" }), apply, dispose, el: wrap };
}
