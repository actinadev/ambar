// What a file looks like and what changed in it: text differences, pictures before and after,
// and the thumbnails that the Unreal editor stores inside its files.

import { t } from './i18n.js';
import { h, icon, clear, seg, fmtBytes, fileIcon, isImage, hasThumb } from './dom.js';
import { S } from './core.js';

// ── pictures through the local API ───────────────────────

async function blobUrl(path, params) {
  const q = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) if (v != null && v !== '') q.set(k, String(v));
  const res = await fetch(path + '?' + q, { headers: { 'X-Ambar-Token': S.token }, cache: 'no-store' });
  if (!res.ok) throw new Error('HTTP ' + res.status);
  return URL.createObjectURL(await res.blob());
}

/** A picture of a file: {dir, path, change?}; of an Unreal asset, the thumbnail in it. The caller revokes the address. */
const pictureUrl = (p) => hasThumb(p.path) ? blobUrl('/api/thumb', { dir: p.dir, path: p.path, rev: p.change }) : blobUrl('/api/file', p);

/** Frees pictures. A little later, because one that is still being decoded would report an error. */
export function revokeBlobs(list) {
  const old = list.splice(0);
  if (old.length) setTimeout(() => { for (const u of old) URL.revokeObjectURL(u); }, 2000);
}

// Thumbnails: a few at a time, the newest request first, and the last few hundred kept.
const MAX_THUMBS = 400;
const MAX_IMAGE = 12 * 1024 * 1024;     // bigger pictures are not worth reading for a small tile
const thumbs = new Map();               // key → { url: string | null, waiting: [{el, show}] | null }
const queue = [];
let running = 0;

export function canThumb(f) {
  return f.state !== 'missing' && f.state !== 'deleted' && (hasThumb(f.path) || isImage(f.path) && f.size <= MAX_IMAGE);
}

function pump() {
  while (running < 6 && queue.length) {
    const job = queue.pop();
    const entry = thumbs.get(job.key);
    if (!entry) continue;
    if (!entry.waiting.some((w) => w.el.isConnected)) { thumbs.delete(job.key); continue; }
    running++;
    blobUrl('/api/thumb', { dir: job.dir, path: job.path })
      .catch(() => null)
      .then((url) => {
        running--;
        const e = thumbs.get(job.key);
        if (e) {
          e.url = url;
          for (const w of e.waiting) w.show(url);
          e.waiting = null;
        } else if (url) URL.revokeObjectURL(url);
        if (thumbs.size > MAX_THUMBS) {
          for (const [k, v] of thumbs) {
            if (v.waiting) continue;
            if (v.url) URL.revokeObjectURL(v.url);
            thumbs.delete(k);
            if (thumbs.size <= MAX_THUMBS * 0.8) break;
          }
        }
        pump();
      });
  }
}

/** An element showing the file's thumbnail, or the icon of its type when it has none. */
export function thumbEl(f, cls = '') {
  const el = h('span', { class: 'thumb ' + cls }, icon(fileIcon(f.path), 'ic-xl'));
  if (!canThumb(f)) return el;
  const key = [S.dir, f.path, f.have_rev, f.size].join('|');
  const show = (url) => { if (url) clear(el).append(h('img', { src: url, alt: '', draggable: 'false' })); };
  const e = thumbs.get(key);
  if (e && !e.waiting) show(e.url);
  else if (e) e.waiting.push({ el, show });
  else {
    thumbs.set(key, { url: null, waiting: [{ el, show }] });
    queue.push({ key, dir: S.dir, path: f.path });
    // The element is attached right after this call; look once it is.
    queueMicrotask(() => requestAnimationFrame(pump));
  }
  return el;
}

// ── text ─────────────────────────────────────────────────

const MAX_DIFF_LINES = 4000;

function renderText(text) {
  const lines = text.split('\n');
  if (lines.length && lines[lines.length - 1] === '') lines.pop();
  const inner = h('div', { class: 'diff-in' });
  let o = 0, n = 0, inHunk = false, plus = 0, minus = 0;
  const row = (cls, a, b, sg, txt) => inner.append(h('div', { class: 'ln ' + cls },
    h('span', { class: 'no' }, a), h('span', { class: 'no' }, b), h('span', { class: 'sg' }, sg), h('span', { class: 'tx' }, txt)));
  const max = Math.min(lines.length, MAX_DIFF_LINES);
  for (let i = 0; i < max; i++) {
    const l = lines[i];
    if (l.startsWith('@@')) {
      const m = /^@@ -(\d+)(?:,\d+)? \+(\d+)/.exec(l);
      if (m) { o = +m[1]; n = +m[2]; }
      inHunk = true;
      row('hunk', '', '', '', m ? t('diff.hunk', { line: m[2] }) : l);
    } else if (!inHunk) {
      continue;                         // the ---/+++ header says nothing the panel does not
    } else if (l.startsWith('\\')) {
      row('meta', '', '', '', l);
    } else if (l[0] === '+') {
      plus++;
      row('add', '', String(n++), '+', l.slice(1));
    } else if (l[0] === '-') {
      minus++;
      row('del', String(o++), '', '−', l.slice(1));
    } else {
      row('ctx', String(o++), String(n++), '', l.slice(1));
    }
  }
  const box = h('div', { class: 'diff', tabindex: '0', role: 'region', 'aria-label': t('diff.label') }, inner);
  if (lines.length > max) box.append(h('div', { class: 'diff-more' }, t('diff.more', { n: lines.length - max })));
  return h('div', { class: 'stack' },
    h('div', { class: 'diff-sum' }, h('span', { class: 'plus' }, t('diff.plus', { n: plus })), h('span', { class: 'minus' }, t('diff.minus', { n: minus }))), box);
}

// ── pictures, before and after ───────────────────────────

/**
 * `img`: { old: {dir,path,change?}|null, new: …|null, oldLabel?, newLabel? }
 * `onNone` runs when there is no picture at all, as in assets the editor saved without a thumbnail.
 */
export function imageCompare(img, blobs, onNone) {
  const failed = t(hasThumb((img.new || img.old || { path: '' }).path) ? 'img.nothumb' : 'img.failed');
  const box = h('div', { class: 'stack' });
  const urls = { old: undefined, new: undefined };
  const labels = { old: img.oldLabel || t('img.old'), new: img.newLabel || t('img.new') };
  let mode = 'side';
  const view = h('div');
  const pic = (which) => urls[which] ? h('img', { src: urls[which], alt: labels[which], draggable: 'false' }) : null;
  const paint = () => {
    clear(view);
    if (mode === 'slide' && urls.old && urls.new) {
      const top = h('div', { class: 'slide-top' }, pic('new'));
      const line = h('i', { class: 'slide-line' });
      const range = h('input', { type: 'range', min: '0', max: '100', value: '50', 'aria-label': t('img.slider') });
      const set = () => { top.style.clipPath = `inset(0 0 0 ${range.value}%)`; line.style.left = range.value + '%'; };
      range.addEventListener('input', set);
      set();
      view.append(h('div', { class: 'imgbox slide' }, h('div', { class: 'slide-in' }, pic('old'), top, line), range),
        h('div', { class: 'slide-lab' }, h('span', null, '← ' + labels.old), h('span', null, labels.new + ' →')));
      return;
    }
    const fig = (which) => h('figure', null, h('div', { class: 'imgbox' },
      urls[which] === undefined ? h('span', { class: 'spinner' }) : pic(which) || h('span', { class: 'muted' }, img[which] ? failed : which === 'old' ? t('img.none.old') : t('img.none.new'))),
    h('figcaption', null, labels[which]));
    view.append(h('div', { class: 'imgdiff' }, fig('old'), fig('new')));
  };
  for (const which of ['old', 'new']) {
    if (!img[which]) { urls[which] = null; continue; }
    pictureUrl(img[which]).then((u) => { blobs.push(u); urls[which] = u; }).catch(() => { urls[which] = null; }).then(() => {
      if (urls.old === null && urls.new === null && onNone) onNone(box); else paint();
    });
  }
  if (img.old && img.new) box.append(seg([['side', t('img.side'), 'columns'], ['slide', t('img.slide'), 'slide']], mode, (v) => { mode = v; paint(); }, t('img.mode')));
  box.append(view);
  paint();
  return box;
}

function sizeChange(a, b) {
  if (!a || !b) return null;
  if (a === b) return t('size.same');
  return b > a ? t('size.grew', { by: fmtBytes(b - a) }) : t('size.shrank', { by: fmtBytes(a - b) });
}

/** Two sizes and what changed between them. */
export function sizePanel(oldSize, newSize) {
  return h('div', { class: 'sizes' },
    h('div', null, h('span', null, t('img.old')), h('strong', null, oldSize ? fmtBytes(oldSize) : '–')),
    icon('moved'),
    h('div', null, h('span', null, t('img.new')), h('strong', null, newSize ? fmtBytes(newSize) : '–')),
    h('span', { class: 'muted' }, sizeChange(oldSize, newSize)));
}

/**
 * One file's difference. `df`: DiffFile or null. `img`: see imageCompare, for pictures.
 * `file`: the FileInfo of a file in the working copy, for its thumbnail. `sizes: false` leaves the sizes out.
 */
export function renderDiff(df, path, { img, file, blobs, sizes = true }) {
  if (isImage(path) && img) {
    return h('div', { class: 'stack' }, imageCompare(img, blobs), df && sizes ? sizePanel(df.old_size, df.new_size) : null);
  }
  if (!df) return h('div', { class: 'binsum' }, icon('info'), t('diff.none'));
  if (df.binary) {
    return h('div', { class: 'stack' },
      img && hasThumb(path) && (img.old || img.new) ? imageCompare(img, blobs, (box) => box.remove()) : file && canThumb(file) ? thumbEl(file, 'big') : null,
      sizes ? sizePanel(df.old_size, df.new_size) : null,
      h('div', { class: 'binsum' }, icon('info'), t('diff.binary')));
  }
  if (!df.text) {
    return h('div', { class: 'binsum' }, icon('info'), Math.max(df.old_size, df.new_size) > 4 * 1024 * 1024 ? t('diff.too_big') : t('diff.none'));
  }
  return renderText(df.text);
}

