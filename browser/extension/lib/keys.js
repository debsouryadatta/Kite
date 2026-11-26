// Parse key combos ("Enter", "Meta+a", "shift+Tab") into CDP Input.dispatchKeyEvent params.

const MODS = { alt: 1, option: 1, opt: 1, ctrl: 2, control: 2, meta: 4, cmd: 4, command: 4, super: 4, shift: 8 };

// name -> [key, code, windowsVirtualKeyCode, text]
const NAMED = {
  enter: ['Enter', 'Enter', 13, '\r'],
  return: ['Enter', 'Enter', 13, '\r'],
  tab: ['Tab', 'Tab', 9, ''],
  escape: ['Escape', 'Escape', 27, ''],
  esc: ['Escape', 'Escape', 27, ''],
  backspace: ['Backspace', 'Backspace', 8, ''],
  delete: ['Delete', 'Delete', 46, ''],
  del: ['Delete', 'Delete', 46, ''],
  insert: ['Insert', 'Insert', 45, ''],
  space: [' ', 'Space', 32, ' '],
  arrowup: ['ArrowUp', 'ArrowUp', 38, ''],
  up: ['ArrowUp', 'ArrowUp', 38, ''],
  arrowdown: ['ArrowDown', 'ArrowDown', 40, ''],
  down: ['ArrowDown', 'ArrowDown', 40, ''],
  arrowleft: ['ArrowLeft', 'ArrowLeft', 37, ''],
  left: ['ArrowLeft', 'ArrowLeft', 37, ''],
  arrowright: ['ArrowRight', 'ArrowRight', 39, ''],
  right: ['ArrowRight', 'ArrowRight', 39, ''],
  home: ['Home', 'Home', 36, ''],
  end: ['End', 'End', 35, ''],
  pageup: ['PageUp', 'PageUp', 33, ''],
  pgup: ['PageUp', 'PageUp', 33, ''],
  pagedown: ['PageDown', 'PageDown', 34, ''],
  pgdn: ['PageDown', 'PageDown', 34, ''],
};
for (let i = 1; i <= 12; i++) NAMED[`f${i}`] = [`F${i}`, `F${i}`, 111 + i, ''];

const PUNCT_CODES = {
  '-': ['Minus', 189], '=': ['Equal', 187], '[': ['BracketLeft', 219], ']': ['BracketRight', 221],
  '\\': ['Backslash', 220], ';': ['Semicolon', 186], "'": ['Quote', 222], ',': ['Comma', 188],
  '.': ['Period', 190], '/': ['Slash', 191], '`': ['Backquote', 192],
};

// macOS: editing shortcuts only work from synthetic events when named as commands.
const MAC_COMMANDS = { a: 'selectAll', c: 'copy', x: 'cut', v: 'paste', z: 'undo' };

/**
 * @returns {{key:string, code:string, keyCode:number, text:string, modifiers:number, commands:string[], printable:boolean}}
 */
export function parseCombo(combo, isMac = true) {
  if (typeof combo !== 'string' || !combo.trim()) throw new Error('empty key');
  const raw = combo.trim();
  // "+" alone, or a combo ending in "++" means the plus key itself.
  let parts;
  if (raw === '+') parts = ['+'];
  else if (raw.endsWith('++')) parts = [...raw.slice(0, -2).split('+').filter(Boolean), '+'];
  else parts = raw.split('+').map((p) => p.trim()).filter(Boolean);
  if (!parts.length) throw new Error(`bad key ${JSON.stringify(combo)}`);
  let modifiers = 0;
  for (const m of parts.slice(0, -1)) {
    const bit = MODS[m.toLowerCase()];
    if (!bit) throw new Error(`unknown modifier ${JSON.stringify(m)}`);
    modifiers |= bit;
  }
  const last = parts[parts.length - 1];
  const named = NAMED[last.toLowerCase()];
  let key, code, keyCode, text;
  if (named) {
    [key, code, keyCode, text] = named;
  } else if ([...last].length === 1) {
    const ch = last;
    const lower = ch.toLowerCase();
    if (/[a-z]/.test(lower)) {
      code = `Key${lower.toUpperCase()}`;
      keyCode = lower.toUpperCase().charCodeAt(0);
      key = modifiers & 8 ? lower.toUpperCase() : ch;
    } else if (/[0-9]/.test(ch)) {
      code = `Digit${ch}`;
      keyCode = ch.charCodeAt(0);
      key = ch;
    } else {
      const p = PUNCT_CODES[ch];
      code = p ? p[0] : '';
      keyCode = p ? p[1] : 0;
      key = ch;
    }
    text = key;
  } else {
    throw new Error(`unknown key ${JSON.stringify(last)}`);
  }
  // Ctrl/Meta/Alt chords type nothing.
  if (modifiers & (1 | 2 | 4)) text = '';
  const commands = [];
  if (isMac && modifiers & 4) {
    const k = (key || '').toLowerCase();
    if (k === 'z' && modifiers & 8) commands.push('redo');
    else if (MAC_COMMANDS[k]) commands.push(MAC_COMMANDS[k]);
  }
  const printable = !!text && text !== '\r';
  return { key, code, keyCode, text, modifiers, commands, printable };
}
