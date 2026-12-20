// Tabgate session page: one RDP connection per browser tab.
import '/vendor/iron-remote-desktop.js';
import {
  Backend,
  init,
  credentialsCallback,
  displayControl,
  displayUpdates,
  desktopScaleFactor,
  clientName,
} from '/vendor/iron-remote-desktop-rdp.js';

const $ = (s) => document.querySelector(s);
const id = new URLSearchParams(location.search).get('id');

let conn = null;
let password = '';
let ui = null; // UserInteraction from the web component
let element = null;
let scaleMode = 'fit';
let connected = false;
let manualDisconnect = false;

async function api(path, opts = {}) {
  const res = await fetch(path, {
    ...opts,
    headers: { 'content-type': 'application/json', ...(opts.headers || {}) },
  });
  if (res.status === 401) { location.href = '/pair?next=' + encodeURIComponent(location.pathname + location.search); throw new Error('not paired'); }
  if (!res.ok) throw new Error((await res.text()) || res.statusText);
  return res.status === 204 ? null : res.json();
}

// ---------- overlay ----------
function overlay({ title, text = '', spinner = false, actions = [], passwordForm = false }) {
  $('#overlay').classList.remove('hidden');
  $('#spinner').classList.toggle('hidden', !spinner);
  $('#ov-title').textContent = title;
  $('#ov-text').textContent = text;
  $('#pw-form').classList.toggle('hidden', !passwordForm);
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
const hideOverlay = () => $('#overlay').classList.add('hidden');

let currentState = 'connecting';
function setStatus(state) {
  currentState = state;
  const colors = { connected: 'var(--ok)', connecting: 'var(--warn)', retrying: 'var(--warn)', off: 'var(--off)' };
  $('#status-dot').style.background = colors[state];
  const prefix = { connected: '', connecting: '… ', retrying: '↻ ', off: '○ ' }[state];
  document.title = `${prefix}${conn ? conn.name : 'Tabgate'}`;
  heartbeat();
}

// Tell the connections page this tab is open (for its OPEN badges).
const channel = 'BroadcastChannel' in window ? new BroadcastChannel('tabrdp') : null;
function heartbeat() {
  if (channel && id) channel.postMessage({ id, state: currentState });
}
setInterval(heartbeat, 2000);
window.addEventListener('pagehide', () => { if (channel && id) channel.postMessage({ id, closed: true }); });

// ---------- friendly errors ----------
function describeError(err) {
  if (err && typeof err.kind === 'function') {
    const kind = err.kind();
    const details = typeof err.rdcleanpathDetails === 'function' ? err.rdcleanpathDetails() : undefined;
    const code = details?.errorCode;
    if (kind === 1 || kind === 2) return ['Wrong username or password', 'Windows rejected the sign-in. Check the username, password and domain.', true];
    if (kind === 3) return ['Access denied', 'This account is not allowed to sign in over Remote Desktop.', true];
    if (kind === 6) return ['Security negotiation failed', 'The server and client could not agree on a security mode (for example NLA is required or disabled on the server).', false];
    if (kind === 5) return ['Could not reach the Tabgate helper', 'Make sure the helper is still running in Terminal.', false];
    if (code === 0x4003) return ['Legacy security only', 'This server only offers old RDP security without TLS, which Tabgate blocks because it can’t be verified. Enable TLS/NLA for Remote Desktop on the server.', false];
    if (code === 0x4004) return ['Not a saved connection', 'Tabgate only connects to servers saved on its connections page.', false];
    if (code === 103) return ['Server unreachable', `Could not connect to ${conn.host}:${conn.port}. Check the address, that the VM is on, and that you are on the right network/VPN.`, false];
    if (code === 104) return ['Unknown host', `The name ${conn.host} could not be resolved.`, false];
    if (code === 105) return ['TLS handshake failed', 'The server’s encryption settings are not supported. See the helper’s Terminal window for details.', false];
    if (details?.httpStatusCode === 401) return ['Helper refused the connection', 'Reload this tab. If the helper was restarted, old tabs need a reload.', false];
    let msg = '';
    try { msg = err.backtrace(); } catch { /* ignore */ }
    return ['Connection failed', msg.split('\n')[0] || 'Unknown error.', false];
  }
  return ['Connection failed', String(err && err.message ? err.message : err), false];
}

// ---------- domain accounts ----------
// Accepts every way people type a Windows account and hands IronRDP one consistent form:
//   CORP\Administrator              -> user Administrator, domain CORP
//   Administrator + Domain "CORP"   -> user Administrator, domain CORP
//   administrator@corp.local (UPN)  -> sent as-is, no domain (the domain controller resolves it)
//   .\Administrator                 -> the server's local Administrator
//   Administrator, no domain        -> the server's local Administrator
// Typing CORP\user AND filling Domain used to fail with "invalid username".
export function signInName(username, domain) {
  const u = (username || '').trim();
  const d = (domain || '').trim();
  const slash = u.indexOf('\\');
  if (slash > 0) {
    const dom = u.slice(0, slash);
    const acct = u.slice(slash + 1);
    if (dom === '.') return { username: u, domain: undefined };
    return { username: acct, domain: dom }; // the domain typed with the name wins
  }
  if (slash === 0) return { username: u.slice(1), domain: d || undefined };
  if (u.includes('@')) return { username: u, domain: undefined };
  return { username: u, domain: d || undefined };
}

// ---------- desktop size ----------
function wantedSize() {
  const dpr = Math.min(window.devicePixelRatio || 1, 2);
  if (conn.resolution && conn.resolution !== 'fit') {
    const [w, h] = conn.resolution.split('x').map(Number);
    return { width: w, height: h, scale: 100 };
  }
  const box = $('#screen');
  // RDP wants an even width; send device pixels so text stays sharp on Retina screens.
  const width = Math.max(800, Math.floor((box.clientWidth * dpr) / 2) * 2);
  const height = Math.max(600, Math.floor(box.clientHeight * dpr));
  return { width, height, scale: Math.round(dpr * 100) };
}

// ---------- connect ----------
function makeElement() {
  return new Promise((resolve) => {
    if (element) element.remove();
    element = document.createElement('iron-remote-desktop');
    element.module = Backend;
    element.setAttribute('scale', scaleMode);
    element.setAttribute('flexcenter', 'true');
    element.setAttribute('verbose', 'false');
    element.style.cssText = 'display:flex;width:100%;height:100%;';
    element.addEventListener('ready', (e) => resolve(e.detail.irgUserInteraction), { once: true });
    $('#screen').append(element);
  });
}

// ---------- auto-reconnect ----------
// Network drops (Wi-Fi, sleep, VPN, helper restart) end the session with an error -> retry with backoff.
// A session that Windows or you ended on purpose (sign-out, admin, idle timeout, Disconnect) ends
// cleanly -> no retry. Wrong password and certificate prompts never retry.
const RETRY_DELAYS = [2, 4, 8, 15, 30];
const MAX_RETRIES = 20; // about 10 minutes
let retryCount = 0;
let retryTimer = null;
let retryAt = 0;
let generation = 0; // ignores late events from an older connection attempt

function cancelRetry() {
  clearInterval(retryTimer);
  retryTimer = null;
  retryAt = 0;
}

function isTransient(err) {
  if (err && typeof err.kind === 'function') {
    const kind = err.kind();
    if (kind === 1 || kind === 2 || kind === 3 || kind === 6) return false;
    const d = typeof err.rdcleanpathDetails === 'function' ? err.rdcleanpathDetails() : undefined;
    if (d?.httpStatusCode === 401) return false;
    if ([0x4001, 0x4002, 0x4003, 0x4004].includes(d?.errorCode)) return false;
  }
  return true;
}

function scheduleReconnect(reasonTitle) {
  if (conn.auto_reconnect === false || retryCount >= MAX_RETRIES) {
    setStatus('off');
    overlay({
      title: retryCount >= MAX_RETRIES ? 'Could not reconnect' : 'Connection lost',
      text: retryCount >= MAX_RETRIES ? `Tried ${retryCount} times. ${reasonTitle || ''}` : (reasonTitle || ''),
      actions: [{ label: 'Reconnect', primary: true, onClick: () => { retryCount = 0; connect(); } }, { label: 'Close tab', onClick: () => window.close() }],
    });
    return;
  }
  const delay = RETRY_DELAYS[Math.min(retryCount, RETRY_DELAYS.length - 1)];
  retryCount++;
  retryAt = Date.now() + delay * 1000;
  setStatus('retrying');
  const show = () => {
    const left = Math.max(0, Math.ceil((retryAt - Date.now()) / 1000));
    overlay({
      title: 'Connection lost, reconnecting…',
      text: `${reasonTitle ? reasonTitle + '\n' : ''}Next try in ${left}s (attempt ${retryCount} of ${MAX_RETRIES}).`,
      spinner: true,
      actions: [{ label: 'Reconnect now', primary: true, onClick: reconnectNow }, { label: 'Stop', onClick: stopRetrying }],
    });
    if (left <= 0) reconnectNow();
  };
  cancelRetry();
  retryAt = Date.now() + delay * 1000;
  show();
  retryTimer = setInterval(show, 1000);
}

function reconnectNow() {
  if (!retryAt) return;
  cancelRetry();
  connect();
}

function stopRetrying() {
  cancelRetry();
  retryCount = 0;
  setStatus('off');
  overlay({
    title: 'Disconnected',
    text: 'Automatic reconnect stopped.',
    actions: [{ label: 'Reconnect', primary: true, onClick: connect }, { label: 'Close tab', onClick: () => window.close() }],
  });
}

// Back online or tab shown again while waiting: don't wait for the timer.
window.addEventListener('online', () => { if (retryAt) reconnectNow(); });
document.addEventListener('visibilitychange', () => {
  if (!document.hidden && retryAt && retryAt - Date.now() > 3000) reconnectNow();
});

async function connect() {
  cancelRetry();
  const myGen = ++generation;
  manualDisconnect = false;
  connected = false;
  setStatus(retryCount ? 'retrying' : 'connecting');
  overlay({
    title: retryCount ? `Reconnecting to ${conn.name}…` : `Connecting to ${conn.name}…`,
    text: `${conn.host}:${conn.port}${retryCount ? `\nAttempt ${retryCount} of ${MAX_RETRIES}` : ''}`,
    spinner: true,
    actions: retryCount ? [{ label: 'Stop', onClick: () => { generation++; stopRetrying(); } }] : [],
  });

  ui = await makeElement();
  ui.setEnableClipboard(!!conn.clipboard);
  if (conn.clipboard) ui.setEnableAutoClipboard(true);

  const size = wantedSize();
  const builder = ui
    .configBuilder()
    .withDestination(`${conn.host}:${conn.port}`)
    .withProxyAddress(`ws://${location.host}/ws/rdp`)
    .withAuthToken('paired-browser-cookie')
    .withDesktopSize({ width: size.width, height: size.height })
    .withExtension(credentialsCallback(() => ({ ...signInName(conn.username, conn.domain), password })))
    .withExtension(displayControl(conn.resolution === 'fit' || !conn.resolution))
    .withExtension(clientName('Tabgate-Mac'));
  if (size.scale > 100) builder.withExtension(desktopScaleFactor(size.scale));

  let info;
  try {
    info = await ui.connect(builder.build());
  } catch (err) {
    if (myGen !== generation) return;
    setStatus('off');
    const code = rdCode(err);
    if (code === 0x4001 || code === 0x4002) {
      retryCount = 0;
      await certPrompt(code === 0x4002);
      return;
    }
    const [title, text, askPassword] = describeError(err);
    console.error('Tabgate connect error', err);
    // While auto-reconnecting, keep trying through network errors.
    if (retryCount > 0 && isTransient(err)) {
      scheduleReconnect(title);
      return;
    }
    retryCount = 0;
    overlay({
      title,
      text,
      passwordForm: askPassword,
      actions: askPassword ? [] : [{ label: 'Try again', primary: true, onClick: connect }, { label: 'Close tab', onClick: () => window.close() }],
    });
    if (askPassword) fillPasswordForm();
    return;
  }
  if (myGen !== generation) { try { ui.shutdown(); } catch { /* ignore */ } return; }

  connected = true;
  retryCount = 0;
  setStatus('connected');
  ui.setVisibility(true);
  hideOverlay();
  focusCanvas();

  try {
    const end = await info.run();
    if (myGen !== generation) return;
    connected = false;
    setStatus('off');
    if (!manualDisconnect) {
      overlay({
        title: 'Disconnected',
        text: end && typeof end.reason === 'function' ? end.reason() : '',
        actions: [{ label: 'Reconnect', primary: true, onClick: connect }, { label: 'Close tab', onClick: () => window.close() }],
      });
    }
  } catch (err) {
    if (myGen !== generation) return;
    connected = false;
    if (manualDisconnect) return;
    const [title] = describeError(err);
    console.warn('Tabgate session dropped', err);
    scheduleReconnect(title === 'Connection failed' ? '' : title);
  }
}

function rdCode(err) {
  try { return err.rdcleanpathDetails()?.errorCode; } catch { return undefined; }
}

// ---------- certificate trust (like the Windows App's "connect anyway / don't ask again") ----------
async function certPrompt(changed) {
  let p;
  try {
    p = await api(`/api/certs/pending?host=${encodeURIComponent(conn.host)}&port=${conn.port}`);
  } catch (e) {
    overlay({ title: 'Certificate check failed', text: String(e.message || e), actions: [{ label: 'Try again', primary: true, onClick: connect }] });
    return;
  }
  const fp = `SHA-256: ${p.seen.sha256}\nSHA-1 thumbprint: ${p.seen.sha1}`;
  const trust = async () => {
    try {
      await api('/api/certs/trust', { method: 'POST', body: JSON.stringify({ host: conn.host, port: conn.port, sha256: p.seen.sha256 }) });
      connect();
    } catch (e) {
      overlay({ title: 'Could not trust the certificate', text: String(e.message || e), actions: [{ label: 'Try again', primary: true, onClick: connect }] });
    }
  };
  if (!changed) {
    overlay({
      title: `First connection to ${conn.name}`,
      text: `Tabgate hasn’t seen this server’s certificate before. If you want to be sure, compare it with the one on the server (Windows: certlm.msc → Remote Desktop → Certificates).\n\n${fp}\n\nNo password has been sent yet.`,
      actions: [{ label: 'Trust and connect', primary: true, onClick: trust }, { label: 'Cancel', onClick: () => window.close() }],
    });
  } else {
    overlay({
      title: '⚠ The server’s certificate has changed',
      text: `This can be normal (the certificate was renewed or the server was rebuilt), but it can also mean someone is intercepting the connection. Ask your admin if you’re not sure.\n\nPreviously trusted SHA-256: ${p.previous}\n\nNow:\n${fp}\n\nNo password has been sent.`,
      actions: [{ label: 'Don’t connect', primary: true, onClick: () => window.close() }, { label: 'Trust the new certificate', onClick: trust }],
    });
  }
}

function focusCanvas() {
  const canvas = element?.shadowRoot?.querySelector('canvas');
  canvas?.focus();
}

function fillPasswordForm() {
  const f = $('#pw-form');
  f.username.value = conn.username || '';
  f.password.value = '';
  f.save.checked = true;
  setTimeout(() => (conn.username ? f.password : f.username).focus(), 0);
}

$('#pw-form').addEventListener('submit', async (ev) => {
  ev.preventDefault();
  const f = ev.target;
  conn.username = f.username.value.trim();
  password = f.password.value;
  if (f.save.checked) {
    try {
      conn = await api('/api/connections', {
        method: 'POST',
        body: JSON.stringify({ ...conn, password, save_password: true }),
      });
    } catch (e) {
      console.warn('Could not save password', e);
    }
  }
  connect();
});

function disconnect() {
  manualDisconnect = true;
  generation++;
  cancelRetry();
  retryCount = 0;
  try { ui?.shutdown(); } catch { /* ignore */ }
  connected = false;
  setStatus('off');
  overlay({
    title: 'Disconnected',
    text: 'You closed this session.',
    actions: [{ label: 'Reconnect', primary: true, onClick: connect }, { label: 'Close tab', onClick: () => window.close() }],
  });
}

// ---------- toolbar ----------
$('#cad').addEventListener('click', () => { ui?.ctrlAltDel(); focusCanvas(); });
$('#win').addEventListener('click', () => { ui?.metaKey(); focusCanvas(); });
$('#scale').addEventListener('click', () => {
  scaleMode = scaleMode === 'fit' ? 'real' : 'fit';
  ui?.setScale(scaleMode === 'fit' ? 1 : 3);
  $('#scale').textContent = scaleMode === 'fit' ? 'Fit' : 'Real size';
  focusCanvas();
});
$('#fs').addEventListener('click', async () => {
  if (document.fullscreenElement) {
    await document.exitFullscreen();
  } else {
    await document.documentElement.requestFullscreen();
    // In full screen, keys like Cmd+Tab / Esc go to Windows instead of the browser where allowed.
    try { await navigator.keyboard?.lock?.(); } catch { /* not supported */ }
  }
  focusCanvas();
});
$('#reconnect').addEventListener('click', () => {
  manualDisconnect = true;
  generation++;
  cancelRetry();
  retryCount = 0;
  try { ui?.shutdown(); } catch { /* ignore */ }
  setTimeout(connect, 200);
});
$('#home').addEventListener('click', () => {
  if (window.opener && !window.opener.closed) window.opener.focus();
  else window.open('/', 'tabrdp-home');
});
$('#disconnect').addEventListener('click', disconnect);

// ---------- Mac keyboard: Cmd acts as Ctrl (Cmd+C, Cmd+V, Cmd+A ...) ----------
// The Win key is still on the toolbar. Browser shortcuts like Cmd+W/Cmd+T can't be captured
// unless the tab is in full screen.
let cmdHeld = false;
function synthCtrl(type) {
  const e = new KeyboardEvent(type, { code: 'ControlLeft', key: 'Control', ctrlKey: type === 'keydown', bubbles: true });
  e.__tabrdp = true;
  window.dispatchEvent(e);
}
function onKey(e) {
  if (e.__tabrdp || !connected) return;
  if (e.code === 'MetaLeft' || e.code === 'MetaRight') {
    e.stopImmediatePropagation();
    if (e.type === 'keydown' && !cmdHeld) { cmdHeld = true; synthCtrl('keydown'); }
    if (e.type === 'keyup' && cmdHeld) { cmdHeld = false; synthCtrl('keyup'); }
  }
}
window.addEventListener('keydown', onKey, true);
window.addEventListener('keyup', onKey, true);
window.addEventListener('blur', () => { if (cmdHeld) { cmdHeld = false; synthCtrl('keyup'); } });

// ---------- background tabs use (almost) nothing ----------
document.addEventListener('visibilitychange', () => {
  if (!connected || !ui) return;
  try { ui.invokeExtension(displayUpdates(!document.hidden)); } catch (e) { console.warn(e); }
});

// ---------- follow the tab size ----------
let resizeTimer;
window.addEventListener('resize', () => {
  if (!connected || !ui || (conn.resolution && conn.resolution !== 'fit')) return;
  clearTimeout(resizeTimer);
  resizeTimer = setTimeout(() => {
    const s = wantedSize();
    try { ui.resize(s.width, s.height, s.scale); } catch (e) { console.warn(e); }
  }, 400);
});

// ---------- start ----------
async function main() {
  if (!id) {
    overlay({ title: 'No connection selected', text: 'Open connections from the Tabgate page.', actions: [{ label: 'Go to connections', primary: true, onClick: () => (location.href = '/') }] });
    return;
  }
  try {
    const all = await api('/api/connections');
    conn = all.find((c) => c.id === id);
  } catch (e) {
    overlay({ title: 'Could not reach the Tabgate helper', text: 'Start it again in Terminal, then reload this tab.', actions: [{ label: 'Reload', primary: true, onClick: () => location.reload() }] });
    return;
  }
  if (!conn) {
    overlay({ title: 'Connection not found', text: 'It may have been deleted.', actions: [{ label: 'Go to connections', primary: true, onClick: () => (location.href = '/') }] });
    return;
  }

  $('#conn-name').textContent = conn.name;
  $('#conn-host').textContent = `${conn.username ? conn.username + '@' : ''}${conn.host}${conn.port !== 3389 ? ':' + conn.port : ''}`;
  $('#clip').textContent = conn.clipboard ? 'Clipboard: on' : 'Clipboard: off';
  $('#clip').classList.toggle('on', !!conn.clipboard);
  $('#clip').addEventListener('click', () => {
    alert('Clipboard sync is set per connection. Change it with the pencil icon on the Tabgate page, then reconnect.');
  });
  setStatus('connecting');

  if (conn.has_password) {
    try { password = (await api(`/api/connections/${encodeURIComponent(id)}/secret`, { method: 'POST' })).password || ''; } catch { password = ''; }
  } else {
    password = sessionStorage.getItem('tabrdp-once-' + id) || '';
    sessionStorage.removeItem('tabrdp-once-' + id);
  }

  await init('WARN');

  if (!password || !conn.username) {
    setStatus('off');
    overlay({ title: `Sign in to ${conn.name}`, text: `${conn.host}:${conn.port}`, passwordForm: true });
    fillPasswordForm();
    return;
  }
  connect();
}

main();
