// Settings: this computer, this project, and the health check.

import { t, langSetting, setLang, has } from './i18n.js';
import { h, icon, btn, clear, dialog, confirmDialog, toast, pathList, copyBtn, seg, checkbox, field } from './dom.js';
import { S, op, act, post, ws, isAdmin, openInFolder, loading, errorPanel, hooks, refreshApp } from './core.js';
import { pageHead, view, panelBox } from './page.js';
import { themeSetting, setTheme } from './theme.js';
import { submitsOn, setSubmits } from './notify.js';

export function lookControls() {
  return [
    h('div', { class: 'set-row' }, h('span', { class: 'field-label' }, t('set.lang')),
      seg([['auto', t('lang.auto')], ['tr', 'Türkçe'], ['en', 'English']], langSetting(), (v) => { setLang(v); hooks.relabel(); }, t('set.lang'))),
    h('div', { class: 'set-row' }, h('span', { class: 'field-label' }, t('set.theme')),
      seg([['dark', t('theme.dark'), 'moon'], ['light', t('theme.light'), 'sun'], ['system', t('theme.system')]], themeSetting(), setTheme, t('set.theme'))),
  ];
}

/** Puts Ambar in the Start menu and on the PATH, or takes it out again. */
export async function installApp(remove = false) {
  const ok = await confirmDialog(remove
    ? { title: t('inst.remove.title'), lines: [t('inst.remove.body')], confirm: t('inst.remove') }
    : { title: t('inst.title'), lines: [t('inst.body'), t('inst.body2')], confirm: t('inst.btn') });
  if (!ok) return false;
  const r = await act(t('busy.install'), () => post('/api/app/install', remove ? { remove: true } : {}));
  if (!r) return false;
  await refreshApp();
  toast(t(remove ? 'inst.removed' : 'inst.done'));
  return true;
}

export async function installPlugin() {
  const w = ws();
  const engine = w && w.project.engine !== 'other' ? w.project.engine : null;
  const r = await act(t('busy.plugin'), () => op('plugin_install', engine ? { engine } : {}));
  if (!r) return false;
  const next = 'plugin.next.' + (r.engine || engine);
  await resultFiles(t('set.plugin.done'), r.written, has(next) ? t(next) : r.next);
  return true;
}

function resultFiles(title, written, next) {
  return dialog({
    title, kind: 'ok',
    build: (close) => ({
      body: [next ? h('div', { class: 'notice info' }, icon('info'), h('div', { class: 'body' }, h('strong', null, t('next.step')), h('span', null, next))) : null,
        written && written.length ? h('details', { class: 'tech' }, h('summary', null, t('set.written', { n: written.length })), pathList(written.map((p) => ({ path: p })))) : h('p', null, t('nothing.written'))],
      foot: [btn(t('ok'), () => close(), { cls: 'primary' })],
    }),
  });
}

/** The health check names its checks in English. */
function checkTitle(title) {
  if (has('doc.' + title)) return t('doc.' + title);
  const m = /^(Server) (.+?)( version)?$/.exec(title) || /^(.+) (disk space)$/.exec(title);
  if (!m) return title;
  return m[1] === 'Server' ? t('doc.server', { name: m[2] }) + (m[3] ? ' · ' + t('doc.Version') : '') : t('doc.disk', { what: m[1] });
}

export function SettingsView(params) {
  const el = view('settings', 'scroll', pageHead('settings'));
  const body = h('div', { class: 'page-body stack-lg' });
  const tabs = [['computer', 'computer', computer], ['project', 'folder', project], ['health', 'shield', health]];
  let cur = tabs.some((x) => x[0] === params.tab) ? params.tab : 'computer';
  /** The address keeps the tab, so a language change comes back to it. */
  const pick = (id) => { history.replaceState(null, '', '#/settings?tab=' + id); show(id); };
  const bar = h('div', { class: 'tabs', role: 'tablist' }, tabs.map(([id, ic]) => h('button', { type: 'button', role: 'tab', id: 'tab-' + id, dataset: { id }, onclick: () => pick(id) }, icon(ic), t('set.tab.' + id))));
  bar.addEventListener('keydown', (e) => {
    const d = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
    if (!d) return;
    const i = tabs.findIndex((x) => x[0] === cur);
    pick(tabs[(i + d + tabs.length) % tabs.length][0]);
    bar.querySelector('[aria-selected="true"]').focus();
  });
  body.setAttribute('role', 'tabpanel');
  el.append(bar, body);
  let hadWs = !!ws();

  function show(id) {
    cur = id;
    for (const b of bar.children) { b.setAttribute('aria-selected', String(b.dataset.id === id)); b.tabIndex = b.dataset.id === id ? 0 : -1; }
    body.setAttribute('aria-labelledby', 'tab-' + id);
    clear(body).append(...tabs.find((x) => x[0] === id)[2]().filter(Boolean));
  }

  // ── this computer ──────────────────────────────────────

  function computer() {
    const a = S.app;
    const install = a && (a.installed || a.can_install) ? panelBox(t('inst.head'), 'computer', { right: a.installed ? h('span', { class: 'pill ok' }, icon('check'), t('inst.yes')) : null },
      h('p', null, t(a.installed ? 'inst.yes.long' : 'inst.body')),
      h('div', null, a.installed ? btn(t('inst.remove'), async () => { if (await installApp(true)) show('computer'); }, { cls: 'sm' }) : btn(t('inst.btn'), async () => { if (await installApp()) show('computer'); }, { icon: 'plus', cls: 'primary' }))) : null;
    return [
      panelBox(t('set.look'), 'sun', {}, lookControls()),
      panelBox(t('set.notify'), 'bell', {},
        checkbox(t('set.notify.submits'), submitsOn(), setSubmits, t('set.notify.submits.long')),
        h('p', { class: 'help' }, t('set.notify.locks'))),
      install,
      h('p', { class: 'help' }, 'Ambar ', a && a.version || S.start && S.start.version || ''),
    ];
  }

  // ── this project ───────────────────────────────────────

  function project() {
    const w = ws();
    if (!w) return [loading()];
    const admin = isAdmin();
    const ta = h('textarea', { class: 'textarea mono', rows: '8', spellcheck: 'false', readonly: !admin });
    ta.value = w.project.lock_patterns.join('\n');
    const save = async () => {
      const now = ta.value.split('\n').map((s) => s.trim()).filter(Boolean);
      const before = ws().project.lock_patterns;
      const add = now.filter((p) => !before.includes(p));
      const remove = before.filter((p) => !now.includes(p));
      if (!add.length && !remove.length) { toast(t('rules.same'), 'info'); return; }
      await act(t('busy.rules'), async () => {
        const p = await op('rules', { add, remove });
        ta.value = p.lock_patterns.join('\n');
        toast(t('rules.saved', { n: p.lock_patterns.length }));
      });
    };
    const engine = h('select', { class: 'select', disabled: !admin }, ['unreal', 'unity', 'godot', 'other'].map((e) => h('option', { value: e, selected: e === w.project.engine }, t('engine.' + e))));
    engine.addEventListener('change', async () => {
      const e = engine.value;
      const ok = await confirmDialog({ title: t('set.engine.title', { engine: t('engine.' + e) }), lines: [t('set.engine.body')], confirm: t('save') });
      if (!ok) { engine.value = ws().project.engine; return; }
      const p = await act(t('busy.rules'), () => op('rules', { engine: e }));
      if (p) { ta.value = p.lock_patterns.join('\n'); toast(t('rules.saved', { n: p.lock_patterns.length })); } else engine.value = ws().project.engine;
    });
    return [
      panelBox(w.project.name, 'folder', {},
        h('dl', { class: 'kv' }, h('dt', null, t('set.root')), h('dd', null, h('code', null, w.root)), h('dt', null, t('set.server')), h('dd', null, w.server)),
        h('div', null, btn(t('fa.show'), () => openInFolder(w.root, true), { icon: 'folder', cls: 'sm' })),
        h('div', { class: 'w-engine' }, field(t('set.engine'), engine, t('set.engine.long')))),
      panelBox(t('rules.title'), 'lock', { sub: t('rules.intro') }, field(t('rules.label'), ta),
        h('div', { class: 'row wrap' }, admin ? btn(t('save'), save, { icon: 'check', cls: 'primary sm' }) : null, h('span', { class: 'help' }, admin ? t('rules.note') : t('rules.admin_only')))),
      w.project.engine !== 'other' ? panelBox(t('set.plugin', { engine: t('engine.' + w.project.engine) }), 'plug', { sub: t('set.plugin.intro') }, h('div', null, btn(t('set.plugin.btn'), installPlugin, { icon: 'plug' }))) : null,
      panelBox(t('set.ai'), 'bot', { sub: t('set.ai.intro') }, h('div', null, btn(t('set.ai.btn'), async () => {
        const r = await act(t('busy.ai'), () => op('ai_setup', { dir: w.root }));
        if (r) resultFiles(t('set.ai.done'), r.written, t('set.ai.next'));
      }, { icon: 'spark' }))),
    ];
  }

  // ── health check ───────────────────────────────────────

  function health() {
    const box = h('div', { class: 'checks' });
    const sum = h('div');
    const run = async () => {
      clear(sum);
      clear(box).append(loading(t('doctor.running')));
      try {
        const r = await op('doctor');
        clear(box);
        const order = { fail: 0, warn: 1, ok: 2 };
        const bad = r.checks.filter((c) => c.level !== 'ok').length;
        sum.append(h('div', { class: 'notice ' + (bad ? 'warn' : 'ok') }, icon(bad ? 'alert' : 'check'), h('div', { class: 'body' }, h('strong', null, bad ? t('doctor.bad', { n: bad }) : t('doctor.good')))));
        for (const c of [...r.checks].sort((a, b) => order[a.level] - order[b.level])) {
          const kind = c.level === 'ok' ? 'ok' : c.level === 'warn' ? 'warn' : 'bad';
          const cmd = c.fix && /`(ambar [^`]+)`/.exec(c.fix);
          box.append(h('div', { class: 'check' }, h('span', { class: 'pill ' + kind }, icon(c.level === 'ok' ? 'check' : 'alert'), t('level.' + c.level)),
            h('div', { class: 'body' }, h('strong', null, checkTitle(c.title)), h('span', { class: 'muted' }, c.detail),
              c.level !== 'ok' && c.title === 'Engine plugin' ? h('div', null, btn(t('set.plugin.btn'), async () => { if (await installPlugin()) run(); }, { icon: 'plug', cls: 'sm' })) : null,
              c.level !== 'ok' && c.title === 'Locks' ? h('div', null, btn(t('home.all_locks'), () => hooks.go('/locks'), { icon: 'lock', cls: 'sm' })) : null,
              c.fix ? h('div', { class: 'codebox' }, h('span', { class: 'grow' }, c.fix), cmd ? copyBtn(cmd[1], { label: t('doctor.copy') }) : null) : null)));
        }
      } catch (e) {
        clear(box).append(errorPanel(e, run));
      }
    };
    run();
    return [panelBox(t('doctor.title'), 'shield', { sub: t('doctor.intro'), right: btn(t('doctor.run'), run, { icon: 'refresh', cls: 'sm' }) }, sum, box)];
  }

  show(cur);
  return { el, onStatus: () => { if (!hadWs && ws()) { hadWs = true; show(cur); } } };
}
