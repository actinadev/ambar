// "My changes": what differs on this computer, grouped by what happened to it; a preview of each
// file; conflicts with a guided choice; and the submit itself.

import { t } from './i18n.js';
import { h, icon, btn, ibtn, clear, menu, splitter, VList, splitPath, fmtBytes, fmtNum, timeEl, confirmDialog, dialog, checkbox, toast, fileIcon, aiBadge, firstLine, rich } from './dom.js';
import { S, op, act, online, isViewer, openInFolder, openFile, loading, emptyState, errorPanel, hooks, me } from './core.js';
import { pageHead, view } from './page.js';
import { warnChips, warnNotice, stateEl, revertFiles, unlockFiles, editFiles, resolveFiles, syncNow, sizeOf } from './actions.js';
import { renderDiff, revokeBlobs } from './preview.js';

const GROUPS = [['conflict', 'conflict'], ['modified', 'modified'], ['added', 'added'], ['moved', 'moved'], ['deleted', 'deleted'], ['checked_out', 'lock']];

export function ChangesView(params) {
  const st = S.ch;
  if (params.file) st.current = params.file;
  let rows = [];
  let byPath = new Map();
  let changed = [];
  let detailKey = null;
  const blobs = [];
  const diffCache = new Map();

  // ── list ───────────────────────────────────────────────

  const selAll = h('input', { type: 'checkbox', onchange: (e) => { setAll(changed.filter(matches), e.target.checked); } });
  const filter = h('input', { class: 'input', type: 'search', placeholder: t('filter.ph'), 'aria-label': t('filter.label'), value: st.filter });
  filter.addEventListener('input', () => { st.filter = filter.value; update(); });
  const countEl = h('span', { class: 'muted small' });
  const revertSel = btn(t('revert.selected'), () => revertFiles(selected().map((f) => f.path)), { icon: 'revert', cls: 'sm danger ghost revert-sel' });
  revertSel.dataset.tip = t('revert.selected');
  const toolbar = h('div', { class: 'toolbar' }, h('label', { class: 'sel-all' }, selAll, countEl), h('div', { class: 'search' }, icon('search'), filter), h('div', { class: 'grow' }), revertSel);
  const vlist = new VList({ rowHeight: 32, render: renderRow, key: (r) => r.kind === 'head' ? 'h:' + r.group : r.f.path, label: t('nav.changes') });
  const emptyBox = h('div', { class: 'empty-box', hidden: true });

  // ── submit panel ───────────────────────────────────────

  const message = h('textarea', { class: 'textarea', placeholder: t('submit.ph'), id: 'msg', maxlength: '4000', rows: '2' });
  message.value = st.message;
  message.addEventListener('input', () => { st.message = message.value; updateSubmit(); });
  message.addEventListener('keydown', (e) => { if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) { e.preventDefault(); submit(); } });
  const why = h('div', { class: 'why', 'aria-live': 'polite' });
  const submitLbl = h('span');
  const submitBtn = h('button', { type: 'button', class: 'btn primary', onclick: submit }, icon('submit'), submitLbl);
  const shelveBtn = btn(t('shelve'), shelve, { icon: 'shelf' });
  shelveBtn.dataset.tip = t('shelve.title');
  const recentBtn = btn(t('submit.recent'), recentMenu, { icon: 'history', cls: 'sm ghost' });
  recentBtn.setAttribute('aria-haspopup', 'menu');
  const submitBar = h('div', { class: 'submit-bar' },
    h('div', { class: 'row' }, h('label', { class: 'field-label grow', for: 'msg' }, t('submit.label')), recentBtn),
    message, h('div', { class: 'acts' }, why, h('div', { class: 'row' }, shelveBtn, submitBtn)));

  const listCol = h('div', { class: 'list-col' }, toolbar, vlist.el, emptyBox, submitBar);
  const detail = h('div', { class: 'detail', role: 'region', 'aria-label': t('detail.label') });
  const grid = h('div', { class: 'split changes' });
  const banner = h('div');
  grid.append(listCol, splitter(grid, { key: 'changes-w', side: 'right', min: 300, max: 760, def: 460 }), detail);
  const el = view('changes', '', pageHead('changes'), banner, grid);

  // ── selection ──────────────────────────────────────────

  const matches = (f) => { const q = st.filter.trim().toLowerCase(); return !q || f.path.toLowerCase().includes(q); };
  const selected = () => changed.filter((f) => !st.excluded.has(f.path) && matches(f));

  function setAll(list, on) {
    for (const f of list) on ? st.excluded.delete(f.path) : st.excluded.add(f.path);
    vlist.paint(true);
    updateCounts();
  }

  function setCurrent(path) {
    st.current = path;
    vlist.paint(true);
    renderDetail();
  }

  function renderRow(r) {
    if (r.kind === 'head') {
      const g = r.group;
      const list = r.list;
      const tick = g === 'conflict' || g === 'checked_out' ? null : h('input', { type: 'checkbox', 'aria-label': t('select.group', { group: t('group.' + g) }), onchange: (e) => setAll(list, e.target.checked) });
      if (tick) {
        const on = list.filter((f) => !st.excluded.has(f.path)).length;
        tick.checked = on === list.length;
        tick.indeterminate = on > 0 && on < list.length;
      }
      const shut = st.collapsed.has(g);
      return h('div', { class: 'head ' + g }, tick || h('span', { class: 'cbspace' }),
        h('button', { type: 'button', class: 'fold', 'aria-expanded': String(!shut), onclick: () => { shut ? st.collapsed.delete(g) : st.collapsed.add(g); update(); } },
          icon('chevron', shut ? '' : 'open'), t('group.' + g), h('span', { class: 'count' }, fmtNum(list.length))),
        h('span', { class: 'hint' }, t('group.' + g + '.hint')));
    }
    const f = r.f;
    const [dir, name] = splitPath(f.path);
    const cur = st.current === f.path;
    const tick = ['conflict', 'checked_out'].includes(r.group) ? h('span', { class: 'cbspace' })
      : h('input', { type: 'checkbox', checked: !st.excluded.has(f.path), 'aria-label': t('select.file', { path: f.path }), dataset: { f: 'cb' }, onchange: (e) => setAll([f], e.target.checked) });
    return h('div', { class: cur ? 'current' : '', oncontextmenu: (e) => { e.preventDefault(); setCurrent(f.path); menu({ x: e.clientX, y: e.clientY }, rowMenu(f, r.group)); } }, tick,
      h('span', { class: 'fi ' + f.state }, icon(fileIcon(f.path))),
      h('button', { type: 'button', class: 'open', dataset: { f: 'open' }, onclick: (e) => openOrShow(f, e), 'aria-current': cur ? 'true' : null, title: f.path },
        h('span', { class: 'name' }, name), h('span', { class: 'dir' }, dir.replace(/\/$/, ''))),
      h('span', { class: 'tags' }, r.group === 'conflict' ? null : warnChips(f)),
      ibtn('more', t('files.menu'), (e) => { setCurrent(f.path); menu(e.currentTarget.isConnected ? e.currentTarget : vlist.inner.querySelector('.current .more') || { x: e.clientX, y: e.clientY }, rowMenu(f, r.group)); }, { cls: 'sm more', dataset: { f: 'more' } }));
  }

  // A repaint between the two clicks replaces the row, so the browser's own dblclick is of no use.
  let clicked = null;
  let clickedAt = 0;
  /** One click shows the change; a double click, or Enter on the file shown, opens the file. */
  function openOrShow(f, e) {
    const key = e.detail === 0;
    const twice = key ? st.current === f.path : clicked === f.path && e.timeStamp - clickedAt < 500;
    clicked = key || twice ? null : f.path;
    clickedAt = e.timeStamp;
    if (twice && f.state !== 'deleted') openFile(f.path); else setCurrent(f.path);
  }

  function rowMenu(f, group) {
    const busy = !!S.busy;
    return [
      f.state !== 'deleted' ? { label: t('fa.open_file'), icon: 'external', fn: () => openFile(f.path) } : null,
      f.state !== 'deleted' ? { label: t('fa.show'), icon: 'folder', fn: () => openInFolder(f.path) } : null,
      { label: t('fa.files'), icon: 'file', fn: () => hooks.go('/files', { file: f.path }) },
      f.have_rev ? { label: t('fa.history'), icon: 'history', fn: () => hooks.go('/history', { path: f.path }) } : null,
      { sep: true },
      group === 'checked_out' ? { label: t('fa.unlock'), icon: 'unlock', disabled: busy, fn: () => unlockFiles([f.path]) }
        : { label: t('fa.revert'), icon: 'revert', danger: true, disabled: busy, fn: () => revertFiles([f.path]) },
    ];
  }

  function computeRows() {
    const s = S.status;
    rows = [];
    byPath = new Map();
    changed = [];
    if (!s) return;
    const cmp = (a, b) => (a.path < b.path ? -1 : a.path > b.path ? 1 : 0);
    const of = Object.fromEntries(GROUPS.map(([g]) => [g, []]));
    for (const f of [...s.changes].sort(cmp)) {
      byPath.set(f.path, f);
      if (f.state !== 'conflict') changed.push(f);
      if (matches(f)) (of[f.state] || of.modified).push(f);
    }
    for (const f of [...s.checked_out].sort(cmp)) { byPath.set(f.path, f); if (matches(f)) of.checked_out.push(f); }
    for (const [g] of GROUPS) {
      if (!of[g].length) continue;
      rows.push({ kind: 'head', group: g, list: of[g] });
      if (!st.collapsed.has(g)) for (const f of of[g]) rows.push({ kind: 'file', f, group: g });
    }
    // Forget exclusions of files that are gone.
    for (const p of [...st.excluded]) if (!byPath.has(p)) st.excluded.delete(p);
  }

  function updateCounts() {
    const vis = changed.filter(matches);
    const sel = vis.filter((f) => !st.excluded.has(f.path));
    selAll.checked = vis.length > 0 && sel.length === vis.length;
    selAll.indeterminate = sel.length > 0 && sel.length < vis.length;
    selAll.disabled = vis.length === 0;
    countEl.textContent = t('selected.n', { n: sel.length, total: vis.length });
    revertSel.disabled = !!S.busy || sel.length === 0;
    updateSubmit();
  }

  // ── submit ─────────────────────────────────────────────

  const link = (text, fn) => h('button', { type: 'button', class: 'linkbtn', onclick: fn }, text);

  function updateSubmit() {
    const sel = selected();
    submitLbl.textContent = sel.length ? t('submit.btn.n', { n: sel.length }) : t('submit.btn');
    clear(why).className = 'why';
    let ok = sel.length > 0 && !S.busy;
    const withWarning = (w) => sel.filter((f) => (f.warnings || []).includes(w));
    const blocked = withWarning('locked_by_other');
    const outdated = withWarning('outdated');
    const warn = (...x) => { why.classList.add('warn'); why.append(...x); };
    if (isViewer()) { warn(t('viewer.nosubmit')); ok = false; }
    else if (S.signedOut) { warn(t('signin.ended.banner')); ok = false; }
    else if (S.status && !S.status.online) { warn(t('submit.offline')); ok = false; }
    else if (!sel.length) why.append(changed.length ? t('submit.none') : t('submit.nothing'));
    else if (blocked.length) {
      warn(t('submit.blocked', { n: blocked.length }), ' ', link(t('submit.exclude'), () => setAll(blocked, false)));
      ok = false;
    } else if (outdated.length) warn(t('submit.outdated', { n: outdated.length }), ' ', link(t('act.sync'), () => syncNow()));
    else why.append(t('submit.summary', { n: sel.length, size: sizeOf(sel) }));
    submitBtn.disabled = !ok;
    shelveBtn.disabled = !ok || blocked.length > 0;
  }

  function needMessage(key) {
    clear(why).className = 'why warn';
    why.append(t(key));
    message.focus();
  }

  async function submit() {
    const sel = selected();
    if (S.busy) return;
    if (!sel.length || submitBtn.disabled) { message.focus(); return; }
    const msg = message.value.trim();
    if (!msg) { needMessage('submit.need_msg'); return; }
    const opts = await summary(sel, msg);
    if (!opts) return;
    // Without paths the backend scans everything and refuses while any conflict exists.
    const all = sel.length === changed.length && !(S.status && S.status.conflicts);
    await act(t('busy.submit'), async () => {
      const args = { message: msg };
      if (!all) args.paths = sel.map((f) => f.path);
      if (opts.keep) args.keep_locks = true;
      let r;
      try {
        r = await op('submit', args);
      } catch (e) {
        if (e.code !== 'mass_delete') throw e;
        const n = sel.filter((f) => f.state === 'deleted').length;
        if (!await confirmDialog({ title: t('mass.title'), lines: [t('mass.body', { n })], confirm: t('mass.ok'), danger: true })) return;
        r = await op('submit', { ...args, confirm_mass_delete: true });
      }
      message.value = '';
      st.message = '';
      st.excluded.clear();
      st.recent = null;
      toast(t('submit.done', { change: r.change, n: r.files }), 'ok', { label: t('note.look'), fn: () => hooks.go('/history', { change: r.change }) });
    });
  }

  /** What will happen, before it happens. Resolves to {keep} or undefined. */
  function summary(sel, msg) {
    const count = (s) => sel.filter((f) => f.state === s).length;
    const parts = ['modified', 'added', 'moved', 'deleted'].filter(count).map((s) => h('li', { class: 'state ' + s }, icon(s), t('sum.' + s, { n: count(s) })));
    const locked = sel.filter((f) => f.lock && f.lock.mine).length;
    const nolock = sel.filter((f) => (f.warnings || []).includes('not_checked_out')).length;
    const meta = sel.filter((f) => (f.warnings || []).includes('meta_mismatch')).length;
    const left = changed.length - sel.length;
    const keep = checkbox(t('sum.keep'), false, null, t('sum.keep.long'));
    return dialog({
      title: t('sum.title'), kind: 'info', ic: 'submit',
      build: (close) => ({
        body: [
          h('div', { class: 'sum-msg' }, msg),
          h('ul', { class: 'sum' }, parts, h('li', null, icon('box'), t('sum.size', { size: sizeOf(sel) }))),
          h('p', null, t('sum.after')),
          locked ? keep : null,
          nolock ? h('div', { class: 'notice warn' }, icon('unlock'), h('div', { class: 'body' }, t('sum.nolock', { n: nolock }))) : null,
          meta ? h('div', { class: 'notice warn' }, icon('alert'), h('div', { class: 'body' }, t('sum.meta', { n: meta }))) : null,
          left ? h('p', { class: 'help' }, t('sum.left', { n: left })) : null,
          h('p', { class: 'help' }, t('sum.undo')),
        ],
        foot: [btn(t('cancel'), () => close()), h('button', { type: 'button', class: 'btn primary', autofocus: true, onclick: () => close({ keep: locked > 0 && keep.input.checked }) }, icon('submit'), t('submit.btn'))],
      }),
    });
  }

  async function recentMenu() {
    if (!st.recent) {
      try {
        const list = await op('history', { limit: 100 });
        st.recent = [...new Set(list.filter((c) => c.user === me() && !c.agent).map((c) => c.message.trim()).filter(Boolean))].slice(0, 8);
      } catch { st.recent = null; }
    }
    menu(recentBtn, st.recent && st.recent.length ? [{ head: t('submit.recent.head') }, ...st.recent.map((m) => ({ label: firstLine(m), icon: 'edit', fn: () => { message.value = m; st.message = m; updateSubmit(); message.focus(); } }))]
      : [{ head: t(online() ? 'submit.recent.none' : 'submit.recent.offline') }]);
  }

  async function shelve() {
    const sel = selected();
    const msg = message.value.trim();
    if (!sel.length) return;
    if (!msg) { needMessage('shelve.need_msg'); return; }
    const ok = await confirmDialog({ title: t('shelve.confirm', { n: sel.length }), lines: [t('shelve.body'), t('shelve.body2')], confirm: t('shelve'), ic: 'shelf' });
    if (!ok) return;
    await act(t('busy.shelve'), async () => {
      const r = await op('shelve', { message: msg, paths: sel.map((f) => f.path) });
      toast(t('shelve.done', { n: r.files }), 'ok', { label: t('nav.shelves'), fn: () => hooks.go('/shelves') });
    });
  }

  // ── conflicts ──────────────────────────────────────────

  function renderBanner() {
    const list = S.status ? S.status.changes.filter((f) => f.state === 'conflict') : [];
    clear(banner);
    if (!list.length) return;
    const i = list.findIndex((f) => f.path === st.current);
    const next = list[(i + 1) % list.length];
    banner.append(h('div', { class: 'banner bad' }, icon('conflict', 'ic-lg'),
      h('div', { class: 'txt' }, h('strong', null, t('conf.banner', { n: list.length })), h('span', null, rich('conf.banner.long'))),
      i >= 0 && list.length === 1 ? null : btn(i < 0 ? t('conf.start') : t('conf.next'), () => { setCurrent(next.path); renderBanner(); vlist.scrollTo(vlist.indexOfKey(next.path)); }, { icon: 'chevron', cls: 'sm' })));
  }

  /**
   * The change a conflict is about. `head_rev` of a file in conflict is still the version it started
   * from, so the history up to the last sync is asked. null until it is known, false when it cannot be.
   */
  const theirs = new Map();
  function theirChange(f) {
    const upTo = S.status.synced_to;
    const k = upTo + '|' + f.path;
    if (!theirs.has(k)) {
      theirs.set(k, null);
      op('history', { path: f.path, limit: 1, before: upTo + 1 }, { quiet: true }).then((list) => {
        theirs.set(k, list[0] || false);
      }).catch(() => theirs.set(k, false)).then(() => {
        if (st.current === f.path) { detailKey = null; renderDetail(); }
      });
    }
    return theirs.get(k);
  }

  /** The choice, with what happens to the version that is not chosen. */
  function conflictGuide(f) {
    const choice = (using, ic, extra) => h('div', { class: 'choice-row' }, icon(ic), h('div', { class: 'b' }, h('strong', null, t('resolve.' + using)), h('span', null, t('resolve.' + using + '.long', { rev, who })), extra),
      btn(t('resolve.pick'), () => resolveFiles([f.path], using), { cls: 'sm', disabled: !!S.busy }));
    const other = theirChange(f);
    // Buttons only once the words are final: they would move under the pointer.
    if (other === null) return h('div', { class: 'guide' }, loading());
    const rev = other ? other.change : '…';
    const who = other ? t('conf.by', { user: other.user }) : t('conf.someone');
    const canMerge = f.mergeable;
    return h('div', { class: 'guide' },
      h('p', null, h('strong', null, t('conf.what')), ' ', canMerge ? t('conf.text') : t('conf.binary')),
      h('div', { class: 'choices-list' },
        choice('mine', 'user'), choice('theirs', 'team'),
        canMerge ? choice('merged', 'check', h('ol', { class: 'num-list small' }, h('li', null, link(t('fa.open_file'), () => openFile(f.path))), h('li', null, t('conf.merge.2')), h('li', null, t('conf.merge.3')))) : null),
      h('p', { class: 'help' }, t('conf.talk')));
  }

  // ── preview ────────────────────────────────────────────

  function renderDetail() {
    const f = st.current && byPath.get(st.current);
    const key = f ? JSON.stringify(f) + '|' + !!S.busy : 'none';
    if (key === detailKey) return;
    detailKey = key;
    revokeBlobs(blobs);
    clear(detail);
    if (!f) {
      detail.append(emptyState('diff', t('detail.pick'), t('detail.pick.long')));
      return;
    }
    const [dir, name] = splitPath(f.path);
    const checkedOut = S.status.checked_out.some((x) => x.path === f.path);
    const busy = !!S.busy;
    detail.append(h('div', { class: 'detail-head' },
      h('div', { class: 'row' }, h('strong', { class: 'path grow' }, name), checkedOut ? h('span', { class: 'chip accent' }, icon('lock'), t('lock.mine')) : stateEl(f.state)),
      h('div', { class: 'dirpath' }, dir || '/', ' · ', fmtBytes(f.size), f.have_rev ? ' · ' + t('detail.base', { rev: f.have_rev }) : '',
        f.lock && f.lock.mine && !checkedOut ? ' · ' + t('detail.locked') : ''),
      f.moved_from ? h('div', { class: 'help' }, t('moved.from', { path: f.moved_from })) : null,
      f.lock && !f.lock.mine ? h('div', { class: 'help' }, t('fw.other.long', { user: f.lock.user }), ' ', aiBadge(f.lock.agent), ' ', timeEl(f.lock.since)) : null,
      f.state === 'conflict' ? conflictGuide(f) : null,
      (f.warnings || []).filter((w) => f.state !== 'conflict' || w !== 'outdated').map((w) => warnNotice(w, f)),
      h('div', { class: 'row wrap' },
        f.state !== 'deleted' ? btn(t('fa.open_file'), () => openFile(f.path), { icon: 'external', cls: 'sm' }) : null,
        f.state !== 'deleted' ? btn(t('fa.show'), () => openInFolder(f.path), { icon: 'folder', cls: 'sm' }) : null,
        f.lockable && !f.lock && !isViewer() && !['added', 'conflict', 'deleted'].includes(f.state) && !(f.warnings || []).includes('not_checked_out') ? btn(t('act.edit'), () => editFiles([f.path]), { icon: 'lock', cls: 'sm', disabled: busy }) : null,
        checkedOut ? btn(t('act.unlock'), () => unlockFiles([f.path]), { icon: 'unlock', cls: 'sm', disabled: busy })
          : f.state !== 'conflict' ? btn(t('act.revert'), () => revertFiles([f.path]), { icon: 'revert', cls: 'sm danger', disabled: busy }) : null)));
    const body = h('div', { class: 'detail-body' });
    detail.append(body);
    if (checkedOut) {
      body.append(h('p', { class: 'muted' }, t('detail.checked_out')));
      return;
    }
    const other = f.state === 'conflict' && !f.head_deleted ? theirChange(f) : null;
    const opts = { file: f, blobs, sizes: !other, img: {
      old: other ? { dir: S.dir, path: f.path, change: other.change } : f.state !== 'added' && f.have_rev ? { dir: S.dir, path: f.moved_from || f.path, change: f.have_rev } : null,
      new: f.state !== 'deleted' ? { dir: S.dir, path: f.path } : null,
      oldLabel: other ? t('img.theirs', { rev: other.change }) : t('img.last'), newLabel: t('img.mine'),
    } };
    const k = [f.path, f.size, f.state, f.have_rev].join('|');
    const cached = diffCache.get(f.path);
    if (cached && cached.k === k) { body.append(renderDiff(cached.df, f.path, opts)); return; }
    body.append(loading(t('diff.loading')));
    op('diff', { paths: [f.path] }).then((r) => {
      if (st.current !== f.path || !body.isConnected) return;
      const df = r.files.find((x) => x.path === f.path) || r.files[0] || null;
      diffCache.set(f.path, { k, df });
      clear(body).append(renderDiff(df, f.path, opts));
    }).catch((e) => {
      if (body.isConnected) clear(body).append(errorPanel(e, () => { detailKey = null; renderDetail(); }));
    });
  }

  // ── all of it ──────────────────────────────────────────

  function update() {
    computeRows();
    const s = S.status;
    const nothing = !!s && !s.changes.length && !s.checked_out.length;
    const filteredEmpty = !!s && !nothing && rows.length === 0;
    vlist.el.hidden = !s || nothing || filteredEmpty;
    emptyBox.hidden = !vlist.el.hidden;
    clear(emptyBox);
    if (!s) emptyBox.append(S.statusErr ? h('div', { class: 'pad' }, errorPanel(S.statusErr, () => hooks.refreshNow())) : loading());
    else if (nothing) emptyBox.append(emptyState('check', t('changes.empty'), t(isViewer() ? 'changes.empty.viewer' : 'changes.empty.long'), btn(t('nav.files'), () => hooks.go('/files'), { icon: 'folder' })));
    else if (filteredEmpty) emptyBox.append(emptyState('search', t('filter.none'), null, btn(t('filter.clear'), () => { filter.value = ''; st.filter = ''; update(); }, { cls: 'sm' })));
    grid.classList.toggle('single', nothing);
    submitBar.hidden = nothing;
    toolbar.hidden = nothing;
    if (st.current && s && !byPath.has(st.current)) st.current = null;
    if (!st.current) st.current = rows.find((r) => r.kind === 'file')?.f.path || null;
    vlist.setRows(rows);
    renderBanner();
    renderDetail();
    updateCounts();
  }

  update();
  if (st.current) requestAnimationFrame(() => vlist.scrollTo(vlist.indexOfKey(st.current)));

  return { el, submit, onStatus: update, onBusy: update, destroy: () => { revokeBlobs(blobs); vlist.destroy(); } };
}
