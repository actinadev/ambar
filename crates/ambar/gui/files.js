// Files: the project as an explorer. Folder tree, list or tiles, details of the selection.

import { t, lang } from './i18n.js';
import { h, icon, btn, ibtn, clear, menu, closeMenu, splitter, VItems, seg, baseName, fileIcon, isImage, fmtBytes, fmtNum, timeEl, firstLine, aiBadge, avatar, copyWithToast } from './dom.js';
import { S, op, hooks, isViewer, online, openInFolder, openFile, absPath, loading, emptyState, errorPanel, ws } from './core.js';
import { pageHead, view } from './page.js';
import { editFiles, unlockFiles, revertFiles, syncNow, rollbackTo, fileWords, warnNotice, watchBtn, sizeOf } from './actions.js';
import { thumbEl } from './preview.js';
import { compareVersions } from './compare.js';
import { isWatched, watchLock } from './notify.js';
import { getPref, setPref } from './prefs.js';

const FILTERS = [['all', 'folder'], ['mine', 'lock'], ['others', 'user'], ['changed', 'edit'], ['incoming', 'sync']];
const COLS = ['name', 'state', 'who', 'size', 'rev'];
const MAX_FLAT = 1000;
const parentOf = (p) => { const i = p.lastIndexOf('/'); return i < 0 ? '' : p.slice(0, i); };
const join = (a, b) => (a ? a + '/' + b : b);

export function FilesView(params) {
  const st = S.files;
  let pendingSelect = null;
  if (params.file) { st.path = parentOf(params.file); st.filter = 'all'; st.query = ''; pendingSelect = params.file; }
  if (params.path != null) { st.path = params.path; st.filter = 'all'; st.query = ''; }
  if (params.filter) { st.filter = params.filter; st.query = ''; }

  let level = null;                   // the answer of `browse`, or { files, folders: [] } for a flat list
  let items = [];                     // folders first, then files: {dir: true, …} or FileInfo
  let anchor = -1;
  let seq = 0;
  let grid = getPref('files.grid', false);
  let sort = getPref('files.sort', { by: 'name', desc: false });
  let showDetails = getPref('files.details', true);
  let detailSeq = 0;
  const tree = new Map();             // path → [folder] | 'loading'

  // ── frame ──────────────────────────────────────────────

  const crumbs = h('nav', { class: 'crumbs', 'aria-label': t('files.crumbs') });
  const search = h('input', { class: 'input', type: 'search', placeholder: t('files.search'), 'aria-label': t('files.search'), value: st.query });
  const filters = h('div', { class: 'filters', role: 'group', 'aria-label': t('files.filters') });
  const treeEl = h('div', { class: 'tree', role: 'tree', 'aria-label': t('files.tree') });
  const head = h('div', { class: 'cols' });
  const list = new VItems({ render: renderItem, label: t('nav.files') });
  const note = h('div', { class: 'list-note' });
  const foot = h('div', { class: 'list-foot', 'aria-live': 'polite' });
  const details = h('aside', { class: 'details', 'aria-label': t('detail.label') });
  const body = h('div', { class: 'explorer' });
  body.append(treeEl, splitter(body, { key: 'tree-w', side: 'left', min: 130, max: 420, def: 200, label: t('files.split.tree') }),
    h('div', { class: 'list-col' }, head, list.el, note, foot),
    splitter(body, { key: 'detail-w', side: 'right', min: 240, max: 520, def: 290, label: t('files.split.detail') }), details);
  const detailsBtn = ibtn('panel', t('files.details'), () => { showDetails = !showDetails; setPref('files.details', showDetails); layout(); }, { pressed: showDetails });
  const el = view('files', '', pageHead('files'),
    h('div', { class: 'toolbar' }, ibtn('up', t('files.up'), () => goUp(), { cls: 'up' }), crumbs, h('div', { class: 'search' }, icon('search'), search),
      seg([['list', t('files.list'), 'list'], ['grid', t('files.grid'), 'grid']], grid ? 'grid' : 'list', (v) => { grid = v === 'grid'; setPref('files.grid', grid); arrange(); }, t('files.view')), detailsBtn),
    filters, body);
  layout();

  function layout() {
    body.classList.toggle('no-details', !showDetails);
    detailsBtn.setAttribute('aria-pressed', String(showDetails));
  }

  let searchTimer = null;
  search.addEventListener('input', () => {
    clearTimeout(searchTimer);
    searchTimer = setTimeout(() => { st.query = search.value.trim(); if (st.query) st.filter = 'all'; load(); }, 200);
  });
  search.addEventListener('keydown', (e) => { if (e.key === 'ArrowDown') { e.preventDefault(); list.el.focus(); if (list.cursor < 0) select(0); } });

  // ── data ───────────────────────────────────────────────

  const flat = () => !!st.query || st.filter !== 'all';

  function statusPaths(filter) {
    const s = S.status;
    if (!s) return [];
    if (filter === 'mine') return [...s.checked_out, ...s.changes.filter((f) => f.lock && f.lock.mine)].map((f) => f.path);
    if (filter === 'others') return s.others.map((l) => l.path);
    if (filter === 'changed') return s.changes.map((f) => f.path);
    return s.incoming.map((f) => f.path);
  }

  async function load({ keep = false } = {}) {
    const my = ++seq;
    if (!keep) { st.sel.clear(); list.cursor = -1; anchor = -1; }
    paintFrame();
    if (!keep || !level) { clear(note).append(loading()); note.hidden = false; }
    try {
      let next;
      if (st.query) {
        const r = await op('files', { filter: st.query, limit: MAX_FLAT });
        next = { folders: [], files: r.files, total: r.total };
      } else if (st.filter !== 'all') {
        const paths = statusPaths(st.filter);
        next = { folders: [], files: paths.length ? await op('file_info', { paths: paths.slice(0, MAX_FLAT) }) : [], total: st.filter === 'incoming' && S.status ? S.status.incoming_total : paths.length };
      } else {
        next = await op('browse', st.path ? { path: st.path } : {});
        tree.set(st.path, next.folders);
      }
      if (my !== seq) return;
      level = next;
      arrange();
      if (pendingSelect) {
        const i = items.findIndex((x) => x.path === pendingSelect);
        pendingSelect = null;
        if (i >= 0) { select(i); list.reveal(i); }
      }
      if (!flat()) openTreeTo(st.path);
    } catch (e) {
      if (my !== seq) return;
      if (e.code === 'not_found' && st.path && !flat()) { st.path = parentOf(st.path); load(); return; }
      level = null;
      items = [];
      list.setItems([], grid);
      note.hidden = false;
      clear(note).append(h('div', { class: 'pad' }, errorPanel(e, () => load())));
      paintDetails();
    }
  }

  const collator = new Intl.Collator(lang(), { numeric: true, sensitivity: 'base' });
  const STATE_ORDER = { conflict: 0, added: 1, modified: 1, moved: 1, deleted: 1, missing: 2, unchanged: 5, ignored: 6 };

  function arrange() {
    if (!level) return;
    const dir = sort.desc ? -1 : 1;
    const byName = (a, b) => collator.compare(a.name, b.name);
    const folders = level.folders.map((f) => ({ ...f, dir: true, path: join(st.path, f.name) }));
    const files = level.files.map((f) => Object.assign(f, { name: baseName(f.path) }));
    const val = {
      state: (f) => STATE_ORDER[f.state] * 10 + (f.lock ? 0 : f.head_rev > f.have_rev ? 1 : 2),
      who: (f) => f.lock ? (f.lock.mine ? ' ' : f.lock.user) : '\uffff',
      size: (f) => f.size,
      rev: (f) => f.have_rev,
    }[sort.by];
    folders.sort((a, b) => sort.by === 'size' ? (a.size - b.size) * dir || byName(a, b) : sort.by === 'name' ? byName(a, b) * dir : byName(a, b));
    files.sort(!val ? (a, b) => byName(a, b) * dir : (a, b) => {
      const x = val(a), y = val(b);
      return (x < y ? -1 : x > y ? 1 : 0) * dir || byName(a, b);
    });
    const cur = items[list.cursor] && items[list.cursor].path;
    items = [...folders, ...files];
    const known = new Set(items.map((x) => x.path));
    for (const p of st.sel) if (!known.has(p)) st.sel.delete(p);
    list.cursor = cur ? items.findIndex((x) => x.path === cur) : -1;
    list.setItems(items, grid);
    paintFrame();
    note.hidden = items.length > 0;
    if (!items.length) clear(note).append(emptyFor());
    paintDetails();
  }

  function emptyFor() {
    if (st.query) return emptyState('search', t('files.none.search', { q: st.query }), t('files.none.search.long'), btn(t('filter.clear'), () => { search.value = ''; st.query = ''; load(); }, { cls: 'sm' }));
    if (st.filter !== 'all') return emptyState('check', t('files.none.' + st.filter), t('files.none.' + st.filter + '.long'), btn(t('files.f.all'), () => setFilter('all'), { cls: 'sm' }));
    return emptyState('folder', t('files.none'), t('files.none.long'));
  }

  function setFilter(f) {
    st.filter = f;
    st.query = '';
    search.value = '';
    load();
  }

  function open(path) {
    st.path = path;
    st.filter = 'all';
    st.query = '';
    search.value = '';
    st.open.add(path);
    load();
  }

  function goUp() {
    if (flat()) { setFilter('all'); return; }
    if (!st.path) return;
    pendingSelect = st.path;
    open(parentOf(st.path));
  }

  // ── frame painting ─────────────────────────────────────

  function paintFrame() {
    clear(crumbs);
    const root = ws() ? ws().project.name : t('files.root');
    const crumb = (label, path, last) => h('button', { type: 'button', 'aria-current': last ? 'page' : null, onclick: () => open(path) }, label);
    if (flat()) crumbs.append(crumb(root, '', false), icon('chevron'), h('span', { class: 'flat' }, st.query ? t('files.results', { q: st.query }) : t('files.f.' + st.filter)));
    else {
      const parts = st.path ? st.path.split('/') : [];
      crumbs.append(crumb(root, '', !parts.length));
      parts.forEach((p, i) => crumbs.append(icon('chevron'), crumb(p, parts.slice(0, i + 1).join('/'), i === parts.length - 1)));
      requestAnimationFrame(() => { crumbs.scrollLeft = crumbs.scrollWidth; });
    }
    el.querySelector('.up').disabled = !st.path && !flat();
    clear(filters);
    const s = S.status;
    const count = { mine: s ? statusPaths('mine').length : 0, others: s ? s.others.length : 0, changed: s ? s.changes.length : 0, incoming: s ? s.incoming_total : 0 };
    for (const [f, ic] of FILTERS) {
      filters.append(h('button', { type: 'button', class: 'fchip', 'aria-pressed': String(!st.query && st.filter === f), 'data-tip': t('files.f.' + f + '.long'), onclick: () => setFilter(f) },
        icon(ic), t('files.f.' + f), count[f] ? h('span', { class: 'count' }, fmtNum(count[f])) : null));
    }
    clear(head);
    head.hidden = grid;
    for (const c of COLS) {
      head.append(h('button', { type: 'button', class: 'c-' + c, 'aria-label': t('files.sort', { col: t('files.col.' + c) }), 'aria-pressed': String(sort.by === c), onclick: () => {
        sort = { by: c, desc: sort.by === c ? !sort.desc : c === 'size' || c === 'rev' };
        setPref('files.sort', sort);
        arrange();
      } }, t('files.col.' + c), sort.by === c ? icon(sort.desc ? 'down' : 'upward') : null));
    }
    paintFoot();
    paintTree();
  }

  function paintFoot() {
    clear(foot);
    if (!level) return;
    const files = items.filter((x) => !x.dir);
    const sel = items.filter((x) => st.sel.has(x.path));
    foot.append(h('span', null, items.length > files.length ? t('files.foot.dirs', { n: items.length - files.length }) + ', ' : '', t('files.n', { n: files.length })));
    if (level.total > files.length && flat()) foot.append(h('span', { class: 'warn-text' }, t('files.capped', { n: files.length, total: level.total })));
    if (sel.length) foot.append(h('span', { class: 'accent-text' }, t('files.selected', { n: sel.length }), sel.some((x) => x.size) ? ' · ' + sizeOf(sel) : ''));
  }

  // ── tree ───────────────────────────────────────────────

  async function openTreeTo(path) {
    st.open.add('');
    const parts = path ? path.split('/') : [];
    for (let i = 0; i <= parts.length; i++) {
      const p = parts.slice(0, i).join('/');
      if (i < parts.length) st.open.add(p);
      if (st.open.has(p) && !Array.isArray(tree.get(p))) await loadBranch(p);
    }
    paintTree();
  }

  async function loadBranch(p) {
    tree.set(p, 'loading');
    try {
      const r = await op('browse', p ? { path: p } : {}, { quiet: true });
      tree.set(p, r.folders);
    } catch { tree.set(p, []); }
  }

  function paintTree() {
    const focus = document.activeElement && treeEl.contains(document.activeElement) ? document.activeElement.dataset.path : null;
    clear(treeEl);
    const add = (path, name, depth, info) => {
      const kids = tree.get(path);
      const isOpen = st.open.has(path);
      const leaf = Array.isArray(kids) && !kids.length;
      const cur = !flat() && st.path === path;
      const r = h('div', { class: 'tnode' + (cur ? ' current' : ''), role: 'treeitem', tabindex: cur || flat() && !path ? '0' : '-1', 'aria-expanded': leaf ? null : String(isOpen), 'aria-selected': String(cur), 'aria-level': String(depth + 1), dataset: { path }, title: path || null,
        onclick: () => open(path) },
      h('button', { type: 'button', class: 'twist', tabindex: '-1', 'aria-hidden': 'true', hidden: leaf || !path, onclick: (e) => { e.stopPropagation(); toggle(path); } }, icon('chevron', isOpen ? 'open' : '')),
      icon(path ? 'folder' : 'box'), h('span', { class: 'n' }, name), info && info.changed ? h('i', { class: 'has-change', title: t('files.dir.changed', { n: info.changed }) }) : null);
      r.style.paddingLeft = 6 + depth * 14 + 'px';
      r.addEventListener('contextmenu', (e) => { e.preventDefault(); if (path) menu({ x: e.clientX, y: e.clientY }, folderMenu({ path, dir: true })); });
      treeEl.append(r);
      if (isOpen && Array.isArray(kids)) for (const k of [...kids].sort((a, b) => collator.compare(a.name, b.name))) add(join(path, k.name), k.name, depth + 1, k);
    };
    add('', ws() ? ws().project.name : t('files.root'), 0, null);
    const back = focus != null && [...treeEl.children].find((x) => x.dataset.path === focus);
    if (back) back.focus({ preventScroll: true });
  }

  async function toggle(path) {
    if (st.open.has(path)) st.open.delete(path);
    else {
      st.open.add(path);
      if (!Array.isArray(tree.get(path))) { paintTree(); await loadBranch(path); }
    }
    paintTree();
  }

  treeEl.addEventListener('keydown', (e) => {
    const nodes = [...treeEl.children];
    const i = nodes.indexOf(document.activeElement);
    if (i < 0) return;
    const path = nodes[i].dataset.path;
    const isOpen = st.open.has(path);
    if (e.key === 'ArrowDown' && nodes[i + 1]) nodes[i + 1].focus();
    else if (e.key === 'ArrowUp' && nodes[i - 1]) nodes[i - 1].focus();
    else if (e.key === 'ArrowRight') { if (!isOpen) toggle(path); else if (nodes[i + 1]) nodes[i + 1].focus(); }
    else if (e.key === 'ArrowLeft') { if (isOpen && path) toggle(path); else nodes.find((n) => n.dataset.path === parentOf(path))?.focus(); }
    else if (e.key === 'Enter' || e.key === ' ') open(path);
    else return;
    e.preventDefault();
  });

  // ── items ──────────────────────────────────────────────

  /** Small marks that a folder holds something worth knowing. */
  function badges(f) {
    return h('span', { class: 'marks' },
      f.changed ? h('span', { class: 'mark modified', 'data-tip': t('files.dir.changed', { n: f.changed }) }, icon('modified'), fmtNum(f.changed)) : null,
      f.locked ? h('span', { class: 'mark locked', 'data-tip': t('files.dir.locked', { n: f.locked }) }, icon('lock'), fmtNum(f.locked)) : null,
      f.incoming ? h('span', { class: 'mark incoming', 'data-tip': t('files.dir.incoming', { n: f.incoming }) }, icon('sync'), fmtNum(f.incoming)) : null);
  }

  function renderItem(x, i, cur) {
    const sel = st.sel.has(x.path);
    const cls = 'item' + (sel ? ' sel' : '') + (cur ? ' cur' : '');
    const w = x.dir ? null : fileWords(x);
    if (grid) {
      return h('div', { class: cls + ' tile', 'aria-selected': String(sel), title: x.path },
        x.dir ? h('span', { class: 'thumb dir' }, icon('folder', 'ic-xl')) : thumbEl(x),
        x.dir ? badges(x) : w.kind !== 'muted' ? h('span', { class: 'corner ' + w.kind }, icon(w.icon)) : null,
        h('span', { class: 'n' }, x.name), h('span', { class: 's' }, x.dir ? t('files.n', { n: x.files }) : w.kind === 'muted' ? fmtBytes(x.size) : w.word));
    }
    return h('div', { class: cls + ' line', 'aria-selected': String(sel), title: flat() ? x.path : null },
      h('span', { class: 'c-name' }, icon(x.dir ? 'folder' : fileIcon(x.path), x.dir ? 'dir' : ''), h('span', { class: 'n' }, x.name), flat() ? h('span', { class: 'p' }, parentOf(x.path)) : null),
      h('span', { class: 'c-state' }, x.dir ? badges(x) : h('span', { class: 'fw ' + w.kind }, icon(w.icon), h('span', null, w.word))),
      h('span', { class: 'c-who' }, !x.dir && x.lock ? [avatar(x.lock.user, 'xs'), h('span', null, x.lock.mine ? t('you') : x.lock.user), aiBadge(x.lock.agent)] : null),
      h('span', { class: 'c-size' }, x.dir && !x.size ? '' : fmtBytes(x.size)),
      h('span', { class: 'c-rev' }, x.dir ? '' : x.have_rev ? '#' + x.have_rev : '–'));
  }

  function select(i, { toggleOne = false, range = false } = {}) {
    if (i < 0 || i >= items.length) return;
    if (range && anchor >= 0) {
      if (!toggleOne) st.sel.clear();
      for (let k = Math.min(anchor, i); k <= Math.max(anchor, i); k++) st.sel.add(items[k].path);
    } else if (toggleOne) {
      if (st.sel.has(items[i].path)) st.sel.delete(items[i].path); else st.sel.add(items[i].path);
      anchor = i;
    } else {
      st.sel.clear();
      st.sel.add(items[i].path);
      anchor = i;
    }
    list.cursor = i;
    list.paint(true);
    paintFoot();
    paintDetails();
  }

  // Selecting repaints the rows, so the browser sees two different elements and sends no usable dblclick.
  let clicked = null;
  let clickedAt = 0;
  list.el.addEventListener('click', (e) => {
    const i = list.indexAt(e.target);
    const plain = !e.ctrlKey && !e.metaKey && !e.shiftKey;
    const twice = plain && i >= 0 && clicked === items[i].path && e.timeStamp - clickedAt < 500;
    clicked = plain && i >= 0 && !twice ? items[i].path : null;
    clickedAt = e.timeStamp;
    if (twice) { activate(items[i]); return; }
    if (i < 0) { st.sel.clear(); list.cursor = -1; list.paint(true); paintFoot(); paintDetails(); return; }
    select(i, { toggleOne: e.ctrlKey || e.metaKey, range: e.shiftKey });
  });
  list.el.addEventListener('contextmenu', (e) => {
    e.preventDefault();
    const i = list.indexAt(e.target);
    if (i >= 0 && !st.sel.has(items[i].path)) select(i);
    openContext(e.clientX || 0, e.clientY || 0, i);
  });

  function openContext(x, y, i) {
    if (i < 0 && !st.sel.size) return;
    if (!x && !y) {
      const r = (list.inner.querySelector('.cur') || list.el).getBoundingClientRect();
      x = r.left + 40; y = r.top + 20;
    }
    const sel = items.filter((f) => st.sel.has(f.path));
    if (sel.length) menu({ x, y }, sel.length === 1 ? sel[0].dir ? folderMenu(sel[0]) : fileMenu(sel[0]) : manyMenu(sel));
  }

  let typed = '';
  let typedAt = 0;
  list.el.addEventListener('keydown', (e) => {
    const to = list.step(e.key);
    if (to != null) {
      e.preventDefault();
      if (e.ctrlKey) { list.cursor = to; list.paint(true); } else select(to, { range: e.shiftKey });
      list.reveal(to);
    } else if (e.key === 'Enter' && items[list.cursor]) { e.preventDefault(); activate(items[list.cursor]); }
    else if (e.key === 'Backspace') { e.preventDefault(); goUp(); }
    else if (e.key === ' ' && Date.now() - typedAt > 800 && list.cursor >= 0) { e.preventDefault(); select(list.cursor, { toggleOne: true }); }
    else if (e.key === 'a' && (e.ctrlKey || e.metaKey)) { e.preventDefault(); for (const x of items) st.sel.add(x.path); list.paint(true); paintFoot(); paintDetails(); }
    else if (e.key === 'ContextMenu' || e.key === 'F10' && e.shiftKey) { e.preventDefault(); openContext(0, 0, list.cursor); }
    else if (e.key === 'Escape' && st.sel.size) { st.sel.clear(); list.paint(true); paintFoot(); paintDetails(); }
    else if (e.key.length === 1 && !e.ctrlKey && !e.altKey && !e.metaKey && e.key !== '/') {
      // Typing a name jumps to it, as in Explorer.
      const now = Date.now();
      typed = (now - typedAt > 800 ? '' : typed) + e.key.toLocaleLowerCase(lang());
      typedAt = now;
      const n = items.length;
      const from = Math.max(0, list.cursor) + (typed.length === 1 ? 1 : 0);
      for (let k = 0; k < n; k++) {
        const j = (from + k) % n;
        if (items[j].name.toLocaleLowerCase(lang()).startsWith(typed)) { select(j); list.reveal(j); break; }
      }
      e.preventDefault();
    }
  });

  /** Double click and Enter: a folder opens here, a file in its own program. */
  function activate(x) {
    if (x.dir) open(x.path); else if (onDisk(x)) openFile(x.path); else toast(t('open.not_here', { name: x.name }), 'info');
  }

  // ── actions ────────────────────────────────────────────

  const onDisk = (f) => f.dir || f.state !== 'missing' && f.state !== 'deleted' && !(f.have_rev === 0 && f.state === 'unchanged');
  const changed = (f) => ['added', 'modified', 'deleted', 'moved'].includes(f.state);

  /** What can be done with one file, most useful first: [id, icon, run, {disabled, danger}]. */
  function fileActions(f) {
    const busy = !!S.busy;
    const ro = isViewer();
    const other = f.lock && !f.lock.mine;
    const newer = f.head_rev > f.have_rev;
    return [
      f.state === 'conflict' ? ['conflict', 'conflict', () => hooks.go('/changes', { file: f.path }), {}] : null,
      changed(f) ? ['changes', 'edit', () => hooks.go('/changes', { file: f.path }), {}] : null,
      newer && !f.head_deleted ? ['get', 'sync', () => syncNow([f.path]), { disabled: busy || !online() }] : null,
      !ro && f.lock && f.lock.mine && !changed(f) ? ['unlock', 'unlock', () => unlockFiles([f.path]), { disabled: busy }] : null,
      !ro && !f.lock && f.state !== 'conflict' && (f.have_rev || f.state === 'added') ? ['lock', 'lock', () => editFiles([f.path]), { disabled: busy }] : null,
      other ? ['watch', 'bell', () => { watchLock(f.path, f.lock.user, !isWatched(f.path)); paintDetails(); }, { on: isWatched(f.path) }] : null,
      onDisk(f) ? ['open_file', 'external', () => openFile(f.path), {}] : null,
      onDisk(f) ? ['show', 'folder', () => openInFolder(f.path), {}] : null,
      f.have_rev || f.head_rev ? ['history', 'history', () => hooks.go('/history', { path: f.path }), {}] : null,
      changed(f) ? ['revert', 'revert', () => revertFiles([f.path]), { disabled: busy, danger: true }] : null,
    ].filter(Boolean);
  }

  const asMenu = (acts) => acts.map(([id, ic, fn, o]) => ({ label: id === 'watch' && o.on ? t('watch.on') : t('fa.' + id), icon: ic, fn, ...o }));
  const pathItems = (x) => [{ sep: true }, { label: t('fa.copy_path'), icon: 'copy', fn: () => copyWithToast(x.path) }, { label: t('fa.copy_full'), icon: 'copy', fn: () => copyWithToast(absPath(x.path)) }];
  const fileMenu = (f) => [...asMenu(fileActions(f)), ...pathItems(f)];
  const folderMenu = (d) => [
    { label: t('fa.open'), icon: 'folder', fn: () => open(d.path) },
    { label: t('fa.get_dir'), icon: 'sync', disabled: !!S.busy || !online(), fn: () => syncNow([d.path]) },
    !isViewer() ? { label: t('fa.lock_dir'), icon: 'lock', disabled: !!S.busy, desc: t('fa.lock_dir.long'), fn: () => editFiles([d.path]) } : null,
    { label: t('fa.show'), icon: 'external', fn: () => openInFolder(d.path) },
    ...pathItems(d),
  ];

  function manyActions(sel) {
    const files = sel.filter((x) => !x.dir);
    const dirs = sel.filter((x) => x.dir).map((x) => x.path);
    const lockable = [...files.filter((f) => !f.lock && f.state !== 'conflict').map((f) => f.path), ...dirs];
    const held = files.filter((f) => f.lock && f.lock.mine && !changed(f)).map((f) => f.path);
    const ch = files.filter(changed).map((f) => f.path);
    const newer = [...files.filter((f) => f.head_rev > f.have_rev).map((f) => f.path), ...dirs];
    const busy = !!S.busy;
    return [
      newer.length ? ['get', 'sync', () => syncNow(newer), { disabled: busy || !online(), n: newer.length }] : null,
      !isViewer() && lockable.length ? ['lock', 'lock', () => editFiles(lockable), { disabled: busy, n: lockable.length }] : null,
      held.length ? ['unlock', 'unlock', () => unlockFiles(held), { disabled: busy, n: held.length }] : null,
      ch.length ? ['revert', 'revert', () => revertFiles(ch), { disabled: busy, danger: true, n: ch.length }] : null,
    ].filter(Boolean);
  }
  const manyMenu = (sel) => manyActions(sel).map(([id, ic, fn, o]) => ({ label: t('fa.' + id), meta: fmtNum(o.n), icon: ic, fn, ...o }));

  // ── details ────────────────────────────────────────────

  function actionList(acts) {
    return h('div', { class: 'act-list' }, acts.map(([id, ic, fn, o], i) => h('button', { type: 'button', class: 'act' + (o.danger ? ' danger' : '') + (i === 0 && !o.danger ? ' first' : ''), disabled: !!o.disabled, onclick: fn },
      icon(ic), h('span', { class: 'b' }, h('span', { class: 'l' }, t('fa.' + id), o.n ? ` (${fmtNum(o.n)})` : ''), h('span', { class: 'd' }, t('fa.' + id + '.long'))))));
  }

  let shownKey = null;
  function paintDetails(force) {
    const sel = items.filter((x) => st.sel.has(x.path));
    const key = JSON.stringify([sel.slice(0, 200), !!S.busy, sel.length, sel[0] && isWatched(sel[0].path), online()]);
    if (!force && key === shownKey) return;
    shownKey = key;
    const my = ++detailSeq;
    clear(details);
    if (!sel.length) { details.append(emptyState('info', t('files.pick'), t('files.pick.long'))); return; }
    if (sel.length > 1) {
      const acts = manyActions(sel);
      details.append(h('div', { class: 'det-head' }, h('strong', null, t('files.selected', { n: sel.length })), h('span', { class: 'muted' }, sizeOf(sel))),
        acts.length ? actionList(acts) : h('p', { class: 'muted pad' }, t('files.many.none')));
      return;
    }
    const f = sel[0];
    if (f.dir) {
      details.append(h('div', { class: 'det-head' }, h('div', { class: 'row' }, icon('folder', 'ic-lg'), h('strong', null, f.name)), h('span', { class: 'muted' }, t('files.n', { n: f.files }), ' · ', fmtBytes(f.size))),
        h('ul', { class: 'facts' },
          h('li', null, icon('modified'), f.changed ? t('files.dir.changed', { n: f.changed }) : t('files.dir.changed0')),
          h('li', null, icon('lock'), f.locked ? t('files.dir.locked', { n: f.locked }) : t('files.dir.locked0')),
          h('li', null, icon('sync'), f.incoming ? t('files.dir.incoming', { n: f.incoming }) : t('files.dir.incoming0'))),
        h('div', { class: 'pad row wrap' }, btn(t('fa.open'), () => open(f.path), { icon: 'folder', cls: 'sm primary' }),
          f.incoming ? btn(t('fa.get_dir'), () => syncNow([f.path]), { icon: 'sync', cls: 'sm', disabled: !!S.busy || !online() }) : null,
          btn(t('fa.show'), () => openInFolder(f.path), { icon: 'external', cls: 'sm' })));
      return;
    }
    const w = fileWords(f);
    const last = h('dd', { class: 'last' }, '…');
    const vers = h('div', { class: 'versions' }, h('h3', null, t('files.versions')), loading());
    details.append(...[
      thumbEl(f, 'big'),
      h('div', { class: 'det-head' }, h('strong', { class: 'path' }, f.name), h('span', { class: 'muted small path' }, parentOf(f.path) || '/')),
      h('div', { class: 'say ' + w.kind }, icon(w.icon), h('div', null, h('strong', null, w.word), h('span', null, w.long))),
      f.lock && !f.lock.mine ? h('div', { class: 'pad' }, watchBtn(f.path, f.lock.user)) : null,
      ...(f.warnings || []).filter((x) => x !== 'locked_by_other' && x !== 'outdated').map((x) => warnNotice(x, f)),
      h('dl', { class: 'kv' },
        f.lock ? [h('dt', null, t('files.d.lock')), h('dd', null, f.lock.mine ? t('you') : f.lock.user, ' ', aiBadge(f.lock.agent), h('div', { class: 'muted' }, f.lock.device ? f.lock.device + ' · ' : '', timeEl(f.lock.since)))] : null,
        h('dt', null, t('size')), h('dd', null, fmtBytes(f.size)),
        h('dt', null, t('files.d.rev')), h('dd', null, f.have_rev ? '#' + f.have_rev : t('files.d.rev.none'), f.head_rev > f.have_rev ? h('div', { class: 'info-text' }, t('files.d.rev.newer', { rev: f.head_rev })) : null),
        h('dt', null, t('files.d.last')), last,
        h('dt', null, t('files.d.kind')), h('dd', null, f.lockable ? t('files.d.lockable') : t('files.d.mergeable'))),
      actionList(fileActions(f).filter((a) => a[0] !== 'watch')),
      vers,
    ].filter(Boolean));
    if (!f.have_rev && !f.head_rev) { last.textContent = t('files.d.never'); vers.remove(); return; }
    // Moving through a list with the arrow keys should not ask the server about every file on the way.
    setTimeout(async () => {
      if (my !== detailSeq) return;
      try {
        const hist = await op('history', { path: f.path, limit: 12 }, { quiet: true });
        if (my !== detailSeq) return;
        const c = hist[0];
        clear(last);
        if (c) last.append(c.user, ' · ', timeEl(c.time), h('div', { class: 'muted' }, firstLine(c.message)));
        else last.textContent = '–';
        clear(vers).append(h('h3', null, t('files.versions')), hist.length ? h('ul', null, hist.map((v) => version(f, v, hist))) : h('p', { class: 'muted' }, t('hist.empty.path')));
      } catch (e) {
        if (my === detailSeq) { last.textContent = '–'; clear(vers).append(h('h3', null, t('files.versions')), h('p', { class: 'muted' }, online() ? e.message : t('files.versions.offline'))); }
      }
    }, 160);
  }

  function version(f, v, hist) {
    return h('li', { class: v.change === f.have_rev ? 'here' : '' },
      h('div', { class: 'row' }, h('span', { class: 'num' }, '#' + v.change), h('span', { class: 'm' }, firstLine(v.message) || t('hist.nomsg')),
        ibtn('more', t('files.version.menu'), (e) => menu(e.currentTarget, [
          { label: t('hist.compare'), icon: 'diff', desc: t(isImage(f.path) ? 'hist.compare.img' : 'hist.compare.long'), fn: () => compareVersions(f, v.change, hist) },
          { label: t('rollback.file'), icon: 'rollback', desc: t('rollback.hint'), disabled: isViewer() || !!S.busy, fn: () => rollbackTo(v.change, f.path) },
          { label: t('hist.see'), icon: 'history', fn: () => hooks.go('/history', { change: v.change }) },
        ]), { cls: 'sm' })),
      h('div', { class: 'muted small' }, v.user, ' ', aiBadge(v.agent), ' · ', timeEl(v.time), v.change === f.have_rev ? ' · ' + t('files.version.here') : ''));
  }

  // ── keeping up ─────────────────────────────────────────

  const sig = () => {
    const s = S.status;
    return s ? [s.head, s.synced_to, s.online, s.incoming_total, s.others.map((l) => l.path + l.user).join(), s.changes.map((f) => f.path + f.state + (f.lock ? 1 : 0)).join(), s.checked_out.length].join('|') : '';
  };
  let lastSig = sig();
  load();
  return {
    el,
    onStatus: () => {
      const now = sig();
      if (now === lastSig || S.busy) return;
      lastSig = now;
      tree.clear();
      load({ keep: true });
    },
    onBusy: () => { if (S.busy) paintDetails(); else { lastSig = ''; paintDetails(); } },
    destroy: () => { list.destroy(); closeMenu(); clearTimeout(searchTimer); },
  };
}
