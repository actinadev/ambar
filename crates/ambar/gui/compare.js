// Comparing versions of one file. Pictures and assets with a thumbnail: any two versions, or a version with the file as it is
// here. Everything else: what one change did to the file, because that is what the server can tell.

import { t } from './i18n.js';
import { h, btn, clear, dialog, baseName, isImage, hasThumb, firstLine, fmtRel } from './dom.js';
import { S, op, errorPanel, loading } from './core.js';
import { renderDiff, imageCompare, revokeBlobs } from './preview.js';

/** `f`: {path}; `change`: the version to start from; `hist`: its versions, newest first. */
export async function compareVersions(f, change, hist) {
  const blobs = [];
  const box = h('div', { class: 'stack' });
  let body;
  const oneChange = () => {
    clear(box).append(loading(t('diff.loading')));
    op('diff', { paths: [f.path], change }).then((r) => clear(box).append(h('p', null, t('cmp.change', { change })), renderDiff(r.files[0] || null, f.path, { blobs })))
      .catch((e) => clear(box).append(errorPanel(e)));
  };
  if (isImage(f.path) || hasThumb(f.path)) {
    const opts = [...(f.state && f.state !== 'missing' && f.state !== 'deleted' ? [{ v: 'here', label: t('cmp.here') }] : []),
      ...hist.map((c) => ({ v: String(c.change), label: `#${c.change} · ${c.user} · ${fmtRel(c.time)} · ${firstLine(c.message).slice(0, 40)}` }))];
    const pick = (value) => h('select', { class: 'select', onchange: () => paint() }, opts.map((o) => h('option', { value: o.v, selected: o.v === value }, o.label)));
    const i = hist.findIndex((c) => c.change === change);
    const b = String(change);
    const a = hist[i + 1] ? String(hist[i + 1].change) : opts[0].v;
    const left = pick(a);
    const right = pick(b);
    const side = (sel) => sel.value === 'here' ? { dir: S.dir, path: f.path } : { dir: S.dir, path: f.path, change: +sel.value };
    const name = (sel) => sel.value === 'here' ? t('cmp.here') : '#' + sel.value;
    const paint = () => {
      revokeBlobs(blobs);
      clear(box).append(imageCompare({ old: side(left), new: side(right), oldLabel: name(left), newLabel: name(right) }, blobs, hasThumb(f.path) ? oneChange : undefined));
    };
    paint();
    body = [h('div', { class: 'cmp-picks' }, h('label', { class: 'field' }, h('span', null, t('cmp.left')), left), h('label', { class: 'field' }, h('span', null, t('cmp.right')), right)), box];
  } else {
    oneChange();
    body = [box];
  }
  await dialog({ title: t('cmp.title', { name: baseName(f.path) }), kind: 'info', ic: 'diff', wide: true, cls: 'xwide', build: (close) => ({ body, foot: [btn(t('close'), () => close(), { cls: 'primary' })] }) });
  revokeBlobs(blobs);
}
