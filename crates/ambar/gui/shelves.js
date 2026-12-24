// Shelves (unfinished work parked on the server) and Trash (what Ambar replaced on this computer).

import { t, has } from './i18n.js';
import { h, icon, btn, ibtn, clear, confirmDialog, toast, avatar, aiBadge, timeEl, fmtBytes, fmtTime, firstLine, fileIcon, splitPath } from './dom.js';
import { S, op, act, me, isAdmin, isViewer, loading, emptyState, errorPanel, hooks } from './core.js';
import { pageHead, view } from './page.js';
import { reportReplace } from './actions.js';

export function ShelvesView() {
  const body = h('div', { class: 'page-body' }, loading());
  const el = view('shelves', 'scroll', pageHead('shelves'), body);

  async function load() {
    try {
      const list = await op('shelves');
      clear(body);
      if (!list.length) { body.append(emptyState('shelf', t('shelves.empty'), t('shelves.empty.long'), btn(t('nav.changes'), () => hooks.go('/changes'), { icon: 'edit' }))); return; }
      body.append(h('ul', { class: 'lines boxed' }, list.sort((a, b) => b.time - a.time).map((s) => h('li', null, avatar(s.user),
        h('div', { class: 'b' }, h('strong', null, firstLine(s.message) || t('hist.nomsg')),
          h('div', { class: 'muted small row wrap' }, h('span', null, s.user === me() ? t('you') : s.user), aiBadge(s.agent), h('span', null, '·'), timeEl(s.time), h('span', null, '·'), h('span', null, t('files.n', { n: s.files })))),
        btn(t('unshelve'), () => unshelve(s), { icon: 'shelf', cls: 'sm', disabled: !!S.busy || isViewer() }),
        s.user === me() || isAdmin() ? ibtn('trash', t('shelf.delete'), () => del(s), { disabled: !!S.busy }) : null))));
    } catch (e) {
      clear(body).append(errorPanel(e, load));
    }
  }

  async function unshelve(s) {
    const ok = await confirmDialog({ title: t('unshelve.title'), ic: 'shelf', lines: [t('unshelve.body', { n: s.files, user: s.user }), t('unshelve.body2')], confirm: t('unshelve'), trash: true });
    if (!ok) return;
    await act(t('busy.unshelve'), async () => {
      const r = await op('unshelve', { id: s.id });
      reportReplace(r, t('unshelve.done', { n: r.done.length }));
      hooks.go('/changes');
    });
  }

  async function del(s) {
    const ok = await confirmDialog({ title: t('shelf.delete.title'), lines: [t('shelf.delete.body', { msg: firstLine(s.message), user: s.user }), t('shelf.delete.body2')], confirm: t('shelf.delete'), danger: true });
    if (!ok) return;
    await act(t('busy.delete'), async () => {
      await op('shelf_delete', { id: s.id });
      toast(t('shelf.deleted'));
    });
  }

  load();
  return { el, onBusy: () => { if (!S.busy) load(); } };
}

const SHOWN = 6;

export function TrashView() {
  const body = h('div', { class: 'page-body' }, loading());
  const el = view('trash', 'scroll', pageHead('trash'), body);
  const wide = new Set();

  async function load() {
    try {
      const list = await op('trash');
      clear(body);
      if (!list.length) { body.append(emptyState('trash', t('trash.empty'), t('trash.empty.long'))); return; }
      list.sort((a, b) => b.time - a.time);
      body.append(h('ul', { class: 'lines boxed top' }, list.map(entry)));
    } catch (err) {
      clear(body).append(errorPanel(err, load));
    }
  }

  function entry(e) {
    const files = h('ul', { class: 'mini' });
    const paint = () => {
      const n = wide.has(e.id) ? 1000 : SHOWN;
      clear(files);
      for (const p of e.files.slice(0, n)) {
        const [dir, name] = splitPath(p);
        files.append(h('li', { title: p }, icon(fileIcon(p)), h('span', { class: 'p' }, name, h('span', { class: 'dir' }, dir)),
          e.files.length > 1 ? h('button', { type: 'button', class: 'linkbtn', onclick: () => restore(e, [p]) }, t('trash.restore.one')) : null));
      }
      if (e.files.length > n) files.append(h('li', null, h('button', { type: 'button', class: 'linkbtn', onclick: () => { wide.add(e.id); paint(); } }, t('trash.more', { n: e.files.length - n }))));
    };
    paint();
    return h('li', null, icon('trash'),
      h('div', { class: 'b' }, h('strong', null, has('trash.why.' + e.op) ? t('trash.why.' + e.op) : e.op),
        h('div', { class: 'muted small' }, timeEl(e.time), ' · ', t('files.n', { n: e.files.length }), ' · ', fmtBytes(e.size)), files),
      btn(e.files.length > 1 ? t('trash.restore.all') : t('trash.restore'), () => restore(e, null), { icon: 'rollback', cls: 'sm', disabled: !!S.busy }));
  }

  async function restore(e, paths) {
    const n = paths ? paths.length : e.files.length;
    const ok = await confirmDialog({
      title: t('trash.restore.title', { n }), ic: 'rollback',
      lines: [t('trash.restore.body', { when: fmtTime(e.time) }), t('trash.restore.body2')],
      paths: paths || e.files, confirm: t('trash.restore'), trash: true,
    });
    if (!ok) return;
    await act(t('busy.restore'), async () => {
      const r = await op('restore', paths ? { id: e.id, paths } : { id: e.id });
      reportReplace(r, t('trash.restored', { n: r.done.length }));
    });
  }

  load();
  return { el, onBusy: () => { if (!S.busy) load(); } };
}
