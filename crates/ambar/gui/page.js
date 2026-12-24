// The frame every page shares: title, one plain sentence, the "?" button with its help panel.

import { t, has } from './i18n.js';
import { h, icon, ibtn, rich, clear } from './dom.js';

/** `name` is the page: its texts are nav.<name>, lead.<name> and help.<name>.N */
export function pageHead(name, ...right) {
  return h('header', { class: 'page-head' },
    h('div', { class: 'grow' },
      h('div', { class: 'row' }, h('h1', { id: 'vh' }, t('nav.' + name)), ibtn('help', t('help.open'), () => toggleHelp(name), { cls: 'sm help-btn' })),
      h('p', { class: 'lead' }, rich('lead.' + name))),
    right.length ? h('div', { class: 'row wrap page-acts' }, right) : null);
}

export function view(name, cls, ...kids) {
  return h('section', { class: 'view ' + cls, 'aria-labelledby': 'vh', dataset: { page: name } }, kids);
}

// ── help panel ───────────────────────────────────────────

let panel = null;

export function closeHelp() {
  if (!panel) return;
  const p = panel;
  panel = null;
  p.el.remove();
  if (p.back && p.back.isConnected) p.back.focus({ preventScroll: true });
}

export function toggleHelp(name) {
  if (panel) { const same = panel.name === name; closeHelp(); if (same) return; }
  const items = [];
  for (let i = 1; has(`help.${name}.${i}`); i++) items.push(h('li', null, rich(`help.${name}.${i}`)));
  const terms = t('help.' + name + '.terms').split(' ').filter((x) => has('term.' + x));
  const el = h('aside', { class: 'help-panel', 'aria-label': t('help.title'), tabindex: '-1' },
    h('div', { class: 'row' }, icon('help'), h('h2', { class: 'grow' }, t('nav.' + name)), ibtn('x', t('close'), closeHelp)),
    h('ol', null, items),
    has('help.' + name + '.p4') ? h('p', { class: 'p4' }, h('strong', null, t('help.p4')), ' ', t('help.' + name + '.p4')) : null,
    terms.length ? h('h3', null, t('help.terms')) : null,
    terms.length ? h('dl', null, terms.map((x) => [h('dt', null, t('term.' + x + '.w')), h('dd', null, t('term.' + x))])) : null);
  el.addEventListener('keydown', (e) => { if (e.key === 'Escape') { e.stopPropagation(); closeHelp(); } });
  panel = { name, el, back: document.activeElement };
  document.body.append(el);
  el.focus();
}

/** A panel with a title line; the building block of Home, Team, Server and Settings. */
export function panelBox(title, ic, { right, sub, cls = '' } = {}, ...kids) {
  const body = h('div', { class: 'panel-body' }, kids);
  const el = h('section', { class: 'panel ' + cls },
    h('div', { class: 'panel-head' }, icon(ic), h('h2', null, title), h('div', { class: 'grow' }), right),
    sub ? h('p', { class: 'panel-sub' }, sub) : null, body);
  el.body = body;
  el.set = (...nodes) => clear(body).append(...nodes.flat(Infinity).filter(Boolean));
  return el;
}
