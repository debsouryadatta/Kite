// Which form fields Kite must never type into: passwords, one-time codes, payment cards.

const SENSITIVE_AUTOCOMPLETE = new Set(['current-password', 'new-password', 'one-time-code']);
// Whole-word tokens (after splitting names like "cardCvc" / "otp_code").
const SENSITIVE_TOKENS = new Set([
  'password', 'passwd', 'pwd', 'passcode', 'otp', 'totp', 'hotp', 'mfa', '2fa', 'cvv', 'cvc', 'cvn', 'csc', 'cvv2',
  'card', 'ccnum', 'ccnumber', 'cardnumber', 'creditcard', 'debitcard',
]);
// Not refused on purpose: "cc" (email Cc fields) and "pin" (Indian postal PIN codes); bank
// PIN boxes are password inputs and are caught by type.
// Substrings that are sensitive wherever they appear ("loginpassword", "creditcardnumber").
const SENSITIVE_SUBSTRINGS = [
  'password', 'passwd', 'passcode', 'onetime', 'one-time', 'one_time', 'verificationcode', 'securitycode',
  'cardnumber', 'cardnum', 'creditcard', 'debitcard', 'cardcvc', 'cardcvv', 'cardexp', 'cardholder-number',
  'ccnumber', 'ccnum', 'cc-number', 'cc-csc', 'cc-exp', 'cvv', 'cvc2', 'authcode', 'auth-code', '2facode', 'mfacode', 'otpcode',
];

function tokens(s) {
  return String(s || '')
    .replace(/([a-z])([A-Z])/g, '$1 $2')
    .toLowerCase()
    .split(/[^a-z0-9]+/)
    .filter(Boolean);
}

/**
 * @param {object} d field descriptor collected in the page:
 *   {tag, type, autocomplete, name, id, ariaLabel, placeholder, label, inputmode}
 * @returns {string|null} why the field is sensitive, or null if it may be filled.
 */
export function sensitiveReason(d) {
  if (!d) return null;
  const type = String(d.type || '').toLowerCase();
  if (type === 'password') return 'password';
  const ac = String(d.autocomplete || '').toLowerCase().split(/\s+/).filter(Boolean);
  for (const t of ac) {
    if (SENSITIVE_AUTOCOMPLETE.has(t)) return t === 'one-time-code' ? 'one-time code' : 'password';
    if (t.startsWith('cc-')) return 'payment card';
  }
  const fields = [d.name, d.id, d.ariaLabel, d.placeholder, d.label, d.autocomplete];
  for (const f of fields) {
    for (const t of tokens(f)) {
      if (SENSITIVE_TOKENS.has(t)) return describe(t);
    }
    const flat = String(f || '').toLowerCase().replace(/\s+/g, '');
    for (const s of SENSITIVE_SUBSTRINGS) {
      if (flat.includes(s)) return describe(s);
    }
  }
  return null;
}

function describe(t) {
  if (/pass|pwd/.test(t)) return 'password';
  if (/otp|onetime|one-time|one_time|mfa|2fa|totp|hotp|verification|auth/.test(t)) return 'one-time code';
  return 'payment card';
}

/**
 * Page-side function (run with Runtime.callFunctionOn on the target element) that
 * describes the element for `sensitiveReason`. Kept as a string so it runs in the page.
 */
export const DESCRIBE_FIELD_FN = `function () {
  const el = this;
  const a = (n) => (el.getAttribute && el.getAttribute(n)) || '';
  let label = '';
  try {
    if (el.labels && el.labels.length) label = Array.from(el.labels).map((l) => l.innerText).join(' ');
    const lb = a('aria-labelledby');
    if (!label && lb) label = lb.split(/\\s+/).map((id) => { const n = document.getElementById(id); return n ? n.innerText : ''; }).join(' ');
  } catch (e) {}
  const tag = (el.tagName || '').toLowerCase();
  const editable = !!el.isContentEditable;
  return {
    tag, editable,
    type: tag === 'input' ? (el.type || a('type') || 'text').toLowerCase() : '',
    autocomplete: a('autocomplete'), name: a('name'), id: el.id || '', ariaLabel: a('aria-label'),
    placeholder: a('placeholder'), label: String(label).slice(0, 200), inputmode: a('inputmode'),
    disabled: !!el.disabled, readOnly: !!el.readOnly,
  };
}`;
