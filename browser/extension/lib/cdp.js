// chrome.debugger (CDP) plumbing: attach on demand, detach when idle, auto-handle JS dialogs.

import { KiteError, errorMessage } from './errors.js';

const PROTOCOL = '1.3';
export const IDLE_DETACH_MS = 90_000;
export const OBJECT_GROUP = 'kite';

/** tabId -> { lastUsed, timer, dialogs: [] } */
const attached = new Map();
/** Called when the user stops debugging a tab from Chrome's infobar. */
let onUserDetach = () => {};

export function setUserDetachHandler(fn) {
  onUserDetach = fn;
}

export function isAttached(tabId) {
  return attached.has(tabId);
}

function touch(tabId) {
  const st = attached.get(tabId);
  if (!st) return;
  st.lastUsed = Date.now();
  clearTimeout(st.timer);
  st.timer = setTimeout(() => detach(tabId), IDLE_DETACH_MS);
}

function mapAttachError(e) {
  const m = errorMessage(e);
  if (/no tab with/i.test(m)) return new KiteError('no_tab', 'That tab is gone.');
  if (/cannot (access|attach)|chrome:\/\/|chrome-extension:\/\/|devtools:\/\/|webstore|extensions gallery|cannot be scripted/i.test(m)) {
    return new KiteError('cannot_attach', `Chrome does not allow controlling this page (${m}).`);
  }
  return new KiteError('cannot_attach', m);
}

async function rawSend(tabId, method, params) {
  return chrome.debugger.sendCommand({ tabId }, method, params || {});
}

export async function attach(tabId) {
  if (attached.has(tabId)) {
    touch(tabId);
    return;
  }
  try {
    await chrome.debugger.attach({ tabId }, PROTOCOL);
  } catch (e) {
    const m = errorMessage(e);
    if (/already attached/i.test(m)) {
      // Ours from before a service-worker restart, or someone else's? Ours answers.
      try {
        await rawSend(tabId, 'Runtime.evaluate', { expression: '1', returnByValue: true });
      } catch {
        throw new KiteError('debugger_busy', 'Another debugger is attached to this tab.');
      }
    } else {
      throw mapAttachError(e);
    }
  }
  attached.set(tabId, { lastUsed: Date.now(), timer: null, dialogs: [] });
  touch(tabId);
  // Background tabs render and take input only with focus emulation on.
  await rawSend(tabId, 'Emulation.setFocusEmulationEnabled', { enabled: true }).catch(() => {});
  await rawSend(tabId, 'Page.enable').catch(() => {});
  await rawSend(tabId, 'DOM.enable').catch(() => {});
}

export async function detach(tabId) {
  const st = attached.get(tabId);
  if (st) clearTimeout(st.timer);
  attached.delete(tabId);
  try {
    await chrome.debugger.detach({ tabId });
  } catch {
    // already detached
  }
}

export async function detachAll() {
  await Promise.all([...attached.keys()].map(detach));
}

/** At service-worker start: drop attachments left over from a previous worker. */
export async function detachStale() {
  try {
    const targets = await chrome.debugger.getTargets();
    await Promise.all(
      targets.filter((t) => t.attached && t.tabId != null && !attached.has(t.tabId)).map((t) => chrome.debugger.detach({ tabId: t.tabId }).catch(() => {})),
    );
  } catch {
    // ignore
  }
}

/** Send a CDP command, attaching first. Maps common errors to KiteError codes. */
export async function send(tabId, method, params) {
  await attach(tabId);
  try {
    const r = await rawSend(tabId, method, params);
    touch(tabId);
    return r;
  } catch (e) {
    const m = errorMessage(e);
    if (/not attached|detached/i.test(m)) {
      attached.delete(tabId);
      await attach(tabId);
      return rawSend(tabId, method, params);
    }
    if (/No node with given id|Could not find node|Node with given id does not belong|No node found/i.test(m)) {
      throw new KiteError('stale_ref', 'That element is no longer on the page. Take a new snapshot.');
    }
    if (/No tab with/i.test(m)) throw new KiteError('no_tab', 'That tab is gone.');
    throw new KiteError('cdp_error', `${method}: ${m}`);
  }
}

/** Dialogs (alert/confirm/prompt/beforeunload) seen on this tab since the last call. */
export function takeDialogs(tabId) {
  const st = attached.get(tabId);
  if (!st || !st.dialogs.length) return null;
  const d = st.dialogs;
  st.dialogs = [];
  return d;
}

/** Release remote objects created during one action. */
export async function releaseObjects(tabId) {
  if (!attached.has(tabId)) return;
  await rawSend(tabId, 'Runtime.releaseObjectGroup', { objectGroup: OBJECT_GROUP }).catch(() => {});
}

// --- top-level listeners (registered by background.js at startup) ---

export function onDebuggerEvent(source, method, params) {
  const tabId = source.tabId;
  if (tabId == null) return;
  if (method === 'Page.javascriptDialogOpening') {
    // Never confirm anything on the user's behalf: alerts are acknowledged, confirm/prompt
    // are cancelled, and leaving a page with unsaved changes is allowed (we navigated).
    const type = params.type;
    const accept = type === 'alert' || type === 'beforeunload';
    const st = attached.get(tabId);
    if (st) {
      st.dialogs.push({ type, message: String(params.message || '').slice(0, 300), accepted: accept });
      if (st.dialogs.length > 10) st.dialogs.shift();
    }
    rawSend(tabId, 'Page.handleJavaScriptDialog', { accept }).catch(() => {});
  }
}

export function onDebuggerDetach(source, reason) {
  const tabId = source.tabId;
  if (tabId == null) return;
  const st = attached.get(tabId);
  if (st) clearTimeout(st.timer);
  attached.delete(tabId);
  if (reason === 'canceled_by_user') onUserDetach(tabId);
}

/** Sweep from the keep-alive alarm in case a timer was lost. */
export function sweepIdle() {
  const now = Date.now();
  for (const [tabId, st] of attached) {
    if (now - st.lastUsed > IDLE_DETACH_MS) detach(tabId);
  }
}
