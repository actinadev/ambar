// Team: who is on the server, what they may do, what they hold now; inviting and managing people.

import { t, lang } from './i18n.js';
import { h, icon, btn, clear, menu, dialog, confirmDialog, toast, avatar, chip, timeEl, fmtTime, baseName } from './dom.js';
import { S, op, act, me, isAdmin, serverId, loading, errorPanel, hooks } from './core.js';
import { pageHead, view, panelBox } from './page.js';
import { inviteDialog, resetPassword, rolePicker, roleIcon } from './invite.js';
import { sessionList } from './auth.js';

export function TeamView(params) {
  const body = h('div', { class: 'page-body stack-lg' }, loading());
  const el = view('team', 'scroll', pageHead('team', h('span', { class: 'team-acts row' })), body);
  const acts = el.querySelector('.team-acts');
  let paintedFor = null;
  let sessions = null;

  function paintActs() {
    clear(acts);
    if (isAdmin()) acts.append(btn(t('invite.btn'), () => inviteDialog(), { icon: 'plus', cls: 'primary' }));
  }

  async function load() {
    paintedFor = serverId() + me() + isAdmin();
    paintActs();
    try {
      const [users, locks] = await Promise.all([op('users', { server: serverId() }), S.status && !S.status.online ? [] : op('locks', {}, { quiet: true }).catch(() => [])]);
      S.home.users = users;
      const active = users.filter((u) => !u.disabled).sort((a, b) => (b.name === me()) - (a.name === me()) || a.name.localeCompare(b.name, lang()));
      const gone = users.filter((u) => u.disabled);
      if (!sessions && isAdmin()) sessions = panelBox(t('sess.all'), 'computer', { sub: t('sess.all.long') }, sessionList({ all: true }));
      clear(body).append(
        h('ul', { class: 'lines boxed people' }, active.map((u) => person(u, locks))),
        ...[active.length === 1 && isAdmin() ? h('div', { class: 'notice info' }, icon('team'), h('div', { class: 'body' }, h('strong', null, t('team.alone')), h('span', null, t('team.alone.long')), h('div', null, btn(t('invite.btn'), () => inviteDialog(), { icon: 'plus', cls: 'sm' })))) : null,
          gone.length ? panelBox(t('team.gone'), 'x', { sub: t('team.gone.long') }, h('ul', { class: 'lines' }, gone.map((u) => h('li', null, avatar(u.name, 'off'), h('div', { class: 'b' }, h('strong', null, u.name)),
            isAdmin() ? btn(t('team.reinvite'), () => inviteDialog(u.name), { cls: 'sm' }) : null)))) : null,
          isAdmin() ? sessions : null,
          panelBox(t('roles.title'), 'shield', {}, h('dl', { class: 'roles' }, ['admin', 'member', 'viewer'].map((r) => [h('dt', null, icon(roleIcon(r)), t('role.' + r)), h('dd', null, t('role.' + r + '.long'))])))].filter(Boolean));
    } catch (e) {
      clear(body).append(errorPanel(e, load));
    }
  }

  function person(u, locks) {
    const held = locks.filter((l) => l.user === u.name);
    const self = u.name === me();
    const online = u.last_seen && Date.now() / 1000 - u.last_seen < 600;
    return h('li', null, avatar(u.name, 'lg' + (online ? ' on' : '')),
      h('div', { class: 'b' },
        h('div', { class: 'row wrap' }, h('strong', null, u.name), self ? chip(t('team.you'), 'accent') : null, h('span', { class: 'chip', 'data-tip': t('role.' + u.role + '.long') }, icon(roleIcon(u.role)), t('role.' + u.role)),
          !u.password_set ? h('span', { class: 'chip warn', 'data-tip': t('team.nopw.long') }, icon('key'), t('team.nopw')) : null),
        h('div', { class: 'muted small', title: t('team.joined', { when: fmtTime(u.created) }) }, online ? t('team.online') : u.last_seen ? [t('team.seen'), ' ', timeEl(u.last_seen)] : t('team.never'))),
      h('div', { class: 'holds' }, held.length ? [h('span', { class: 'muted small' }, t('team.holds', { n: held.length })),
        h('span', { class: 'names' }, held.slice(0, 3).map((l) => h('button', { type: 'button', class: 'linkish', title: l.path, onclick: () => hooks.go('/files', { file: l.path }) }, baseName(l.path))), held.length > 3 ? h('span', { class: 'muted' }, '+' + (held.length - 3)) : null)]
        : h('span', { class: 'muted small' }, t('team.holds.none'))),
      isAdmin() ? manage(u, self) : null);
  }

  function manage(u, self) {
    const b = btn(t('team.manage'), () => menu(b, [
      { label: t('team.role'), icon: 'shield', desc: t('team.role.long'), fn: () => changeRole(u) },
      !self ? { label: t('team.reset'), icon: 'key', desc: t('team.reset.long'), fn: () => resetPassword(u) } : null,
      !self ? { sep: true } : null,
      !self ? { label: t('revoke'), icon: 'x', desc: t('revoke.long'), danger: true, fn: () => revoke(u) } : null,
    ]), { cls: 'sm' });
    b.setAttribute('aria-haspopup', 'menu');
    return b;
  }

  async function changeRole(u) {
    let role = u.role;
    const ok = await dialog({
      title: t('team.role.title', { name: u.name }), kind: 'info', ic: 'shield',
      build: (close) => ({ body: [rolePicker(u.role, (r) => { role = r; }), h('p', { class: 'help' }, t('team.role.note'))], foot: [btn(t('cancel'), () => close(false)), btn(t('save'), () => close(true), { cls: 'primary' })] }),
    });
    if (!ok || role === u.role) return;
    await act(t('busy.role'), async () => {
      await op('set_role', { server: serverId(), name: u.name, role });
      if (u.name === me()) S.account = null;
      toast(t('team.role.done', { name: u.name, role: t('role.' + role) }));
    });
  }

  async function revoke(u) {
    const ok = await confirmDialog({
      title: t('revoke.title', { name: u.name }), danger: true, confirm: t('revoke'),
      extra: h('ul', { class: 'bullets' }, ['revoke.1', 'revoke.2', 'revoke.3', 'revoke.4'].map((k) => h('li', null, t(k, { name: u.name })))),
    });
    if (!ok) return;
    await act(t('busy.revoke'), async () => {
      await op('revoke', { name: u.name, server: serverId() });
      sessions = null;
      toast(t('revoke.done', { name: u.name }));
    });
  }

  load();
  if (params.invite) setTimeout(() => inviteDialog(params.invite === '1' ? '' : params.invite), 50);
  return { el, onBusy: () => { if (!S.busy) load(); }, onStatus: () => { if (paintedFor !== serverId() + me() + isAdmin()) load(); } };
}
