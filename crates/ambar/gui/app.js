// Entry point: key, routing, the frame around a project (sidebar, top bar, banners) and polling.

import { t, setLang, overrideLang, lang } from './i18n.js';
import { h, icon, btn, clear, menu, closeMenu, initTips, fmtNum, avatar, splitPath, toast } from './dom.js';
import { S, hooks, http, post, op, act, errText, errNext, errorPanel, resetPages, refreshStart, refreshApp, refreshHosting, me, role, isAdmin, isViewer, serverId, serverEntry, hostsThis, oldServer } from './core.js';
import { syncNow, editFiles } from './actions.js';
import { onStatusForNotify } from './notify.js';
import { applyTheme, overrideTheme, setTheme, currentTheme } from './theme.js';
import { closeHelp, toggleHelp } from './page.js';
import { openPalette } from './palette.js';
import { passwordCard, passwordDialog, computersDialog, serverLinkDialog, signOut, forgetServer } from './auth.js';
import { inviteDialog } from './invite.js';
import { HomeView } from './home.js';
import { ChangesView } from './changes.js';
import { FilesView } from './files.js';
import { HistoryView } from './history.js';
import { LocksView } from './locks.js';
import { ShelvesView, TrashView } from './shelves.js';
import { TeamView } from './team.js';
import { ServerView } from './server.js';
import { SettingsView } from './settings.js';
import { updateNotice, watchUpdates } from './update.js';
import { StartView, HostView, JoinView, SignInView, GetView, decodeLink } from './start.js';

// [name, icon, view, only when]; null: a gap in the sidebar.
const PAGES = [
  ['home', 'home', HomeView], ['changes', 'edit', ChangesView], ['files', 'folder', FilesView], null,
  ['history', 'history', HistoryView], ['locks', 'lock', LocksView], ['shelves', 'shelf', ShelvesView], ['trash', 'trash', TrashView], null,
  ['team', 'team', TeamView], ['server', 'server', ServerView, () => !!S.hosting], ['settings', 'settings', SettingsView],
];
const pages = () => PAGES.filter((p) => p && (!p[3] || p[3]()));
const FLOWS = { start: StartView, host: HostView, join: JoinView, signin: SignInView, get: GetView };
const DIR_KEY = 'ambar.dir';

const app = document.getElementById('app');
let shell = null;       // references into the frame
let current = null;     // the page's view object
let route = { name: '', params: {} };

// ── route ────────────────────────────────────────────────

function parseRoute(raw) {
  const [p, q = ''] = raw.replace(/^#/, '').split('?');
  return { name: p.replace(/^\/+/, '').split('/')[0] || '', params: Object.fromEntries(new URLSearchParams(q)) };
}

function go(path, params) {
  const target = '#' + path + (params ? '?' + new URLSearchParams(params) : '');
  if (location.hash === target) render();
  else location.hash = target;
}

/** Takes the key and the one-visit settings out of the address, so that they are not left in it. */
function readHashSecrets() {
  let raw = location.hash.replace(/^#/, '');
  const grab = (name) => {
    const m = raw.match(new RegExp('(?:^|[&?])' + name + '=([^&]*)'));
    if (!m) return null;
    raw = raw.replace(m[0], m[0].startsWith('?') ? '?' : '');
    return decodeURIComponent(m[1]);
  };
  const out = Object.fromEntries(['token', 'code', 'theme', 'lang', 'dir'].map((k) => [k, grab(k)]));
  raw = raw.replace(/^[&?]+/, '').replace(/\?&/, '?').replace(/\?$/, '');
  history.replaceState(null, '', location.pathname + location.search + (raw ? '#' + raw : ''));
  return out;
}

// ── boot ─────────────────────────────────────────────────

async function boot() {
  const sec = readHashSecrets();
  if (sec.token) sessionStorage.setItem('ambar.token', sec.token);
  else if (sec.code) {
    // The page was opened with a one-time code (never the key itself): trade it for the key.
    try {
      const r = await fetch('/api/session', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ code: sec.code }), cache: 'no-store' });
      const j = await r.json();
      if (j && j.ok) sessionStorage.setItem('ambar.token', j.data.token);
    } catch { /* falls through to the "no key" page */ }
  }
  S.token = sessionStorage.getItem('ambar.token') || '';
  if (sec.theme) overrideTheme(sec.theme); else applyTheme();
  if (sec.lang) overrideLang(sec.lang);
  document.documentElement.lang = lang();
  initTips();
  if (!S.token) {
    fatal(t('boot.notoken'), t('boot.notoken.long'));
    return;
  }
  try {
    S.start = await http('/api/start');
  } catch (e) {
    fatal(errText(e), errNext(e));
    return;
  }
  await refreshApp();
  S.dir = sec.dir || localStorage.getItem(DIR_KEY) || null;
  window.addEventListener('hashchange', render);
  window.addEventListener('focus', () => { takeLink(); refreshNow(); });
  document.addEventListener('visibilitychange', () => { if (!document.hidden) refreshNow(); });
  document.addEventListener('keydown', globalKeys);
  window.addEventListener('ambar-link', async () => { await refreshApp(); takeLink(); });
  // The notification area and a second start of the app can hand over a link at any time.
  setInterval(async () => { if (S.app && !document.hidden) { await refreshApp(); takeLink(); } }, 5000);
  refreshHosting().then(() => updateShell());
  watchUpdates(noticeGone);
  if (!await takeLink()) render();
}

/** Opens the screen for an ambar:// link this app was started with. */
async function takeLink() {
  if (!S.app || !S.app.link || S.busy || document.querySelector('dialog[open]')) return false;
  S.app.link = null;
  let link = null;
  try { link = (await post('/api/app/link')).link; } catch { return false; }
  const d = link && decodeLink(link);
  if (!d) { if (link) toast(t('join.bad'), 'bad'); return false; }
  go(d.kind === 'server' ? '/signin' : '/join', { link });
  return true;
}

/** The start screen draws its notices only once. */
function noticeGone() {
  if (!shell && route.name === 'start' && !S.busy && !document.querySelector('dialog[open]')) render();
}

let over = false;

function fatal(title, text) {
  clear(app).append(h('main', { class: 'fatal', id: 'main' },
    h('header', { class: 'start-head' }, h('span', { class: 'logo' }, icon('logo')), h('h1', null, 'Ambar')),
    h('div', { class: 'notice bad' }, icon('alert'), h('div', { class: 'body' }, h('strong', null, title), text ? h('span', null, text) : null))));
}

function render() {
  if (over) return;
  closeMenu();
  closeHelp();
  route = parseRoute(location.hash);
  const known = PAGES.find((p) => p && p[0] === route.name);
  if (known) {
    if (!S.dir && S.start.workspaces.length) S.dir = S.start.workspaces[0].root;
    if (!S.dir) { go('/start'); return; }
    if (!shell) buildShell();
    mount(known);
    updateBanners();
    return;
  }
  if (!route.name) {
    if (S.dir || S.start.workspaces.length === 1) { go('/home'); return; }
    route.name = 'start';
  }
  teardownShell();
  unmount();
  current = (FLOWS[route.name] || StartView)(route.params);
  clear(app).append(current.el);
  document.title = 'Ambar';
  focusMain();
}

function unmount() {
  if (current && current.destroy) current.destroy();
  current = null;
}

function mount([name, , View]) {
  unmount();
  for (const [n, x] of Object.entries(shell.nav)) x.b.setAttribute('aria-current', n === name ? 'page' : 'false');
  current = View(route.params);
  shell.view.replaceWith(current.el);
  shell.view = current.el;
  title();
  focusMain();
}

function title() {
  document.title = t('nav.' + route.name) + ' · ' + (S.status ? S.status.workspace.project.name : 'Ambar');
}

function focusMain() {
  // Move focus for keyboard and screen-reader users, but not on first load.
  if (!focusMain.first) { focusMain.first = true; return; }
  if (document.activeElement && document.activeElement !== document.body && document.activeElement.isConnected && document.activeElement.closest('.view, .start')) return;
  const hd = document.querySelector('#vh, #main h1');
  if (hd) { hd.setAttribute('tabindex', '-1'); hd.focus({ preventScroll: true }); }
}

function openWorkspace(root) {
  if (root !== S.dir) {
    Object.assign(S, { status: null, statusErr: null, account: null, signedOut: false });
    resetPages();
  }
  S.dir = root;
  localStorage.setItem(DIR_KEY, root);
  teardownShell();
  refreshStart().then(() => go('/home'));
}

function closeWorkspace(to) {
  teardownShell();
  refreshStart().then(() => go(to));
}

// ── the frame ────────────────────────────────────────────

function buildShell() {
  const nav = h('nav', { class: 'nav', 'aria-label': t('side.nav') });
  const refs = {};
  for (const p of PAGES) {
    if (!p) { nav.append(h('div', { class: 'gap' })); continue; }
    const [name, ic] = p;
    const count = h('span', { class: 'count', hidden: true });
    const b = h('button', { type: 'button', onclick: () => go('/' + name) }, icon(ic), h('span', { class: 'lbl' }, t('nav.' + name)), count);
    refs[name] = { b, count };
    nav.append(b);
  }
  const project = h('button', { type: 'button', class: 'switcher', 'aria-haspopup': 'menu', 'data-tip': t('side.switch'), onclick: () => projectMenu(project) });
  const account = h('button', { type: 'button', class: 'account', 'aria-haspopup': 'menu', onclick: () => accountMenu(account) });
  const search = h('button', { type: 'button', class: 'findbar', onclick: palette }, icon('search'), h('span', { class: 'grow' }, t('top.search')), h('kbd', null, 'Ctrl K'));
  const conn = h('div', { class: 'conn', role: 'status', tabindex: '0' });
  const sync = h('button', { type: 'button', class: 'btn big sync', onclick: () => syncNow() });
  const submit = h('button', { type: 'button', class: 'btn big submit', onclick: submitFromTop });
  const banners = h('div', { class: 'banners' });
  const card = h('div', { class: 'banners' });
  const viewBox = h('div', { class: 'view' });
  clear(app).append(h('div', { class: 'shell' },
    h('aside', { class: 'sidebar', 'aria-label': t('side.label') }, project, nav, account),
    h('div', { class: 'main' }, h('header', { class: 'topbar' }, search, h('div', { class: 'grow' }), conn, sync, submit),
      h('main', { id: 'main', tabindex: '-1' }, card, banners, viewBox))));
  shell = { nav: refs, project, account, conn, sync, submit, banners, card, view: viewBox };
  updateShell();
  refreshNow();
}

function teardownShell() {
  if (!shell) return;
  unmount();
  shell = null;
  clearTimeout(pollTimer);
}

function submitFromTop() {
  if (route.name === 'changes' && current && current.submit) current.submit();
  else go('/changes');
}

function updateShell() {
  if (!shell) return;
  const s = S.status;
  const w = s && s.workspace;
  const known = S.start.workspaces.find((x) => x.root === S.dir);
  clear(shell.project).append(h('span', { class: 'logo' }, icon('logo')), h('span', { class: 'b' }, h('strong', null, w ? w.project.name : known ? known.project : splitPath((S.dir || '').replace(/\\/g, '/'))[1]),
    h('span', null, w ? w.server : ' ')), icon('updown'));
  const name = me();
  clear(shell.account).append(avatar(name || '?'), h('span', { class: 'b' }, h('strong', null, name || '…'), h('span', null, S.signedOut ? t('acc.signed_out') : t('role.' + role()))), icon('updown'));

  // connection, in words
  const c = clear(shell.conn);
  const say = (cls, ic, text, tip) => { c.className = 'conn ' + cls; c.append(ic ? icon(ic) : h('span', { class: 'spinner', 'aria-hidden': 'true' }), h('span', null, text)); c.dataset.tip = tip; };
  if (S.signedOut) say('off', 'key', t('conn.signed_out'), t('conn.signed_out.long'));
  else if (!s && S.statusErr) say('off', 'alert', t('conn.error'), t('conn.error.long'));
  else if (!s) say('wait', null, t('conn.checking'), t('conn.checking'));
  else if (s.online) say('on', 'online', t('conn.online'), t('conn.online.long', { server: w.server, have: s.synced_to, head: s.head }));
  else say('off', 'offline', t('conn.offline'), t('conn.offline.long'));

  const n = s ? s.incoming_total : 0;
  const m = s ? s.changes.length : 0;
  const big = (b, ic, text, count, tip, on, off) => {
    clear(b).append(icon(ic), h('span', null, text), h('span', { class: 'n' }, fmtNum(count)));
    b.classList.toggle('on', on && !off);
    b.disabled = off;
    b.dataset.tip = tip;
    b.setAttribute('aria-label', `${text} (${count})`);
  };
  big(shell.sync, 'sync', t('act.sync'), n, n ? t('top.sync.n', { n }) : t('top.sync.0'), n > 0, !!S.busy || !s || !s.online);
  big(shell.submit, 'submit', t('submit.btn'), m, isViewer() ? t('viewer.nosubmit') : m ? t('top.submit.n', { n: m }) : t('top.submit.0'), m > 0, !!S.busy || !s || isViewer());

  const counts = { changes: m, locks: s ? s.others.length + s.checked_out.length : 0 };
  for (const [name2, x] of Object.entries(shell.nav)) {
    const v = counts[name2];
    x.count.hidden = !v;
    x.count.textContent = v ? fmtNum(v) : '';
    x.count.className = 'count' + (name2 === 'changes' && s && s.conflicts ? ' bad' : '');
  }
  const srv = shell.nav.server;
  srv.b.hidden = !S.hosting;
  if (S.hosting) {
    const bad = S.hosting.running === false;
    srv.count.hidden = !bad && !S.hosting.backup_due;
    srv.count.className = 'count ' + (bad ? 'bad' : 'warn');
    clear(srv.count).append(icon('alert'), h('span', { class: 'sr' }, t(bad ? 'srv.stopped' : 'home.backup')));
  }
  const pw = passwordCard();
  clear(shell.card);
  if (pw) shell.card.append(pw);
  const upd = updateNotice();
  if (upd) shell.card.append(upd);
  updateBanners();
}

function banner(kind, ic, head, text, ...acts) {
  return h('div', { class: 'banner ' + kind, role: 'status' }, icon(ic, 'ic-lg'), h('div', { class: 'txt' }, h('strong', null, head), text ? h('span', null, text) : null), acts);
}

let bannerKey = '';
function updateBanners() {
  if (!shell) return;
  const s = S.status;
  const b = shell.banners;
  const key = JSON.stringify([route.name, S.signedOut, !!S.busy, s && s.online, s && s.notes, S.statusErr && S.statusErr.err, isAdmin(), !!serverEntry(), lang()]);
  if (key === bannerKey && b.firstChild) return;
  bannerKey = key;
  clear(b);
  if (S.signedOut) {
    b.append(banner('bad', 'key', t('signin.ended'), t('signin.ended.banner'), btn(t('signin.btn'), () => hooks.signIn({ asked: true }), { icon: 'key', cls: 'primary' })));
    return;
  }
  if (!s) {
    if (S.statusErr && !['home', 'changes'].includes(route.name)) b.append(h('div', { class: 'pad' }, errorPanel(S.statusErr, () => refreshNow())));
    return;
  }
  if (!s.online && !serverEntry()) {
    b.append(banner('bad', 'key', t('unknown.title'), t('unknown.long'), btn(t('signin.btn'), () => go('/signin', { other: '1' }), { icon: 'key', cls: 'primary' })));
    return;
  }
  if (!s.online) b.append(banner('bad', 'offline', t('offline.title'), t('offline.long'), btn(t('retry'), () => refreshNow(), { icon: 'refresh', cls: 'sm' })));
  if (!['home', 'changes'].includes(route.name)) return;
  // Only notes the app does not already show in its own way (incoming, conflicts, offline).
  const shown = (n) => !/ambar (sync|resolve)\b/.test(n) && (s.online || !/offline|unreachable|cannot reach|not consulted/i.test(n));
  for (const note of (s.notes || []).filter(shown)) {
    const engine = /ambar rules --engine (\w+)/.exec(note);
    if (engine) {
      b.append(banner('accent', 'info', t('rules.engine', { engine: t('engine.' + engine[1]) }), t(isAdmin() ? 'rules.engine.long' : 'rules.engine.ask'),
        isAdmin() ? btn(t('rules.engine.btn'), () => act(t('rules.engine.btn'), () => op('rules', { engine: engine[1] })), { cls: 'primary', disabled: !!S.busy }) : null));
    } else b.append(banner('', 'info', t('note.head'), note));
  }
}

// ── menus and commands ───────────────────────────────────

function projectMenu(at) {
  menu(at, [
    { head: t('side.projects') },
    ...S.start.workspaces.map((w) => ({ label: w.project, desc: w.root, checked: w.root === S.dir, fn: () => { if (w.root !== S.dir) openWorkspace(w.root); } })),
    { sep: true },
    { label: t('side.get'), icon: 'sync', fn: () => go('/get', { server: serverId() || '' }) },
    { label: t('start.host'), icon: 'server', fn: () => closeWorkspace('/host') },
    { label: t('start.join'), icon: 'link', fn: () => closeWorkspace('/join') },
    { label: t('side.start'), icon: 'home', fn: () => closeWorkspace('/start') },
  ], { label: t('side.switch') });
}

const toggleTheme = () => setTheme(currentTheme() === 'dark' ? 'light' : 'dark');
const toggleLang = () => { setLang(lang() === 'tr' ? 'en' : 'tr'); hooks.relabel(); };

function accountMenu(at) {
  const a = S.account;
  menu(at, [
    h('div', { class: 'menu-card' }, avatar(me() || '?', 'lg'), h('div', null, h('strong', null, me()), h('span', null, t('role.' + role()), ' · ', S.status ? S.status.workspace.server : ''))),
    { sep: true },
    S.signedOut ? { label: t('signin.btn'), icon: 'key', fn: () => hooks.signIn({ asked: true }) } : null,
    !S.signedOut && !oldServer() ? { label: t(a && !a.user.password_set ? 'pw.choose' : 'pw.change'), icon: 'key', fn: passwordDialog } : null,
    !S.signedOut && !oldServer() ? { label: t('acc.computers'), icon: 'computer', desc: t('acc.computers.long'), fn: computersDialog } : null,
    !S.signedOut ? { label: t('acc.link'), icon: 'link', desc: t('acc.link.long'), fn: serverLinkDialog } : null,
    { sep: true },
    { label: lang() === 'tr' ? 'English' : 'Türkçe', icon: 'globe', fn: toggleLang },
    { label: t(currentTheme() === 'dark' ? 'acc.light' : 'acc.dark'), icon: currentTheme() === 'dark' ? 'sun' : 'moon', fn: toggleTheme },
    { sep: true },
    !S.signedOut && !oldServer() ? { label: t('signout.btn'), icon: 'door', fn: signOut } : null,
    !hostsThis() && serverEntry() ? { label: t('forget.btn'), icon: 'x', fn: () => forgetServer(serverId()) } : null,
  ], { label: t('acc.menu') });
}

function palette() {
  if (!shell) return;
  const s = S.status;
  const act0 = [
    { label: t('act.sync'), icon: 'sync', keys: 'sync pull güncelle get latest', fn: () => syncNow(), disabled: !s || !s.online },
    { label: t('submit.btn'), icon: 'submit', keys: 'submit commit push check in', fn: submitFromTop, disabled: isViewer() },
    isAdmin() ? { label: t('invite.btn'), icon: 'plus', keys: 'invite arkadaş', fn: () => inviteDialog() } : null,
  ];
  const nav = pages().map(([name, ic], i) => ({ label: t('nav.' + name), icon: ic, desc: t('pal.page'), hint: i < 9 ? 'Alt ' + (i + 1) : null, keys: t('pal.keys.' + name), fn: () => go('/' + name) }));
  const more = [
    { label: t('files.f.mine'), icon: 'lock', desc: t('nav.files'), fn: () => go('/files', { filter: 'mine' }) },
    { label: t('files.f.others'), icon: 'user', desc: t('nav.files'), fn: () => go('/files', { filter: 'others' }) },
    { label: t('doctor.title'), icon: 'shield', keys: 'doctor sorun problem', fn: () => go('/settings', { tab: 'health' }) },
    { label: t('help.open'), icon: 'help', fn: () => toggleHelp(route.name) },
    { label: t('pw.change'), icon: 'key', keys: 'password şifre', fn: passwordDialog },
    { label: t('acc.computers'), icon: 'computer', keys: 'session oturum', fn: computersDialog },
    { label: t('acc.link'), icon: 'link', fn: serverLinkDialog },
    { label: t('theme.toggle'), icon: 'sun', keys: 'theme dark light karanlık', fn: toggleTheme },
    { label: lang() === 'tr' ? 'English' : 'Türkçe', icon: 'globe', keys: 'dil language', fn: toggleLang },
    { label: t('side.start'), icon: 'home', fn: () => closeWorkspace('/start') },
  ];
  openPalette([...act0, ...nav, ...more].filter(Boolean));
}

// ── polling ──────────────────────────────────────────────

let pollTimer = null;
let polling = false;
const BASE = 5000;
const HIDDEN = 20000;       // in the background only the notifications need it

function schedule(ms) {
  clearTimeout(pollTimer);
  S.nextPollAt = Date.now() + ms;
  pollTimer = setTimeout(poll, ms);
}

function refreshNow() {
  if (shell) schedule(0);
}

let lastProbe = 0;
/** Who am I here? Also tells an ended session from a server that is away: `status` calls both offline. */
async function whoAmI() {
  lastProbe = Date.now();
  const dir = S.dir;
  try {
    const a = await op('account', { server: serverId() }, { quiet: true });
    if (dir === S.dir) { S.account = a; S.signedOut = false; }
  } catch (e) {
    if (dir !== S.dir || e.code !== 'unauthorized' || S.signedOut) return;
    S.account = null;
    S.signedOut = true;
    if (!document.querySelector('dialog[open]')) hooks.signIn({ ended: true, asked: true });
  }
}

async function poll() {
  if (!shell || !S.dir) return;
  if (S.busy || polling) { schedule(1000); return; }
  polling = true;
  const dir = S.dir;
  const wasOnline = !S.status || S.status.online;
  try {
    const st = await op('status');
    if (dir !== S.dir) return;
    S.status = st;
    S.statusErr = null;
    S.pollFails = st.online ? 0 : S.pollFails + 1;
  } catch (e) {
    if (dir !== S.dir) return;
    S.statusErr = e;
    S.pollFails++;
    if (e.code === 'not_a_workspace') {
      polling = false;
      localStorage.removeItem(DIR_KEY);
      S.dir = null;
      teardownShell();
      toast(t('code.not_a_workspace'), 'bad');
      go('/start');
      return;
    }
  } finally {
    polling = false;
  }
  if (!shell) return;
  // An ended session looks like a server that is away; asked first, so the wrong one is not shown.
  const lost = wasOnline && S.status && !S.status.online;
  if (lost) await Promise.race([whoAmI(), new Promise((r) => { setTimeout(r, 1500); })]);
  if (!shell || dir !== S.dir) return;
  schedule(Math.max(S.pollFails ? Math.min(BASE * 2 ** S.pollFails, 60000) : BASE, document.hidden ? HIDDEN : 0));
  updateShell();
  if (current && current.onStatus) current.onStatus();
  title();
  onStatusForNotify(editFiles);
  if (S.status && S.status.online && S.signedOut) S.signedOut = false;
  // Again now and then: an admin may have changed the role.
  if (S.status && !lost && ((S.status.online && !S.account) || Date.now() - lastProbe > 30000)) {
    const before = JSON.stringify([S.account, S.signedOut]);
    await whoAmI();
    if (!shell || JSON.stringify([S.account, S.signedOut]) === before) return;
    updateShell();
    if (current && current.onStatus) current.onStatus();
  }
}

// ── keys ─────────────────────────────────────────────────

function globalKeys(e) {
  if ((e.ctrlKey || e.metaKey) && !e.altKey && e.key.toLowerCase() === 'k') { e.preventDefault(); palette(); return; }
  if (!shell || document.querySelector('dialog[open]')) return;
  const el = e.target;
  const typing = el instanceof Element && (el.matches('input:not([type=checkbox]):not([type=radio]), textarea, select') || el.isContentEditable);
  if (e.key === '/' && !typing) {
    const f = document.querySelector('.view input[type="search"]');
    if (f) { e.preventDefault(); f.focus(); }
  } else if (e.key === 'F1') { e.preventDefault(); toggleHelp(route.name); }
  else if (e.key === 'F5') { e.preventDefault(); refreshNow(); if (current && current.onBusy) current.onBusy(); }
  else if (e.altKey && !e.ctrlKey && /^[1-9]$/.test(e.key)) {
    const p = pages()[+e.key - 1];
    if (p) { e.preventDefault(); go('/' + p[0]); }
  }
}

// ── hooks used by other modules ──────────────────────────

Object.assign(hooks, {
  leave: closeWorkspace,
  refreshNow, go, openWorkspace, updateShell, toggleLang, noticeGone,
  ended: (title, text) => { over = true; teardownShell(); fatal(title, text); },
  render: () => { teardownShell(); render(); },
  relabel: () => { document.documentElement.lang = lang(); teardownShell(); render(); },
  onBusy: () => {
    updateShell();
    if (current && current.onBusy) current.onBusy();
  },
});

boot();
