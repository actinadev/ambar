// DOM helpers. Data from the server (paths, messages, names) is untrusted: it only ever reaches the
// page through textContent / attributes set here, never through innerHTML.

import { t, lang, template, fill } from './i18n.js';
import { getPref, setPref } from './prefs.js';

const SVGNS = 'http://www.w3.org/2000/svg';
const PROPS = new Set(['value', 'checked', 'disabled', 'hidden', 'indeterminate', 'selected', 'readOnly', 'required', 'multiple']);

export function h(tag, props, ...kids) {
  const el = document.createElement(tag);
  if (props) {
    for (const [k, v] of Object.entries(props)) {
      if (v == null || v === false && !PROPS.has(k)) continue;
      if (k === 'class') el.className = v;
      else if (k === 'text') el.textContent = v;
      else if (k === 'dataset') Object.assign(el.dataset, v);
      else if (k.startsWith('on') && typeof v === 'function') el.addEventListener(k.slice(2), v);
      else if (PROPS.has(k)) el[k] = v;
      else el.setAttribute(k, v === true ? '' : String(v));
    }
  }
  append(el, kids);
  return el;
}

export function append(el, kids) {
  for (const k of kids.flat(Infinity)) {
    if (k == null || k === false || k === '') continue;
    el.append(k instanceof Node ? k : document.createTextNode(String(k)));
  }
  return el;
}

export function clear(el) {
  while (el.firstChild) el.firstChild.remove();
  return el;
}

export function icon(name, cls = '') {
  const svg = document.createElementNS(SVGNS, 'svg');
  svg.setAttribute('class', 'ic ' + cls);
  svg.setAttribute('aria-hidden', 'true');
  svg.setAttribute('focusable', 'false');
  const use = document.createElementNS(SVGNS, 'use');
  use.setAttribute('href', '#i-' + name);
  svg.append(use);
  return svg;
}

/** A button with an icon and a visible label. */
export function btn(label, onclick, { icon: ic, cls = '', title, disabled, type = 'button', id } = {}) {
  return h('button', { type, class: 'btn ' + cls, onclick, title, disabled: !!disabled, id }, ic ? icon(ic) : null, label);
}

/** An icon-only button; the label is still there for screen readers and as a tooltip. */
export function ibtn(ic, label, onclick, { cls = '', disabled, dataset, pressed } = {}) {
  return h('button', { type: 'button', class: 'btn icon ghost ' + cls, onclick, 'data-tip': label, 'aria-label': label, disabled: !!disabled, dataset,
    'aria-pressed': pressed == null ? null : String(!!pressed) }, icon(ic));
}

export function chip(text, kind = '', ic = null, title = null) {
  return h('span', { class: 'chip ' + kind, 'data-tip': title, tabindex: title ? '0' : null }, ic ? icon(ic) : null, text);
}

export function aiBadge(agent) {
  if (!agent) return null;
  return h('span', { class: 'chip ai', 'data-tip': t('ai.title', { agent }) }, icon('bot'), t('ai.badge'));
}

/** A round initial for a person; the colour depends on the name only. */
export function avatar(name, cls = '') {
  let n = 0;
  for (const c of String(name)) n = (n * 31 + c.codePointAt(0)) >>> 0;
  return h('span', { class: `avatar a${n % 6} ${cls}`, 'aria-hidden': 'true' }, [...String(name).trim()][0]?.toLocaleUpperCase(lang()) || '?');
}

/** A word with a dotted underline and a one-line explanation (`term.<id>`) on hover and focus. */
export function term(id, word) {
  return h('span', { class: 'term', tabindex: '0', 'data-tip': t('term.' + id) }, word || t('term.' + id + '.w'));
}

/** Like t(), as nodes: [[id:word]] becomes an explained term, **word** bold. Values stay plain text. */
export function rich(key, vars) {
  return template(key, vars).split(/(\[\[\w+:[^\]]+\]\]|\*\*[^*]+\*\*)/).filter(Boolean).map((part) => {
    const m = /^\[\[(\w+):([^\]]+)\]\]$/.exec(part);
    if (m) return term(m[1], fill(m[2], vars));
    if (part.startsWith('**') && part.endsWith('**') && part.length > 4) return h('strong', null, fill(part.slice(2, -2), vars));
    return document.createTextNode(fill(part, vars));
  });
}

export function seg(items, current, set, label) {
  const box = h('div', { class: 'seg', role: 'group', 'aria-label': label });
  for (const [v, text, ic] of items) {
    box.append(h('button', {
      type: 'button', 'aria-pressed': String(v === current), dataset: { v },
      onclick: () => {
        for (const b of box.children) b.setAttribute('aria-pressed', String(b.dataset.v === String(v)));
        set(v);
      },
    }, ic ? icon(ic) : null, text));
  }
  return box;
}

// ── formatting ───────────────────────────────────────────

export function fmtNum(n) {
  return new Intl.NumberFormat(lang()).format(n);
}

export function fmtBytes(n) {
  if (!Number.isFinite(n)) return '–';
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let i = 0;
  while (n >= 1024 && i < units.length - 1) { n /= 1024; i++; }
  const s = new Intl.NumberFormat(lang(), { maximumFractionDigits: i === 0 ? 0 : n < 10 ? 1 : 0 }).format(n);
  return s + ' ' + units[i];
}

export function fmtRel(ts) {
  if (!ts) return '–';
  const d = ts - Date.now() / 1000;
  const a = Math.abs(d);
  const rtf = new Intl.RelativeTimeFormat(lang(), { numeric: 'auto' });
  if (a < 45) return t('time.now');
  if (a < 3600) return rtf.format(Math.round(d / 60), 'minute');
  if (a < 86400) return rtf.format(Math.round(d / 3600), 'hour');
  if (a < 86400 * 30) return rtf.format(Math.round(d / 86400), 'day');
  if (a < 86400 * 365) return rtf.format(Math.round(d / (86400 * 30)), 'month');
  return rtf.format(Math.round(d / (86400 * 365)), 'year');
}

export function fmtTime(ts) {
  if (!ts) return '';
  return new Date(ts * 1000).toLocaleString(lang(), { dateStyle: 'medium', timeStyle: 'short' });
}

export function fmtClock(ts) {
  return new Date(ts * 1000).toLocaleTimeString(lang(), { hour: '2-digit', minute: '2-digit' });
}

/** "Bugün", "Dün", or the date with its weekday. */
export function fmtDay(ts) {
  const d = new Date(ts * 1000);
  const day = (x) => new Date(x.getFullYear(), x.getMonth(), x.getDate()).getTime();
  const diff = Math.round((day(new Date()) - day(d)) / 86400000);
  if (diff === 0) return t('day.today');
  if (diff === 1) return t('day.yesterday');
  return d.toLocaleDateString(lang(), { weekday: 'long', day: 'numeric', month: 'long', year: d.getFullYear() === new Date().getFullYear() ? undefined : 'numeric' });
}

export function timeEl(ts) {
  if (!ts) return h('span', null, '–');
  return h('time', { datetime: new Date(ts * 1000).toISOString(), title: fmtTime(ts) }, fmtRel(ts));
}

export function firstLine(s) {
  return (s || '').split('\n')[0];
}

export function splitPath(p) {
  const i = p.lastIndexOf('/');
  return i < 0 ? ['', p] : [p.slice(0, i + 1), p.slice(i + 1)];
}

export const baseName = (p) => splitPath(p)[1];

export function ext(p) {
  const n = baseName(p);
  const i = n.lastIndexOf('.');
  return i <= 0 ? '' : n.slice(i + 1).toLowerCase();
}

const IMAGE_EXT = new Set(['png', 'jpg', 'jpeg', 'gif', 'webp', 'bmp', 'avif', 'ico']);
export const isImage = (p) => IMAGE_EXT.has(ext(p));
/** Files the Unreal editor stores a small picture in. */
export const hasThumb = (p) => ['uasset', 'umap'].includes(ext(p));

const KIND_ICON = {
  uasset: 'cube', umap: 'map', unity: 'map', tscn: 'map', scn: 'map', prefab: 'cube', res: 'cube', tres: 'cube', fbx: 'cube', obj: 'cube', blend: 'cube', gltf: 'cube', glb: 'cube',
  wav: 'sound', ogg: 'sound', mp3: 'sound', flac: 'sound', mp4: 'film', mov: 'film', psd: 'image', tga: 'image', exr: 'image', kra: 'image', spp: 'image', tif: 'image', hdr: 'image',
  cpp: 'code', h: 'code', cs: 'code', gd: 'code', js: 'code', py: 'code', ini: 'code', json: 'code', xml: 'code', hlsl: 'code', usf: 'code',
};
export function fileIcon(p) {
  return isImage(p) ? 'image' : KIND_ICON[ext(p)] || 'file';
}

// ── clipboard ────────────────────────────────────────────

export async function copyText(text) {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    const ta = h('textarea', { class: 'sr', readonly: true }, text);
    (document.querySelector('dialog[open]') || document.body).append(ta);
    ta.select();
    let ok = false;
    try { ok = document.execCommand('copy'); } catch { ok = false; }
    ta.remove();
    return ok;
  }
}

export async function copyWithToast(text) {
  const ok = await copyText(text);
  toast(ok ? t('copied') : t('copy.failed'), ok ? 'ok' : 'bad');
}

export function copyBtn(text, { label, small = true, cls = '' } = {}) {
  return btn(label || t('copy'), () => copyWithToast(text), { icon: 'copy', cls: (small ? 'sm ' : '') + cls });
}

// ── toasts ───────────────────────────────────────────────

export function toast(text, kind = 'ok', action = null, ms = 6000) {
  const box = document.getElementById('toasts');
  const ic = kind === 'bad' ? 'alert' : kind === 'info' ? 'info' : 'check';
  const el = h('div', { class: 'toast ' + kind }, icon(ic), h('span', { class: 't' }, text),
    action ? btn(action.label, () => { el.remove(); action.fn(); }, { cls: 'sm' }) : null,
    h('button', { type: 'button', class: 'btn icon sm ghost', 'aria-label': t('close'), onclick: () => el.remove() }, icon('x')));
  // Never a wall of them: the same words once, and the three newest.
  for (const old of [...box.children]) if (old.querySelector('.t').textContent === text) old.remove();
  box.append(el);
  while (box.children.length > 3) box.firstChild.remove();
  setTimeout(() => el.remove(), action ? ms * 1.6 : ms);
}

// ── tooltips ([data-tip]) ────────────────────────────────

let tipEl = null;
let tipFor = null;
let tipTimer = null;

function showTip(target) {
  hideTip();
  if (!target.isConnected) return;
  tipFor = target;
  tipEl = h('div', { class: 'tip', role: 'tooltip', id: 'tip' }, target.dataset.tip);
  (target.closest('dialog') || document.body).append(tipEl);
  target.setAttribute('aria-describedby', 'tip');
  const r = target.getBoundingClientRect();
  const w = tipEl.offsetWidth;
  const hgt = tipEl.offsetHeight;
  const x = Math.max(8, Math.min(window.innerWidth - w - 8, r.left + r.width / 2 - w / 2));
  const below = r.bottom + 6 + hgt < window.innerHeight;
  tipEl.style.left = x + 'px';
  tipEl.style.top = (below ? r.bottom + 6 : Math.max(4, r.top - hgt - 6)) + 'px';
}

function hideTip() {
  clearTimeout(tipTimer);
  if (tipFor) tipFor.removeAttribute('aria-describedby');
  if (tipEl) tipEl.remove();
  tipEl = null;
  tipFor = null;
}

export function initTips() {
  const find = (e) => e.target instanceof Element ? e.target.closest('[data-tip]') : null;
  document.addEventListener('mouseover', (e) => {
    const el = find(e);
    if (el === tipFor) return;
    hideTip();
    if (el) tipTimer = setTimeout(() => showTip(el), el.classList.contains('term') ? 120 : 450);
  });
  document.addEventListener('focusin', (e) => {
    const el = find(e);
    if (el && el.matches(':focus-visible')) showTip(el); else hideTip();
  });
  for (const ev of ['focusout', 'pointerdown', 'scroll', 'wheel']) document.addEventListener(ev, hideTip, { capture: true, passive: true });
  document.addEventListener('keydown', (e) => { if (e.key === 'Escape') hideTip(); });
}

// ── menus ────────────────────────────────────────────────

let openMenu = null;

export function closeMenu() {
  if (openMenu) openMenu.close();
}

/**
 * A popup menu. `at`: an element, or {x, y}. Items: {label, icon, desc, fn, danger, disabled, checked, meta},
 * {head: text}, {sep: true} or a node. Falsy items are skipped.
 */
export function menu(at, items, { cls = '', label } = {}) {
  const toggled = openMenu && openMenu.at === at;
  closeMenu();
  if (toggled) return;
  const back = document.activeElement;
  const box = h('div', { class: 'menu ' + cls, role: 'menu', 'aria-label': label, tabindex: '-1' });
  let last = 'sep';
  for (const it of items) {
    if (!it) continue;
    if (it instanceof Node) { box.append(it); last = 'node'; continue; }
    if (it.sep) { if (last !== 'sep') box.append(h('div', { class: 'menu-sep', role: 'separator' })); last = 'sep'; continue; }
    if (it.head) { box.append(h('div', { class: 'menu-head' }, it.head)); last = 'head'; continue; }
    last = 'item';
    box.append(h('button', {
      type: 'button', role: it.checked == null ? 'menuitem' : 'menuitemradio', 'aria-checked': it.checked == null ? null : String(!!it.checked),
      class: 'menu-item' + (it.danger ? ' danger' : ''), disabled: !!it.disabled, tabindex: '-1',
      onclick: () => { close(true); it.fn(); },
    }, it.avatar || icon(it.checked ? 'check' : it.icon || 'none'), h('span', { class: 'b' }, h('span', { class: 'l' }, it.label), it.desc ? h('span', { class: 'd' }, it.desc) : null),
    it.meta ? h('span', { class: 'm' }, it.meta) : null));
  }
  if (box.lastElementChild?.classList.contains('menu-sep')) box.lastElementChild.remove();
  const outside = (e) => { if (!box.contains(e.target) && !(at instanceof Element && at.contains(e.target))) close(false); };
  const close = (refocus) => {
    if (openMenu !== self) return;
    openMenu = null;
    box.remove();
    document.removeEventListener('pointerdown', outside, true);
    window.removeEventListener('resize', shut);
    if (at instanceof Element) at.setAttribute('aria-expanded', 'false');
    if (refocus && back && back.isConnected) back.focus({ preventScroll: true });
  };
  const shut = () => close(false);
  const self = { at, close: () => close(false) };
  openMenu = self;
  box.addEventListener('keydown', (e) => {
    const list = [...box.querySelectorAll('.menu-item:not(:disabled)')];
    const i = list.indexOf(document.activeElement);
    const to = { ArrowDown: i + 1, ArrowUp: i < 0 ? list.length - 1 : i - 1, Home: 0, End: list.length - 1 }[e.key];
    if (to != null && list.length) { e.preventDefault(); list[(to + list.length) % list.length].focus(); }
    else if (e.key === 'Escape' || e.key === 'Tab') { e.preventDefault(); e.stopPropagation(); close(true); }
  });
  (at instanceof Element && at.closest('dialog') || document.body).append(box);
  const r = at instanceof Element ? at.getBoundingClientRect() : { left: at.x, right: at.x, top: at.y, bottom: at.y, width: 0 };
  if (at instanceof Element) { at.setAttribute('aria-expanded', 'true'); if (r.width > 180) box.style.minWidth = r.width + 'px'; }
  const w = box.offsetWidth;
  const hgt = box.offsetHeight;
  const x = r.left + w > window.innerWidth - 8 ? Math.max(8, r.right - w) : r.left;
  const y = r.bottom + 4 + hgt > window.innerHeight - 8 ? Math.max(8, Math.min(r.top - hgt - 4, window.innerHeight - hgt - 8)) : r.bottom + 4;
  box.style.left = x + 'px';
  box.style.top = y + 'px';
  document.addEventListener('pointerdown', outside, true);
  window.addEventListener('resize', shut);
  (box.querySelector('.menu-item[aria-checked="true"]') || box.querySelector('.menu-item:not(:disabled)') || box).focus({ preventScroll: true });
}

// ── dialogs ──────────────────────────────────────────────

let dlgSeq = 0;

/**
 * Opens a modal <dialog>. `build(close)` returns { body: [nodes], foot: [nodes], form: submit handler }.
 * Resolves with the value passed to close(); Escape resolves with undefined.
 */
export function dialog({ title, kind = 'info', ic, wide = false, cls = '', build }) {
  closeMenu();
  return new Promise((resolve) => {
    const id = 'dlg-t-' + (++dlgSeq);
    const back = document.activeElement;
    const d = h('dialog', { class: 'dlg ' + cls + (wide ? ' wide' : ''), 'aria-labelledby': id });
    let value;
    const close = (v) => { value = v; d.close(); };
    const parts = build(close);
    const inner = [
      h('div', { class: 'dlg-head ' + kind }, icon(ic || ({ danger: 'alert', warn: 'alert', ok: 'check', info: 'info' }[kind] || 'info')), h('h2', { id }, title),
        h('button', { type: 'button', class: 'btn icon ghost', 'aria-label': t('close'), onclick: () => close() }, icon('x'))),
      h('div', { class: 'dlg-body' }, parts.body),
      parts.foot ? h('div', { class: 'dlg-foot' }, parts.foot) : null,
    ];
    append(d, [parts.form
      ? h('form', { class: 'dlg-in', novalidate: true, onsubmit: (e) => { e.preventDefault(); parts.form(); } }, inner)
      : h('div', { class: 'dlg-in' }, inner)]);
    d.addEventListener('close', () => {
      d.remove();
      if (back && back.isConnected && !document.querySelector('dialog[open]')) back.focus({ preventScroll: true });
      resolve(value);
    });
    document.body.append(d);
    d.showModal();
    const f = d.querySelector('[autofocus]') || d.querySelector('.dlg-foot .primary');
    if (f) f.focus();
  });
}

/**
 * Asks before something happens. `lines`: what will happen, in plain words (text or nodes).
 * `trash`: says that the old bytes go to the trash (and how to get them back).
 */
export async function confirmDialog({ title, lines = [], paths = [], confirm, danger = false, trash = false, extra = null, ic }) {
  const r = await dialog({
    title, kind: danger ? 'danger' : 'info', ic,
    build: (close) => ({
      body: [
        ...lines.filter(Boolean).map((l) => h('p', null, l)),
        paths.length ? pathList(paths.map((p) => typeof p === 'string' ? { path: p } : p)) : null,
        extra,
        trash ? h('div', { class: 'undo-note' }, icon('trash'), h('span', null, h('strong', null, t('confirm.undo')), ' ', t('confirm.trash'))) : null,
      ],
      foot: [
        h('button', { type: 'button', class: 'btn', onclick: () => close(false), autofocus: danger }, t('cancel')),
        h('button', { type: 'button', class: 'btn ' + (danger ? 'danger solid' : 'primary'), onclick: () => close(true), autofocus: !danger }, confirm || t('ok')),
      ],
    }),
  });
  return r === true;
}

export function pathList(items, max = 200) {
  const ul = h('ul', { class: 'plist' });
  for (const it of items.slice(0, max)) {
    ul.append(h('li', null, h('span', { class: 'p' }, it.path), it.msg ? h('span', { class: 'm' }, it.msg) : null));
  }
  if (items.length > max) ul.append(h('li', null, h('span', { class: 'm' }, t('more.n', { n: items.length - max }))));
  return ul;
}

/** Info dialog with optional groups of paths: [{label, items:[{path,msg}]}]. */
export function reportDialog({ title, kind = 'warn', lines = [], groups = [] }) {
  return dialog({
    title, kind,
    build: (close) => ({
      body: [
        ...lines.filter(Boolean).map((l) => h('p', null, l)),
        ...groups.filter((g) => g.items.length).map((g) => h('div', { class: 'stack' }, h('div', { class: 'field-label' }, g.label), pathList(g.items))),
      ],
      foot: [h('button', { type: 'button', class: 'btn primary', autofocus: true, onclick: () => close() }, t('ok'))],
    }),
  });
}

// ── form fields ──────────────────────────────────────────

let fieldSeq = 0;

/** A label tied to a control, with help below it and room for an error (`el.setError(text)`). */
export function field(label, control, help) {
  const id = 'fld' + (++fieldSeq);
  const input = control.matches('input, textarea, select') ? control : control.querySelector('input, textarea, select');
  input.id = id;
  const err = h('span', { class: 'field-err', role: 'alert', id: id + '-e' });
  const el = h('div', { class: 'field' }, h('label', { for: id }, label), control, err, help ? h('span', { class: 'help', id: id + '-h' }, help) : null);
  input.setAttribute('aria-describedby', id + '-e' + (help ? ' ' + id + '-h' : ''));
  el.input = input;
  el.setError = (text) => {
    clear(err);
    if (text) append(err, [icon('alert'), text]);
    if (text) input.setAttribute('aria-invalid', 'true'); else input.removeAttribute('aria-invalid');
    if (text) input.focus();
  };
  input.addEventListener('input', () => { if (err.firstChild) el.setError(null); });
  return el;
}

export function textField(label, value, { ph, help, mono, max = 64, autocomplete = 'off', autofocus, oninput } = {}) {
  const input = h('input', { class: 'input' + (mono ? ' mono' : ''), value: value || '', maxlength: String(max), autocomplete, placeholder: ph, spellcheck: 'false', autofocus });
  if (oninput) input.addEventListener('input', () => oninput(input.value));
  return field(label, input, help);
}

export function checkbox(label, checked, onchange, help) {
  const input = h('input', { type: 'checkbox', checked, onchange: onchange ? (e) => onchange(e.target.checked, e.target) : null });
  const el = h('label', { class: 'check-row' }, input, h('span', { class: 'b' }, h('span', null, label), help ? h('span', { class: 'help' }, help) : null));
  el.input = input;
  return el;
}

// ── splitter ─────────────────────────────────────────────

/**
 * A draggable divider that sets a CSS length on `box`. `side`: which side the sized panel is on.
 * Works with the arrow keys; the size is remembered.
 */
export function splitter(box, { key, side = 'left', min = 140, max = 640, def, label }) {
  const name = '--' + key;
  let size = getPref('split.' + key, def);
  const apply = (v, save) => {
    size = Math.round(Math.max(min, Math.min(max, v)));
    box.style.setProperty(name, size + 'px');
    el.setAttribute('aria-valuenow', String(size));
    if (save) setPref('split.' + key, size);
  };
  const el = h('div', { class: 'splitter', role: 'separator', 'aria-orientation': 'vertical', tabindex: '0', 'aria-label': label || t('split.label'), 'aria-valuemin': String(min), 'aria-valuemax': String(max) });
  el.addEventListener('pointerdown', (e) => {
    e.preventDefault();
    const x0 = e.clientX;
    const s0 = size;
    el.setPointerCapture(e.pointerId);
    el.classList.add('drag');
    const move = (ev) => apply(s0 + (side === 'left' ? ev.clientX - x0 : x0 - ev.clientX));
    const up = () => { el.removeEventListener('pointermove', move); el.classList.remove('drag'); apply(size, true); };
    el.addEventListener('pointermove', move);
    el.addEventListener('pointerup', up, { once: true });
    el.addEventListener('pointercancel', up, { once: true });
  });
  el.addEventListener('dblclick', () => apply(def, true));
  el.addEventListener('keydown', (e) => {
    const d = { ArrowLeft: -16, ArrowRight: 16 }[e.key];
    if (!d) return;
    e.preventDefault();
    apply(size + (side === 'left' ? d : -d), true);
  });
  apply(size);
  return el;
}

// ── virtual lists ────────────────────────────────────────

/**
 * Renders only the visible rows of a long list. `render(row, index)` returns an element; rows are
 * absolutely positioned. Focus inside the list survives repaints (by row key + data-f role).
 */
export class VList {
  constructor({ rowHeight = 34, render, key, label }) {
    this.rh = rowHeight;
    this.render = render;
    this.key = key;
    this.rows = [];
    this.el = h('div', { class: 'vlist', role: 'list', 'aria-label': label, tabindex: '-1' });
    this.inner = h('div', { class: 'vlist-inner' });
    this.el.append(this.inner);
    this.range = null;
    this.el.addEventListener('scroll', () => this.paint());
    this.ro = new ResizeObserver(() => this.paint(true));
    this.ro.observe(this.el);
    this.el.addEventListener('keydown', (e) => this.onKey(e));
  }

  setRows(rows) {
    this.rows = rows;
    this.inner.style.height = rows.length * this.rh + 'px';
    this.paint(true);
  }

  paint(force = false) {
    const top = this.el.scrollTop;
    const hgt = this.el.clientHeight || 600;
    const a = Math.max(0, Math.floor(top / this.rh) - 6);
    const b = Math.min(this.rows.length, Math.ceil((top + hgt) / this.rh) + 6);
    if (!force && this.range && this.range[0] === a && this.range[1] === b) return;
    this.range = [a, b];
    let fkey = null, frole = null;
    const act = document.activeElement;
    if (act && this.inner.contains(act)) {
      const r = act.closest('[data-key]');
      fkey = r && r.dataset.key;
      frole = act.dataset.f || null;
    }
    const frag = document.createDocumentFragment();
    for (let i = a; i < b; i++) {
      const el = this.render(this.rows[i], i);
      el.classList.add('vrow');
      el.style.top = i * this.rh + 'px';
      el.style.height = this.rh + 'px';
      el.dataset.key = this.key(this.rows[i]);
      el.setAttribute('role', 'listitem');
      el.setAttribute('aria-posinset', String(i + 1));
      el.setAttribute('aria-setsize', String(this.rows.length));
      frag.append(el);
    }
    clear(this.inner).append(frag);
    if (fkey != null) this.focusKey(fkey, frole, false);
  }

  indexOfKey(k) {
    return this.rows.findIndex((r) => this.key(r) === k);
  }

  focusKey(k, role, scroll = true) {
    if (scroll) this.scrollTo(this.indexOfKey(k));
    const row = [...this.inner.children].find((c) => c.dataset.key === k);
    if (!row) return;
    const el = (role && row.querySelector(`[data-f="${role}"]`)) || row.querySelector('[data-f]');
    if (el) el.focus({ preventScroll: true });
  }

  scrollTo(i) {
    if (i < 0) return;
    const y = i * this.rh;
    if (y < this.el.scrollTop) this.el.scrollTop = y;
    else if (y + this.rh > this.el.scrollTop + this.el.clientHeight) this.el.scrollTop = y + this.rh - this.el.clientHeight;
    this.paint();
  }

  onKey(e) {
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
    const act = document.activeElement;
    if (!act || !this.inner.contains(act) || act.tagName === 'INPUT' && act.type === 'text') return;
    const row = act.closest('[data-key]');
    if (!row) return;
    let i = this.indexOfKey(row.dataset.key);
    const role = act.dataset.f;
    const step = e.key === 'ArrowDown' ? 1 : -1;
    for (i += step; i >= 0 && i < this.rows.length; i += step) {
      if (this.rows[i].kind !== 'head') break;
    }
    if (i < 0 || i >= this.rows.length) return;
    e.preventDefault();
    this.focusKey(this.key(this.rows[i]), role);
  }

  destroy() {
    this.ro.disconnect();
  }
}

/**
 * A listbox that shows its items as rows or as a grid of tiles and draws only the visible ones, so
 * a folder of 20,000 files scrolls like one of twenty. The box itself has the focus; the current
 * item is announced with aria-activedescendant.
 */
export class VItems {
  constructor({ render, label, rowHeight = 32, tileW = 132, tileH = 142 }) {
    this.render = render;
    this.items = [];
    this.rowHeight = rowHeight;
    this.tileW = tileW;
    this.tileH = tileH;
    this.grid = false;
    this.cursor = -1;
    this.range = null;
    this.inner = h('div', { class: 'vlist-inner', role: 'presentation' });
    this.el = h('div', { class: 'vitems', role: 'listbox', 'aria-multiselectable': 'true', 'aria-label': label, tabindex: '0' }, this.inner);
    this.el.addEventListener('scroll', () => this.paint());
    this.ro = new ResizeObserver(() => this.layout());
    this.ro.observe(this.el);
  }

  setItems(items, grid) {
    this.items = items;
    this.grid = grid;
    this.cursor = Math.min(this.cursor, items.length - 1);
    this.el.classList.toggle('grid', grid);
    this.layout();
  }

  layout() {
    const w = this.el.clientWidth || 600;
    this.cols = this.grid ? Math.max(1, Math.floor((w - 12) / this.tileW)) : 1;
    this.cell = this.grid ? (w - 12) / this.cols : w;
    this.rh = this.grid ? this.tileH : this.rowHeight;
    this.inner.style.height = Math.ceil(this.items.length / this.cols) * this.rh + (this.grid ? 12 : 0) + 'px';
    this.paint(true);
  }

  paint(force = false) {
    const top = this.el.scrollTop;
    const hgt = this.el.clientHeight || 600;
    const over = this.grid ? 1 : 6;
    const a = Math.max(0, Math.floor(top / this.rh) - over) * this.cols;
    const b = Math.min(this.items.length, (Math.ceil((top + hgt) / this.rh) + over) * this.cols);
    if (!force && this.range && this.range[0] === a && this.range[1] === b) return;
    this.range = [a, b];
    const frag = document.createDocumentFragment();
    for (let i = a; i < b; i++) {
      const el = this.render(this.items[i], i, i === this.cursor);
      el.id = 'vi-' + i;
      el.dataset.i = String(i);
      el.setAttribute('role', 'option');
      el.setAttribute('aria-posinset', String(i + 1));
      el.setAttribute('aria-setsize', String(this.items.length));
      el.style.top = Math.floor(i / this.cols) * this.rh + (this.grid ? 6 : 0) + 'px';
      el.style.height = this.rh + 'px';
      if (this.grid) { el.style.left = 6 + (i % this.cols) * this.cell + 'px'; el.style.width = this.cell + 'px'; }
      frag.append(el);
    }
    clear(this.inner).append(frag);
    if (this.cursor >= a && this.cursor < b) this.el.setAttribute('aria-activedescendant', 'vi-' + this.cursor);
    else this.el.removeAttribute('aria-activedescendant');
  }

  reveal(i) {
    if (i < 0) return;
    const y = Math.floor(i / this.cols) * this.rh;
    if (y < this.el.scrollTop) this.el.scrollTop = y;
    else if (y + this.rh > this.el.scrollTop + this.el.clientHeight) this.el.scrollTop = y + this.rh - this.el.clientHeight + (this.grid ? 12 : 0);
  }

  /** Where the arrow keys lead from the current item, or null for other keys. */
  step(key) {
    const n = this.items.length;
    if (!n) return null;
    const page = Math.max(1, Math.floor(this.el.clientHeight / this.rh) - 1) * this.cols;
    const c = Math.max(0, this.cursor);
    const to = { ArrowDown: c + this.cols, ArrowUp: c - this.cols, Home: 0, End: n - 1, PageDown: c + page, PageUp: c - page }[key]
      ?? (this.grid ? { ArrowRight: c + 1, ArrowLeft: c - 1 }[key] : undefined);
    if (to === undefined) return null;
    if (this.cursor < 0) return 0;
    if (to < 0) return key === 'ArrowUp' ? c : 0;
    return Math.min(n - 1, to);
  }

  indexAt(target) {
    const el = target instanceof Element && target.closest('[data-i]');
    return el && this.inner.contains(el) ? +el.dataset.i : -1;
  }

  destroy() {
    this.ro.disconnect();
  }
}
