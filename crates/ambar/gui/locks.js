// Locks: which files I hold, which ones others hold, and a word when one becomes free.

import { t } from './i18n.js';
import { h, icon, btn, clear, avatar, aiBadge, chip, splitPath, timeEl, fileIcon } from './dom.js';
import { S, op, ws, me, isAdmin, loading, emptyState, errorPanel, hooks } from './core.js';
import { pageHead, view, panelBox } from './page.js';
import { unlockFiles, watchBtn } from './actions.js';

const MAX = 2000;

export function LocksView() {
  const filter = h('input', { class: 'input', type: 'search', placeholder: t('locks.filter'), 'aria-label': t('locks.filter') });
  const body = h('div', { class: 'page-body stack-lg' }, loading());
  const el = view('locks', 'scroll', pageHead('locks', h('div', { class: 'search' }, icon('search'), filter)), body);
  let locks = null;
  let busy = false;
  let seen = '';
  filter.addEventListener('input', paint);

  async function load() {
    if (busy) return;
    busy = true;
    try {
      locks = await op('locks');
      paint();
    } catch (e) {
      clear(body).append(errorPanel(e, load));
    } finally {
      busy = false;
    }
  }

  const mine = (l) => ws() && l.workspace === ws().workspace;

  function row(l) {
    const [dir, name] = splitPath(l.path);
    const m = mine(l);
    const elsewhere = !m && l.user === me();
    const changed = m && S.status && S.status.changes.some((f) => f.path === l.path);
    return h('tr', null,
      h('td', null, h('button', { type: 'button', class: 'linkish file', title: l.path, onclick: () => hooks.go('/files', { file: l.path }) }, icon(fileIcon(l.path)), h('span', null, h('strong', null, name), h('span', { class: 'dir' }, dir)))),
      m ? null : h('td', null, h('span', { class: 'row' }, avatar(l.user, 'xs'), elsewhere ? t('lock.mine.elsewhere') : l.user, aiBadge(l.agent))),
      h('td', { class: 'muted dev' }, l.device || '–'),
      h('td', { class: 'muted nowrap' }, timeEl(l.since)),
      h('td', { class: 'acts' }, m
        ? changed ? h('span', { class: 'row end' }, chip(t('locks.changed'), 'accent', 'modified', t('locks.changed.long')), btn(t('home.look'), () => hooks.go('/changes', { file: l.path }), { cls: 'sm' }))
          : btn(t('act.unlock'), () => unlockFiles([l.path]), { icon: 'unlock', cls: 'sm', disabled: !!S.busy })
        : h('span', { class: 'row end' }, elsewhere ? null : watchBtn(l.path, l.user),
          isAdmin() || elsewhere ? forceBtn(l) : null)));
  }

  function forceBtn(l) {
    const b = btn(t('locks.force'), () => unlockFiles([l.path], { force: true, who: l.user }), { icon: 'key', cls: 'sm danger ghost', disabled: !!S.busy || !isAdmin() });
    b.dataset.tip = isAdmin() ? t('locks.force.title') : t('locks.force.admin');
    return b;
  }

  function table(list, withWho) {
    return h('div', { class: 'tbl-wrap' }, h('table', { class: 'tbl' },
      h('thead', null, h('tr', null, h('th', null, t('col.file')), withWho ? h('th', null, t('col.who')) : null, h('th', { class: 'dev' }, t('col.device')), h('th', null, t('col.since')), h('th', null, h('span', { class: 'sr' }, t('col.actions'))))),
      h('tbody', null, list.slice(0, MAX).map(row))), list.length > MAX ? h('p', { class: 'muted pad' }, t('more.n', { n: list.length - MAX })) : null);
  }

  function paint() {
    if (!locks) return;
    const q = filter.value.trim().toLowerCase();
    const list = locks.filter((l) => !q || l.path.toLowerCase().includes(q) || l.user.toLowerCase().includes(q));
    const a = list.filter(mine).sort((x, y) => x.since - y.since);
    const b = list.filter((l) => !mine(l)).sort((x, y) => x.user.localeCompare(y.user) || x.since - y.since);
    clear(body);
    if (!locks.length) { body.append(emptyState('unlock', t('locks.empty'), t('locks.empty.long'), btn(t('nav.files'), () => hooks.go('/files'), { icon: 'folder' }))); return; }
    if (!list.length) { body.append(emptyState('search', t('filter.none'))); return; }
    const free = a.filter((l) => !(S.status && S.status.changes.some((f) => f.path === l.path))).map((l) => l.path);
    body.append(
      panelBox(t('locks.mine', { n: a.length }), 'lock', { sub: t('locks.mine.long'), cls: 'flush', right: free.length > 1 ? btn(t('locks.release_all', { n: free.length }), () => unlockFiles(free), { icon: 'unlock', cls: 'sm', disabled: !!S.busy }) : null },
        a.length ? table(a, false) : h('p', { class: 'muted pad' }, t('locks.mine.none'))),
      panelBox(t('locks.others', { n: b.length }), 'team', { sub: t('locks.others.long'), cls: 'flush' }, b.length ? table(b, true) : h('p', { class: 'muted pad' }, t('locks.others.none'))));
  }

  load();
  return {
    el,
    onStatus: () => {
      const s = S.status;
      const k = s ? [s.online, s.others.map((l) => l.path + l.user).join(), s.checked_out.length, s.changes.length].join('|') : '';
      if (k !== seen) { seen = k; load(); }
    },
    onBusy: () => { if (S.busy) paint(); else load(); },
  };
}
