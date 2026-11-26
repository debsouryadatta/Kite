// Kite Browser Bridge: service worker.
// Every listener is registered synchronously at the top level, as MV3 requires, so events
// that wake a stopped worker are delivered.

import { KiteError, errorMessage, withTimeout } from './lib/errors.js';
import { detachStale, onDebuggerDetach, onDebuggerEvent, setUserDetachHandler, sweepIdle } from './lib/cdp.js';
import { configure, connect, connectionStatus, reconnect, resetTrust, wake } from './lib/conn.js';
import { forgetTab, runAction } from './lib/actions.js';
import { dropTabEverywhere, loadSessions, sessionCount } from './lib/sessions.js';

const ALARM = 'kite-keepalive';
const MAX_TIMEOUT_MS = 120_000;

// Startup work every request waits for: restore sessions, drop stale debugger sessions.
const ready = (async () => {
  await loadSessions();
  await detachStale();
})();

// One queue per session so a task's steps never interleave; different sessions run in parallel.
const queues = new Map();
function enqueue(session, fn) {
  const prev = queues.get(session) || Promise.resolve();
  const run = prev.catch(() => {}).then(fn);
  const tail = run.catch(() => {});
  queues.set(session, tail);
  tail.then(() => {
    if (queues.get(session) === tail) queues.delete(session);
  });
  return run;
}

async function onRequest(msg) {
  const session = typeof msg.session === 'string' && msg.session.trim() ? msg.session.trim().slice(0, 100) : 'default';
  const timeout = Math.min(MAX_TIMEOUT_MS, Math.max(500, Number(msg.timeout_ms) || 25_000));
  const args = msg.args && typeof msg.args === 'object' && !Array.isArray(msg.args) ? msg.args : {};
  const started = Date.now();
  try {
    await withTimeout(ready, timeout, 'starting up');
    const deadline = started + timeout;
    const data = await enqueue(session, () => withTimeout(runAction(msg.action, args, session, { deadline }), Math.max(1, deadline - Date.now()), msg.action));
    console.info(`[kite] ${msg.action} ok ${Date.now() - started}ms`);
    return { ok: true, data: data === undefined ? null : data };
  } catch (e) {
    const code = e instanceof KiteError ? e.code : 'error';
    // Action names and error codes only: never page content or typed text.
    console.info(`[kite] ${msg.action} failed ${code} ${Date.now() - started}ms`);
    return { ok: false, error: { code, message: errorMessage(e).slice(0, 1000) } };
  }
}

function updateBadge(state) {
  const text = state === 'connected' ? '' : state === 'untrusted' ? '!' : '';
  chrome.action.setBadgeText({ text }).catch(() => {});
  chrome.action.setBadgeBackgroundColor({ color: '#C2410C' }).catch(() => {});
  const label = { connected: 'connected to Kite', connecting: 'connecting…', standby: 'standing by (another profile is connected)', untrusted: 'needs your OK' }[state] || 'Kite app not found';
  chrome.action.setTitle({ title: `Kite Browser Bridge: ${label}` }).catch(() => {});
}

configure({ onRequest, onStateChange: updateBadge });

setUserDetachHandler((tabId) => {
  // The user pressed "Cancel" on Chrome's debugging bar: hand the tab back for good.
  dropTabEverywhere(tabId);
  forgetTab(tabId);
});

chrome.debugger.onEvent.addListener(onDebuggerEvent);
chrome.debugger.onDetach.addListener(onDebuggerDetach);

chrome.tabs.onRemoved.addListener((tabId) => {
  dropTabEverywhere(tabId);
  forgetTab(tabId);
});

function ensureAlarm() {
  chrome.alarms.get(ALARM).then((a) => {
    if (!a) chrome.alarms.create(ALARM, { periodInMinutes: 0.5 });
  });
}

chrome.alarms.onAlarm.addListener((a) => {
  if (a.name !== ALARM) return;
  sweepIdle();
  wake();
});

chrome.runtime.onInstalled.addListener(() => {
  ensureAlarm();
  connect();
});

chrome.runtime.onStartup.addListener(() => {
  ensureAlarm();
  connect();
});

// Popup <-> worker. Only our own extension pages can send runtime messages without
// "externally_connectable", which we do not declare.
chrome.runtime.onMessage.addListener((msg, sender, sendResponse) => {
  if (sender.id !== chrome.runtime.id) return false;
  const status = () => ({ ...connectionStatus(), version: chrome.runtime.getManifest().version, extId: chrome.runtime.id, sessions: sessionCount() });
  if (msg && msg.type === 'status') {
    ready.then(() => sendResponse(status()));
    wake();
    return true;
  }
  if (msg && msg.type === 'reconnect') {
    reconnect().then(() => sendResponse(status()));
    return true;
  }
  if (msg && msg.type === 'trust') {
    resetTrust().then(() => sendResponse(status()));
    return true;
  }
  return false;
});

// Any wake-up (event, alarm, popup) starts a connection attempt.
ensureAlarm();
updateBadge('disconnected');
connect();
