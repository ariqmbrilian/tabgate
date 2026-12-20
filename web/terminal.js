// Tabgate terminal tab: one SSH session per browser tab.
import { Terminal } from '/vendor/xterm.mjs';
import { FitAddon } from '/vendor/addon-fit.mjs';
import { WebLinksAddon } from '/vendor/addon-web-links.mjs';

const $ = (s) => document.querySelector(s);
const id = new URLSearchParams(location.search).get('id');
const encoder = new TextEncoder();

let conn = null;
let ws = null;
let connected = false;
let everConnected = false;
let manual = false;       // the person clicked Disconnect / Reconnect / Cancel
let generation = 0;       // ignores events from an older socket

async function api(path, opts = {}) {
  const res = await fetch(path, { ...opts, headers: { 'content-type': 'application/json', ...(opts.headers || {}) } });
  if (res.status === 401) { location.href = '/pair?next=' + encodeURIComponent(location.pathname + location.search); throw new Error('not paired'); }
  if (!res.ok) throw new Error((await res.text()) || res.statusText);
  return res.status === 204 ? null : res.json();
}

// ---------- terminal ----------
const savedFont = (() => { try { return Number(localStorage.getItem('tabgate-term-font')) || 13; } catch { return 13; } })();
const term = new Terminal({
  fontFamily: '"JetBrains Mono", "SF Mono", ui-monospace, Menlo, monospace',
  fontSize: savedFont,
  lineHeight: 1.15,
  cursorBlink: true,
  scrollback: 10000,
  allowProposedApi: false,
  theme: {
    background: '#1e1f22', foreground: '#e6e7e9', cursor: '#e6e7e9', selectionBackground: '#3b74f066',
    black: '#1e1f22', red: '#f0524a', green: '#3fb950', yellow: '#d29922', blue: '#4c8dff', magenta: '#c678dd', cyan: '#39c5cf', white: '#c9ccd1',
    brightBlack: '#6e7681', brightRed: '#ff7b72', brightGreen: '#56d364', brightYellow: '#e3b341', brightBlue: '#79a8ff', brightMagenta: '#d2a8ff', brightCyan: '#56d4dd', brightWhite: '#ffffff',
  },
});
const fit = new FitAddon();
term.loadAddon(fit);
term.loadAddon(new WebLinksAddon((ev, uri) => { if (ev.metaKey || ev.ctrlKey) window.open(uri, '_blank', 'noopener'); }));
term.open($('#term'));
fit.fit();

term.onData((d) => { if (connected && ws?.readyState === 1) ws.send(encoder.encode(d)); });
term.onBinary((d) => {
  if (!connected || ws?.readyState !== 1) return;
  const b = new Uint8Array(d.length);
  for (let i = 0; i < d.length; i++) b[i] = d.charCodeAt(i) & 0xff;
  ws.send(b);
});

let resizeTimer;
function sendSize() {
  if (ws?.readyState === 1) ws.send(JSON.stringify({ t: 'resize', cols: term.cols, rows: term.rows }));
}
new ResizeObserver(() => {
  clearTimeout(resizeTimer);
  resizeTimer = setTimeout(() => { try { fit.fit(); } catch { /* hidden */ } sendSize(); }, 80);
}).observe($('#screen'));

function setFont(size) {
  term.options.fontSize = Math.min(28, Math.max(9, size));
  try { localStorage.setItem('tabgate-term-font', String(term.options.fontSize)); } catch { /* ignore */ }
  fit.fit();
  sendSize();
}

// ---------- overlay ----------
function overlay({ title, text = '', spinner = false, actions = [] }) {
  $('#overlay').classList.remove('hidden');
  $('#spinner').classList.toggle('hidden', !spinner);
  $('#ov-title').textContent = title;
  $('#ov-text').textContent = text;
  $('#ask-form').classList.add('hidden');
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
const hideOverlay = () => { $('#overlay').classList.add('hidden'); term.focus(); };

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

// ---------- auto-reconnect (same rules as RDP tabs) ----------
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

// ---------- prompts ----------
function askSecret(msg, sock) {
  overlay({ title: msg.what === 'passphrase' ? 'Key passphrase' : `Sign in to ${conn.name}`, text: msg.retry ? (msg.what === 'passphrase' ? 'Wrong passphrase, try again.' : 'That didn’t work, try again.') : '' });
  const f = $('#ask-form');
  f.classList.remove('hidden');
  $('#ask-label').textContent = msg.prompt;
  $('#ask-save-row').classList.toggle('hidden', !msg.can_save);
  f.value.value = '';
  f.onsubmit = (e) => {
    e.preventDefault();
    sock.send(JSON.stringify({ t: 'answer', value: f.value.value, save: msg.can_save && f.save.checked }));
    f.value.value = '';
    overlay({ title: 'Signing in…', spinner: true });
  };
  $('#ask-cancel').onclick = () => {
    if (msg.what === 'passphrase') {
      sock.send(JSON.stringify({ t: 'cancel' }));
      overlay({ title: 'Signing in…', spinner: true });
    } else {
      sock.send(JSON.stringify({ t: 'cancel' }));
      overlay({ title: 'Cancelling…', spinner: true });
    }
  };
  setTimeout(() => f.value.focus(), 0);
}

function hostKeyPrompt(msg) {
  const trust = async () => {
    try {
      await api('/api/ssh/trust', { method: 'POST', body: JSON.stringify({ host: conn.host, port: conn.port, fp: msg.fp }) });
      connect();
    } catch (e) {
      overlay({ title: 'Could not trust the key', text: String(e.message || e), actions: [{ label: 'Try again', primary: true, onClick: connect }] });
    }
  };
  if (msg.state === 'unknown') {
    overlay({
      title: `First connection to ${conn.name}`,
      text: `Tabgate hasn’t seen this server’s host key before. To be sure, compare it with the server (run: ssh-keygen -lf /etc/ssh/ssh_host_${(msg.alg || '').replace('ssh-', '').replace(/-.*/, '') || 'ed25519'}_key.pub).\n\n${msg.alg}\n${msg.fp}\n\nNo password has been sent yet.`,
      actions: [{ label: 'Trust and connect', primary: true, onClick: trust }, { label: 'Cancel', onClick: () => window.close() }],
    });
  } else {
    overlay({
      title: '⚠ The server’s host key has changed',
      text: `This is normal after the server was rebuilt or reinstalled, but it can also mean someone is intercepting the connection. Ask your admin if you’re not sure.\n\nBefore: ${msg.previous}\nNow: ${msg.alg} ${msg.fp}\n\nNo password has been sent.`,
      actions: [{ label: 'Don’t connect', primary: true, onClick: () => window.close() }, { label: 'Trust the new key', onClick: trust }],
    });
  }
}

// ---------- connect ----------
function connect() {
  cancelRetry();
  const myGen = ++generation;
  manual = false;
  connected = false;
  try { ws?.close(); } catch { /* ignore */ }
  setStatus(retryCount ? 'retrying' : 'connecting');
  overlay({ title: retryCount ? `Reconnecting to ${conn.name}…` : `Connecting to ${conn.name}…`, text: `${conn.host}:${conn.port}`, spinner: true });

  try { fit.fit(); } catch { /* ignore */ }
  const sock = new WebSocket(`ws://${location.host}/ws/ssh?id=${encodeURIComponent(id)}&cols=${term.cols}&rows=${term.rows}`);
  sock.binaryType = 'arraybuffer';
  ws = sock;
  let finished = false; // the helper said how it ended

  sock.onmessage = (ev) => {
    if (myGen !== generation) return;
    if (typeof ev.data !== 'string') { term.write(new Uint8Array(ev.data)); return; }
    let msg;
    try { msg = JSON.parse(ev.data); } catch { return; }
    switch (msg.t) {
      case 'status':
        overlay({ title: msg.text, text: `${conn.host}:${conn.port}`, spinner: true });
        break;
      case 'ask':
        askSecret(msg, sock);
        break;
      case 'hostkey':
        finished = true;
        retryCount = 0;
        setStatus('off');
        hostKeyPrompt(msg);
        break;
      case 'connected':
        connected = true;
        if (everConnected) term.write('\r\n\x1b[2m── reconnected ──\x1b[0m\r\n');
        everConnected = true;
        retryCount = 0;
        setStatus('connected');
        hideOverlay();
        sendSize();
        break;
      case 'exit':
        finished = true;
        connected = false;
        setStatus('off');
        if (!manual) {
          overlay({
            title: 'Session ended',
            text: msg.code ? `The shell exited with code ${msg.code}.` : 'You logged out.',
            actions: [{ label: 'Reconnect', primary: true, onClick: connect }, { label: 'Close tab', onClick: () => window.close() }],
          });
        }
        break;
      case 'error':
        finished = true;
        connected = false;
        if (manual) break;
        if (msg.kind === 'dropped' || (msg.kind === 'unreachable' && (everConnected || retryCount > 0))) {
          scheduleReconnect(msg.message);
        } else if (msg.kind === 'cancelled') {
          setStatus('off');
          overlay({ title: 'Sign-in cancelled', actions: [{ label: 'Try again', primary: true, onClick: connect }, { label: 'Close tab', onClick: () => window.close() }] });
        } else if (msg.kind !== 'hostkey') {
          setStatus('off');
          const titles = { unreachable: 'Server unreachable', auth: 'Sign-in failed', config: 'Check the connection settings' };
          overlay({
            title: titles[msg.kind] || 'Connection failed',
            text: msg.message,
            actions: [{ label: 'Try again', primary: true, onClick: connect }, { label: 'Close tab', onClick: () => window.close() }],
          });
        }
        break;
    }
  };

  sock.onclose = () => {
    if (myGen !== generation) return;
    connected = false;
    if (finished || manual) return;
    // Closed without saying why: the helper went away (restart, update) or the network dropped.
    scheduleReconnect('Lost contact with the Tabgate helper');
  };
}

function disconnect() {
  manual = true;
  generation++;
  cancelRetry();
  retryCount = 0;
  connected = false;
  try { ws?.close(); } catch { /* ignore */ }
  setStatus('off');
  overlay({ title: 'Disconnected', text: 'You closed this session.', actions: [{ label: 'Reconnect', primary: true, onClick: connect }, { label: 'Close tab', onClick: () => window.close() }] });
}

// ---------- toolbar ----------
$('#reconnect').addEventListener('click', () => { retryCount = 0; connect(); });
$('#disconnect').addEventListener('click', disconnect);
$('#font-up').addEventListener('click', () => { setFont(term.options.fontSize + 1); term.focus(); });
$('#font-down').addEventListener('click', () => { setFont(term.options.fontSize - 1); term.focus(); });
$('#fs').addEventListener('click', async () => {
  if (document.fullscreenElement) await document.exitFullscreen();
  else { await document.documentElement.requestFullscreen(); try { await navigator.keyboard?.lock?.(); } catch { /* ignore */ } }
  term.focus();
});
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
  if (!conn || conn.kind !== 'ssh') {
    overlay({ title: 'Connection not found', text: 'It may have been deleted.', actions: [{ label: 'Go to connections', primary: true, onClick: () => (location.href = '/') }] });
    return;
  }
  $('#conn-name').textContent = conn.name;
  $('#conn-host').textContent = `${conn.username ? conn.username + '@' : ''}${conn.host}${conn.port !== 22 ? ':' + conn.port : ''}`;
  connect();
}

main();
