// Tabgate connection manager page.
'use strict';

const $ = (s) => document.querySelector(s);

let connections = [];
let status = {};      // id -> { reachable, ms }
let editingId = null;
const openTabs = {};  // id -> window we opened, so clicking an open connection jumps to its tab
const heartbeats = {}; // id -> { at, state } from session tabs (BroadcastChannel)

async function api(path, opts = {}) {
  const res = await fetch(path, {
    ...opts,
    headers: { 'content-type': 'application/json', ...(opts.headers || {}) },
  });
  if (res.status === 401) { location.href = '/pair'; throw new Error('This browser needs to be allowed again.'); }
  if (!res.ok) throw new Error((await res.text()) || res.statusText);
  return res.status === 204 ? null : res.json();
}

function toast(msg, isError = false) {
  const t = $('#toast');
  t.textContent = msg;
  t.classList.toggle('error', isError);
  t.classList.remove('hidden');
  clearTimeout(toast.timer);
  toast.timer = setTimeout(() => t.classList.add('hidden'), isError ? 6000 : 3000);
}

function el(tag, attrs = {}, ...children) {
  const n = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (k === 'class') n.className = v;
    else if (k.startsWith('on')) n.addEventListener(k.slice(2), v);
    else n.setAttribute(k, v);
  }
  for (const c of children) n.append(c);
  return n;
}

const svg = (markup) => {
  const t = document.createElement('template');
  t.innerHTML = markup.trim();
  return t.content.firstChild;
};
const LOCK = '<svg class="lock" width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" role="img" aria-label="Password saved"><rect x="5" y="11" width="14" height="9" rx="2"/><path d="M8 11V8a4 4 0 0 1 8 0v3"/></svg>';
const PENCIL = '<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M12 20h9"/><path d="M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4z"/></svg>';

const defaultPort = (kind) => ({ ssh: 22, vnc: 5900 }[kind] || 3389);
const address = (c) => `${c.username ? c.username + '@' : ''}${c.host}${c.port !== defaultPort(c.kind) ? ':' + c.port : ''}`;
const kindTag = (c) => (c.kind === 'ssh' ? el('span', { class: 'kind-tag', title: 'SSH terminal' }, 'SSH')
  : c.kind === 'vnc' ? el('span', { class: 'kind-tag', title: 'VNC screen sharing' }, 'VNC') : null);

// ---------- status dots ----------
function statusDot(c) {
  const s = status[c.id];
  const cls = !s ? 'checking' : s.reachable ? 'up' : 'down';
  const label = !s ? 'Checking…' : s.reachable ? `Reachable${s.ms != null ? ` (${s.ms} ms)` : ''}` : 'Not reachable on its RDP port';
  return el('span', { class: `dot ${cls}`, title: label, role: 'img', 'aria-label': label });
}

async function refreshStatus(force = false) {
  if (document.hidden || !connections.length) return;
  try {
    status = await api(`/api/status${force ? '?force=true' : ''}`);
    render();
    if (!$('#palette').classList.contains('hidden')) renderPalette();
  } catch { /* helper may be restarting */ }
}

// ---------- open tabs (session tabs report in over a BroadcastChannel) ----------
const channel = 'BroadcastChannel' in window ? new BroadcastChannel('tabrdp') : null;
if (channel) {
  channel.onmessage = (e) => {
    const m = e.data || {};
    if (!m.id) return;
    if (m.closed) delete heartbeats[m.id];
    else heartbeats[m.id] = { at: Date.now(), state: m.state };
    render();
  };
}
function isOpen(id) {
  const hb = heartbeats[id];
  if (hb && Date.now() - hb.at < 6000) return true;
  return !!(openTabs[id] && !openTabs[id].closed);
}

function openSession(id) {
  if (openTabs[id] && !openTabs[id].closed) {
    openTabs[id].focus();
    return true;
  }
  const c = connections.find((x) => x.id === id);
  const page = { ssh: 'terminal', vnc: 'vnc' }[c?.kind] || 'session';
  const w = window.open(`/${page}?id=${encodeURIComponent(id)}`, '_blank');
  if (!w) return false;
  openTabs[id] = w;
  return true;
}

function openOne(c) {
  if (!openSession(c.id)) toast('The tab was blocked. Allow pop-ups for localhost.', true);
  setTimeout(render, 300);
}

function openGroup(items) {
  let blocked = 0;
  for (const c of items) if (!openSession(c.id)) blocked++;
  if (blocked) toast(`${blocked} tab(s) were blocked. Allow pop-ups for localhost in the address bar, then try again.`, true);
  setTimeout(render, 300);
}

// ---------- list ----------
// Redraw only when something visible changed: open tabs report in every 2 s, and redrawing on each
// report replaced the buttons under the mouse, so clicks could get lost.
let lastSig = '';
function render(force = false) {
  const q = $('#search').value.trim().toLowerCase();
  const sig = JSON.stringify([q, editingId, connections, status, connections.map((c) => isOpen(c.id))]);
  if (!force && sig === lastSig) return;
  lastSig = sig;
  const list = $('#list');
  list.replaceChildren();
  const shown = connections.filter((c) =>
    !q || [c.name, c.host, c.username, c.group].some((v) => (v || '').toLowerCase().includes(q)));

  if (!connections.length) {
    list.append(el('div', { class: 'empty-list' }, 'No connections yet. Click “New connection” to add your first server.'));
  } else if (!shown.length) {
    list.append(el('div', { class: 'empty-list' }, 'No matches.'));
  }

  const groups = new Map();
  for (const c of shown) {
    const g = c.group || 'Ungrouped';
    if (!groups.has(g)) groups.set(g, []);
    groups.get(g).push(c);
  }
  for (const [g, items] of groups) {
    list.append(el('div', { class: 'group-title' }, g,
      el('button', { type: 'button', onclick: () => openGroup(items), title: `Open all ${items.length} in tabs` }, 'Open all')));
    for (const c of items) {
      const open = el('button', { class: 'open', type: 'button', title: `Open ${c.name} in a new tab`, onclick: () => openOne(c) },
        statusDot(c),
        el('span', { class: 'names' },
          el('span', { class: 'name' }, c.name),
          el('span', { class: 'sub mono' }, address(c))),
      );
      if (kindTag(c)) open.append(kindTag(c));
      if (isOpen(c.id)) open.append(el('span', { class: 'badge', title: 'Open in a tab' }, 'OPEN'));
      if (c.has_password) open.append(svg(LOCK));
      const edit = el('button', { class: 'edit', type: 'button', 'aria-label': `Edit ${c.name}`, onclick: () => showEditor(c) });
      edit.append(svg(PENCIL));
      list.append(el('div', { class: 'row' + (c.id === editingId ? ' selected' : '') }, open, edit));
    }
  }

  const up = connections.filter((c) => status[c.id]?.reachable).length;
  const openCount = connections.filter((c) => isOpen(c.id)).length;
  $('#foot').textContent = connections.length
    ? `${connections.length} saved · ${up} reachable · ${openCount} open`
    : 'Click a connection to open it in a new tab.';

  const dl = $('#groups');
  dl.replaceChildren(...[...new Set(connections.map((c) => c.group).filter(Boolean))].map((g) => el('option', { value: g })));
}

// ---------- editor ----------
function setKind(kind, adjustPort = true) {
  const f = $('#form');
  const prev = f.kind.value;
  f.kind.value = kind;
  $('#form-grid').dataset.kind = kind;
  for (const n of document.querySelectorAll('#form-grid [data-show]')) n.classList.toggle('hidden', !n.dataset.show.split(' ').includes(kind));
  for (const b of document.querySelectorAll('.seg button')) b.setAttribute('aria-pressed', String(b.dataset.kind === kind));
  if (adjustPort && (!f.port.value || Number(f.port.value) === defaultPort(prev))) f.port.value = defaultPort(kind);
  f.username.placeholder = { ssh: 'deploy', vnc: 'only for Mac Screen Sharing' }[kind] || 'CORP\\Administrator';
  f.host.placeholder = { ssh: '10.20.1.40 or server.example.com', vnc: '10.20.1.50 or my-mac.local' }[kind] || '10.20.1.15';
  $('#pw-label').textContent = { ssh: 'Password (optional with keys)', vnc: 'VNC password (or Mac account password)' }[kind] || 'Password';
}
for (const b of document.querySelectorAll('.seg button')) b.addEventListener('click', () => setKind(b.dataset.kind));

function showEditor(c) {
  closePalette();
  $('#importer').classList.add('hidden');
  editingId = c ? c.id : null;
  const f = $('#form');
  f.reset();
  $('#editor-title').textContent = c ? `Edit ${c.name}` : 'New connection';
  $('#delete-btn').classList.toggle('hidden', !c);
  $('#dup-btn').classList.toggle('hidden', !c);
  f.password.placeholder = '';
  setKind(c ? c.kind || 'rdp' : 'rdp', false);
  if (!c) f.port.value = 3389;
  if (c) {
    f.name.value = c.name;
    f.host.value = c.host;
    f.port.value = c.port;
    f.username.value = c.username;
    f.domain.value = c.domain;
    f.group.value = c.group;
    f.resolution.value = c.resolution || 'fit';
    f.clipboard.checked = c.clipboard;
    f.auto_reconnect.checked = c.auto_reconnect !== false;
    f.auth.value = c.auth || 'auto';
    f.key_path.value = c.key_path || '';
    f.save_password.checked = c.has_password || !c.username || c.kind === 'ssh';
    f.password.placeholder = c.has_password ? 'Saved in Keychain (leave empty to keep)' : '';
  }
  $('#welcome').classList.add('hidden');
  $('#editor').classList.remove('hidden');
  render();
  (c ? f.name : f.host).focus();
}

function hideEditor() {
  editingId = null;
  $('#editor').classList.add('hidden');
  $('#importer').classList.add('hidden');
  $('#welcome').classList.remove('hidden');
  render();
}

async function load() {
  try {
    connections = await api('/api/connections');
  } catch (e) {
    toast('Could not reach the Tabgate helper. Is it still running? ' + e.message, true);
  }
  render();
}

$('#form').addEventListener('submit', async (ev) => {
  ev.preventDefault();
  const f = ev.target;
  const then = ev.submitter?.dataset.then || 'save';
  const body = {
    id: editingId || '',
    kind: f.kind.value,
    auth: f.auth.value,
    key_path: f.key_path.value,
    name: f.name.value,
    host: f.host.value,
    port: Number(f.port.value) || defaultPort(f.kind.value),
    username: f.username.value,
    domain: f.domain.value,
    group: f.group.value,
    resolution: f.resolution.value,
    clipboard: f.clipboard.checked,
    auto_reconnect: f.auto_reconnect.checked,
    password: f.password.value || null,
    save_password: f.save_password.checked,
  };
  try {
    const saved = await api('/api/connections', { method: 'POST', body: JSON.stringify(body) });
    await load();
    hideEditor();
    toast(`Saved ${saved.name}`);
    refreshStatus(true);
    if (then === 'open') {
      // A password that was typed but not saved is handed to the new tab once, in memory only.
      if (!body.save_password && body.password) sessionStorage.setItem('tabrdp-once-' + saved.id, body.password);
      openOne(saved);
    }
  } catch (e) {
    toast(e.message, true);
  }
});

$('#dup-btn').addEventListener('click', async () => {
  const c = connections.find((x) => x.id === editingId);
  if (!c) return;
  try {
    const copy = await api(`/api/connections/${encodeURIComponent(c.id)}/duplicate`, { method: 'POST' });
    await load();
    showEditor(connections.find((x) => x.id === copy.id) || copy);
    $('#form').host.select();
    toast(`Copied ${c.name}${c.has_password ? ' (password included)' : ''}. Change the name and host, then Save.`);
  } catch (e) {
    toast(e.message, true);
  }
});

$('#delete-btn').addEventListener('click', async () => {
  const c = connections.find((x) => x.id === editingId);
  if (!c || !confirm(`Delete ${c.name}? Its saved password is removed from the Keychain too.`)) return;
  try {
    await api(`/api/connections/${encodeURIComponent(c.id)}`, { method: 'DELETE' });
    hideEditor();
    await load();
    toast(`Deleted ${c.name}`);
  } catch (e) {
    toast(e.message, true);
  }
});

// ---------- import from ~/.ssh/config ----------
let importHosts = [];
async function showImporter() {
  closePalette();
  editingId = null;
  $('#editor').classList.add('hidden');
  $('#welcome').classList.add('hidden');
  $('#importer').classList.remove('hidden');
  const list = $('#import-list');
  list.replaceChildren(el('div', { class: 'pal-empty' }, 'Reading ~/.ssh/config…'));
  try {
    importHosts = await api('/api/ssh/config');
  } catch (e) {
    list.replaceChildren(el('div', { class: 'pal-empty' }, e.message));
    return;
  }
  list.replaceChildren();
  if (!importHosts.length) {
    list.append(el('div', { class: 'pal-empty' }, 'No servers found in ~/.ssh/config.'));
  }
  importHosts.forEach((h, i) => {
    const exists = connections.some((c) => c.kind === 'ssh' && c.host.toLowerCase() === h.host.toLowerCase() && c.port === h.port && (c.username || '') === (h.user || ''));
    const box = el('input', { type: 'checkbox', 'data-i': String(i) });
    box.checked = !exists;
    box.addEventListener('change', countImport);
    list.append(el('label', { class: 'import-row' }, box,
      el('span', { class: 'names' }, el('span', { class: 'name' }, h.alias),
        el('span', { class: 'sub mono' }, `${h.user ? h.user + '@' : ''}${h.host}${h.port !== 22 ? ':' + h.port : ''}${h.identity_file ? '  ·  ' + h.identity_file : ''}`)),
      exists ? el('span', { class: 'exists' }, 'already saved') : ''));
  });
  countImport();
}
function countImport() {
  const n = document.querySelectorAll('#import-list input:checked').length;
  const total = document.querySelectorAll('#import-list input').length;
  $('#import-all').checked = total > 0 && n === total;
  $('#import-count').textContent = `${n} selected`;
  $('#import-go').disabled = n === 0;
}
$('#import-all').addEventListener('change', (e) => {
  for (const b of document.querySelectorAll('#import-list input')) b.checked = e.target.checked;
  countImport();
});
$('#import-btn').addEventListener('click', showImporter);
$('#import-cancel').addEventListener('click', hideEditor);
$('#import-go').addEventListener('click', async () => {
  const picked = [...document.querySelectorAll('#import-list input:checked')].map((b) => importHosts[Number(b.dataset.i)]);
  const group = $('#import-group').value.trim();
  let ok = 0;
  for (const h of picked) {
    try {
      await api('/api/connections', { method: 'POST', body: JSON.stringify({
        kind: 'ssh', auth: 'auto', name: h.alias, host: h.host, port: h.port, username: h.user,
        key_path: h.identity_file || '', group, save_password: false, clipboard: true, auto_reconnect: true,
      }) });
      ok++;
    } catch (e) { toast(`${h.alias}: ${e.message}`, true); }
  }
  await load();
  hideEditor();
  toast(`Imported ${ok} SSH server${ok === 1 ? '' : 's'}`);
  refreshStatus(true);
});

// ---------- command palette (⌘K) ----------
let palItems = [];
let palIndex = 0;

// Every typed letter must appear in order; matches at word starts and in the name score higher.
function score(text, q) {
  if (!q) return 1;
  text = text.toLowerCase();
  const direct = text.indexOf(q);
  if (direct >= 0) return 1000 - direct + (direct === 0 || /[\s\-_.@:]/.test(text[direct - 1]) ? 200 : 0);
  let ti = 0;
  let s = 0;
  for (const ch of q) {
    const found = text.indexOf(ch, ti);
    if (found < 0) return 0;
    s += found === ti ? 5 : 1;
    ti = found + 1;
  }
  return s;
}

function renderPalette() {
  const q = $('#pal-input').value.trim().toLowerCase();
  palItems = connections
    .map((c) => {
      const s = Math.max(score(c.name, q) * 2, score(c.host, q), score(c.group || '', q), score(`${c.group} ${c.name}`, q));
      return { c, s };
    })
    .filter((x) => x.s > 0)
    .sort((a, b) => b.s - a.s || a.c.name.localeCompare(b.c.name))
    .slice(0, 50)
    .map((x) => x.c);
  palIndex = Math.min(palIndex, Math.max(0, palItems.length - 1));
  const list = $('#pal-list');
  list.replaceChildren();
  if (!palItems.length) {
    list.append(el('div', { class: 'pal-empty' }, connections.length ? 'No matching server.' : 'No connections yet.'));
    return;
  }
  palItems.forEach((c, i) => {
    const item = el('button', {
      class: 'pal-item' + (i === palIndex ? ' active' : ''), type: 'button', role: 'option',
      'aria-selected': String(i === palIndex),
      onclick: () => { closePalette(); openOne(c); },
      onmousemove: () => { if (palIndex !== i) { palIndex = i; renderPalette(); } },
    },
    statusDot(c),
    el('span', { class: 'names' }, el('span', { class: 'name' }, c.name), el('span', { class: 'sub mono' }, address(c))),
    );
    if (kindTag(c)) item.append(kindTag(c));
    if (isOpen(c.id)) item.append(el('span', { class: 'badge' }, 'OPEN'));
    if (c.group) item.append(el('span', { class: 'grp' }, c.group));
    list.append(item);
  });
  list.children[palIndex]?.scrollIntoView({ block: 'nearest' });
}

function openPalette() {
  const p = $('#palette');
  p.classList.remove('hidden');
  $('#pal-input').value = '';
  palIndex = 0;
  renderPalette();
  $('#pal-input').focus();
  refreshStatus();
}

function closePalette() {
  $('#palette').classList.add('hidden');
}

$('#pal-input').addEventListener('input', () => { palIndex = 0; renderPalette(); });
$('#pal-input').addEventListener('keydown', (e) => {
  if (e.key === 'ArrowDown') { e.preventDefault(); palIndex = Math.min(palIndex + 1, palItems.length - 1); renderPalette(); }
  else if (e.key === 'ArrowUp') { e.preventDefault(); palIndex = Math.max(palIndex - 1, 0); renderPalette(); }
  else if (e.key === 'Enter') {
    e.preventDefault();
    const c = palItems[palIndex];
    if (!c) return;
    if (e.metaKey || e.ctrlKey) { showEditor(c); return; }
    closePalette();
    openOne(c);
  } else if (e.key === 'Escape') { e.preventDefault(); closePalette(); }
});
$('#palette').addEventListener('mousedown', (e) => { if (e.target.id === 'palette') closePalette(); });
document.addEventListener('keydown', (e) => {
  const typing = /^(INPUT|SELECT|TEXTAREA)$/.test(document.activeElement?.tagName || '');
  if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') { e.preventDefault(); openPalette(); }
  else if (e.key === '/' && !typing) { e.preventDefault(); openPalette(); }
});
document.querySelector('.kbd').addEventListener('click', openPalette);

$('#cancel-btn').addEventListener('click', hideEditor);
$('#new-btn').addEventListener('click', () => showEditor(null));
$('#search').addEventListener('input', render);
window.addEventListener('focus', () => { load(); refreshStatus(); });
document.addEventListener('visibilitychange', () => { if (!document.hidden) refreshStatus(); });
setInterval(render, 3000);          // OPEN badges
setInterval(refreshStatus, 20000);  // status dots

load().then(() => refreshStatus());
