// Unit tests for the extension's pure helpers. Run: node --test browser/tests/
import test from 'node:test';
import assert from 'node:assert/strict';
import { parseCombo } from '../extension/lib/keys.js';
import { sensitiveReason } from '../extension/lib/safety.js';
import { filterLines, newRefs, pageText, renderAX } from '../extension/lib/snapshot.js';

test('key combos', () => {
  const e = parseCombo('Enter');
  assert.equal(e.key, 'Enter');
  assert.equal(e.text, '\r');
  assert.equal(e.keyCode, 13);
  assert.equal(e.printable, false);
  const a = parseCombo('Meta+a');
  assert.equal(a.modifiers, 4);
  assert.equal(a.text, '');
  assert.deepEqual(a.commands, ['selectAll']);
  assert.deepEqual(parseCombo('cmd+shift+z').commands, ['redo']);
  assert.deepEqual(parseCombo('Control+a', false).commands, []);
  const st = parseCombo('Shift+Tab');
  assert.equal(st.modifiers, 8);
  assert.equal(st.key, 'Tab');
  const x = parseCombo('x');
  assert.equal(x.text, 'x');
  assert.equal(x.code, 'KeyX');
  assert.equal(x.printable, true);
  assert.equal(parseCombo('shift+x').key, 'X');
  assert.equal(parseCombo('esc').key, 'Escape');
  assert.equal(parseCombo('PageDown').keyCode, 34);
  assert.equal(parseCombo('F5').keyCode, 116);
  assert.equal(parseCombo('+').key, '+');
  assert.equal(parseCombo('ctrl++').modifiers, 2);
  assert.throws(() => parseCombo('hyper+x'));
  assert.throws(() => parseCombo('NotAKey'));
  assert.throws(() => parseCombo(''));
});

test('sensitive fields are refused', () => {
  const bad = [
    { type: 'password' },
    { type: 'text', autocomplete: 'one-time-code' },
    { autocomplete: 'cc-number' },
    { autocomplete: 'billing cc-exp' },
    { autocomplete: 'current-password' },
    { name: 'cardNumber' },
    { name: 'card_cvc' },
    { id: 'cvv' },
    { name: 'otp' },
    { name: 'otp_code' },
    { ariaLabel: 'One-time code' },
    { placeholder: 'Security code' },
    { label: 'Credit card number' },
    { name: 'user[password_confirmation]', type: 'text' },
    { name: 'loginPassword' },
    { id: 'mfaCode' },
    { name: 'verificationCode' },
  ];
  for (const d of bad) assert.ok(sensitiveReason(d), JSON.stringify(d));
  const ok = [
    { type: 'text', name: 'q' },
    { type: 'email', name: 'email', autocomplete: 'email' },
    { name: 'username', autocomplete: 'username' },
    { name: 'cc', ariaLabel: 'Cc' },
    { label: 'PIN code', name: 'pincode' },
    { name: 'cardholder' },
    { name: 'passport_country' },
    { tag: 'textarea', name: 'message' },
  ];
  for (const d of ok) assert.equal(sensitiveReason(d), null, JSON.stringify(d));
  assert.equal(sensitiveReason({ name: 'gift card' }), 'payment card');
});

const ax = (nodeId, role, name, extra = {}) => ({ nodeId: String(nodeId), role: { type: 'role', value: role }, name: { type: 'computedString', value: name }, ...extra });

function samplePage() {
  return [
    ax(1, 'RootWebArea', 'Test page', { childIds: ['2', '3', '6', '8', '10', '12'], backendDOMNodeId: 1 }),
    ax(2, 'heading', 'Hello', { parentId: '1', childIds: ['20'], backendDOMNodeId: 2, properties: [{ name: 'level', value: { type: 'integer', value: 1 } }] }),
    ax(20, 'StaticText', 'Hello', { parentId: '2', childIds: ['21'], backendDOMNodeId: 20 }),
    ax(21, 'InlineTextBox', 'Hello', { parentId: '20' }),
    ax(3, 'generic', '', { parentId: '1', childIds: ['4', '5'], backendDOMNodeId: 3 }),
    ax(4, 'StaticText', 'Some   intro text', { parentId: '3', backendDOMNodeId: 4 }),
    ax(5, 'link', 'Docs', { parentId: '3', childIds: ['50'], backendDOMNodeId: 5, properties: [{ name: 'focusable', value: { type: 'booleanOrUndefined', value: true } }, { name: 'url', value: { type: 'string', value: 'http://x.test/docs?a=1' } }] }),
    ax(50, 'StaticText', 'Docs', { parentId: '5', backendDOMNodeId: 50 }),
    ax(60, 'generic', '', { parentId: '6', backendDOMNodeId: 60, properties: [{ name: 'editable', value: { type: 'token', value: 'plaintext' } }] }),
    ax(6, 'textbox', 'Email', { parentId: '1', childIds: ['60'], backendDOMNodeId: 6, value: { type: 'string', value: 'a@b.c' }, properties: [{ name: 'required', value: { type: 'boolean', value: true } }] }),
    ax(8, 'checkbox', 'Agree', { parentId: '1', backendDOMNodeId: 8, properties: [{ name: 'checked', value: { type: 'tristate', value: 'false' } }] }),
    ax(10, 'generic', '', { parentId: '1', backendDOMNodeId: 10, ignored: true, childIds: ['11'] }),
    ax(11, 'button', 'Go', { parentId: '10', backendDOMNodeId: 11 }),
    ax(12, 'generic', '', { parentId: '1', backendDOMNodeId: 12, properties: [{ name: 'editable', value: { type: 'token', value: 'richtext' } }, { name: 'focusable', value: { type: 'booleanOrUndefined', value: true } }] }),
  ];
}

test('renders a compact tree with stable refs', () => {
  const refs = newRefs('doc1');
  const r = renderAX(samplePage(), refs, { pageUrl: 'http://x.test/' });
  const lines = r.text.split('\n');
  assert.equal(lines[0], '- heading "Hello" [level=1]');
  assert.ok(!r.text.includes('InlineTextBox'));
  assert.equal(lines.filter((l) => l.includes('Hello')).length, 1, 'heading text not repeated');
  assert.ok(lines.includes('Some intro text'));
  assert.ok(lines.includes('- link "Docs" @e1 -> /docs?a=1'), r.text);
  assert.ok(lines.includes('- textbox "Email" @e2 [required] value="a@b.c"'), r.text);
  assert.ok(lines.includes('- checkbox "Agree" @e3'), r.text);
  assert.ok(lines.includes('- button "Go" @e4'), 'children of ignored nodes are kept');
  assert.ok(lines.includes('- editable @e5'), r.text);
  assert.equal(lines.filter((l) => l.includes('editable')).length, 1, 'inner editor of a textbox is hidden');
  assert.equal(r.refCount, 5);
  assert.equal(refs.map.e2, 6);
  // Same document again: same refs.
  const again = renderAX(samplePage(), refs, { pageUrl: 'http://x.test/' });
  assert.equal(again.text, r.text);
  assert.equal(refs.next, 6);
  // Subtree read.
  const sub = renderAX(samplePage(), refs, { rootBackendId: 5 });
  assert.equal(sub.text, '- link "Docs" @e1 -> http://x.test/docs?a=1');
  assert.equal(renderAX(samplePage(), refs, { rootBackendId: 999 }).found, false);
});

test('query filter and paging', () => {
  const text = Array.from({ length: 100 }, (_, i) => `- line ${i}`).join('\n');
  const f = filterLines(text, 'LINE 9');
  assert.equal(f.matches, 11);
  let off = 0;
  let parts = [];
  for (let i = 0; i < 100; i++) {
    const p = pageText(text, off, 120);
    parts.push(p.chunk);
    off = p.end;
    if (!p.truncated) break;
  }
  assert.equal(parts.join(''), text);
  assert.ok(parts.length > 5);
  assert.ok(parts[0].endsWith('\n'), 'cuts at a line break');
  const emoji = 'a'.repeat(9) + '😀' + 'b';
  const p = pageText(emoji, 0, 10);
  assert.equal(p.chunk, 'a'.repeat(9));
});
