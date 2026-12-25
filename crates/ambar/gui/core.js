// State, the local API, long-running operations and errors.

import { t, has } from './i18n.js';
import { h, icon, btn, toast, dialog, pathList, fmtBytes, fmtNum, clear } from './dom.js';

// ── state ────────────────────────────────────────────────

export const S = {
  token: '',
  app: null,          // GET /api/app; null when the backend does not know it
  start: null,        // GET /api/start
  hosting: null,      // GET /api/hosting: the server on this computer, if any
  dir: null,          // open workspace root
  status: null,       // StatusReport
  statusErr: null,    // OpError of the last failed status
  account: null,      // op account: {server, user}
  signedOut: false,   // the session ended and the sign-in dialog was closed
  pollFails: 0,
  nextPollAt: 0,
  busy: null,         // label of the running operation
  ch: null, files: null, hist: null, home: null, // what each page remembers; see resetPages()
};

export function resetPages() {
  S.ch = { excluded: new Set(), filter: '', message: '', current: null, collapsed: new Set() };
  S.files = { path: '', filter: 'all', query: '', sel: new Set(), open: new Set(['']) };
  S.hist = { list: [], done: false, path: '', user: '', text: '', current: null, loadedHead: -1 };
  S.home = { history: null, users: null, head: -1, plugin: null };
}
resetPages();

export const hooks = {
  refreshNow: () => {}, onBusy: () => {}, go: () => {}, render: () => {}, relabel: () => {}, openWorkspace: () => {},
  updateShell: () => {},
  /** Closes the open project and goes to a screen outside of it. */
  leave: () => {},
  /** Shows the sign-in dialog; resolves to true once signed in. Set by auth.js. */
  signIn: async () => false,
  /** A notice was put away or changed: the start screen has to draw itself again. */
  noticeGone: () => {},
  /** The program behind this page is gone. */
  ended: () => {},
};

export class OpError extends Error {
  constructor(err) {
    super(err && err.message || 'error');
    this.err = err || { code: 'internal', message: 'error' };
  }
  get code() { return this.err.code; }
}

// ── HTTP ─────────────────────────────────────────────────

export async function http(path, { method = 'GET', body } = {}) {
  let res;
  try {
    res = await fetch(path, {
      method,
      cache: 'no-store',
      headers: body !== undefined
        ? { 'X-Ambar-Token': S.token, 'Content-Type': 'application/json' }
        : { 'X-Ambar-Token': S.token },
      body: body !== undefined ? JSON.stringify(body) : undefined,
    });
  } catch {
    throw new OpError({ code: 'gui_unreachable', message: '' });
  }
  let data = null;
  try { data = await res.json(); } catch { data = null; }
  // 401 is about this window's own key; a session on the team's server ends with 200 and an envelope.
  if (res.status === 401 || res.status === 403 && !(data && data.ok === false)) {
    throw new OpError({ code: 'gui_token', message: '' });
  }
  if (!res.ok && !(data && (data.ok === false || data.error))) {
    throw new OpError({ code: 'internal', message: `${path}: HTTP ${res.status}` });
  }
  if (data && data.error && data.ok === undefined) throw new OpError(data.error);
  return data;
}

/** A POST that answers with the envelope of DESIGN §8; returns its data. */
export async function post(path, body = {}) {
  const r = await http(path, { method: 'POST', body });
  if (r && r.ok === false) throw new OpError(r.error);
  return r && r.ok === true ? r.data : r;
}

/**
 * Runs an op and unwraps the envelope. When the session on the server has ended, it asks for the
 * password in place and then runs the op again. `quiet`: never ask, just fail.
 */
export async function op(name, args = {}, { dir, quiet = false } = {}) {
  const body = { op: name, args };
  const d = dir === undefined ? S.dir : dir;
  if (d) body.dir = d;
  const run = async () => {
    const env = await http('/api/op', { method: 'POST', body });
    if (!env || env.ok !== true) throw new OpError(env && env.error);
    return env.data;
  };
  try {
    return await run();
  } catch (e) {
    if (quiet || e.code !== 'unauthorized') throw e;
    if (!await hooks.signIn({ server: args.server, ended: true, asked: !!S.busy })) throw e;
    return run();
  }
}

export async function refreshStart() {
  try { S.start = await http('/api/start'); } catch { /* keep the old answer */ }
}

export async function refreshHosting() {
  try {
    const r = await http('/api/hosting');
    S.hosting = r && r.ok ? r.data : null;
  } catch { /* keep the old answer */ }
  return S.hosting;
}

export async function refreshApp() {
  try { S.app = await http('/api/app'); } catch { /* an older backend has no such page */ }
  return S.app;
}

/** A link to one of the few sites the app may open, in the system's browser. */
export function extLink(url, label) {
  return h('a', { href: url, target: '_blank', rel: 'noopener noreferrer', class: 'ext', onclick: async (e) => {
    if (!S.app) return;
    e.preventDefault();
    try { await post('/api/app/external', { url }); } catch (err) { showError(err); }
  } }, label || url.replace(/^https:\/\//, ''), icon('external'));
}

/** Shown by the system only while the window is in the background; the backend decides. */
export function notify(title, body) {
  if (S.app) http('/api/app/notify', { method: 'POST', body: { title, body } }).catch(() => {});
}

// ── progress of long operations ─────────────────────────

let progTimer = null;
let progBusy = false;

function renderProgress(label, p) {
  const box = document.getElementById('progress');
  const stage = p && p.stage ? (has('stage.' + p.stage) ? t('stage.' + p.stage) : p.stage) : t('stage.working');
  const total = p && p.total || 0;
  const done = p && p.done || 0;
  const pct = total ? Math.min(100, Math.round(done / total * 100)) : null;
  const unit = (n) => p.unit === 'bytes' ? fmtBytes(n) : t('files.n', { n });
  const bar = h('div', { class: 'bar' + (pct == null ? ' indet' : ''), role: 'progressbar', 'aria-label': label,
    'aria-valuemin': '0', 'aria-valuemax': '100', 'aria-valuenow': pct == null ? null : String(pct) }, h('i'));
  if (pct != null) bar.firstChild.style.width = pct + '%';
  clear(box).append(
    h('div', { class: 'top' }, h('strong', null, label), h('span', { class: 'grow' }, stage),
      h('span', null, total ? `${p.unit === 'bytes' ? fmtBytes(done) : fmtNum(done)} / ${unit(total)} · ${t('percent', { p: pct })}` : '')),
    bar);
}

function startProgress(label) {
  document.getElementById('progress').hidden = false;
  document.body.classList.add('has-progress');
  renderProgress(label, null);
  progTimer = setInterval(async () => {
    if (progBusy) return;
    progBusy = true;
    try {
      const p = await http('/api/progress');
      if (S.busy) renderProgress(label, p);
    } catch { /* the op itself reports errors */ }
    progBusy = false;
  }, 400);
}

function stopProgress() {
  clearInterval(progTimer);
  progTimer = null;
  document.getElementById('progress').hidden = true;
  document.body.classList.remove('has-progress');
}

/**
 * Runs a mutating operation: one at a time, with the progress bar, status polling paused, and errors
 * shown in a dialog. Returns the function's result, or undefined when it failed. `onError` may
 * handle an error itself by returning true.
 */
export async function act(label, fn, { onError } = {}) {
  if (S.busy) {
    toast(t('busy.wait', { what: S.busy }), 'info');
    return undefined;
  }
  S.busy = label;
  document.body.classList.add('busy');
  startProgress(label);
  hooks.onBusy();
  let result;
  let error = null;
  try {
    result = await fn();
  } catch (e) {
    error = e;
  } finally {
    S.busy = null;
    document.body.classList.remove('busy');
    stopProgress();
    hooks.onBusy();
    hooks.refreshNow();
  }
  if (error) {
    if (!(onError && onError(error))) await showError(error);
    return undefined;
  }
  return result;
}

// ── errors ───────────────────────────────────────────────

function errOf(e) {
  return e instanceof OpError ? e.err : { code: 'internal', message: String(e && e.message || e) };
}

/** The taken port in the error of a server that cannot start, or null. */
const takenPort = (err) => err.code === 'already_exists' && /^Port (\d+) /.exec(err.message)?.[1];

/** What happened, in the reader's language. */
export function errText(e) {
  const err = errOf(e);
  if (takenPort(err)) return t('code.port', { port: takenPort(err) });
  return has('code.' + err.code) ? t('code.' + err.code) : err.message;
}

/** What to do next, in the reader's language, or null. */
export function errNext(e) {
  const err = errOf(e);
  if (takenPort(err)) return t('next.port');
  return has('next.' + err.code) ? t('next.' + err.code) : null;
}

/** The exact words of the server or the client, folded away: they are in English. */
function errDetail(err) {
  const lines = [err.message, err.hint].filter(Boolean);
  return h('details', { class: 'tech' }, h('summary', null, t('err.detail')),
    ...lines.map((l) => h('p', null, l)), h('p', { class: 'mono' }, err.code));
}

export function codeShort(code) {
  return has('short.' + code) ? t('short.' + code) : null;
}

/** [PathProblem] as rows of a path list. */
export function problems(list) {
  return (list || []).map((p) => ({ path: p.path, msg: /conflict markers/.test(p.message) ? t('short.markers') : [codeShort(p.code), p.message].filter(Boolean).join(' · ') }));
}

export function showError(e) {
  const err = errOf(e);
  const next = errNext(e);
  return dialog({
    title: has('title.' + err.code) ? t('title.' + err.code) : t('err.title'),
    kind: 'danger',
    build: (close) => ({
      body: [
        h('p', null, errText(e)),
        next ? h('div', { class: 'notice info' }, icon('info'), h('div', { class: 'body' }, h('strong', null, t('err.next')), h('span', null, next))) : null,
        err.paths && err.paths.length ? h('div', { class: 'stack' }, h('div', { class: 'field-label' }, t('err.paths', { n: err.paths.length })), pathList(problems(err.paths))) : null,
        errDetail(err),
      ],
      foot: [
        err.code === 'outdated' && S.status ? btn(t('act.sync'), () => { close(); hooks.syncNow(); }, { icon: 'sync' }) : null,
        err.code === 'conflicts' && S.status ? btn(t('nav.changes'), () => { close(); hooks.go('/changes'); }, { icon: 'edit' }) : null,
        h('button', { type: 'button', class: 'btn primary', autofocus: true, onclick: () => close() }, t('ok')),
      ],
    }),
  });
}

/** `title` says what failed when the code alone would not. */
export function errorPanel(e, retry, title) {
  const err = errOf(e);
  const next = errNext(e);
  return h('div', { class: 'notice bad', role: 'alert' }, icon('alert'), h('div', { class: 'body' },
    h('strong', null, title || errText(e)),
    title && title !== errText(e) ? h('span', null, errText(e)) : null,
    next ? h('span', null, next) : null,
    err.code === 'unauthorized' ? h('div', null, btn(t('signin.btn'), async () => { if (await hooks.signIn({ asked: true })) (retry || hooks.refreshNow)(); }, { icon: 'key', cls: 'sm primary' }))
      : retry ? h('div', null, btn(t('retry'), retry, { icon: 'refresh', cls: 'sm' })) : null,
    err.message ? errDetail(err) : null));
}

// ── workspace helpers ────────────────────────────────────

export function ws() {
  return S.status && S.status.workspace;
}

export function wsRoot() {
  return ws() ? ws().root : S.dir;
}

export function absPath(p) {
  const r = wsRoot() || '';
  const sep = r.includes('\\') || /^[A-Za-z]:/.test(r) && !r.includes('/') ? '\\' : '/';
  const base = r.replace(/[\\/]+$/, '');
  return p ? base + sep + (sep === '\\' ? p.replaceAll('/', '\\') : p) : base;
}

/** The id of the open project's server, to name it in every account op: there may be several. */
export function serverId() {
  const w = ws();
  if (w && w.server_id) return w.server_id;
  const known = S.start && S.start.workspaces.find((x) => x.root === S.dir);
  return known ? known.server_id : undefined;
}

export function serverEntry(id = serverId()) {
  return S.start && S.start.servers.find((s) => s.server_id === id) || null;
}

export function me() {
  return S.account && S.account.user.name || ws() && ws().user || '';
}

export function role() {
  if (S.account) return S.account.user.role;
  return ws() && ws().role || serverEntry()?.role || 'member';
}

export const isAdmin = () => role() === 'admin';
export const isViewer = () => role() === 'viewer';
export const online = () => !!(S.status && S.status.online);

/** True when the open project lives on the server this computer runs. */
export function hostsThis() {
  const id = serverId();
  const h0 = S.start && S.start.hosting;
  return !!(h0 && (!h0.server_id || !id || h0.server_id === id)) || !h0 && !!S.hosting;
}

/** True while an older Ambar runs this project's server: it knows no passwords or sessions. */
export const oldServer = () => hostsThis() && !!(S.start && S.start.hosting && S.start.hosting.other_version);

export async function openInFolder(path, absolute = false) {
  try {
    await post('/api/open', { path: absolute ? path : absPath(path) });
  } catch (e) {
    showError(e);
  }
}

/** Opens a file with its program. The app shows kinds that could run something in their folder instead. */
export async function openFile(path) {
  try {
    const r = await post('/api/open', { path: absPath(path), mode: 'file' });
    if (r && r.opened === 'folder') toast(t('open.shown'), 'info');
  } catch (e) {
    showError(e);
  }
}

export async function pickFolder() {
  try {
    const r = await post('/api/pick-folder');
    return r && r.path || null;
  } catch {
    toast(t('pick.failed'), 'bad');
    return null;
  }
}

// ── small shared pieces ──────────────────────────────────

export function loading(text) {
  return h('div', { class: 'loading', role: 'status' }, h('span', { class: 'spinner', 'aria-hidden': 'true' }), text || t('loading'));
}

export function emptyState(ic, title, text, ...actions) {
  return h('div', { class: 'empty' }, icon(ic, 'ic-xl'), h('strong', null, title), text ? h('span', null, text) : null, actions.length ? h('div', { class: 'row wrap' }, actions) : null);
}
