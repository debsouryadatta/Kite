// Render a CDP accessibility tree (Accessibility.getFullAXTree) as compact text with @eN refs.
// Pure functions: no chrome.* here, so this file is unit-tested under Node.

const INTERACTIVE = new Set([
  'button', 'link', 'textbox', 'searchbox', 'combobox', 'listbox', 'option', 'checkbox', 'radio', 'switch',
  'slider', 'spinbutton', 'menuitem', 'menuitemcheckbox', 'menuitemradio', 'tab', 'treeitem', 'textField',
  'PopUpButton', 'ComboBoxMenuButton', 'ComboBoxSelect', 'MenuListOption', 'DisclosureTriangle',
  'ToggleButton', 'colorwell', 'ColorWell', 'date', 'Date', 'DateTime', 'InputTime', 'scrollbar',
]);
// Containers that add nothing unless they carry a name.
const TRANSPARENT = new Set([
  'generic', 'none', 'presentation', 'LineBreak', 'RootWebArea', 'WebArea', 'paragraph', 'Section', 'group',
  'div', 'span', 'LayoutTable', 'LayoutTableRow', 'LayoutTableCell', 'Pre', 'Abbr', 'Iframe', 'IframePresentational',
  'superscript', 'subscript', 'emphasis', 'strong', 'mark', 'code', 'time', 'Ruby', 'Canvas', 'Unknown', 'sectionheader',
  'sectionfooter', 'ListMarker', 'LabelText', 'label', 'MenuListPopup',
]);
// Text fields: their children are the inner editor and the value text, already shown as value=.
const LEAF_FIELDS = new Set(['textbox', 'searchbox', 'textField', 'spinbutton']);
const SKIP = new Set(['InlineTextBox']);
// Roles whose name comes from their text: their text children would just repeat it.
const NAME_FROM_CONTENT = new Set([
  'button', 'link', 'heading', 'menuitem', 'menuitemcheckbox', 'menuitemradio', 'tab', 'option', 'treeitem',
  'cell', 'gridcell', 'columnheader', 'rowheader', 'listitem', 'label', 'LabelText', 'legend', 'caption',
  'checkbox', 'radio', 'switch', 'tooltip', 'DescriptionListTerm', 'term', 'figcaption', 'status',
]);
const SHOW_PROPS = ['checked', 'pressed', 'expanded', 'selected', 'disabled', 'required', 'readonly', 'invalid', 'level', 'focused', 'modal'];

const MAX_NAME = 160;
const MAX_TEXT = 600;
const MAX_VALUE = 200;
const MAX_DEPTH = 24;
export const MAX_RENDER = 4_000_000;

function clean(s, max) {
  const t = String(s ?? '').replace(/\s+/g, ' ').trim();
  return t.length > max ? `${t.slice(0, max - 1)}…` : t;
}

function quote(s) {
  return JSON.stringify(s);
}

function propsOf(node) {
  const out = {};
  for (const p of node.properties || []) out[p.name] = p.value ? p.value.value : undefined;
  return out;
}

/** A fresh, empty ref table for one document. */
export function newRefs(doc) {
  return { doc, next: 1, map: {}, rev: {} };
}

function refFor(refs, backendId) {
  const k = String(backendId);
  if (refs.rev[k]) return refs.rev[k];
  const r = `e${refs.next++}`;
  refs.map[r] = backendId;
  refs.rev[k] = r;
  return r;
}

function shortUrl(url, pageUrl) {
  if (!url) return '';
  try {
    const u = new URL(url, pageUrl || undefined);
    if (pageUrl) {
      const p = new URL(pageUrl);
      if (u.origin === p.origin) return clean(u.pathname + u.search + u.hash, 120);
    }
    return clean(u.href, 160);
  } catch {
    return clean(url, 160);
  }
}

/**
 * @param {Array} nodes AXNode list from Accessibility.getFullAXTree
 * @param {object} refs ref table from newRefs (mutated: new refs are added)
 * @param {{pageUrl?:string, rootBackendId?:number}} opts
 * @returns {{text:string, refCount:number, found:boolean}}
 */
export function renderAX(nodes, refs, opts = {}) {
  const byId = new Map();
  for (const n of nodes || []) byId.set(n.nodeId, n);
  let root;
  if (opts.rootBackendId != null) {
    root = (nodes || []).find((n) => n.backendDOMNodeId === opts.rootBackendId);
    if (!root) return { text: '', refCount: 0, found: false };
  } else {
    root = (nodes || []).find((n) => !n.parentId) || (nodes || [])[0];
  }
  if (!root) return { text: '', refCount: 0, found: true };
  const lines = [];
  let size = 0;
  let refCount = 0;
  const seen = new Set();

  const push = (depth, s) => {
    if (size > MAX_RENDER) return;
    const line = `${'  '.repeat(Math.min(depth, MAX_DEPTH))}${s}`;
    lines.push(line);
    size += line.length + 1;
  };

  const walk = (node, depth, parentName) => {
    if (!node || seen.has(node.nodeId) || size > MAX_RENDER) return;
    seen.add(node.nodeId);
    const role = (node.role && node.role.value) || '';
    const kids = () => {
      for (const id of node.childIds || []) walk(byId.get(id), nextDepth, nextParentName);
    };
    let nextDepth = depth;
    let nextParentName = parentName;
    if (SKIP.has(role)) return;
    // The page itself (its title is in the snapshot header) and ignored nodes add no line.
    if (node.ignored || role === 'RootWebArea') {
      kids();
      return;
    }
    const name = clean(node.name && node.name.value, role === 'StaticText' ? MAX_TEXT : MAX_NAME);
    if (role === 'StaticText') {
      if (name && !(parentName && parentName.includes(name))) push(depth, name);
      return;
    }
    const props = propsOf(node);
    const editable = props.editable === 'richtext' || props.editable === 'plaintext' || props.editable === true;
    const hasBackend = node.backendDOMNodeId != null;
    const interactive = hasBackend && (INTERACTIVE.has(role) || (props.focusable === true && (name || editable) && role !== 'RootWebArea'));
    if (TRANSPARENT.has(role) && !name && !interactive && !editable) {
      kids();
      return;
    }
    if ((role === 'image' || role === 'img') && !name) return;
    let shownRole = role;
    if (TRANSPARENT.has(role) && editable) shownRole = 'editable';
    let line = `- ${shownRole}`;
    if (name) line += ` ${quote(name)}`;
    if (interactive || editable) {
      line += ` @${refFor(refs, node.backendDOMNodeId)}`;
      refCount++;
    }
    const flags = [];
    for (const k of SHOW_PROPS) {
      const v = props[k];
      if (v === undefined || v === false || v === 'false' || v === '') continue;
      if (k === 'invalid' && v === 'false') continue;
      if (k === 'focused' && v !== true) continue;
      flags.push(v === true || v === 'true' ? k : `${k}=${v}`);
    }
    if (flags.length) line += ` [${flags.join(', ')}]`;
    const value = node.value && node.value.value;
    if (value !== undefined && value !== null && value !== '' && String(value) !== name) {
      line += ` value=${quote(clean(value, MAX_VALUE))}`;
    }
    if (role === 'link' && props.url) line += ` -> ${shortUrl(props.url, opts.pageUrl)}`;
    push(depth, line);
    if (LEAF_FIELDS.has(role)) return;
    nextDepth = depth + 1;
    if (name && NAME_FROM_CONTENT.has(role)) nextParentName = name;
    else if (!name) nextParentName = parentName;
    else nextParentName = '';
    kids();
  };

  walk(root, 0, '');
  return { text: lines.join('\n'), refCount, found: true };
}

/** Lines containing `query` (case-insensitive), trimmed. */
export function filterLines(text, query) {
  const q = String(query || '').toLowerCase();
  if (!q) return { text, matches: null };
  const hits = text.split('\n').filter((l) => l.toLowerCase().includes(q)).map((l) => l.trim());
  return { text: hits.join('\n'), matches: hits.length };
}

/**
 * Cut one page of `text` starting at `offset`, at most `max` chars, preferring a line break.
 * @returns {{chunk:string, end:number, truncated:boolean}}
 */
export function pageText(text, offset, max) {
  const start = Math.max(0, Math.min(offset, text.length));
  if (text.length - start <= max) return { chunk: text.slice(start), end: text.length, truncated: false };
  let end = start + max;
  const nl = text.lastIndexOf('\n', end);
  if (nl > start + max * 0.5) end = nl + 1;
  // Never split a surrogate pair.
  const c = text.charCodeAt(end - 1);
  if (c >= 0xd800 && c <= 0xdbff) end -= 1;
  return { chunk: text.slice(start, end), end, truncated: true };
}
