// Home: what waits for me, what is new, who works on what, and the first steps.

import { t } from './i18n.js';
import { h, icon, btn, ibtn, clear, avatar, aiBadge, timeEl, firstLine, baseName, rich } from './dom.js';
import { S, op, hooks, me, ws, isViewer, serverId, loading, errorPanel, hostsThis, oldServer } from './core.js';
import { pageHead, view, panelBox } from './page.js';
import { syncNow, sizeOf, oldServerNotice } from './actions.js';
import { getPref, setPref } from './prefs.js';
import { passwordDialog } from './auth.js';
import { installPlugin } from './settings.js';

const LOCKS_PER_PERSON = 4;

export function HomeView() {
  const st = S.home;
  const todo = panelBox(t('home.todo'), 'inbox');
  const news = panelBox(t('home.news'), 'sync');
  const now = panelBox(t('home.now'), 'lock', { right: btn(t('home.all_locks'), () => hooks.go('/locks'), { cls: 'sm ghost' }) });
  const recent = panelBox(t('home.recent'), 'history', { right: btn(t('home.all_history'), () => hooks.go('/history'), { cls: 'sm ghost' }) });
  const steps = h('div');
  const el = view('home', 'scroll', pageHead('home'), oldServer() ? h('div', { class: 'home-old' }, oldServerNotice()) : null,
    h('div', { class: 'home' }, h('div', { class: 'home-main' }, todo, news, recent), h('div', { class: 'home-side' }, steps, now)));

  // ── waiting for me ─────────────────────────────────────

  function row(kind, ic, title, text, ...acts) {
    return h('div', { class: 'todo ' + kind }, icon(ic), h('div', { class: 'b' }, h('strong', null, title), h('span', null, text)), h('div', { class: 'row' }, acts));
  }

  const names = (list) => list.slice(0, 3).map((f) => baseName(f.path)).join(', ') + (list.length > 3 ? ' ' + t('home.and_more', { n: list.length - 3 }) : '');

  function paintTodo() {
    const s = S.status;
    if (!s) { todo.set(S.statusErr ? errorPanel(S.statusErr, () => hooks.refreshNow()) : loading()); return; }
    const conflicts = s.changes.filter((f) => f.state === 'conflict');
    const rest = s.changes.filter((f) => f.state !== 'conflict');
    const blocked = rest.filter((f) => (f.warnings || []).includes('locked_by_other'));
    const unlocked = rest.filter((f) => (f.warnings || []).includes('not_checked_out'));
    const rows = [];
    if (conflicts.length) rows.push(row('bad', 'conflict', t('home.conflicts', { n: conflicts.length }), t('home.conflicts.next', { names: names(conflicts) }),
      btn(t('home.conflicts.btn'), () => hooks.go('/changes', { file: conflicts[0].path }), { cls: 'sm primary' })));
    if (blocked.length) rows.push(row('bad', 'lock', t('home.blocked', { n: blocked.length }), t('home.blocked.next', { user: blocked[0].lock ? blocked[0].lock.user : t('someone'), names: names(blocked) }),
      btn(t('home.look'), () => hooks.go('/changes', { file: blocked[0].path }), { cls: 'sm' })));
    if (unlocked.length) rows.push(row('warn', 'unlock', t('home.unlocked', { n: unlocked.length }), t('home.unlocked.next', { names: names(unlocked) }),
      btn(t('home.look'), () => hooks.go('/changes', { file: unlocked[0].path }), { cls: 'sm' })));
    if (rest.length) rows.push(row('accent', 'edit', t('home.changes', { n: rest.length }), t('home.changes.next', { size: sizeOf(rest), names: names(rest) }),
      btn(t('home.changes.btn'), () => hooks.go('/changes'), { cls: 'sm' + (conflicts.length ? '' : ' primary') })));
    if (s.checked_out.length) rows.push(row('', 'lock', t('home.held', { n: s.checked_out.length }), t('home.held.next', { names: names(s.checked_out) }),
      btn(t('home.look'), () => hooks.go('/locks'), { cls: 'sm' })));
    todo.set(rows.length ? rows : h('div', { class: 'calm' }, icon('check'), h('div', null, h('strong', null, t('home.calm')), h('span', null, isViewer() ? t('home.calm.viewer') : t('home.calm.long')))));
  }

  // ── from the team ──────────────────────────────────────

  function changeRow(c) {
    return h('button', { type: 'button', class: 'act-row', onclick: () => hooks.go('/history', { change: c.change }) }, avatar(c.user),
      h('span', { class: 'b' }, h('span', { class: 'm' }, firstLine(c.message) || t('hist.nomsg')),
        h('span', { class: 'by' }, h('span', null, c.user === me() ? t('you') : c.user), aiBadge(c.agent), h('span', null, '·'), timeEl(c.time), h('span', null, '·'), h('span', null, t('files.n', { n: c.files })))),
      h('span', { class: 'num' }, '#' + c.change));
  }

  function paintNews() {
    const s = S.status;
    if (!s) { news.set(loading()); return; }
    if (!s.online) { news.set(h('p', { class: 'muted' }, t('home.news.offline'))); return; }
    if (!s.incoming_total && s.head <= s.synced_to) { news.set(h('div', { class: 'calm' }, icon('check'), h('div', null, h('strong', null, t('home.news.none')), h('span', null, t('home.news.none.long'))))); return; }
    const list = (st.history || []).filter((c) => c.change > s.synced_to);
    news.set(
      h('div', { class: 'news-top' }, h('span', null, rich('home.news.lead', { n: s.incoming_total })), btn(t('act.sync'), () => syncNow(), { icon: 'sync', cls: 'primary sm', disabled: !!S.busy })),
      list.slice(0, 6).map(changeRow),
      list.length > 6 ? h('p', { class: 'muted small pad' }, t('more.n', { n: list.length - 6 })) : null);
  }

  function paintRecent() {
    if (st.error) { recent.set(errorPanel(st.error, () => { st.head = -1; load(); })); return; }
    if (!st.history) { recent.set(S.status && !S.status.online ? h('p', { class: 'muted' }, t('home.recent.offline')) : loading()); return; }
    // What is new is listed above already.
    const s = S.status;
    const old = s && s.online && s.incoming_total ? st.history.filter((c) => c.change <= s.synced_to) : st.history;
    if (!old.length) { recent.set(h('p', { class: 'muted' }, t('home.recent.none'))); return; }
    recent.set(old.slice(0, 7).map(changeRow));
  }

  // ── who works on what ──────────────────────────────────

  function paintNow() {
    const s = S.status;
    if (!s) { now.set(loading()); return; }
    if (!s.online) { now.set(h('p', { class: 'muted' }, t('home.now.offline'))); return; }
    const people = new Map();
    for (const l of [...s.others].sort((a, b) => b.since - a.since)) {
      const k = l.user + '|' + (l.agent || '');
      if (!people.has(k)) people.set(k, []);
      people.get(k).push(l);
    }
    if (!people.size) { now.set(h('p', { class: 'muted' }, t('home.now.none'))); return; }
    now.set([...people.values()].map((list) => h('div', { class: 'who' }, avatar(list[0].user),
      h('div', { class: 'b' }, h('div', { class: 'row' }, h('strong', null, list[0].user === me() ? t('home.now.me') : list[0].user), aiBadge(list[0].agent), h('span', { class: 'muted small' }, t('files.n', { n: list.length }))),
        h('ul', null, list.slice(0, LOCKS_PER_PERSON).map((l) => h('li', { title: l.path },
          h('button', { type: 'button', class: 'linkish', onclick: () => hooks.go('/files', { file: l.path }) }, baseName(l.path)), h('span', { class: 'muted small' }, timeEl(l.since)))),
        list.length > LOCKS_PER_PERSON ? h('li', { class: 'muted small' }, t('more.n', { n: list.length - LOCKS_PER_PERSON })) : null)))));
  }

  // ── first steps ────────────────────────────────────────

  function paintSteps() {
    clear(steps);
    const w = ws();
    if (!w || getPref('steps.hidden.' + w.workspace, false)) return;
    const s = S.status;
    const hosting = hostsThis() ? S.hosting : null;
    const list = [
      S.account && !oldServer() ? ['password', S.account.user.password_set, passwordDialog] : null,
      !isViewer() ? ['submit', st.history ? st.history.some((c) => c.user === me()) || w.project.head > 0 && st.history.length >= 100 : s.head > 0, () => hooks.go('/changes')] : null,
      st.users && S.account && S.account.user.role === 'admin' ? ['invite', st.users.filter((u) => !u.disabled).length > 1, () => hooks.go('/team', { invite: '1' })] : null,
      w.project.engine !== 'other' && st.plugin != null ? ['plugin', st.plugin, async () => { if (await installPlugin()) { st.plugin = true; paintSteps(); } }] : null,
      hosting && hosting.data ? ['backup', !!hosting.last_backup, () => hooks.go('/server')] : null,
    ].filter(Boolean);
    const done = list.filter((x) => x[1]).length;
    if (!list.length || done === list.length && !getPref('steps.seen.' + w.workspace, false)) return;
    setPref('steps.seen.' + w.workspace, true);
    const box = panelBox(t('steps.title'), 'spark', { right: [h('span', { class: 'muted small' }, t('steps.count', { n: done, total: list.length })),
      ibtn('x', t('steps.hide'), () => { setPref('steps.hidden.' + w.workspace, true); clear(steps); }, { cls: 'sm' })] });
    box.set(done === list.length ? h('p', { class: 'muted' }, t('steps.all')) : null, h('ul', { class: 'steps-list' }, list.map(([id, ok, fn]) => h('li', { class: ok ? 'done' : '' },
      h('span', { class: 'tick' }, ok ? icon('check') : null),
      h('div', { class: 'b' }, h('strong', null, t('steps.' + id)), ok ? null : h('span', null, t('steps.' + id + '.long')), h('span', { class: 'sr' }, ok ? t('steps.done') : t('steps.todo'))),
      ok ? null : btn(t('steps.' + id + '.btn'), fn, { cls: 'sm' })))));
    steps.append(box);
  }

  // ── data beyond the status ─────────────────────────────

  let busy = false;
  async function load() {
    const s = S.status;
    if (busy || !s || !s.online || st.head === s.head) return;
    busy = true;
    const head = s.head;
    try {
      st.history = await op('history', { limit: 100 });
      st.error = null;
      st.head = head;
    } catch (e) { st.error = e; st.head = head; }
    try { st.users = await op('users', { server: serverId() }, { quiet: true }); } catch { st.users = null; }
    busy = false;
    paint();
    if (st.plugin == null && ws().project.engine !== 'other') {
      // The health check is the one that knows whether the plugin is installed.
      try {
        const d = await op('doctor', {}, { quiet: true });
        const c = d.checks.find((x) => x.title === 'Engine plugin');
        st.plugin = c ? c.level === 'ok' : null;
      } catch { /* the step is simply not shown */ }
      paintSteps();
    }
  }

  function paint() {
    paintTodo(); paintNews(); paintNow(); paintRecent(); paintSteps();
  }

  paint();
  load();
  return { el, onStatus: () => { paint(); load(); }, onBusy: paint };
}
