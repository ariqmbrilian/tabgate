// Tabgate VNC tab: one VNC session per browser tab (noVNC).
import RFB from '/vendor/novnc-rfb.mjs';

const $ = (s) => document.querySelector(s);
const id = new URLSearchParams(location.search).get('id');

let conn = null;
let password = '';
let rfb = null;
let connected = false;
let everConnected = false;
let manual = false;
let authFailed = false;
let needsUsername = false;
let generation = 0;
let scaleFit = true;

async function api(path, opts = {}) {
  const res = await fetch(path, { ...opts, headers: { 'content-type': 'application/json', ...(opts.headers || {}) } });
  if (res.status === 401) { location.href = '/pair?next=' + encodeURIComponent(location.pathname + location.search); throw new Error('not paired'); }
  if (!res.ok) throw new Error((await res.text()) || res.statusText);
  return res.status === 204 ? null : res.json();
}

// ---------- overlay ----------
function overlay({ title, text = '', spinner = false, actions = [], credForm = false }) {
  $('#overlay').classList.remove('hidden');
  $('#spinner').classList.toggle('hidden', !spinner);
  $('#ov-title').textContent = title;
  $('#ov-text').textContent = text;
  $('#cred-form').classList.toggle('hidden', !credForm);
  const box = $('#ov-actions');
  box.replaceChildren();
  for (const a of actions) {
    const b = document.createElement('button');
    b.type = 'button';
    b.className = 'btn' + (a.primary ? ' primary' : '');
    b.textContent = a.label;
    b.addEventListener('click', a.onClick);
    box.append(b);
  }
}
const hideOverlay = () => { $('#overlay').classList.add('hidden'); rfb?.focus(); };

let currentState = 'connecting';
const channel = 'BroadcastChannel' in window ? new BroadcastChannel('tabrdp') : null;
function heartbeat() { if (channel && id) channel.postMessage({ id, state: currentState }); }
setInterval(heartbeat, 2000);
window.addEventListener('pagehide', () => { if (channel && id) channel.postMessage({ id, closed: true }); });

function setStatus(state) {
  currentState = state;
  const colors = { connected: 'var(--ok)', connecting: 'var(--warn)', retrying: 'var(--warn)', off: 'var(--off)' };
  $('#status-dot').style.background = colors[state];
  const prefix = { connected: '', connecting: '… ', retrying: '↻ ', off: '○ ' }[state];
  document.title = `${prefix}${conn ? conn.name : 'Tabgate'}`;
  heartbeat();
}

// ---------- sign-in form ----------
function askCredentials(retry) {
  setStatus('off');
  overlay({
    title: retry ? 'Wrong password' : `Sign in to ${conn.name}`,
    text: retry ? 'The VNC server refused the password. Try again.' : `${conn.host}:${conn.port}`,
    credForm: true,
  });
  const f = $('#cred-form');
  $('#cred-user-row').classList.toggle('hidden', !needsUsername);
  f.username.value = conn.username || '';
  f.password.value = '';
  setTimeout(() => (needsUsername && !f.username.value ? f.username : f.password).focus(), 0);
}

$('#cred-form').addEventListener('submit', async (ev) => {
  ev.preventDefault();
  const f = ev.target;
  conn.username = f.username.value.trim();
  password = f.password.value;
  if (f.save.checked) {
    try {
      conn = await api('/api/connections', { method: 'POST', body: JSON.stringify({ ...conn, password, save_password: true }) });
    } catch (e) { console.warn('Could not save password', e); }
  }
  connect();
});

// ---------- auto-reconnect (same rules as the other tabs) ----------
const RETRY_DELAYS = [2, 4, 8, 15, 30];
const MAX_RETRIES = 20;
let retryCount = 0;
let retryTimer = null;
let retryAt = 0;

function cancelRetry() { clearInterval(retryTimer); retryTimer = null; retryAt = 0; }
function scheduleReconnect(reason) {
  if (conn.auto_reconnect === false || retryCount >= MAX_RETRIES) {
    setStatus('off');
    overlay({
      title: retryCount >= MAX_RETRIES ? 'Could not reconnect' : 'Connection lost',
      text: reason || '',
      actions: [{ label: 'Reconnect', primary: true, onClick: () => { retryCount = 0; connect(); } }, { label: 'Close tab', onClick: () => window.close() }],
    });
    return;
  }
  const delay = RETRY_DELAYS[Math.min(retryCount, RETRY_DELAYS.length - 1)];
  retryCount++;
  cancelRetry();
  retryAt = Date.now() + delay * 1000;
  setStatus('retrying');
  const show = () => {
    const left = Math.max(0, Math.ceil((retryAt - Date.now()) / 1000));
    overlay({
      title: 'Connection lost, reconnecting…',
      text: `${reason ? reason + '\n' : ''}Next try in ${left}s (attempt ${retryCount} of ${MAX_RETRIES}).`,
      spinner: true,
      actions: [{ label: 'Reconnect now', primary: true, onClick: reconnectNow }, { label: 'Stop', onClick: stopRetrying }],
    });
    if (left <= 0) reconnectNow();
  };
  show();
  retryTimer = setInterval(show, 1000);
}
function reconnectNow() { if (!retryAt) return; cancelRetry(); connect(); }
function stopRetrying() {
  cancelRetry(); retryCount = 0; setStatus('off');
  overlay({ title: 'Disconnected', text: 'Automatic reconnect stopped.', actions: [{ label: 'Reconnect', primary: true, onClick: connect }, { label: 'Close tab', onClick: () => window.close() }] });
}
window.addEventListener('online', () => { if (retryAt) reconnectNow(); });
document.addEventListener('visibilitychange', () => { if (!document.hidden && retryAt && retryAt - Date.now() > 3000) reconnectNow(); });

// ---------- clipboard ----------
let lastLocalClip = null;
async function pushLocalClipboard() {
  if (!connected || !conn.clipboard || !navigator.clipboard?.readText) return;
  try {
    const text = await navigator.clipboard.readText();
    if (text && text !== lastLocalClip) {
      lastLocalClip = text;
      rfb.clipboardPasteFrom(text);
    }
  } catch { /* permission not granted yet, or the tab isn't focused */ }
}
window.addEventListener('focus', pushLocalClipboard);
document.addEventListener('visibilitychange', () => { if (!document.hidden) pushLocalClipboard(); });

// ---------- connect ----------
function connect() {
  cancelRetry();
  const myGen = ++generation;
  manual = false;
  authFailed = false;
  connected = false;
  if (rfb) { try { rfb.disconnect(); } catch { /* ignore */ } }
  $('#vnc').replaceChildren();
  setStatus(retryCount ? 'retrying' : 'connecting');
  overlay({ title: retryCount ? `Reconnecting to ${conn.name}…` : `Connecting to ${conn.name}…`, text: `${conn.host}:${conn.port}`, spinner: true });

  const r = new RFB($('#vnc'), `ws://${location.host}/ws/vnc?id=${encodeURIComponent(id)}`, {
    shared: true, // don't kick other viewers off the same screen
    wsProtocols: ['binary'],
    credentials: { username: conn.username || '', password },
  });
  rfb = r;
  r.scaleViewport = scaleFit;
  r.resizeSession = scaleFit;
  r.background = '#000';
  r.focusOnClick = true;
  r.viewOnly = $('#viewonly').classList.contains('on');

  r.addEventListener('connect', () => {
    if (myGen !== generation) return;
    connected = true;
    everConnected = true;
    retryCount = 0;
    setStatus('connected');
    hideOverlay();
    pushLocalClipboard();
  });

  r.addEventListener('credentialsrequired', (e) => {
    if (myGen !== generation) return;
    const types = e.detail?.types || ['password'];
    needsUsername = types.includes('username');
    if (password && (!needsUsername || conn.username)) {
      r.sendCredentials({ username: conn.username || '', password });
    } else {
      // Ask, then start a fresh connection with what was typed.
      authFailed = true;
      try { r.disconnect(); } catch { /* ignore */ }
      askCredentials(false);
    }
  });

  r.addEventListener('securityfailure', (e) => {
    if (myGen !== generation) return;
    authFailed = true;
    console.warn('VNC security failure', e.detail);
    askCredentials(true);
  });

  r.addEventListener('clipboard', async (e) => {
    if (!conn.clipboard) return;
    try { await navigator.clipboard.writeText(e.detail.text); lastLocalClip = e.detail.text; } catch { /* needs focus */ }
  });

  r.addEventListener('desktopname', (e) => {
    if (e.detail?.name) $('#conn-host').title = e.detail.name;
  });

  r.addEventListener('disconnect', (e) => {
    if (myGen !== generation) return;
    const wasConnected = connected;
    connected = false;
    if (manual || authFailed || retryTimer) return;
    // VNC servers don't say why a session ended, and noVNC reports a vanished server as a clean
    // close. So once this tab has been connected, any disconnect you didn't cause counts as a drop.
    if (wasConnected || everConnected || retryCount > 0) {
      scheduleReconnect(wasConnected ? 'The connection to the server was lost' : 'Server unreachable');
    } else {
      setStatus('off');
      overlay({
        title: 'Could not connect',
        text: `Nothing answered as a VNC server at ${conn.host}:${conn.port}. Check the address and port, that screen sharing is on, and that you’re on the right network or VPN.`,
        actions: [{ label: 'Try again', primary: true, onClick: connect }, { label: 'Close tab', onClick: () => window.close() }],
      });
    }
  });
}

function disconnect() {
  manual = true;
  generation++;
  cancelRetry();
  retryCount = 0;
  connected = false;
  try { rfb?.disconnect(); } catch { /* ignore */ }
  setStatus('off');
  overlay({ title: 'Disconnected', text: 'You closed this session.', actions: [{ label: 'Reconnect', primary: true, onClick: connect }, { label: 'Close tab', onClick: () => window.close() }] });
}

// ---------- toolbar ----------
$('#cad').addEventListener('click', () => { rfb?.sendCtrlAltDel(); rfb?.focus(); });
$('#viewonly').addEventListener('click', () => {
  const on = !$('#viewonly').classList.contains('on');
  $('#viewonly').classList.toggle('on', on);
  if (rfb) rfb.viewOnly = on;
});
$('#scale').addEventListener('click', () => {
  scaleFit = !scaleFit;
  if (rfb) { rfb.scaleViewport = scaleFit; rfb.clipViewport = !scaleFit; }
  $('#scale').textContent = scaleFit ? 'Fit' : 'Real size';
  rfb?.focus();
});
$('#clip').addEventListener('click', () => {
  alert('Clipboard sync is set per connection. Change it with the pencil icon on the Tabgate page.');
});
$('#fs').addEventListener('click', async () => {
  if (document.fullscreenElement) await document.exitFullscreen();
  else { await document.documentElement.requestFullscreen(); try { await navigator.keyboard?.lock?.(); } catch { /* ignore */ } }
  rfb?.focus();
});
$('#reconnect').addEventListener('click', () => { retryCount = 0; manual = true; generation++; try { rfb?.disconnect(); } catch { /* ignore */ } setTimeout(connect, 150); });
$('#disconnect').addEventListener('click', disconnect);
$('#home').addEventListener('click', () => {
  if (window.opener && !window.opener.closed) window.opener.focus();
  else window.open('/', 'tabrdp-home');
});

// ---------- start ----------
async function main() {
  if (!id) {
    overlay({ title: 'No connection selected', actions: [{ label: 'Go to connections', primary: true, onClick: () => (location.href = '/') }] });
    return;
  }
  try {
    conn = (await api('/api/connections')).find((c) => c.id === id);
  } catch {
    overlay({ title: 'Could not reach the Tabgate helper', text: 'Run “tabgate open” in Terminal, then reload this tab.', actions: [{ label: 'Reload', primary: true, onClick: () => location.reload() }] });
    return;
  }
  if (!conn || conn.kind !== 'vnc') {
    overlay({ title: 'Connection not found', text: 'It may have been deleted.', actions: [{ label: 'Go to connections', primary: true, onClick: () => (location.href = '/') }] });
    return;
  }
  $('#conn-name').textContent = conn.name;
  $('#conn-host').textContent = `${conn.username ? conn.username + '@' : ''}${conn.host}${conn.port !== 5900 ? ':' + conn.port : ''}`;
  $('#clip').textContent = conn.clipboard ? 'Clipboard: on' : 'Clipboard: off';
  $('#clip').classList.toggle('on', !!conn.clipboard);
  if (conn.has_password) {
    try { password = (await api(`/api/connections/${encodeURIComponent(id)}/secret`, { method: 'POST' })).password || ''; } catch { password = ''; }
  }
  connect();
}

main();
