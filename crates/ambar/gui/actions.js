// What people do with files: get latest, lock, release, undo, resolve. Shared by every page, so
// that the same action asks the same question and reports the same way everywhere.

import { t } from './i18n.js';
import { h, icon, btn, clear, toast, confirmDialog, reportDialog, fmtRel, fmtBytes } from './dom.js';
import { S, op, act, post, problems, hooks, errorPanel, refreshStart, refreshHosting } from './core.js';
import { isWatched, watchLock } from './notify.js';

// ── files in words ───────────────────────────────────────

const STATE_ICON = { added: 'added', modified: 'modified', deleted: 'deleted', moved: 'moved', conflict: 'conflict', unchanged: 'check', missing: 'alert', ignored: 'x' };

export function stateEl(state) {
  return h('span', { class: 'state ' + state }, icon(STATE_ICON[state] || 'file'), h('span', { class: 'w' }, t('state.' + state)));
}

/** One file's situation as {word, long, kind, icon}: the most important fact first. */
export function fileWords(f) {
  const other = f.lock && !f.lock.mine;
  if (f.state === 'conflict') return { word: t('state.conflict'), long: t('fw.conflict.long'), kind: 'bad', icon: 'conflict' };
  if (['added', 'modified', 'deleted', 'moved'].includes(f.state)) {
    if (other) return { word: t('fw.changed_locked'), long: t('warn.locked_by_other.long', { user: f.lock.user }), kind: 'bad', icon: 'alert' };
    return { word: t('fw.' + f.state), long: t('fw.' + f.state + '.long'), kind: f.state, icon: STATE_ICON[f.state] };
  }
  if (f.state === 'ignored') return { word: t('state.ignored'), long: t('fw.ignored.long'), kind: 'muted', icon: 'x' };
  if (f.head_rev > f.have_rev && !f.head_deleted) {
    return f.have_rev ? { word: t('fw.newer'), long: t('fw.newer.long'), kind: 'info', icon: 'sync' } : { word: t('fw.new_there'), long: t('fw.new_there.long'), kind: 'info', icon: 'sync' };
  }
  if (f.head_deleted && f.have_rev) return { word: t('fw.deleted_there'), long: t('fw.deleted_there.long'), kind: 'info', icon: 'deleted' };
  if (f.lock && f.lock.mine) return { word: t('fw.mine'), long: t('fw.mine.long'), kind: 'accent', icon: 'lock' };
  if (other) return { word: t('fw.other', { user: f.lock.user }), long: t('fw.other.long', { user: f.lock.user }), kind: 'bad', icon: 'lock' };
  if (f.state === 'missing') return { word: t('state.missing'), long: t('fw.missing.long'), kind: 'warn', icon: 'alert' };
  return { word: t('fw.current'), long: f.lockable ? t('fw.current.lockable') : t('fw.current.long'), kind: 'muted', icon: 'check' };
}

const WARN = {
  locked_by_other: ['bad', 'lock'],
  not_checked_out: ['warn', 'unlock'],
  outdated: ['warn', 'sync'],
  meta_mismatch: ['warn', 'alert'],
};

export function warnChips(f) {
  return (f.warnings || []).map((w) => {
    const [kind, ic] = WARN[w] || ['warn', 'alert'];
    return h('span', { class: 'chip ' + kind, 'data-tip': t('warn.' + w + '.long', { user: f.lock && f.lock.user || '?' }) }, icon(ic), t('warn.' + w));
  });
}

export function lockChip(f) {
  if (!f.lock) return null;
  if (f.lock.mine) return h('span', { class: 'chip accent', 'data-tip': t('lock.mine.long') }, icon('lock'), t('lock.mine'));
  return h('span', { class: 'chip bad', 'data-tip': t('lock.other.long', { user: f.lock.user, device: f.lock.device || '?', when: fmtRel(f.lock.since) }) },
    icon('lock'), f.lock.user, f.lock.agent ? [' · ', t('ai.badge')] : null);
}

export function warnNotice(w, f) {
  const [kind, ic] = WARN[w] || ['warn', 'alert'];
  const body = h('div', { class: 'body' }, h('strong', null, t('warn.' + w)), h('span', null, t('warn.' + w + '.long', { user: f.lock && f.lock.user || t('someone') })));
  if (w === 'not_checked_out') body.append(h('div', null, btn(t('act.edit'), () => editFiles([f.path]), { icon: 'lock', cls: 'sm', disabled: !!S.busy })));
  if (w === 'outdated') body.append(h('div', null, btn(t('act.sync'), () => syncNow(), { icon: 'sync', cls: 'sm', disabled: !!S.busy })));
  if (w === 'locked_by_other' && f.lock) body.append(h('div', null, watchBtn(f.path, f.lock.user)));
  return h('div', { class: 'notice ' + kind }, icon(ic), body);
}

/** "Tell me when it is free", for a lock somebody else holds. */
export function watchBtn(path, user, { cls = 'sm' } = {}) {
  const b = btn('', () => { watchLock(path, user, !isWatched(path)); paint(); hooks.updateShell(); }, { cls });
  const paint = () => {
    const on = isWatched(path);
    b.setAttribute('aria-pressed', String(on));
    b.replaceChildren(icon(on ? 'check' : 'bell'), on ? t('watch.on') : t('watch.btn'));
    b.dataset.tip = on ? t('watch.on.long', { user }) : t('watch.long', { user });
  };
  paint();
  return b;
}

// ── this computer's server ───────────────────────────────

/**
 * Shown while an older Ambar still runs this computer's server: how to close it, and the button that
 * makes this one take over. null when there is none.
 */
export function oldServerNotice() {
  const old = (S.start && S.start.hosting && S.start.hosting.other_version) || (S.hosting && S.hosting.other_version);
  if (!old) return null;
  const box = h('div');
  const go = btn(t('old.go'), async () => {
    clear(box);
    const r = await startServer(t('srv.starting'), {}, (e) => { box.append(errorPanel(e)); return true; });
    await Promise.all([refreshStart(), refreshHosting()]);
    if (!r) return;
    // The answer is also good while another Ambar runs the server, whatever its version.
    if (S.start.hosting && S.start.hosting.other_version) {
      box.append(h('div', { class: 'notice bad', role: 'alert' }, icon('alert'), h('div', { class: 'body' }, t('old.still'))));
      return;
    }
    S.account = null;
    toast(t('old.done'));
    hooks.render();
    hooks.refreshNow();
  }, { icon: 'check', cls: 'primary' });
  return h('div', { class: 'notice warn old-server' }, icon('alert'), h('div', { class: 'body' },
    h('strong', null, t('old.title')), h('span', null, t('old.long')),
    h('ol', { class: 'num-list' }, h('li', null, t('old.1')), h('li', null, t('old.2')), h('li', null, t('old.3'))),
    h('div', null, go), h('span', { class: 'help' }, t('old.find')), box));
}

/** Starts the server here. When its port is taken, offers the next one. */
export async function startServer(label, args = {}, onError) {
  let taken = 0;
  const r = await act(label, () => post('/api/host', args), { onError: (e) => {
    const m = e.code === 'already_exists' && /^Port (\d+) /.exec(e.message);
    if (m) { taken = +m[1]; return true; }
    return onError ? onError(e) : false;
  } });
  if (r || !taken) return r;
  const port = taken + 1;
  const ok = await confirmDialog({ title: t('host.port.title', { port: taken }), lines: [t('host.port.body'), t('host.port.body2', { port })], confirm: t('host.port.go', { port }), ic: 'server' });
  return ok ? startServer(label, { ...args, port }, onError) : undefined;
}

// ── get latest ───────────────────────────────────────────

export async function syncNow(paths) {
  await act(t('busy.sync'), async () => {
    const r = await op('sync', paths ? { paths } : {});
    if (r.conflicts.length || r.skipped.length) {
      reportDialog({
        title: t('sync.attention'),
        kind: 'warn',
        lines: [t('sync.summary', { to: r.synced_to, n: r.updated + r.deleted }),
          r.conflicts.length ? t('sync.conflicts', { n: r.conflicts.length }) : null,
          r.skipped.length ? t('sync.skipped', { n: r.skipped.length }) : null].filter(Boolean),
        groups: [
          { label: t('group.conflict'), items: r.conflicts.map((p) => ({ path: p })) },
          { label: t('sync.skipped.label'), items: problems(r.skipped) },
        ],
      });
      if (r.conflicts.length) hooks.go('/changes', { file: r.conflicts[0] });
    } else {
      toast((r.updated + r.deleted ? t('sync.done', { n: r.updated + r.deleted }) : t('sync.same')) + (r.merged.length ? ' ' + t('sync.merged', { n: r.merged.length }) : ''));
    }
    return r;
  });
}
hooks.syncNow = syncNow;

// ── locks ────────────────────────────────────────────────

export async function editFiles(paths) {
  if (!paths.length) return;
  const off = S.status && !S.status.online;
  if (off) {
    const ok = await confirmDialog({ title: t('edit.offline.title'), lines: [t('edit.offline.body')], confirm: t('edit.offline.ok') });
    if (!ok) return;
  }
  await act(t('busy.edit'), async () => {
    const r = await op('edit', off ? { paths, offline: true } : { paths });
    reportEdit(r, t(off ? 'edit.done.offline' : 'edit.done', { n: r.done.length }), t('edit.denied.title'));
  });
}

export async function unlockFiles(paths, { force = false, who = null } = {}) {
  if (!paths.length) return;
  if (force) {
    const user = who || t('someone');
    const ok = await confirmDialog({
      title: t('force.title', { user }),
      lines: [t('force.body', { user }), t('force.body2', { user })],
      paths, confirm: t('force.ok'), danger: true,
    });
    if (!ok) return;
  }
  await act(t('busy.unlock'), async () => {
    const r = await op('unlock', force ? { paths, force: true } : { paths });
    reportEdit(r, t('unlock.done', { n: r.done.length }), t('unlock.denied.title'));
  });
}

function reportEdit(r, okText, deniedTitle) {
  if (r.denied && r.denied.length) {
    reportDialog({
      title: deniedTitle, kind: 'warn',
      lines: [r.done.length ? okText : null, t('denied.lead', { n: r.denied.length })].filter(Boolean),
      groups: [{ label: t('denied.label'), items: problems(r.denied) }],
    });
  } else {
    toast(okText + (r.synced && r.synced.length ? ' ' + t('edit.synced', { n: r.synced.length }) : ''));
  }
}

// ── undo, resolve ────────────────────────────────────────

export async function revertFiles(paths) {
  if (!paths.length) return;
  const ok = await confirmDialog({
    title: t('revert.title', { n: paths.length }),
    lines: [t('revert.body')],
    paths, confirm: t('revert.ok'), danger: true, trash: true,
  });
  if (!ok) return;
  await act(t('busy.revert'), async () => {
    const r = await op('revert', { paths });
    reportReplace(r, t('revert.done', { n: r.done.length }));
  });
}

/** Result of revert / resolve / restore / rollback / unshelve. */
export function reportReplace(r, okText) {
  const goTrash = r.trash ? { label: t('trash.open'), fn: () => hooks.go('/trash') } : null;
  if (r.skipped && r.skipped.length) {
    reportDialog({
      title: t('replace.partial'), kind: 'warn',
      lines: [r.done && r.done.length ? okText : null, t('replace.skipped', { n: r.skipped.length })],
      groups: [{ label: t('sync.skipped.label'), items: problems(r.skipped) }],
    });
  } else {
    toast(okText, 'ok', goTrash);
  }
}

export async function resolveFiles(paths, using) {
  if (using === 'theirs') {
    const ok = await confirmDialog({
      title: t('resolve.theirs.title'), lines: [t('resolve.theirs.body')], paths,
      confirm: t('resolve.theirs'), danger: true, trash: true,
    });
    if (!ok) return;
  }
  await act(t('busy.resolve'), async () => {
    const r = await op('resolve', { paths, using });
    reportReplace(r, t('resolve.done.' + using, { n: r.done.length }));
  });
}

/** Writes an old state into the working copy as ordinary changes to review. `path` null: everything. */
export async function rollbackTo(change, path) {
  const ok = await confirmDialog({
    title: path ? t('rollback.file.title', { change }) : t('rollback.title', { change }), ic: 'rollback',
    lines: [path ? t('rollback.file.body', { change }) : t('rollback.body', { change }), t('rollback.safe')],
    paths: path ? [path] : [],
    confirm: t('rollback.ok'), trash: true,
  });
  if (!ok) return;
  await act(t('busy.rollback'), async () => {
    const r = await op('rollback', path ? { change, paths: [path] } : { change });
    if (!r.done.length && !(r.skipped || []).length) { toast(t('rollback.same', { change }), 'info'); return; }
    reportReplace(r, t('rollback.done', { n: r.done.length, change }));
    hooks.go('/changes');
  });
}

export const sizeOf = (files) => fmtBytes(files.reduce((a, f) => a + (f.size || 0), 0));
