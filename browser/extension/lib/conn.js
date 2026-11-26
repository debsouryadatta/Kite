// The WebSocket link to the Kite app's local bridge (ws://127.0.0.1:4782x/ext).
//
// MV3 notes: the service worker may be stopped at any time. Chrome (116+) keeps it alive
// while WebSocket messages flow, so we ping every 20 s; a 30 s alarm wakes a stopped
// worker so it can reconnect; all state that must survive lives in chrome.storage.
//
// One owner at a time: the bridge keeps the profile that holds it and tells a newcomer to
// stand by (close 4002). "Standby" is kept in chrome.storage.session, so a standby profile
// whose worker restarts stays on standby instead of grabbing the bridge back; it only
// connects once GET /status says the bridge is free. The popup's Reconnect takes over.

import { errorMessage } from './errors.js';

export const PORTS = [47823, 47824, 47825, 47826];
const PROTOCOL = 1;
const PING_MS = 20_000;
const PONG_DEAD_MS = 65_000;
const WELCOME_MS = 3_000;
const MAX_BACKOFF_MS = 30_000;
const CLOSE_REPLACED = 4001;
const CLOSE_BUSY = 4002;
const TRUST_KEY = 'kite.trustedBridgeId';
const PORT_KEY = 'kite.lastPort';
const STANDBY_KEY = 'kite.standby';

const st = {
  ws: null,
  state: 'disconnected', // connecting | connected | disconnected | standby | untrusted
  port: null,
  lastError: '',
  connecting: false,
  backoff: 1000,
  retryTimer: null,
  pingTimer: null,
  lastPong: 0,
  connectedAt: 0,
  bridgeId: null,
};

let handleRequest = async () => ({});
let onState = () => {};

export function configure({ onRequest, onStateChange }) {
  if (onRequest) handleRequest = onRequest;
  if (onStateChange) onState = onStateChange;
}

export function connectionStatus() {
  return {
    state: st.state,
    port: st.port,
    lastError: st.lastError,
    connectedAt: st.connectedAt,
    bridgeId: st.bridgeId ? `${st.bridgeId.slice(0, 8)}…` : null,
  };
}

function setState(state, err) {
  st.state = state;
  if (err !== undefined) st.lastError = err;
  onState(st.state);
}

/** Stand by (persisted across worker restarts) until the bridge is free. */
function standBy(why) {
  setState('standby', why || 'Another Chrome profile is connected to Kite.');
  chrome.storage.session.set({ [STANDBY_KEY]: { at: Date.now() } }).catch(() => {});
}

function clearStandby() {
  chrome.storage.session.remove(STANDBY_KEY).catch(() => {});
}

async function persistedStandby() {
  try {
    return !!(await chrome.storage.session.get(STANDBY_KEY))[STANDBY_KEY];
  } catch {
    return false;
  }
}

function browserName() {
  const brands = (navigator.userAgentData && navigator.userAgentData.brands) || [];
  const b = brands.find((x) => !/not.?a.?brand|chromium/i.test(x.brand)) || brands.find((x) => /chromium/i.test(x.brand));
  if (b) return `${b.brand} ${b.version}`;
  const m = /Chrome\/([\d.]+)/.exec(navigator.userAgent);
  return m ? `Chrome ${m[1]}` : 'Chromium';
}

/** Open a socket on one port and complete the hello/welcome handshake. Resolves
 * `{ws, welcome}`, `{busy: true}` (another profile holds the bridge) or `{error}`. */
function tryPort(port, takeover) {
  return new Promise((resolve) => {
    let settled = false;
    let ws;
    const finish = (val, why) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      if (!val && ws) {
        ws.onopen = ws.onmessage = ws.onerror = ws.onclose = null;
        try {
          ws.close();
        } catch {
          // ignore
        }
      }
      resolve(val ? { ws, welcome: val } : why === 'busy' ? { busy: true, error: why } : { error: why });
    };
    const timer = setTimeout(() => finish(null, 'no answer'), WELCOME_MS);
    try {
      ws = new WebSocket(`ws://127.0.0.1:${port}/ext`);
    } catch (e) {
      finish(null, errorMessage(e));
      return;
    }
    ws.onopen = () => {
      ws.send(JSON.stringify({ type: 'hello', version: chrome.runtime.getManifest().version, browser: browserName(), protocol: PROTOCOL, takeover: !!takeover }));
    };
    ws.onmessage = (ev) => {
      let m;
      try {
        m = JSON.parse(ev.data);
      } catch {
        finish(null, 'not a Kite bridge');
        return;
      }
      if (m && m.type === 'welcome' && m.app === 'kite-bridge' && typeof m.bridge_id === 'string') {
        // Requests can follow the welcome at once: hold them until adopt() takes over.
        const early = [];
        ws.onmessage = (e) => early.push(e.data);
        ws.onclose = null;
        ws.kiteEarly = early;
        finish(m);
      } else if (m && m.type === 'busy' && m.app === 'kite-bridge') {
        finish(null, 'busy');
      } else {
        finish(null, 'not a Kite bridge');
      }
    };
    ws.onerror = () => finish(null, 'refused');
    ws.onclose = (ev) => finish(null, ev && ev.code === CLOSE_BUSY ? 'busy' : 'closed');
  });
}

/** Trust on first use: remember the bridge's id; refuse a different one until the user says so. */
async function checkTrust(bridgeId) {
  const got = await chrome.storage.local.get(TRUST_KEY);
  const trusted = got[TRUST_KEY];
  if (!trusted) {
    await chrome.storage.local.set({ [TRUST_KEY]: bridgeId });
    return true;
  }
  return trusted === bridgeId;
}

/**
 * Connect to the bridge. Automatic calls (worker start, alarm, retry) never take the bridge
 * from another profile: a persisted standby or a busy bridge keeps this profile on standby.
 * `takeover` (the popup's Reconnect) asks the bridge to switch to this profile.
 */
export async function connect({ takeover = false } = {}) {
  if (st.connecting || (st.ws && st.ws.readyState <= 1)) return;
  if (!takeover && (st.state === 'standby' || st.state === 'untrusted')) return;
  st.connecting = true;
  clearTimeout(st.retryTimer);
  try {
    const saved = (await chrome.storage.local.get(PORT_KEY))[PORT_KEY];
    if (!takeover && (await persistedStandby()) && !(await bridgeIsFree(saved))) {
      // This worker restarted while another profile held the bridge: keep standing by.
      standBy();
      return;
    }
    setState('connecting');
    const order = [saved, ...PORTS.filter((p) => p !== saved)].filter((p) => PORTS.includes(p));
    let untrusted = false;
    for (const port of order) {
      const r = await tryPort(port, takeover);
      if (r.busy) {
        standBy();
        chrome.storage.local.set({ [PORT_KEY]: port }).catch(() => {});
        return;
      }
      if (!r.ws) continue;
      if (!(await checkTrust(r.welcome.bridge_id))) {
        untrusted = true;
        r.ws.onclose = null;
        r.ws.close();
        continue;
      }
      adopt(r.ws, port, r.welcome);
      chrome.storage.local.set({ [PORT_KEY]: port }).catch(() => {});
      return;
    }
    if (untrusted) {
      setState('untrusted', 'The Kite app answering on this Mac is not the one this extension paired with. If you reset Kite, open this popup and choose "Trust this Kite".');
    } else {
      setState('disconnected', 'Kite is not running (nothing on ports 47823–47826).');
      scheduleRetry();
    }
  } catch (e) {
    setState('disconnected', errorMessage(e));
    scheduleRetry();
  } finally {
    st.connecting = false;
  }
}

function scheduleRetry() {
  clearTimeout(st.retryTimer);
  const wait = st.backoff;
  st.backoff = Math.min(st.backoff * 2, MAX_BACKOFF_MS);
  // If the worker is stopped first, the keep-alive alarm picks this up instead.
  st.retryTimer = setTimeout(() => connect(), wait);
}

function adopt(ws, port, welcome) {
  if (ws.readyState !== WebSocket.OPEN) {
    // Closed while we checked trust: try again shortly.
    setState('disconnected', 'Connection to Kite closed.');
    scheduleRetry();
    return;
  }
  st.ws = ws;
  st.port = port;
  st.bridgeId = welcome.bridge_id;
  st.backoff = 1000;
  st.lastPong = Date.now();
  st.connectedAt = Date.now();
  clearStandby();
  setState('connected', '');
  ws.onmessage = (ev) => onMessage(ws, ev.data);
  for (const raw of ws.kiteEarly || []) onMessage(ws, raw);
  ws.kiteEarly = null;
  ws.onerror = () => {};
  ws.onclose = (ev) => {
    if (st.ws !== ws) return;
    clearInterval(st.pingTimer);
    st.ws = null;
    st.connectedAt = 0;
    if (ev.code === CLOSE_REPLACED) {
      // Another Chrome profile took over; stay quiet until it goes away (see wake()).
      standBy('Another Chrome profile is connected to Kite.');
    } else {
      setState('disconnected', ev.reason || 'Connection to Kite closed.');
      scheduleRetry();
    }
  };
  clearInterval(st.pingTimer);
  st.pingTimer = setInterval(() => {
    if (st.ws !== ws) return;
    if (Date.now() - st.lastPong > PONG_DEAD_MS) {
      ws.close(4000, 'no pong');
      return;
    }
    send(ws, { type: 'ping', t: Date.now() });
  }, PING_MS);
}

function send(ws, obj) {
  if (ws.readyState !== WebSocket.OPEN) return false;
  try {
    ws.send(JSON.stringify(obj));
    return true;
  } catch {
    return false;
  }
}

async function onMessage(ws, raw) {
  let m;
  try {
    m = JSON.parse(raw);
  } catch {
    return;
  }
  if (!m || typeof m !== 'object') return;
  if (m.type === 'pong') {
    st.lastPong = Date.now();
    return;
  }
  st.lastPong = Date.now();
  if (m.id == null || typeof m.action !== 'string') return;
  const reply = await handleRequest(m);
  send(ws, { id: m.id, ...reply });
}

/** Called from the keep-alive alarm and on worker start. */
export async function wake() {
  if (st.state === 'untrusted') return;
  if (st.state === 'standby' || (!st.ws && (await persistedStandby()))) {
    // Only connect again once the other profile has gone.
    const port = st.port || (await chrome.storage.local.get(PORT_KEY).catch(() => ({})))[PORT_KEY];
    if (!(await bridgeIsFree(port))) {
      if (st.state !== 'standby') standBy();
      return;
    }
    clearStandby();
    setState('disconnected', '');
  }
  if (!st.ws && !st.connecting) connect();
}

async function bridgeIsFree(port) {
  if (!port) return true;
  try {
    const ctl = new AbortController();
    const t = setTimeout(() => ctl.abort(), 2000);
    const r = await fetch(`http://127.0.0.1:${port}/status`, { signal: ctl.signal, cache: 'no-store' });
    clearTimeout(t);
    const j = await r.json();
    return j.app !== 'kite-bridge' || !j.connected;
  } catch {
    return true;
  }
}

/** Popup "Reconnect": drop the socket and connect now, taking the bridge over from any
 * other profile (the user chose this one). */
export async function reconnect() {
  st.backoff = 1000;
  clearStandby();
  if (st.state === 'standby' || st.state === 'untrusted') setState('disconnected', '');
  if (st.ws) {
    const ws = st.ws;
    st.ws = null;
    ws.onclose = null;
    clearInterval(st.pingTimer);
    ws.close(1000, 'reconnect');
  }
  await connect({ takeover: true });
}

/** Popup "Trust this Kite": forget the pinned bridge id, then reconnect. */
export async function resetTrust() {
  await chrome.storage.local.remove(TRUST_KEY);
  await reconnect();
}
