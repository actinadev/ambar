// Ctrl+K: find a file, a page or an action by typing a few letters.

import { t, lang } from './i18n.js';
import { h, icon, clear, splitPath, fileIcon } from './dom.js';
import { S, op, hooks } from './core.js';

const fold = (s) => s.toLocaleLowerCase(lang()).normalize('NFD').replace(/[\u0300-\u036f]/g, '').replaceAll('ı', 'i');

/** Every typed word must appear; matches at the start of a word come first. */
function score(text, words) {
  const s = fold(text);
  let n = 0;
  for (const w of words) {
    const i = s.indexOf(w);
    if (i < 0) return -1;
    n += i === 0 ? 3 : /[\s/_.-]/.test(s[i - 1]) ? 2 : 1;
  }
  return n;
}

/** `commands`: [{label, desc, icon, keys, fn, disabled}] */
export function openPalette(commands) {
  if (document.querySelector('dialog[open]')) return;
  const back = document.activeElement;
  let items = [];
  let cur = 0;
  let seq = 0;
  let timer = null;
  const input = h('input', { class: 'pal-input', type: 'text', placeholder: t('pal.ph'), 'aria-label': t('pal.ph'), role: 'combobox', 'aria-expanded': 'true', 'aria-controls': 'pal-list', autocomplete: 'off', spellcheck: 'false' });
  const list = h('div', { class: 'pal-list', id: 'pal-list', role: 'listbox', 'aria-label': t('pal.results') });
  const d = h('dialog', { class: 'palette', 'aria-label': t('pal.title') }, h('div', { class: 'pal-top' }, icon('search'), input, h('kbd', null, 'Esc')), list,
    h('div', { class: 'pal-foot' }, h('span', null, h('kbd', null, '↑'), h('kbd', null, '↓'), ' ', t('pal.move')), h('span', null, h('kbd', null, 'Enter'), ' ', t('pal.run'))));

  const run = (it) => { if (!it || it.disabled) return; d.close(); it.fn(); };

  function paint(files, searching) {
    const words = fold(input.value.trim()).split(/\s+/).filter(Boolean);
    const cmds = commands.map((c) => ({ ...c, s: words.length ? score(c.label + ' ' + (c.keys || ''), words) : 0 })).filter((c) => c.s >= 0).sort((a, b) => b.s - a.s);
    const n = /^#?(\d+)$/.exec(input.value.trim());
    items = [
      ...(n ? [{ label: t('pal.change', { n: n[1] }), icon: 'history', fn: () => hooks.go('/history', { change: n[1] }) }] : []),
      ...cmds.slice(0, words.length ? 6 : 14),
      ...files.map((f) => ({ file: f, label: splitPath(f.path)[1], desc: splitPath(f.path)[0], icon: fileIcon(f.path), fn: () => hooks.go('/files', { file: f.path }) })),
    ];
    cur = Math.min(cur, Math.max(0, items.length - 1));
    clear(list);
    let filesHead = false;
    items.forEach((it, i) => {
      if (it.file && !filesHead) { filesHead = true; list.append(h('div', { class: 'pal-head' }, t('nav.files'))); }
      list.append(h('div', { class: 'pal-item' + (it.disabled ? ' off' : ''), id: 'pal-' + i, role: 'option', 'aria-selected': String(i === cur), 'aria-disabled': it.disabled ? 'true' : null,
        onclick: () => run(it), onmousemove: () => { if (cur !== i) { cur = i; mark(); } } }, icon(it.icon), h('span', { class: 'l' }, it.label), it.desc ? h('span', { class: 'd' }, it.desc) : null, it.hint ? h('kbd', null, it.hint) : null));
    });
    if (searching) list.append(h('div', { class: 'pal-head' }, t('pal.searching')));
    else if (!items.length) list.append(h('div', { class: 'pal-none' }, t('pal.none', { q: input.value.trim() })));
    mark();
  }

  function mark() {
    for (const el of list.querySelectorAll('.pal-item')) el.setAttribute('aria-selected', String(el.id === 'pal-' + cur));
    const el = list.querySelector('#pal-' + cur);
    if (el) el.scrollIntoView({ block: 'nearest' });
    if (el) input.setAttribute('aria-activedescendant', el.id); else input.removeAttribute('aria-activedescendant');
  }

  input.addEventListener('input', () => {
    cur = 0;
    const q = input.value.trim();
    const my = ++seq;
    clearTimeout(timer);
    const ask = q.length >= 2 && S.dir;
    paint([], ask);
    if (!ask) return;
    timer = setTimeout(async () => {
      let files = [];
      try { files = (await op('files', { filter: q, limit: 12 }, { quiet: true })).files; } catch { /* pages and actions still work */ }
      if (my === seq && d.open) paint(files, false);
    }, 140);
  });
  input.addEventListener('keydown', (e) => {
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') { e.preventDefault(); if (items.length) { cur = (cur + (e.key === 'ArrowDown' ? 1 : -1) + items.length) % items.length; mark(); } }
    else if (e.key === 'Enter') { e.preventDefault(); run(items[cur]); }
  });
  d.addEventListener('click', (e) => { if (e.target === d) d.close(); });
  d.addEventListener('close', () => { clearTimeout(timer); d.remove(); if (back && back.isConnected) back.focus({ preventScroll: true }); });
  document.body.append(d);
  d.showModal();
  input.focus();
  paint([], false);
}
