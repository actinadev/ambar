// New versions of Ambar: the notice at the top, the card in the settings, installing and restarting.

import { t } from './i18n.js';
import { h, icon, btn, ibtn, checkbox, clear, confirmDialog, fmtRel, toast } from './dom.js';
import { S, act, post, extLink, errorPanel, hooks } from './core.js';
import { panelBox } from './page.js';
import { getPref, setPref } from './prefs.js';

const HOUR = 3600 * 1000;
let info = null;        // POST /api/app/update
let asking = false;

async function ask(body) {
  info = await post('/api/app/update', body);
  hooks.updateShell();
  return info;
}

/** Asks the backend now and then; it asks GitHub about once a day, if the person wants that. */
export async function watchUpdates(changed) {
  const look = async () => {
    if (S.busy || asking) return;
    const before = info && info.latest;
    try { await ask({ do: 'look' }); } catch { return; }
    if (info.latest !== before && info.available) changed();
  };
  setInterval(look, HOUR);
  await look();
}

/** A line about the new version, or null. */
export function updateNotice() {
  if (!info) return null;
  if (info.ready) {
    return h('div', { class: 'banner accent', role: 'status' }, icon('check', 'ic-lg'),
      h('div', { class: 'txt' }, h('strong', null, t('upd.ready', { v: info.ready })), h('span', null, t(info.can_restart ? 'upd.ready.long' : 'upd.ready.self'))),
      info.can_restart ? btn(t('upd.restart'), restart, { icon: 'refresh', cls: 'primary', disabled: !!S.busy }) : null);
  }
  if (!info.available || getPref('upd.later', '') === info.latest) return null;
  return h('div', { class: 'banner accent', role: 'status' }, icon('spark', 'ic-lg'),
    h('div', { class: 'txt' }, h('strong', null, t('upd.new', { v: info.latest })), extLink(info.notes, t('upd.notes'))),
    info.can_install ? btn(t('upd.btn'), updateApp, { icon: 'sync', cls: 'primary', disabled: !!S.busy }) : null,
    ibtn('x', t('upd.later'), () => { setPref('upd.later', info.latest); hooks.updateShell(); hooks.noticeGone(); }));
}

async function updateApp() {
  const hosting = S.app && S.app.hosting;
  const ok = await confirmDialog({
    title: t('upd.title', { v: info.latest }),
    lines: [t('upd.body'), hosting ? t('upd.body.host') : null, t('upd.body.team')].filter(Boolean),
    confirm: t('upd.btn'),
  });
  if (!ok) return;
  const r = await act(t('busy.update'), () => ask({ do: 'install' }));
  if (!r) return;
  if (r.can_restart) restart(); else { toast(t('upd.ready', { v: r.ready })); hooks.noticeGone(); }
}

async function restart() {
  if (!await act(t('upd.restarting'), async () => { await post('/api/app/update', { do: 'restart' }); return true; })) return;
  // A window closes with the old program. A browser tab stays, and has nothing to talk to any more.
  hooks.ended(t('upd.restarting'), t(S.app && S.app.window ? 'upd.restarting.window' : 'upd.restarting.tab'));
}

/** The card in the settings. */
export function updatePanel() {
  const body = h('div', { class: 'stack' });
  const version = S.app && S.app.version || S.start && S.start.version || '';
  const paint = (err) => {
    clear(body);
    if (err) body.append(errorPanel(err));
    if (!info) return;
    const state = info.ready ? t('upd.ready', { v: info.ready })
      : info.available ? t('upd.new', { v: info.latest })
        : info.looked ? t('upd.none', { when: fmtRel(info.looked) }) : t('upd.unknown');
    const go = info.ready ? (info.can_restart ? btn(t('upd.restart'), restart, { icon: 'refresh', cls: 'primary' }) : null)
      : info.available && info.can_install ? btn(t('upd.btn'), updateApp, { icon: 'sync', cls: 'primary' }) : null;
    body.append(h('p', null, state, info.available ? ' ' : null, info.available ? extLink(info.notes, t('upd.notes')) : null),
      h('div', { class: 'row wrap' }, go, info.ready ? null : btn(t('upd.look'), async (e) => {
        e.currentTarget.disabled = true;
        asking = true;
        let bad = null;
        try { await ask({ do: 'look_now' }); } catch (x) { bad = x; }
        asking = false;
        paint(bad);
      }, { icon: 'refresh', cls: 'sm' })),
      checkbox(t('upd.auto'), info.auto, async (on, input) => {
        try { await ask({ do: 'set', auto: on }); } catch (x) { input.checked = !on; paint(x); }
      }, t('upd.auto.long')));
  };
  if (info) paint(); else ask({ do: 'look' }).then(() => paint(), paint);
  return panelBox(t('upd.head', { v: version }), 'spark', {}, body);
}
