// Popup: shows the bridge connection, with Reconnect and (when needed) Trust buttons.

const LABELS = {
  connected: 'Connected to Kite',
  connecting: 'Connecting…',
  disconnected: 'Kite app not found',
  standby: 'Standing by',
  untrusted: 'Kite changed: needs your OK',
};

const $ = (id) => document.getElementById(id);

function render(s) {
  if (!s) return;
  $('dot').className = `dot ${s.state}`;
  $('state').textContent = LABELS[s.state] || s.state;
  $('detail').textContent = s.state === 'connected' ? `Bridge ${s.bridgeId || ''}` : s.lastError || '';
  $('port').textContent = s.port ? String(s.port) : '–';
  $('sessions').textContent = String(s.sessions ?? 0);
  $('version').textContent = s.version || '–';
  $('extid').textContent = s.extId || '–';
  $('trust').hidden = s.state !== 'untrusted';
}

async function ask(type) {
  try {
    render(await chrome.runtime.sendMessage({ type }));
  } catch (e) {
    $('state').textContent = 'Extension is starting…';
  }
}

$('reconnect').addEventListener('click', () => ask('reconnect'));
$('trust').addEventListener('click', () => ask('trust'));
ask('status');
setInterval(() => ask('status'), 1000);
