// Server: shown when this computer is the team's server. Is it running, how do friends reach it,
// is it backed up.

import { t, lang } from './i18n.js';
import { h, icon, btn, clear, checkbox, seg, field, confirmDialog, copyWithToast, toast, fmtBytes, fmtRel, fmtTime, ibtn } from './dom.js';
import { S, op, act, post, errText, refreshHosting, refreshStart, openInFolder, pickFolder, loading, errorPanel, emptyState, hooks, OpError, extLink } from './core.js';
import { pageHead, view, panelBox } from './page.js';
import { serverLinkDialog } from './auth.js';
import { startServer, oldServerNotice } from './actions.js';

export function ServerView() {
  const body = h('div', { class: 'page-body stack-lg' }, loading());
  const el = view('server', 'scroll', pageHead('server'), body);

  async function load() {
    await refreshHosting();
    paint();
    hooks.updateShell();
  }

  const fail = (e) => body.prepend(errorPanel(e));

  function paint() {
    const d = S.hosting;
    const top = el.scrollTop;
    clear(body);
    if (!d) { body.append(emptyState('server', t('srv.none'), t('srv.none.long'), btn(t('start.host'), () => hooks.go('/host'), { icon: 'server' }))); return; }
    if (d.error) body.append(errorPanel(new OpError(d.error), start, t('host.error')));
    const old = oldServerNotice();
    if (old) body.append(old);
    if (d.data === undefined) return;
    body.append(state(d), backup(d), reach(d), discord(d), disk(d));
    el.scrollTop = top;
  }

  async function start() {
    const r = await startServer(t('srv.starting'));
    await refreshStart();
    if (r) toast(t('srv.started'));
    load();
  }

  function state(d) {
    const windowed = S.app && S.app.window;
    const how = !d.running ? t('srv.stopped.long') : !d.in_app ? t('srv.running.ext') : t(windowed ? 'srv.running.window' : 'srv.running.app');
    const auto = checkbox(t('srv.auto'), !!d.service, async (on, input) => {
      try {
        await post('/api/service', { install: on });
        toast(on ? t('srv.auto.on') : t('srv.auto.off'));
      } catch (e) { input.checked = !on; fail(e); }
    }, t('srv.auto.long'));
    return panelBox(d.name, 'server', { right: d.running ? h('span', { class: 'pill ok' }, icon('check'), t('srv.running')) : h('span', { class: 'pill bad' }, icon('alert'), t('srv.stopped')) },
      h('p', null, how), auto,
      h('div', { class: 'row wrap' }, !d.running ? btn(t('srv.start'), start, { icon: 'server', cls: 'primary', disabled: !!S.busy }) : null,
        d.running && d.in_app && windowed ? btn(t('srv.quit'), quit, { icon: 'door', cls: 'sm' }) : null));
  }

  async function quit() {
    const ok = await confirmDialog({ title: t('srv.quit.title'), lines: [t('srv.quit.body'), t('srv.quit.body2')], confirm: t('srv.quit'), danger: true });
    if (ok) post('/api/app/quit').catch(fail);
  }

  function reach(d) {
    const modes = [['tailscale', 'shield'], ['lan', 'net'], ['public', 'globe']];
    const ts = d.tailscale || {};
    const setMode = async (mode, input) => {
      if (mode === 'public' && !await confirmDialog({ title: t('srv.public.title'), lines: [t('mode.public.warn')], confirm: t('srv.public.ok'), danger: true })) { paint(); return; }
      input.disabled = true;
      try {
        await post('/api/host', { mode });
        toast(d.in_app || !d.running ? t('srv.mode.applied') : t('srv.mode.saved'));
        await load();
      } catch (e) { paint(); fail(e); }
    };
    return panelBox(t('srv.reach'), 'net', { sub: t('srv.reach.long') },
      h('div', { class: 'radios', role: 'radiogroup', 'aria-label': t('host.mode') }, modes.map(([m, ic]) => h('label', { class: 'radio' },
        h('input', { type: 'radio', name: 'mode', value: m, checked: d.mode === m, onchange: (e) => setMode(m, e.target) }),
        h('span', { class: 'b' }, h('span', { class: 't' }, icon(ic), t('mode.' + m), m === 'tailscale' ? h('span', { class: 'chip ok' }, t('recommended')) : null), h('span', { class: 'd' }, t('mode.' + m + '.long', { port: d.port })),
          m === 'tailscale' && d.mode === 'tailscale' && !ts.running ? h('span', { class: 'notice warn' }, icon('alert'), h('span', { class: 'body' }, t(ts.installed ? 'ts.stopped' : 'ts.missing'), ts.installed ? null : extLink('https://tailscale.com/download'))) : null)))),
      h('div', { class: 'field' }, h('span', { class: 'field-label' }, t('srv.addresses')),
        d.addresses.length ? h('ul', { class: 'addr' }, d.addresses.map((a) => { const full = (a.includes(':') ? `[${a}]` : a) + ':' + d.port; return h('li', null, h('code', null, full), ibtn('copy', t('copy'), () => copyWithToast(full), { cls: 'sm' })); }))
          : h('p', { class: 'warn-text' }, t('srv.addresses.none')),
        h('span', { class: 'help' }, t('srv.addresses.long'))),
      h('div', { class: 'row wrap' }, btn(t('srv.recheck'), async () => { try { await post('/api/hosting/recheck'); } catch (e) { fail(e); } load(); }, { icon: 'refresh', cls: 'sm' }),
        btn(t('acc.link'), serverLinkDialog, { icon: 'link', cls: 'sm' })));
  }

  function backup(d) {
    const daily = d.daily_backup;
    const kind = !d.last_backup || d.backup_due || daily && daily.error ? 'warn' : 'ok';
    const head = !d.last_backup ? t('srv.backup.never') : t(d.backup_due ? 'srv.backup.old' : 'srv.backup.ok', { when: fmtRel(d.last_backup) });
    const run = async (args) => {
      const r = await act(t('busy.backup'), () => op('backup', { data: d.data, ...args }));
      if (!r) return;
      await load();
      if (r.problems && r.problems.length) fail(new OpError({ code: 'corrupt', message: r.problems.slice(0, 5).join('\n') }));
      toast(args.daily ? t('srv.daily.on') : r.copied ? t('srv.backup.done', { n: r.copied }) : t('srv.backup.same'));
    };
    const pick = async (args) => {
      const to = await pickFolder();
      if (to) run({ to, ...args });
    };
    const stop = async () => {
      try { await op('backup', { data: d.data, daily: false }); toast(t('srv.daily.off')); } catch (e) { fail(e); }
      load();
    };
    const off = !!S.busy;
    return panelBox(t('srv.backup'), 'export', { right: h('span', { class: 'pill ' + kind }, icon(kind === 'ok' ? 'check' : 'alert'), d.last_backup ? fmtTime(d.last_backup) : t('srv.backup.none')) },
      h('p', null, h('strong', null, head), ' ', kind !== 'ok' && !daily ? t('srv.backup.why') : daily ? null : t('srv.backup.next')),
      daily ? h('p', null, t('srv.daily.to'), ' ', h('code', { class: 'path' }, daily.to)) : null,
      daily && daily.error ? h('div', { class: 'notice warn' }, icon('alert'), h('div', { class: 'body' },
        // Made, but without what is damaged on the server.
        daily.error.code === 'corrupt' ? [h('strong', null, t('srv.daily.damaged')), h('span', null, t('srv.daily.damaged.long'))]
          : [h('strong', null, daily.error.code === 'not_found' ? t('srv.daily.missing') : t('srv.daily.failed', { why: errText(new OpError(daily.error)) })),
            h('span', null, t('srv.daily.retry'))])) : null,
      daily && daily.same_disk ? h('p', { class: 'warn-text' }, t('srv.daily.same_disk')) : null,
      daily
        ? h('div', { class: 'row wrap' }, btn(t('srv.daily.now'), () => run({ to: daily.to }), { icon: 'export', cls: 'sm', disabled: off }),
          btn(t('srv.daily.change'), () => pick({ daily: true }), { icon: 'folder', cls: 'sm', disabled: off }),
          btn(t('srv.daily.stop'), stop, { cls: 'sm ghost', disabled: off }))
        : h('div', { class: 'row wrap' }, btn(t('srv.daily.btn'), () => pick({ daily: true }), { icon: 'history', cls: 'primary', disabled: off }),
          btn(t('srv.backup.btn'), () => pick({}), { icon: 'export', cls: 'sm', disabled: off }), h('span', { class: 'help' }, t('srv.backup.how'))));
  }

  let hook = '';          // kept while the page draws itself again

  function discord(d) {
    const c = d.discord;
    const run = async (label, args, done) => {
      const r = await act(label, () => op('discord', { data: d.data, ...args }));
      if (r) { if (done) toast(done); hook = ''; }
      load();
    };
    if (c) {
      return panelBox('Discord', 'bell', { right: h('span', { class: 'pill ' + (c.error ? 'warn' : 'ok') }, icon(c.error ? 'alert' : 'check'), t(c.error ? 'dc.trouble' : 'dc.on')) },
        h('p', null, t('dc.on.long')),
        c.error ? h('div', { class: 'notice warn' }, icon('alert'), h('div', { class: 'body' },
          h('strong', null, t(c.error.code === 'not_found' ? 'dc.gone' : 'dc.offline')), h('span', null, t(c.error.code === 'not_found' ? 'dc.gone.long' : 'dc.offline.long')))) : null,
        h('div', { class: 'set-row' }, h('span', { class: 'field-label' }, t('dc.lang')),
          seg([['tr', 'Türkçe'], ['en', 'English']], c.lang, (v) => run(t('busy.discord'), { lang: v }), t('dc.lang'))),
        h('div', { class: 'row wrap' }, btn(t('dc.test'), () => run(t('busy.discord'), { test: true }, t('dc.test.done')), { icon: 'bell', cls: 'sm', disabled: !!S.busy }),
          btn(t('dc.off'), () => run(t('busy.discord'), { off: true }, t('dc.off.done')), { cls: 'sm ghost', disabled: !!S.busy })));
    }
    const input = h('input', { class: 'input mono', type: 'password', value: hook, maxlength: '300', autocomplete: 'off', spellcheck: 'false', placeholder: 'https://discord.com/api/webhooks/…' });
    input.addEventListener('input', () => { hook = input.value; });
    const f = field(t('dc.webhook'), input, t('dc.webhook.help'));
    const connect = () => {
      if (!hook.trim()) { f.setError(t('dc.webhook.none')); return; }
      run(t('busy.discord'), { webhook: hook.trim(), lang: lang() }, t('dc.on.done'));
    };
    return panelBox('Discord', 'bell', { sub: t('dc.intro') },
      h('ol', { class: 'howto' }, h('li', null, t('dc.how.1')), h('li', null, t('dc.how.2')), h('li', null, t('dc.how.3'))),
      h('form', { class: 'stack', onsubmit: (e) => { e.preventDefault(); connect(); } }, f,
        h('div', null, btn(t('dc.btn'), null, { icon: 'link', cls: 'primary', type: 'submit', disabled: !!S.busy }))));
  }

  function disk(d) {
    const total = d.size + (d.free || 0);
    const pct = d.free != null && total ? Math.max(1, Math.round(d.size / total * 100)) : 0;
    const bar = h('div', { class: 'meter', role: 'img', 'aria-label': t('srv.disk.used', { size: fmtBytes(d.size), free: fmtBytes(d.free) }) }, h('i'));
    bar.firstChild.style.width = pct + '%';
    const low = d.free != null && d.free < 10 * 1024 ** 3;
    return panelBox(t('srv.disk'), 'disk', {}, bar,
      h('p', { class: low ? 'warn-text' : '' }, t('srv.disk.used', { size: fmtBytes(d.size), free: d.free != null ? fmtBytes(d.free) : '?' }), low ? ' ' + t('srv.disk.low') : ''),
      h('div', { class: 'row wrap' }, h('code', { class: 'path' }, d.data), btn(t('fa.show'), () => openInFolder(d.data, true), { icon: 'folder', cls: 'sm' })),
      h('p', { class: 'help' }, t('srv.disk.note')));
  }

  load();
  return { el, onBusy: () => { if (S.hosting) paint(); } };
}
