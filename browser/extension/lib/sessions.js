// Sessions: one task = one session = one set of tabs (owned ones live in a Kite tab group).
// State is mirrored to chrome.storage.session so it survives service-worker restarts.

const KEY = 'kite.sessions';
const REFS_PREFIX = 'kite.refs.';
const DEFAULT_TITLE = 'Kite';
const GROUP_COLOR = 'cyan';

/** name -> { owned: number[], borrowed: number[], current: number|null, groups: {windowId: groupId}, title } */
let sessions = {};
let saveTimer = null;

export async function loadSessions() {
  try {
    const got = await chrome.storage.session.get(KEY);
    sessions = (got && got[KEY]) || {};
  } catch {
    sessions = {};
  }
}

export function saveSoon() {
  clearTimeout(saveTimer);
  saveTimer = setTimeout(() => {
    chrome.storage.session.set({ [KEY]: sessions }).catch(() => {});
  }, 50);
}

export function getSession(name, create = false) {
  let s = sessions[name];
  if (!s && create) {
    s = sessions[name] = { owned: [], borrowed: [], current: null, groups: {}, title: DEFAULT_TITLE };
    saveSoon();
  }
  return s || null;
}

export function sessionCount() {
  return Object.keys(sessions).length;
}

export function deleteSession(name) {
  delete sessions[name];
  saveSoon();
}

export function addOwned(s, tabId) {
  if (!s.owned.includes(tabId)) s.owned.push(tabId);
  s.borrowed = s.borrowed.filter((t) => t !== tabId);
  s.current = tabId;
  saveSoon();
}

export function addBorrowed(s, tabId) {
  if (!s.owned.includes(tabId) && !s.borrowed.includes(tabId)) s.borrowed.push(tabId);
  s.current = tabId;
  saveSoon();
}

/** Forget a tab in one session; picks a new current tab if needed. */
export function dropTab(s, tabId) {
  s.owned = s.owned.filter((t) => t !== tabId);
  s.borrowed = s.borrowed.filter((t) => t !== tabId);
  if (s.current === tabId) s.current = s.owned[s.owned.length - 1] ?? s.borrowed[s.borrowed.length - 1] ?? null;
  saveSoon();
}

/** A tab closed or the user took it back: forget it everywhere. */
export function dropTabEverywhere(tabId) {
  for (const s of Object.values(sessions)) dropTab(s, tabId);
  chrome.storage.session.remove(REFS_PREFIX + tabId).catch(() => {});
}

export function isOwned(s, tabId) {
  return s.owned.includes(tabId);
}

export function groupTitle(groupTitleArg) {
  const t = String(groupTitleArg || '').replace(/\s+/g, ' ').trim();
  if (!t) return DEFAULT_TITLE;
  const full = `${DEFAULT_TITLE} · ${t}`;
  return full.length > 40 ? `${full.slice(0, 39)}…` : full;
}

/** Put an owned tab into the session's group for its window (created on first use). Best effort. */
export async function groupTab(s, tab) {
  try {
    const win = String(tab.windowId);
    let gid = s.groups[win];
    if (gid != null) {
      try {
        await chrome.tabGroups.get(gid);
      } catch {
        gid = null;
      }
    }
    if (gid == null) {
      gid = await chrome.tabs.group({ tabIds: [tab.id], createProperties: { windowId: tab.windowId } });
      s.groups[win] = gid;
      saveSoon();
    } else if (tab.groupId !== gid) {
      await chrome.tabs.group({ tabIds: [tab.id], groupId: gid });
    }
    await chrome.tabGroups.update(gid, { title: s.title || DEFAULT_TITLE, color: GROUP_COLOR });
  } catch {
    // Grouping is cosmetic (pinned tabs, popup windows and some Chrome builds refuse it).
  }
}

export async function retitleGroups(s) {
  for (const gid of Object.values(s.groups)) {
    await chrome.tabGroups.update(gid, { title: s.title || DEFAULT_TITLE }).catch(() => {});
  }
}

// --- snapshot refs, per tab, so @eN survive a service-worker restart ---

const refsCache = new Map();

export async function loadRefs(tabId) {
  if (refsCache.has(tabId)) return refsCache.get(tabId);
  try {
    const got = await chrome.storage.session.get(REFS_PREFIX + tabId);
    const r = got && got[REFS_PREFIX + tabId];
    if (r) refsCache.set(tabId, r);
    return r || null;
  } catch {
    return null;
  }
}

export function storeRefs(tabId, refs) {
  refsCache.set(tabId, refs);
  chrome.storage.session.set({ [REFS_PREFIX + tabId]: refs }).catch(() => {});
}

export function forgetRefs(tabId) {
  refsCache.delete(tabId);
  chrome.storage.session.remove(REFS_PREFIX + tabId).catch(() => {});
}
