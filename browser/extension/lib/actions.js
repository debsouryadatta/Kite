// The bridge actions. Each takes (args, sessionName, ctx) and returns JSON data or throws KiteError.

import { KiteError, fail, sleep } from './errors.js';
import { OBJECT_GROUP, detach, releaseObjects, send, takeDialogs } from './cdp.js';
import { parseCombo } from './keys.js';
import { DESCRIBE_FIELD_FN, sensitiveReason } from './safety.js';
import { filterLines, newRefs, pageText, renderAX } from './snapshot.js';
import {
  addBorrowed, addOwned, deleteSession, dropTab, forgetRefs, getSession, groupTab, groupTitle, isOwned, loadRefs,
  retitleGroups, storeRefs,
} from './sessions.js';

const DEFAULT_SNAPSHOT_CHARS = 12_000;
const MAX_EVAL_CHARS = 50_000;
const SNAP_CACHE_MAX = 8;
const SNAP_CACHE_TTL = 5 * 60_000;
const PAPER = { letter: [8.5, 11], a4: [8.27, 11.69], legal: [8.5, 14], a3: [11.69, 16.54], tabloid: [11, 17] };
const BUTTONS = { left: 1, right: 2, middle: 4 };
const IS_MAC = /Mac/i.test(globalThis.navigator?.userAgent || '');

/** tabId -> { id, text, url, title, at } */
const snapCache = new Map();
let snapSeq = 0;

// ---------- helpers ----------

function str(v, name, { required = false } = {}) {
  if (v === undefined || v === null) {
    if (required) fail('bad_request', `missing ${name}`);
    return '';
  }
  if (typeof v !== 'string') fail('bad_request', `${name} must be a string`);
  return v;
}

function int(v, name, def, min, max) {
  if (v === undefined || v === null) return def;
  const n = Number(v);
  if (!Number.isFinite(n)) fail('bad_request', `${name} must be a number`);
  return Math.min(max, Math.max(min, Math.round(n)));
}

function checkUrl(url) {
  if (url === 'about:blank') return url;
  let u;
  try {
    u = new URL(url);
  } catch {
    fail('bad_url', `Not a valid absolute URL: ${String(url).slice(0, 200)}`);
  }
  if (u.protocol !== 'http:' && u.protocol !== 'https:') fail('bad_url', `Only http(s) URLs can be opened (got ${u.protocol}).`);
  return u.href;
}

async function liveTab(tabId) {
  try {
    return await chrome.tabs.get(tabId);
  } catch {
    return null;
  }
}

/** The session's current tab, verified alive. */
async function currentTab(sessionName) {
  const s = getSession(sessionName);
  if (!s || s.current == null) fail('no_tab', 'This session has no tab yet. Call navigate or attach_tab first.');
  const tab = await liveTab(s.current);
  if (!tab) {
    dropTab(s, s.current);
    fail('no_tab', 'The current tab was closed. Call navigate or find_tab.');
  }
  return tab;
}

function tabInfo(t, s) {
  return {
    tab_id: t.id,
    url: t.url || t.pendingUrl || '',
    title: t.title || '',
    active: !!t.active,
    ...(s ? { borrowed: !isOwned(s, t.id), current: s.current === t.id } : {}),
  };
}

function hostOf(s) {
  const v = String(s || '').trim();
  if (!v) return '';
  try {
    return new URL(v.includes('://') ? v : `https://${v}`).hostname.toLowerCase().replace(/^www\./, '');
  } catch {
    return '';
  }
}

function hostMatches(tabUrl, host) {
  const h = hostOf(tabUrl);
  return !!h && !!host && (h === host || h.endsWith(`.${host}`) || host.endsWith(`.${h}`));
}

/** Wait for a tab to finish loading after a navigation we started. */
async function waitForLoad(tabId, ms) {
  const deadline = Date.now() + ms;
  let sawLoading = false;
  let done;
  const finished = new Promise((r) => (done = r));
  const listener = (id, info) => {
    if (id !== tabId) return;
    if (info.status === 'loading') sawLoading = true;
    if (info.status === 'complete' && sawLoading) done(true);
  };
  chrome.tabs.onUpdated.addListener(listener);
  try {
    const started = Date.now();
    while (Date.now() < deadline) {
      const t = await liveTab(tabId);
      if (!t) fail('no_tab', 'The tab closed while loading.');
      if (t.status === 'loading') sawLoading = true;
      // Same-document navigations never report "loading".
      if (t.status === 'complete' && (sawLoading || Date.now() - started > 1500)) return true;
      const r = await Promise.race([finished, sleep(250)]);
      if (r === true) return true;
    }
    return false;
  } finally {
    chrome.tabs.onUpdated.removeListener(listener);
  }
}

async function targetWindowId(s) {
  for (const id of [s.current, ...s.owned].filter((x) => x != null)) {
    const t = await liveTab(id);
    if (t) return t.windowId;
  }
  try {
    const w = await chrome.windows.getLastFocused({ windowTypes: ['normal'] });
    if (w && w.id != null && !w.incognito) return w.id;
  } catch {
    // no window
  }
  const all = await chrome.windows.getAll({ windowTypes: ['normal'] }).catch(() => []);
  const w = all.find((x) => !x.incognito);
  return w ? w.id : null;
}

async function openOwnedTab(s, url) {
  const windowId = await targetWindowId(s);
  let tab;
  if (windowId == null) {
    const w = await chrome.windows.create({ url, focused: false, type: 'normal' });
    tab = w.tabs[0];
  } else {
    tab = await chrome.tabs.create({ url, windowId, active: false });
  }
  addOwned(s, tab.id);
  await groupTab(s, tab);
  return tab;
}

/** Main-frame loader id: changes on every cross-document navigation. */
async function docKey(tabId) {
  const { frameTree } = await send(tabId, 'Page.getFrameTree');
  return `${frameTree.frame.id}:${frameTree.frame.loaderId}`;
}

async function currentRefs(tabId) {
  const refs = await loadRefs(tabId);
  if (!refs) return null;
  const key = await docKey(tabId);
  return refs.doc === key ? refs : { stale: true };
}

/** Resolve an @eN ref or CSS selector to a remote object id. */
async function resolve(tabId, selector) {
  const sel = str(selector, 'selector', { required: true }).trim();
  const m = /^@?(e\d+)$/.exec(sel);
  if (m) {
    const refs = await currentRefs(tabId);
    if (refs && refs.stale) fail('stale_ref', `@${m[1]} is from before the page changed. Take a new snapshot.`);
    const backendNodeId = refs && refs.map[m[1]];
    if (!backendNodeId) fail('no_such_ref', `No @${m[1]} in this tab's latest snapshot.`);
    const { object } = await send(tabId, 'DOM.resolveNode', { backendNodeId, objectGroup: OBJECT_GROUP });
    if (!object || !object.objectId) fail('stale_ref', `@${m[1]} is no longer on the page. Take a new snapshot.`);
    return object.objectId;
  }
  const r = await send(tabId, 'Runtime.evaluate', {
    expression: `document.querySelector(${JSON.stringify(sel)})`,
    objectGroup: OBJECT_GROUP,
  });
  if (r.exceptionDetails) fail('bad_selector', `Invalid selector ${JSON.stringify(sel)}.`);
  if (!r.result || r.result.subtype === 'null' || !r.result.objectId) fail('not_found', `Nothing matches ${JSON.stringify(sel)}.`);
  return r.result.objectId;
}

async function callOn(tabId, objectId, fn, args = [], byValue = true) {
  const r = await send(tabId, 'Runtime.callFunctionOn', {
    objectId,
    functionDeclaration: fn,
    arguments: args.map((value) => ({ value })),
    returnByValue: byValue,
    awaitPromise: true,
    objectGroup: OBJECT_GROUP,
  });
  if (r.exceptionDetails) {
    const d = r.exceptionDetails;
    fail('js_error', String((d.exception && d.exception.description) || d.text || 'script error').slice(0, 300));
  }
  return byValue ? r.result.value : r.result.objectId;
}

async function viewport(tabId) {
  const m = await send(tabId, 'Page.getLayoutMetrics');
  const v = m.cssVisualViewport || m.visualViewport || {};
  const l = m.cssLayoutViewport || m.layoutViewport || {};
  return {
    width: v.clientWidth || l.clientWidth || 0,
    height: v.clientHeight || l.clientHeight || 0,
    pageX: v.pageX || l.pageX || 0,
    pageY: v.pageY || l.pageY || 0,
  };
}

/** Center of the element's first visible quad, in viewport CSS pixels, or null. */
async function centerOf(tabId, objectId) {
  await send(tabId, 'DOM.scrollIntoViewIfNeeded', { objectId }).catch(() => {});
  let quads;
  try {
    ({ quads } = await send(tabId, 'DOM.getContentQuads', { objectId }));
  } catch (e) {
    if (e instanceof KiteError && e.code === 'stale_ref') throw e;
    return null;
  }
  const vp = await viewport(tabId);
  for (const q of quads || []) {
    const xs = [q[0], q[2], q[4], q[6]];
    const ys = [q[1], q[3], q[5], q[7]];
    const minX = Math.max(0, Math.min(...xs));
    const maxX = Math.min(vp.width || Infinity, Math.max(...xs));
    const minY = Math.max(0, Math.min(...ys));
    const maxY = Math.min(vp.height || Infinity, Math.max(...ys));
    if (maxX - minX >= 1 && maxY - minY >= 1) return { x: (minX + maxX) / 2, y: (minY + maxY) / 2 };
  }
  return null;
}

const DESCRIBE_EL_FN = `function () {
  const el = this;
  const t = (el.innerText || el.value || el.getAttribute && (el.getAttribute('aria-label') || el.getAttribute('title')) || '').replace(/\\s+/g, ' ').trim();
  return { tag: (el.tagName || '').toLowerCase(), text: t.slice(0, 80) };
}`;

const HIT_TEST_FN = `function (x, y) {
  const root = this.getRootNode && this.getRootNode().elementFromPoint ? this.getRootNode() : document;
  let hit = root.elementFromPoint(x, y);
  if (!hit) return false;
  if (hit === this || this.contains(hit)) return true;
  // A label for this control also counts.
  return !!(hit.control && hit.control === this) || !!(this.labels && Array.from(this.labels).some((l) => l === hit || l.contains(hit)));
}`;

// ---------- the user's own tabs ----------
// Borrowing a tab the user opened (attach_tab, find_tab {active:true}) and running scripts in
// one (evaluate) need the user's OK first. Kite asks with a needs-you card and then passes
// the approved tab ids as `kite_tabs` / `kite_eval_tabs` (the bridge drops any `kite_*` the
// model sends). `kite_peek: true` only describes the tab, so Kite can say which one it is.

function approvedFor(args, key, tabId) {
  return Array.isArray(args[key]) && args[key].some((x) => Number(x) === tabId);
}

function peekInfo(t) {
  return { tab_id: t.id, window_id: t.windowId, url: t.url || t.pendingUrl || '', title: t.title || '', active: !!t.active, peek: true };
}

function needsTabOk(t) {
  fail('needs_tab_ok', `Using the user's own tab "${String(t.title || t.url || t.id).slice(0, 80)}" needs their OK first.`);
}

// Page-side: describe every text-like field (top document and same-origin frames) for
// `sensitiveReason`. Only names and labels come back, never values.
const SCAN_FIELDS_EXPR = `(() => {
  const describe = ${DESCRIBE_FIELD_FN};
  const docs = [document];
  for (const f of Array.from(document.querySelectorAll('iframe, frame'))) { try { if (f.contentDocument) docs.push(f.contentDocument); } catch (e) {} }
  const out = [];
  for (const d of docs) {
    const els = d.querySelectorAll('input:not([type=hidden]):not([type=checkbox]):not([type=radio]):not([type=submit]):not([type=button]):not([type=reset]):not([type=image]), textarea, [contenteditable]');
    for (const el of Array.from(els).slice(0, 500)) { try { out.push(describe.call(el)); } catch (e) {} }
  }
  return out;
})()`;

/** Why scripts may not run on this page (it has password / one-time-code / card fields), or null. */
async function sensitivePage(tabId) {
  const r = await send(tabId, 'Runtime.evaluate', { expression: SCAN_FIELDS_EXPR, returnByValue: true });
  if (r.exceptionDetails) return null;
  for (const d of (r.result && r.result.value) || []) {
    const why = sensitiveReason(d);
    if (why) return why;
  }
  return null;
}

// Keys that may be pressed while a password / one-time-code / card field has focus: moving
// on or submitting, never typing, pasting or editing.
const SAFE_IN_SECRET_FIELD = new Set(['Tab', 'Escape', 'Enter']);
const SHIFT = 8;

function withDialogs(tabId, data) {
  const d = takeDialogs(tabId);
  return d ? { ...data, dialogs: d } : data;
}

async function settleAfterInput(tabId, deadline) {
  await sleep(350);
  const t = await liveTab(tabId);
  if (t && t.status === 'loading') await waitForLoad(tabId, Math.max(500, Math.min(10_000, deadline - Date.now())));
  return liveTab(tabId);
}

// ---------- actions ----------

async function navigate(args, sessionName, ctx) {
  const url = checkUrl(str(args.url, 'url', { required: true }).trim());
  const s = getSession(sessionName, true);
  if (args.group_title) {
    s.title = groupTitle(args.group_title);
    retitleGroups(s);
  }
  let tab = s.current != null ? await liveTab(s.current) : null;
  let newTab = false;
  // Never send a borrowed (user's) tab somewhere else: open our own tab instead.
  if (!tab || args.new_tab === true || !isOwned(s, tab.id)) {
    tab = await openOwnedTab(s, url);
    newTab = true;
  } else {
    forgetRefs(tab.id);
    await chrome.tabs.update(tab.id, { url });
    s.current = tab.id;
  }
  const loaded = await waitForLoad(tab.id, Math.max(1000, ctx.deadline - Date.now() - 500));
  const t = (await liveTab(tab.id)) || tab;
  return withDialogs(tab.id, { ...tabInfo(t, s), loaded, new_tab: newTab, group_title: s.title });
}

async function findTab(args, sessionName) {
  if (args.active === true) {
    const [t] = await chrome.tabs.query({ active: true, lastFocusedWindow: true });
    if (!t) fail('no_tab', 'No active tab found.');
    if (t.incognito) fail('cannot_attach', 'Incognito tabs are off limits.');
    if (args.kite_peek === true) return peekInfo(t);
    const s = getSession(sessionName, true);
    if (isOwned(s, t.id)) s.current = t.id;
    else if (approvedFor(args, 'kite_tabs', t.id)) addBorrowed(s, t.id);
    else needsTabOk(t);
    return tabInfo(t, s);
  }
  const s = getSession(sessionName, true);
  const host = hostOf(str(args.url, 'url'));
  if (!host) fail('bad_request', 'Pass url (a URL or host), or active:true.');
  for (const id of [...s.owned, ...s.borrowed].reverse()) {
    const t = await liveTab(id);
    if (!t) {
      dropTab(s, id);
      continue;
    }
    if (hostMatches(t.url || t.pendingUrl, host)) {
      s.current = t.id;
      return tabInfo(t, s);
    }
  }
  fail('no_tab', `No tab matching ${host} in this session. Use navigate with new_tab:true.`);
}

async function listTabs(_args, sessionName) {
  const s = getSession(sessionName);
  if (!s) return { tabs: [] };
  const tabs = [];
  for (const id of [...s.owned, ...s.borrowed]) {
    const t = await liveTab(id);
    if (t) tabs.push(tabInfo(t, s));
    else dropTab(s, id);
  }
  return { tabs };
}

async function listBrowserTabs() {
  const [tabs, groups] = await Promise.all([chrome.tabs.query({}), chrome.tabGroups.query({}).catch(() => [])]);
  const gt = new Map(groups.map((g) => [g.id, g.title || '']));
  const out = tabs.filter((t) => !t.incognito).slice(0, 300).map((t) => ({
    tab_id: t.id,
    window_id: t.windowId,
    url: t.url || t.pendingUrl || '',
    title: t.title || '',
    active: !!t.active,
    ...(t.groupId >= 0 ? { group: gt.get(t.groupId) || '' } : {}),
  }));
  return { tabs: out, total: tabs.length };
}

async function attachTab(args, sessionName) {
  const tabId = int(args.tab_id, 'tab_id', null, 0, Number.MAX_SAFE_INTEGER);
  if (tabId == null) fail('bad_request', 'missing tab_id');
  const t = await liveTab(tabId);
  if (!t) fail('no_tab', `No tab ${tabId}.`);
  if (t.incognito) fail('cannot_attach', 'Incognito tabs are off limits.');
  if (args.kite_peek === true) return peekInfo(t);
  const s = getSession(sessionName, true);
  if (isOwned(s, tabId)) s.current = tabId;
  else if (approvedFor(args, 'kite_tabs', tabId)) addBorrowed(s, tabId);
  else needsTabOk(t);
  return tabInfo(t, s);
}

async function snapshot(args, sessionName) {
  const tab = await currentTab(sessionName);
  const max = int(args.max_chars, 'max_chars', DEFAULT_SNAPSHOT_CHARS, 1, 60_000);
  const cursor = str(args.cursor, 'cursor');
  if (cursor) {
    const [id, off] = cursor.split(':');
    const c = snapCache.get(tab.id);
    if (!c || c.id !== id || Date.now() - c.at > SNAP_CACHE_TTL) fail('cursor_expired', 'That cursor expired. Take a new snapshot.');
    const p = pageText(c.text, Number(off) || 0, max);
    return { url: c.url, title: c.title, text: p.chunk, total_chars: c.text.length, end: p.end, truncated: p.truncated, next_cursor: p.truncated ? `${id}:${p.end}` : null, continued: true };
  }
  const key = await docKey(tab.id);
  let refs = await loadRefs(tab.id);
  if (!refs || refs.doc !== key) refs = newRefs(key);
  let rootBackendId;
  const ref = str(args.ref, 'ref').trim().replace(/^@/, '');
  if (ref) {
    rootBackendId = refs.map[ref];
    if (!rootBackendId) fail('no_such_ref', `No @${ref} in this tab's latest snapshot.`);
  }
  await send(tab.id, 'Accessibility.enable').catch(() => {});
  const { nodes } = await send(tab.id, 'Accessibility.getFullAXTree', {});
  const r = renderAX(nodes, refs, { pageUrl: tab.url, rootBackendId });
  if (!r.found) fail('stale_ref', `@${ref} is no longer on the page. Take a new snapshot.`);
  storeRefs(tab.id, refs);
  let text = r.text || '(empty page)';
  const f = filterLines(text, str(args.query, 'query'));
  text = f.text || '(no matching lines)';
  const id = `s${++snapSeq}`;
  snapCache.set(tab.id, { id, text, url: tab.url, title: tab.title, at: Date.now() });
  if (snapCache.size > SNAP_CACHE_MAX) snapCache.delete(snapCache.keys().next().value);
  const p = pageText(text, 0, max);
  return {
    url: tab.url,
    title: tab.title,
    text: p.chunk,
    total_chars: text.length,
    end: p.end,
    truncated: p.truncated,
    next_cursor: p.truncated ? `${id}:${p.end}` : null,
    refs: r.refCount,
    ...(f.matches != null ? { matches: f.matches } : {}),
  };
}

async function click(args, sessionName, ctx) {
  const tab = await currentTab(sessionName);
  const button = str(args.button, 'button') || 'left';
  if (!BUTTONS[button]) fail('bad_request', 'button must be left, right or middle');
  const count = int(args.count, 'count', 1, 1, 3);
  const objectId = await resolve(tab.id, args.selector);
  const info = await callOn(tab.id, objectId, DESCRIBE_EL_FN);
  const at = await centerOf(tab.id, objectId);
  let method = 'mouse';
  const hitOk = at ? await callOn(tab.id, objectId, HIT_TEST_FN, [at.x, at.y]).catch(() => false) : false;
  if (at && hitOk) {
    const base = { x: at.x, y: at.y, button: 'none', modifiers: 0 };
    await send(tab.id, 'Input.dispatchMouseEvent', { ...base, type: 'mouseMoved' });
    for (let i = 1; i <= count; i++) {
      await send(tab.id, 'Input.dispatchMouseEvent', { ...base, type: 'mousePressed', button, buttons: BUTTONS[button], clickCount: i });
      await send(tab.id, 'Input.dispatchMouseEvent', { ...base, type: 'mouseReleased', button, buttons: 0, clickCount: i });
    }
  } else {
    if (button !== 'left') fail('not_clickable', 'The element is hidden or covered, so a real right/middle click is not possible.');
    method = 'dom';
    await callOn(tab.id, objectId, `function (n) { for (let i = 0; i < n; i++) this.click(); }`, [count]);
  }
  const before = tab.url;
  const t = await settleAfterInput(tab.id, ctx.deadline);
  return withDialogs(tab.id, {
    ...info,
    method,
    ...(method === 'dom' ? { note: at ? 'element was covered; used a DOM click' : 'element has no visible box; used a DOM click' } : {}),
    url: t ? t.url : before,
    ...(t && t.url !== before ? { navigated: true } : {}),
  });
}

const FIND_FIELD_FN = `function () {
  let el = this;
  if (el.tagName === 'LABEL' && el.control) el = el.control;
  const ok = (n) => n && (n.tagName === 'INPUT' || n.tagName === 'TEXTAREA' || n.tagName === 'SELECT' || n.isContentEditable);
  if (!ok(el)) {
    const inner = el.querySelector && el.querySelector('input:not([type=hidden]), textarea, select, [contenteditable=""], [contenteditable="true"], [contenteditable="plaintext-only"]');
    if (inner) el = inner;
  }
  return el;
}`;

const SELECT_OPTION_FN = `function (v) {
  const want = String(v).trim().toLowerCase();
  const opts = Array.from(this.options || []);
  const o = opts.find((o) => o.value === v) || opts.find((o) => o.text.trim().toLowerCase() === want);
  if (!o) return { ok: false, options: opts.slice(0, 25).map((o) => o.text.trim() || o.value) };
  this.value = o.value;
  this.dispatchEvent(new Event('input', { bubbles: true }));
  this.dispatchEvent(new Event('change', { bubbles: true }));
  return { ok: true, value: o.value };
}`;

const PREP_TEXT_FN = `function () {
  this.focus();
  if (this.isContentEditable) {
    const r = document.createRange();
    r.selectNodeContents(this);
    const s = getSelection();
    s.removeAllRanges();
    s.addRange(r);
  } else {
    try { this.select(); } catch (e) {}
  }
  return document.activeElement === this || this.contains(document.activeElement);
}`;

const READ_TEXT_FN = `function () { return this.isContentEditable ? this.innerText : String(this.value); }`;

const SET_VALUE_FN = `function (v) {
  if (this.isContentEditable) {
    this.focus();
    document.execCommand('selectAll', false);
    document.execCommand('insertText', false, v);
  } else {
    const proto = this.tagName === 'TEXTAREA' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
    const d = Object.getOwnPropertyDescriptor(proto, 'value');
    if (d && d.set) d.set.call(this, v); else this.value = v;
    this.dispatchEvent(new Event('input', { bubbles: true }));
  }
}`;

const CHANGE_FN = `function () { this.dispatchEvent(new Event('change', { bubbles: true })); }`;

function normText(s) {
  return String(s ?? '').replace(/\r\n/g, '\n').replace(/ /g, ' ').trim();
}

async function fill(args, sessionName) {
  const tab = await currentTab(sessionName);
  const value = str(args.value, 'value', { required: true });
  const first = await resolve(tab.id, args.selector);
  const el = await callOn(tab.id, first, FIND_FIELD_FN, [], false);
  const d = await callOn(tab.id, el, DESCRIBE_FIELD_FN);
  const reason = sensitiveReason(d);
  if (reason) fail('refused_sensitive', `Kite never types into ${reason} fields. Ask the user to fill this one in themselves.`);
  if (d.disabled || d.readOnly) fail('not_editable', 'That field is disabled or read-only.');
  if (d.tag === 'select') {
    const r = await callOn(tab.id, el, SELECT_OPTION_FN, [value]);
    if (!r.ok) fail('no_option', `No option ${JSON.stringify(value)}. Options: ${r.options.join(' | ')}`);
    return { tag: 'select', mode: 'select', value: r.value };
  }
  const textual = d.tag === 'textarea' || d.editable || (d.tag === 'input' && !['checkbox', 'radio', 'file', 'button', 'submit', 'reset', 'image', 'hidden', 'range', 'color'].includes(d.type));
  if (!textual) fail('not_editable', `Can't type into <${d.tag}${d.type ? ` type=${d.type}` : ''}>. Use click for checkboxes, radios and buttons, upload for files.`);
  const mode = d.editable && d.tag !== 'input' && d.tag !== 'textarea' ? 'contenteditable' : 'value';
  await send(tab.id, 'DOM.focus', { objectId: el }).catch(() => {});
  await callOn(tab.id, el, PREP_TEXT_FN);
  // Trusted text input first (what React/ProseMirror expect), then a direct fallback.
  if (value === '') await send(tab.id, 'Input.dispatchKeyEvent', { type: 'rawKeyDown', key: 'Backspace', code: 'Backspace', windowsVirtualKeyCode: 8 }).then(() => send(tab.id, 'Input.dispatchKeyEvent', { type: 'keyUp', key: 'Backspace', code: 'Backspace', windowsVirtualKeyCode: 8 }));
  else await send(tab.id, 'Input.insertText', { text: value });
  let now = await callOn(tab.id, el, READ_TEXT_FN);
  let via = 'input';
  if (normText(now) !== normText(value)) {
    await callOn(tab.id, el, SET_VALUE_FN, [value]);
    now = await callOn(tab.id, el, READ_TEXT_FN);
    via = 'setter';
  }
  await callOn(tab.id, el, CHANGE_FN);
  const ok = normText(now) === normText(value);
  return { tag: d.tag, mode, via, value_length: String(now).length, ...(ok ? {} : { note: 'the field changed the text (length limit or formatting)' }) };
}

const ACTIVE_FIELD_FN = `function () {
  let el = document.activeElement;
  while (el && el.shadowRoot && el.shadowRoot.activeElement) el = el.shadowRoot.activeElement;
  return el && el !== document.body ? el : null;
}`;

async function press(args, sessionName, ctx) {
  const tab = await currentTab(sessionName);
  let k;
  try {
    k = parseCombo(str(args.key, 'key', { required: true }), IS_MAC);
  } catch (e) {
    fail('bad_request', e.message);
  }
  if (args.selector) {
    const objectId = await resolve(tab.id, args.selector);
    await send(tab.id, 'DOM.focus', { objectId }).catch(() => callOn(tab.id, objectId, 'function () { this.focus(); }'));
  }
  if (!(SAFE_IN_SECRET_FIELD.has(k.key) && (k.modifiers & ~SHIFT) === 0)) {
    // Typing, pasting (Meta+v) or editing in a secret field counts as filling it.
    const r = await send(tab.id, 'Runtime.evaluate', { expression: `(${ACTIVE_FIELD_FN})()`, objectGroup: OBJECT_GROUP });
    if (r.result && r.result.objectId) {
      const d = await callOn(tab.id, r.result.objectId, DESCRIBE_FIELD_FN);
      const reason = sensitiveReason(d);
      if (reason) fail('refused_sensitive', `Kite never types or pastes into ${reason} fields (only Tab, Escape and Enter work there).`);
    }
  }
  const base = { key: k.key, code: k.code, windowsVirtualKeyCode: k.keyCode, nativeVirtualKeyCode: k.keyCode, modifiers: k.modifiers };
  await send(tab.id, 'Input.dispatchKeyEvent', {
    ...base,
    type: k.text ? 'keyDown' : 'rawKeyDown',
    ...(k.text ? { text: k.text, unmodifiedText: k.text } : {}),
    ...(k.commands.length ? { commands: k.commands } : {}),
  });
  await send(tab.id, 'Input.dispatchKeyEvent', { ...base, type: 'keyUp' });
  const before = tab.url;
  const t = await settleAfterInput(tab.id, ctx.deadline);
  return withDialogs(tab.id, { key: args.key, url: t ? t.url : before, ...(t && t.url !== before ? { navigated: true } : {}) });
}

const SCROLL_POS = `(() => { const s = document.scrollingElement || document.documentElement; return { x: Math.round(scrollX), y: Math.round(scrollY), max_y: Math.max(0, Math.round(s.scrollHeight - innerHeight)) }; })()`;

async function scroll(args, sessionName) {
  const tab = await currentTab(sessionName);
  const dir = str(args.direction, 'direction');
  if (dir && !['up', 'down', 'left', 'right'].includes(dir)) fail('bad_request', 'direction must be up, down, left or right');
  const pos = async () => (await send(tab.id, 'Runtime.evaluate', { expression: SCROLL_POS, returnByValue: true })).result.value;
  if (args.selector && !dir) {
    const objectId = await resolve(tab.id, args.selector);
    await send(tab.id, 'DOM.scrollIntoViewIfNeeded', { objectId }).catch(() => callOn(tab.id, objectId, 'function () { this.scrollIntoView({ block: "center" }); }'));
    return { ...(await pos()), scrolled_into_view: true };
  }
  const d = dir || 'down';
  const vp = await viewport(tab.id);
  const amount = int(args.amount, 'amount', Math.round((d === 'left' || d === 'right' ? vp.width : vp.height) * 0.8) || 600, 1, 20_000);
  const dx = d === 'left' ? -amount : d === 'right' ? amount : 0;
  const dy = d === 'up' ? -amount : d === 'down' ? amount : 0;
  let at = { x: vp.width / 2, y: vp.height / 2 };
  if (args.selector) {
    const objectId = await resolve(tab.id, args.selector);
    at = (await centerOf(tab.id, objectId)) || at;
  }
  const p0 = await pos();
  await send(tab.id, 'Input.dispatchMouseEvent', { type: 'mouseWheel', x: at.x, y: at.y, deltaX: dx, deltaY: dy });
  await sleep(200);
  let p1 = await pos();
  if (!args.selector && p1.x === p0.x && p1.y === p0.y) {
    await send(tab.id, 'Runtime.evaluate', { expression: `window.scrollBy(${dx}, ${dy})` });
    await sleep(50);
    p1 = await pos();
  }
  return { ...p1, moved: p1.x !== p0.x || p1.y !== p0.y };
}

async function evaluate(args, sessionName, ctx) {
  const tab = await currentTab(sessionName);
  const code = str(args.code, 'code', { required: true });
  const s = getSession(sessionName);
  if (s && !isOwned(s, tab.id) && !approvedFor(args, 'kite_eval_tabs', tab.id)) {
    fail('needs_eval_ok', `Running scripts in the user's own tab "${String(tab.title || tab.url).slice(0, 80)}" needs their OK first.`);
  }
  // Scripts could fill or read secret fields that fill/press refuse: not on such pages.
  const why = await sensitivePage(tab.id);
  if (why) fail('refused_sensitive', `This page has a ${why} field, so Kite doesn't run scripts on it. Use snapshot, click and fill instead.`);
  const r = await send(tab.id, 'Runtime.evaluate', {
    expression: code,
    awaitPromise: true,
    returnByValue: true,
    userGesture: true,
    replMode: false,
    timeout: Math.max(500, Math.min(30_000, ctx.deadline - Date.now() - 500)),
  });
  if (r.exceptionDetails) {
    const d = r.exceptionDetails;
    fail('js_error', String((d.exception && (d.exception.description || d.exception.value)) || d.text || 'script error').slice(0, 1000));
  }
  const res = r.result || {};
  let value = res.value === undefined ? null : res.value;
  let truncated = false;
  const json = JSON.stringify(value);
  if (json && json.length > MAX_EVAL_CHARS) {
    value = json.slice(0, MAX_EVAL_CHARS);
    truncated = true;
  }
  return withDialogs(tab.id, { type: res.subtype || res.type || 'undefined', value, ...(truncated ? { truncated } : {}) });
}

async function screenshot(args, sessionName) {
  const tab = await currentTab(sessionName);
  const format = (str(args.format, 'format') || 'png').toLowerCase();
  if (format !== 'png' && format !== 'jpeg') fail('bad_request', 'format must be png or jpeg');
  const params = { format, captureBeyondViewport: false, fromSurface: true };
  if (format === 'jpeg') params.quality = int(args.quality, 'quality', 80, 1, 100);
  const vp = await viewport(tab.id);
  let width = Math.round(vp.width);
  let height = Math.round(vp.height);
  if (args.selector) {
    const objectId = await resolve(tab.id, args.selector);
    await send(tab.id, 'DOM.scrollIntoViewIfNeeded', { objectId }).catch(() => {});
    const { quads } = await send(tab.id, 'DOM.getContentQuads', { objectId });
    if (!quads || !quads.length) fail('not_visible', 'That element has no visible box.');
    const xs = quads.flatMap((q) => [q[0], q[2], q[4], q[6]]);
    const ys = quads.flatMap((q) => [q[1], q[3], q[5], q[7]]);
    const v2 = await viewport(tab.id);
    const x = Math.max(0, Math.min(...xs));
    const y = Math.max(0, Math.min(...ys));
    width = Math.max(1, Math.min(v2.width, Math.max(...xs)) - x);
    height = Math.max(1, Math.min(v2.height, Math.max(...ys)) - y);
    params.clip = { x: x + v2.pageX, y: y + v2.pageY, width, height, scale: 1 };
    width = Math.round(width);
    height = Math.round(height);
  }
  const { data } = await send(tab.id, 'Page.captureScreenshot', params);
  if (!data) fail('screenshot_failed', 'Chrome returned an empty image.');
  return { data, format, width, height, url: tab.url };
}

async function upload(args, sessionName) {
  const tab = await currentTab(sessionName);
  const files = Array.isArray(args.files) ? args.files.filter((f) => typeof f === 'string' && f) : [];
  if (!files.length) fail('bad_request', 'files must be a non-empty list of absolute paths');
  const first = await resolve(tab.id, args.selector);
  const el = await callOn(
    tab.id,
    first,
    `function () {
      let el = this;
      if (el.tagName === 'LABEL' && el.control) el = el.control;
      if (!(el.tagName === 'INPUT' && el.type === 'file')) el = (el.querySelector && el.querySelector('input[type=file]')) || el;
      return el;
    }`,
    [],
    false,
  );
  const d = await callOn(tab.id, el, 'function () { return { file: this.tagName === "INPUT" && this.type === "file", multiple: !!this.multiple }; }');
  if (!d.file) fail('not_file_input', 'That element is not a file input.');
  if (files.length > 1 && !d.multiple) fail('bad_request', 'This file input takes a single file.');
  await send(tab.id, 'DOM.setFileInputFiles', { files, objectId: el });
  return { file_count: files.length };
}

async function saveAsPdf(args, sessionName) {
  const tab = await currentTab(sessionName);
  const fmt = (str(args.paper_format, 'paper_format') || 'letter').toLowerCase();
  const paper = PAPER[fmt];
  if (!paper) fail('bad_request', `paper_format must be one of ${Object.keys(PAPER).join(', ')}`);
  const scale = args.scale == null ? 1 : Math.min(2, Math.max(0.1, Number(args.scale) || 1));
  const { data } = await send(tab.id, 'Page.printToPDF', {
    landscape: args.landscape === true,
    printBackground: args.print_background !== false,
    scale,
    paperWidth: paper[0],
    paperHeight: paper[1],
    transferMode: 'ReturnAsBase64',
  });
  if (!data) fail('pdf_failed', 'Chrome returned an empty PDF.');
  return { data, title: tab.title || 'page', url: tab.url, paper_format: fmt };
}

async function closeTab(args, sessionName) {
  const s = getSession(sessionName);
  if (!s) fail('no_tab', 'This session has no tabs.');
  const tabId = args.tab_id != null ? int(args.tab_id, 'tab_id', null, 0, Number.MAX_SAFE_INTEGER) : s.current;
  if (tabId == null) fail('no_tab', 'This session has no current tab.');
  if (isOwned(s, tabId)) {
    dropTab(s, tabId);
    forgetRefs(tabId);
    await detach(tabId);
    const existed = !!(await liveTab(tabId));
    if (existed) await chrome.tabs.remove(tabId).catch(() => {});
    return { closed: existed, current: s.current };
  }
  if (s.borrowed.includes(tabId)) {
    dropTab(s, tabId);
    await detach(tabId);
    return { closed: false, released: true, current: s.current };
  }
  fail('not_in_session', `Tab ${tabId} is not part of this session.`);
}

async function closeSession(_args, sessionName) {
  const s = getSession(sessionName);
  if (!s) return { closed: 0, released: 0 };
  const owned = [...s.owned];
  const borrowed = [...s.borrowed];
  deleteSession(sessionName);
  for (const id of [...owned, ...borrowed]) {
    snapCache.delete(id);
    await detach(id);
  }
  for (const id of owned) forgetRefs(id);
  const alive = [];
  for (const id of owned) if (await liveTab(id)) alive.push(id);
  if (alive.length) await chrome.tabs.remove(alive).catch(() => {});
  return { closed: alive.length, released: borrowed.length };
}

export const ACTIONS = {
  navigate,
  find_tab: findTab,
  list_tabs: listTabs,
  list_browser_tabs: listBrowserTabs,
  attach_tab: attachTab,
  snapshot,
  click,
  fill,
  press,
  scroll,
  evaluate,
  screenshot,
  upload,
  save_as_pdf: saveAsPdf,
  close_tab: closeTab,
  close_session: closeSession,
};

/** Run one action; releases page objects it created. */
export async function runAction(action, args, sessionName, ctx) {
  const fn = ACTIONS[action];
  if (!fn) throw new KiteError('unknown_action', `Unknown action ${JSON.stringify(action)}.`);
  const s = getSession(sessionName);
  const tabId = s && s.current;
  try {
    return await fn(args || {}, sessionName, ctx);
  } finally {
    const s2 = getSession(sessionName);
    for (const id of new Set([tabId, s2 && s2.current].filter((x) => x != null))) releaseObjects(id);
  }
}

export function forgetTab(tabId) {
  snapCache.delete(tabId);
}
