// History: a timeline by day, one change with its files, and going back.

import { t } from './i18n.js';
import { h, icon, btn, ibtn, clear, menu, splitter, avatar, splitPath, baseName, fileIcon, fmtBytes, fmtTime, fmtRel, fmtDay, fmtClock, aiBadge, firstLine, isImage, hasThumb, toast } from './dom.js';
import { S, op, act, isViewer, openInFolder, pickFolder, loading, emptyState, errorPanel, hooks, me } from './core.js';
import { pageHead, view } from './page.js';
import { rollbackTo } from './actions.js';
import { renderDiff, revokeBlobs } from './preview.js';
import { compareVersions } from './compare.js';

const PAGE = 60;
const SCAN_MAX = 1500;                  // how far a search by person or text looks back in one go

export function HistoryView(params) {
  const st = S.hist;
  if (params.path != null && params.path !== st.path) Object.assign(st, { path: params.path, list: [], done: false, loadedHead: -1, current: null });
  if (params.change) { st.current = +params.change; if (params.path == null) { if (st.path) Object.assign(st, { path: '', list: [], done: false, loadedHead: -1 }); st.user = ''; st.text = ''; } }
  const blobs = [];
  let seq = 0;
  let loadingMore = false;
  let limit = SCAN_MAX;

  const listEl = h('div', { class: 'hist-list', role: 'group', 'aria-label': t('nav.history') });
  const detailEl = h('div', { class: 'detail', role: 'region', 'aria-label': t('hist.detail') });
  const who = h('select', { class: 'select', 'aria-label': t('hist.who'), onchange: () => { st.user = who.value; refilter(); } });
  const text = h('input', { class: 'input', type: 'search', placeholder: t('hist.text'), 'aria-label': t('hist.text'), value: st.text });
  let timer = null;
  text.addEventListener('input', () => { clearTimeout(timer); timer = setTimeout(() => { st.text = text.value; refilter(); }, 250); });
  const path = h('input', { class: 'input', type: 'search', placeholder: t('hist.path'), 'aria-label': t('hist.path.label'), value: st.path });
  path.addEventListener('change', () => { st.path = path.value.trim().replace(/\\/g, '/'); reload(); });
  const grid = h('div', { class: 'split hist' });
  grid.append(listEl, splitter(grid, { key: 'hist-w', side: 'right', min: 320, max: 820, def: 520 }), detailEl);
  const el = view('history', '', pageHead('history'),
    h('div', { class: 'toolbar' }, who, h('div', { class: 'search' }, icon('search'), text), h('div', { class: 'search' }, icon('file'), path)), grid);

  // ── list ───────────────────────────────────────────────

  const filtering = () => !!(st.user || st.text.trim());
  function shown() {
    const q = st.text.trim().toLowerCase();
    return st.list.filter((c) => (!st.user || c.user === st.user) && (!q || c.message.toLowerCase().includes(q) || '#' + c.change === q));
  }

  async function reload() {
    st.list = [];
    st.done = false;
    limit = SCAN_MAX;
    clear(listEl).append(loading());
    await more();
  }

  async function more() {
    if (loadingMore || st.done) return;
    loadingMore = true;
    try {
      const args = { limit: PAGE };
      if (st.path) args.path = st.path;
      if (st.list.length) args.before = st.list[st.list.length - 1].change;
      const page = await op('history', args);
      st.list.push(...page);
      st.done = page.length < PAGE;
      st.loadedHead = S.status ? S.status.head : -1;
    } catch (e) {
      loadingMore = false;
      clear(listEl).append(h('div', { class: 'pad' }, errorPanel(e, reload)));
      return;
    }
    loadingMore = false;
    refilter();
  }

  /** Paints what matches, and looks further back while a filter finds too little. */
  function refilter() {
    const list = shown();
    paintWho();
    if (!st.current && list.length) st.current = list[0].change;
    paintList(list);
    showDetail(st.current);
    if (filtering() && list.length < 30 && !st.done && st.list.length < limit) more();
  }

  function paintWho() {
    const names = [...new Set([...(S.home.users || []).map((u) => u.name), ...st.list.map((c) => c.user)])].sort();
    clear(who).append(h('option', { value: '' }, t('hist.everyone')), ...names.map((n) => h('option', { value: n, selected: n === st.user }, n === me() ? t('hist.me', { name: n }) : n)));
  }

  function paintList(list) {
    const top = listEl.scrollTop;
    clear(listEl);
    if (!list.length && (st.done || st.list.length >= limit || !filtering())) {
      listEl.append(filtering() ? emptyState('search', t('hist.none'), t('hist.none.long'), btn(t('filter.clear'), () => { st.user = ''; st.text = ''; text.value = ''; refilter(); }, { cls: 'sm' }))
        : st.path ? emptyState('history', t('hist.empty.path'), t('hist.empty.path.long')) : emptyState('history', t('hist.empty'), t('hist.empty.long')));
    }
    let day = '';
    for (const c of list) {
      const d = fmtDay(c.time);
      if (d !== day) { day = d; listEl.append(h('h2', { class: 'day' }, d)); }
      listEl.append(h('button', { type: 'button', class: 'hrow', 'aria-current': c.change === st.current ? 'true' : null, dataset: { c: c.change }, onclick: (e) => { mark(e.currentTarget); showDetail(c.change); } },
        avatar(c.user),
        h('span', { class: 'b' }, h('span', { class: 'msg' }, firstLine(c.message) || t('hist.nomsg')),
          h('span', { class: 'by' }, h('span', null, c.user), aiBadge(c.agent), h('span', null, '· ' + fmtClock(c.time) + ' · ' + t('files.n', { n: c.files })))),
        h('span', { class: 'num' }, '#' + c.change)));
    }
    if (!st.done && filtering() && st.list.length < limit) listEl.append(loading(t('hist.searching')));
    else if (!st.done) listEl.append(h('div', { class: 'pad' }, filtering() ? h('p', { class: 'help' }, t('hist.searched', { n: st.list.length })) : null, btn(t('hist.more'), () => { limit = st.list.length + SCAN_MAX; more(); }, { cls: 'sm' })));
    listEl.scrollTop = top;
  }

  function mark(row) {
    for (const x of listEl.querySelectorAll('[aria-current]')) x.removeAttribute('aria-current');
    row.setAttribute('aria-current', 'true');
    st.current = +row.dataset.c;
  }

  listEl.addEventListener('keydown', (e) => {
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
    const all = [...listEl.querySelectorAll('.hrow')];
    const n = all[all.indexOf(document.activeElement) + (e.key === 'ArrowDown' ? 1 : -1)];
    if (n) { e.preventDefault(); n.focus(); n.click(); }
  });

  // ── one change ─────────────────────────────────────────

  let detailFor = null;
  let synced = S.status ? S.status.synced_to : 0;
  async function showDetail(n) {
    if (n === detailFor) return;
    detailFor = n;
    revokeBlobs(blobs);
    const my = ++seq;
    clear(detailEl);
    if (!n) return;
    detailEl.append(loading());
    try {
      const d = await op('show', { change: n });
      if (my === seq) clear(detailEl).append(...renderDetail(d));
    } catch (e) {
      if (my === seq) { detailFor = null; clear(detailEl).append(h('div', { class: 'pad' }, errorPanel(e, () => showDetail(n)))); }
    }
  }

  function renderDetail(d) {
    const [first, ...rest] = (d.message || t('hist.nomsg')).split('\n');
    const ul = h('ul', { class: 'clist' });
    const MAX = 500;
    const files = [...d.changed].sort((a, b) => (b.path === st.path) - (a.path === st.path));
    for (const f of files.slice(0, MAX)) ul.append(fileRow(d, f, files.length === 1 || f.path === st.path));
    if (files.length > MAX) ul.append(h('li', { class: 'muted pad' }, t('more.n', { n: files.length - MAX })));
    return [h('div', { class: 'detail-head' },
      h('div', { class: 'row' }, avatar(d.user, 'lg'), h('div', { class: 'grow' }, h('div', { class: 'row wrap' }, h('strong', null, d.user), aiBadge(d.agent), h('span', { class: 'num' }, '#' + d.change)),
        h('div', { class: 'muted small' }, fmtTime(d.time), ' (', fmtRel(d.time), ')')), d.change > synced ? h('span', { class: 'chip info' }, icon('sync'), t('hist.notyet')) : null),
      h('h2', { class: 'msg' }, first), rest.join('\n').trim() ? h('p', { class: 'msg-rest' }, rest.join('\n').trim()) : null,
      d.agent ? h('p', { class: 'help' }, t('ai.title', { agent: d.agent })) : null,
      h('div', { class: 'back-row' }, btn(t('rollback.btn'), () => rollbackTo(d.change, null), { icon: 'rollback', cls: 'sm', disabled: isViewer() }), h('span', { class: 'help' }, t('rollback.long')))),
    h('div', { class: 'list-title' }, t('hist.files', { n: d.files || d.changed.length })), ul];
  }

  const hasPicture = (f) => isImage(f.path) || hasThumb(f.path);

  function fileRow(d, f, openNow) {
    const kind = f.moved_from ? 'moved' : { add: 'added', edit: 'modified', delete: 'deleted' }[f.op];
    const [dir, name] = splitPath(f.path);
    const body = h('div', { class: 'cbody', hidden: true });
    let loaded = false;
    const head = h('button', { type: 'button', class: 'cfile', 'aria-expanded': 'false', onclick: toggle, title: f.path },
      icon('chevron'), h('span', { class: 'fi ' + kind }, icon(fileIcon(f.path))),
      h('span', { class: 'p' }, h('span', { class: 'n' }, name), h('span', { class: 'dir' }, dir.replace(/\/$/, ''))),
      h('span', { class: 'state ' + kind }, icon(kind), h('span', { class: 'w' }, t('state.' + kind))));
    function toggle() {
      body.hidden = !body.hidden;
      head.setAttribute('aria-expanded', String(!body.hidden));
      if (!body.hidden && !loaded) { loaded = true; load(); }
    }
    async function load() {
      const img = hasPicture(f) ? {
        old: f.prev_rev ? { dir: S.dir, path: f.moved_from || f.path, change: f.prev_rev } : null,
        new: f.op !== 'delete' ? { dir: S.dir, path: f.path, change: d.change } : null,
        oldLabel: f.prev_rev ? '#' + f.prev_rev : null, newLabel: '#' + d.change,
      } : null;
      const from = f.moved_from ? h('p', { class: 'help' }, t('moved.from', { path: f.moved_from })) : null;
      clear(body).append(...[from, loading(t('diff.loading'))].filter(Boolean));
      try {
        const r = isImage(f.path) ? { files: [] } : await op('diff', { paths: [f.path], change: d.change });
        clear(body).append(...[from, renderDiff(r.files[0] || null, f.path, { img, blobs })].filter(Boolean));
      } catch (e) {
        clear(body).append(errorPanel(e, load));
      }
    }
    const row = h('li', null, h('div', { class: 'crow' }, head, ibtn('more', t('files.version.menu'), (e) => menu(e.currentTarget, [
      { label: t('rollback.file'), icon: 'rollback', desc: t('rollback.hint'), disabled: isViewer(), fn: () => rollbackTo(d.change, f.path) },
      f.op !== 'delete' ? { label: t('hist.compare'), icon: 'diff', desc: t(hasPicture(f) ? 'hist.compare.img' : 'hist.compare.long'), fn: () => compare(f, d.change) } : null,
      f.op !== 'delete' ? { label: t('export.btn'), icon: 'export', desc: t('export.long'), fn: () => exportFile(d, f) } : null,
      { sep: true },
      { label: t('hist.only'), icon: 'history', fn: () => hooks.go('/history', { path: f.path }) },
      { label: t('fa.files'), icon: 'file', fn: () => hooks.go('/files', { file: f.path }) },
    ]), { cls: 'sm' })), body);
    if (openNow) toggle();
    return row;
  }

  async function compare(f, change) {
    try {
      const [hist, info] = await Promise.all([op('history', { path: f.path, limit: 50 }), op('file_info', { paths: [f.path] })]);
      compareVersions({ path: f.path, state: info[0] && info[0].state }, change, hist);
    } catch (e) { toast(e.message, 'bad'); }
  }

  async function exportFile(d, f) {
    const folder = await pickFolder();
    if (!folder) return;
    const name = baseName(f.path);
    const dot = name.lastIndexOf('.');
    const outName = dot > 0 ? `${name.slice(0, dot)} (${d.change})${name.slice(dot)}` : `${name} (${d.change})`;
    const sep = folder.includes('\\') && !folder.includes('/') ? '\\' : '/';
    await act(t('busy.export'), async () => {
      const r = await op('export', { path: f.path, change: d.change, out: folder.replace(/[\\/]+$/, '') + sep + outName });
      toast(t('export.done', { path: r.out, size: fmtBytes(r.size) }), 'ok', { label: t('fa.show'), fn: () => openInFolder(r.out, true) });
    });
  }

  if (st.list.length && (!S.status || st.loadedHead === S.status.head)) refilter(); else reload();

  return {
    el,
    onStatus: () => {
      if (S.status && S.status.synced_to !== synced) { synced = S.status.synced_to; const n = detailFor; detailFor = null; showDetail(n); }
      if (!S.status || st.loadedHead === -1 || S.status.head === st.loadedHead || loadingMore) return;
      // New changes on top: fetch only those, and leave the reader where they are.
      const from = st.list.length ? st.list[0].change : 0;
      st.loadedHead = S.status.head;
      op('history', { limit: PAGE, ...(st.path ? { path: st.path } : {}) }, { quiet: true }).then((page) => {
        const fresh = page.filter((c) => c.change > from);
        if (fresh.length === page.length && from) { reload(); return; }
        st.list.unshift(...fresh);
        paintList(shown());
      }).catch(() => {});
    },
    destroy: () => { revokeBlobs(blobs); clearTimeout(timer); },
  };
}
