// Inviting people: the wizard, its result with the steps for the friend, and what to do when the
// server has no address a friend could use.

import { t } from './i18n.js';
import { h, icon, btn, clear, dialog, field, textField, copyBtn, fmtTime } from './dom.js';
import { op, OpError, post, errorPanel, serverId, hostsThis, extLink } from './core.js';

const isTailscale = (a) => /\.ts\.net$/i.test(a) || /^100\.(6[4-9]|[7-9]\d|1[01]\d|12[0-7])\./.test(a) || /^fd7a:115c:a1e0:/i.test(a);
export const viaTailscale = (list) => list.some(isTailscale);

/** The three roles as radio rows with what each may do. */
export function rolePicker(current, onchange) {
  return h('div', { class: 'radios', role: 'radiogroup', 'aria-label': t('col.role') }, ['member', 'viewer', 'admin'].map((r) => h('label', { class: 'radio' },
    h('input', { type: 'radio', name: 'role', value: r, checked: r === current, onchange: () => onchange(r) }),
    h('span', { class: 'b' }, h('span', { class: 't' }, icon(roleIcon(r)), t('role.' + r)), h('span', { class: 'd' }, t('role.' + r + '.long'))))));
}

export const roleIcon = (r) => r === 'admin' ? 'shield' : r === 'viewer' ? 'eye' : 'edit';

/** The invite form for the wizard in Team and the last step of hosting. */
export function inviteForm({ preset = '', server, dir } = {}) {
  let role = 'member';
  const name = textField(t('invite.name'), preset, { ph: t('invite.name.ph'), help: t('invite.name.help'), autofocus: true });
  const days = h('select', { class: 'select' }, [1, 3, 7, 14, 30].map((d) => h('option', { value: String(d), selected: d === 7 }, t('days.n', { n: d }))));
  const out = h('div', { class: 'stack' });
  const make = btn(t('invite.make'), null, { icon: 'link', cls: 'primary', type: 'submit' });
  const form = h('form', { class: 'stack-lg', novalidate: true, onsubmit: (e) => { e.preventDefault(); go(); } },
    name,
    h('div', { class: 'field' }, h('span', { class: 'field-label' }, t('invite.role')), rolePicker(role, (r) => { role = r; })),
    h('div', { class: 'row wrap' }, h('div', { class: 'w-days' }, field(t('invite.days'), days)), h('div', { class: 'grow' }), make));
  async function go() {
    const n = name.input.value.trim();
    if (!n) { name.setError(t('required')); return; }
    make.disabled = true;
    try {
      const r = await op('invite', { name: n, role, days: +days.value, server: server || serverId() }, dir ? { dir } : {});
      form.hidden = true;
      clear(out).append(inviteResult(r, n), h('div', null, btn(t('invite.another'), () => {
        clear(out);
        form.hidden = false;
        name.input.value = '';
        name.input.focus();
      }, { icon: 'plus' })));
    } catch (e) {
      if (e.code === 'already_exists') name.setError(t('invite.exists', { name: n }));
      else clear(out).append(linkError(e, go));
    } finally {
      make.disabled = false;
    }
  }
  return h('div', { class: 'stack-lg' }, form, out);
}

export function inviteDialog(preset = '') {
  return dialog({
    title: t('invite.title'), kind: 'info', ic: 'link', wide: true,
    build: (close) => ({ body: [h('p', null, t('invite.lead')), inviteForm({ preset })], foot: [btn(t('close'), () => close())] }),
  });
}

/** A link that lets `user` choose a new password. */
export async function resetPassword(user) {
  const out = h('div', { class: 'stack' });
  await dialog({
    title: t('reset.title', { name: user.name }), kind: 'info', ic: 'key', wide: true,
    build: (close) => {
      const go = btn(t('reset.btn'), async () => {
        go.disabled = true;
        try {
          const r = await op('invite', { name: user.name, role: user.role, days: 3, reset: true, server: serverId() });
          clear(out).append(inviteResult(r, user.name, true));
          go.remove();
        } catch (e) {
          clear(out).append(linkError(e, () => go.click()));
          go.disabled = false;
        }
      }, { icon: 'key', cls: 'primary' });
      return { body: [h('p', null, t('reset.body', { name: user.name })), h('p', null, t('reset.body2', { name: user.name })), out], foot: [btn(t('close'), () => close()), go] };
    },
  });
}

/**
 * An invite or server link that failed. `no_address` (the server only listens on this computer)
 * comes with the two fixes as buttons: look again right now (Tailscale just connected), or open the
 * server to the local network. Only the computer that hosts can do either.
 */
export function linkError(e, retry) {
  const code = e instanceof OpError ? e.code : '';
  if (code !== 'no_address') return errorPanel(e, retry);
  if (!hostsThis()) return errorPanel(e, null);
  const acts = h('div', { class: 'row wrap' });
  const run = async (f) => {
    for (const x of acts.querySelectorAll('button')) x.disabled = true;
    try { await f(); } catch { /* the retried link shows what is still wrong */ }
    retry();
  };
  acts.append(
    btn(t('noaddr.retry'), () => run(() => post('/api/hosting/recheck')), { icon: 'refresh', cls: 'sm primary' }),
    btn(t('noaddr.lan'), () => run(() => post('/api/host', { mode: 'lan' })), { icon: 'net', cls: 'sm' }));
  return h('div', { class: 'notice warn' }, icon('alert'), h('div', { class: 'body' },
    h('strong', null, t('code.no_address')), h('span', null, t('noaddr.long')), acts));
}

export function inviteResult(r, name, reset = false) {
  const viaTs = viaTailscale(r.addresses);
  const link = h('textarea', { class: 'textarea mono', readonly: true, rows: '3', 'aria-label': t('invite.link') }, r.link);
  link.addEventListener('focus', () => link.select());
  const li = (...x) => h('li', null, h('span', null, ...x));
  return h('div', { class: 'stack' },
    h('div', { class: 'notice ok' }, icon('check'), h('div', { class: 'body' }, h('strong', null, t(reset ? 'reset.ready' : 'invite.ready', { name })),
      h('span', null, t('invite.expires', { when: fmtTime(r.expires) }), ' · ', t('invite.once')))),
    link,
    h('div', { class: 'row wrap' }, copyBtn(r.link, { label: t('invite.copy'), small: false, cls: 'primary' }), h('span', { class: 'help' }, t('invite.secret'))),
    reset ? h('ol', { class: 'num-list' }, li(t('reset.1', { name })), li(t('reset.2'))) : h('div', { class: 'stack' },
      h('h3', null, t('invite.steps')),
      h('ol', { class: 'num-list' },
        viaTs ? [li(t('invite.ts.1'), ' ', extLink('https://tailscale.com/download')), li(t('invite.ts.2'), ' ', extLink('https://login.tailscale.com/admin/machines'))] : null,
        li(t('invite.s.app')), li(t('invite.s.send')), li(t('invite.s.paste')),
        viaTs ? null : li(t('invite.o.3')))),
    h('p', { class: 'help' }, t('invite.addresses'), ' ', r.addresses.join(' · ')));
}
