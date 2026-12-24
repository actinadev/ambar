// Accounts: signing in (again), passwords, signed-in computers, the link for one's other computer.

import { t } from './i18n.js';
import { h, icon, btn, ibtn, clear, dialog, confirmDialog, field, textField, checkbox, copyBtn, toast, timeEl, chip, fmtRel } from './dom.js';
import { S, op, act, OpError, errText, errorPanel, hooks, serverEntry, serverId, refreshStart, loading, me, oldServer } from './core.js';
import { linkError } from './invite.js';

// ── password fields ──────────────────────────────────────

/** A password box with a show/hide button. `rules`: () => user name, shows the rules live. */
export function passwordField(label, { help, rules, autocomplete = 'current-password', autofocus, oninput } = {}) {
  const input = h('input', { class: 'input', type: 'password', maxlength: '256', autocomplete, autofocus, spellcheck: 'false' });
  const eye = h('button', { type: 'button', class: 'btn icon ghost eye', 'aria-pressed': 'false', 'aria-label': t('pw.show'), 'data-tip': t('pw.show'), onclick: () => {
    const show = input.type === 'password';
    input.type = show ? 'text' : 'password';
    eye.setAttribute('aria-pressed', String(show));
    clear(eye).append(icon(show ? 'eye-off' : 'eye'));
    eye.dataset.tip = show ? t('pw.hide') : t('pw.show');
    input.focus();
  } }, icon('eye'));
  const el = field(label, h('div', { class: 'pw' }, input, eye), help);
  const checks = rules ? [
    // As the server counts: characters after NFC.
    ['pw.rule.len', (v) => [...v.normalize('NFC')].length >= 8],
    ['pw.rule.name', (v) => v.length > 0 && v.trim().toLowerCase() !== (rules() || '').trim().toLowerCase()],
  ] : [];
  const list = rules ? h('ul', { class: 'pw-rules' }) : null;
  const paint = () => {
    if (!list) return;
    clear(list);
    for (const [key, ok] of checks) {
      const good = ok(input.value);
      list.append(h('li', { class: good ? 'ok' : '' }, icon(good ? 'check' : 'dot'), t(key), h('span', { class: 'sr' }, good ? t('pw.rule.met') : t('pw.rule.unmet'))));
    }
    list.append(h('li', null, icon('dot'), t('pw.rule.common')));
  };
  input.addEventListener('input', () => { paint(); if (oninput) oninput(input.value); });
  if (list) el.append(list);
  paint();
  el.repaint = paint;
  el.valid = () => checks.every(([, ok]) => ok(input.value));
  return el;
}

/** The server takes 256 bytes. */
export const tooLong = (v) => new TextEncoder().encode(v.normalize('NFC')).length > 256;

/** Two boxes for a new password; `check()` marks what is wrong and returns the password or null. */
export function newPassword(userName, { label, autofocus } = {}) {
  const one = passwordField(label || t('pw.new'), { rules: userName, autocomplete: 'new-password', autofocus });
  const two = passwordField(t('pw.again'), { autocomplete: 'new-password' });
  return {
    els: [one, two], one, two,
    check() {
      one.repaint();
      if (!one.valid()) { one.setError(t('pw.weak')); return null; }
      if (tooLong(one.input.value)) { one.setError(t('pw.long')); return null; }
      if (one.input.value !== two.input.value) { two.setError(t('pw.differ')); return null; }
      return one.input.value;
    },
  };
}

// ── signing in ───────────────────────────────────────────

let asking = null;

/**
 * Asks for the password in place and resolves to true once signed in. The page behind stays as it
 * is. After the dialog was closed without signing in, background work does not open it again;
 * something the user pressed (`asked`) does.
 */
async function signInAgain({ server, ended = false, asked = false } = {}) {
  if (asking) return asking;
  if (S.signedOut && !asked) return false;
  const entry = serverEntry(server || serverId());
  if (!entry) return false;
  asking = dialog({
    title: ended ? t('signin.ended') : t('signin.title'), kind: 'info', ic: 'key', cls: 'narrow',
    build: (close) => {
      const user = textField(t('signin.user'), entry.user, { autocomplete: 'username' });
      const pw = passwordField(t('signin.password'), { autofocus: true });
      const remember = checkbox(t('signin.remember'), true, null, t('signin.remember.long'));
      const go = btn(t('signin.btn'), null, { icon: 'key', cls: 'primary', type: 'submit' });
      const box = h('div');
      return {
        body: [h('p', null, ended ? t('signin.ended.long') : t('signin.to', { server: entry.name })), user, pw, remember, box, forgot()],
        foot: [btn(t('signin.later'), () => close(false)), go],
        form: async () => {
          if (!user.input.value.trim()) { user.setError(t('required')); return; }
          if (!pw.input.value) { pw.setError(t('required')); return; }
          go.disabled = true;
          clear(box);
          try {
            await op('login', { server: entry.server_id, user: user.input.value.trim(), password: pw.input.value, remember: remember.input.checked }, { quiet: true, dir: null });
            close(true);
          } catch (e) {
            loginError(e, pw, box);
          } finally {
            go.disabled = false;
          }
        },
      };
    },
  }).then(async (ok) => {
    S.signedOut = ok !== true;
    if (ok) {
      await refreshStart();
      S.account = null;
      toast(t('signin.done'));
    }
    asking = null;
    hooks.updateShell();
    if (ok) hooks.refreshNow();
    return ok === true;
  });
  return asking;
}
hooks.signIn = signInAgain;

export function loginError(e, pwField, box) {
  if (e instanceof OpError && (e.code === 'bad_login' || e.code === 'password_required')) {
    pwField.setError(errText(e));
    pwField.input.select();
  } else if (e instanceof OpError && e.code === 'invalid' && /password/i.test(e.message)) {
    pwField.setError(t('pw.refused'));
    pwField.input.select();
  } else clear(box).append(errorPanel(e));
}

export function forgot() {
  return h('details', { class: 'tech' }, h('summary', null, t('signin.forgot')), h('p', null, t('signin.forgot.long')));
}

export async function signOut() {
  const entry = serverEntry();
  const hosting = S.start.hosting && S.start.hosting.server_id === serverId();
  const ok = await confirmDialog({
    title: t('signout.title'), ic: 'door',
    lines: [t('signout.body', { server: entry ? entry.name : '' }), t('signout.body2'), hosting ? t('signout.host') : null], confirm: t('signout.btn'),
  });
  if (!ok) return;
  const id = serverId();
  await act(t('signout.btn'), async () => {
    await op('logout', { server: id });
    S.signedOut = true;
    S.account = null;
    await refreshStart();
    hooks.go('/signin', { server: id });
  });
}

/** Forgets a server on this computer; the way on when it was set up again. */
export async function forgetServer(id) {
  const entry = serverEntry(id);
  if (!entry) return;
  const ok = await confirmDialog({ title: t('forget.title', { server: entry.name }), ic: 'server', lines: [t('forget.1'), t('forget.2'), t('forget.3')], confirm: t('forget.go'), danger: true });
  if (!ok) return;
  await act(t('forget.btn'), async () => {
    const r = await op('logout', { server: id, forget: true }, { dir: null });
    toast(t('forget.done', { server: entry.name }));
    if (r && r.note) toast(t('forget.note'), 'info');
    hooks.leave('/start');
  });
}

// ── password ─────────────────────────────────────────────

export async function passwordDialog() {
  const first = S.account && !S.account.user.password_set;
  const done = await dialog({
    title: first ? t('pw.choose') : t('pw.change'), kind: 'info', ic: 'key', cls: 'narrow',
    build: (close) => {
      const cur = first ? null : passwordField(t('pw.current'), { autofocus: true });
      const np = newPassword(me, { autofocus: first });
      const box = h('div');
      const go = btn(t('pw.save'), null, { icon: 'check', cls: 'primary', type: 'submit' });
      return {
        body: [h('p', null, first ? t('pw.choose.long') : t('pw.change.long')), cur, np.els, box],
        foot: [btn(t('cancel'), () => close(false)), go],
        form: async () => {
          if (cur && !cur.input.value) { cur.setError(t('required')); return; }
          const pw = np.check();
          if (!pw) return;
          go.disabled = true;
          clear(box);
          try {
            await op('set_password', cur ? { server: serverId(), current: cur.input.value, new: pw } : { server: serverId(), new: pw });
            close(true);
          } catch (e) {
            if (e.code === 'bad_login' && cur) cur.setError(t('pw.current.wrong'));
            else if (e.code === 'invalid') np.one.setError(t('pw.refused'));
            else clear(box).append(errorPanel(e));
          } finally {
            go.disabled = false;
          }
        },
      };
    },
  });
  if (!done) return;
  if (S.account) S.account.user.password_set = true;
  toast(t('pw.saved'));
  hooks.updateShell();
  hooks.render();
}

// ── computers ────────────────────────────────────────────

/** The list of signed-in computers; `all`: everybody's (admins). */
export function sessionList({ all = false } = {}) {
  const box = h('div', { class: 'stack' }, loading());
  const load = async () => {
    try {
      const list = await op('sessions', all ? { server: serverId(), all: true } : { server: serverId() });
      list.sort((a, b) => (b.current - a.current) || (all ? a.user.localeCompare(b.user) : 0) || b.last_seen - a.last_seen);
      const ul = h('ul', { class: 'lines' });
      for (const s of list) {
        ul.append(h('li', null, icon('computer'),
          h('div', { class: 'b' }, h('div', { class: 'row wrap' }, h('strong', null, s.device || '?'), all ? h('span', null, s.user) : null, s.current ? chip(t('sess.this'), 'accent') : null),
            h('div', { class: 'help' }, s.current ? null : [t('sess.seen'), ' ', timeEl(s.last_seen), ' · '], t('sess.expires', { when: fmtRel(s.expires) }))),
          s.current ? null : btn(t('sess.end'), () => end(s), { icon: 'door', cls: 'sm' })));
      }
      clear(box).append(list.length ? ul : h('p', { class: 'muted' }, t('sess.none')));
    } catch (e) {
      clear(box).append(errorPanel(e, load));
    }
  };
  const end = async (s) => {
    const ok = await confirmDialog({ title: t('sess.end.title', { device: s.device }), ic: 'door', lines: [t(all && s.user !== me() ? 'sess.end.other' : 'sess.end.body', { device: s.device, user: s.user })], confirm: t('sess.end') });
    if (!ok) return;
    try {
      await op('session_end', { server: serverId(), id: s.id });
      toast(t('sess.ended', { device: s.device }));
    } catch (e) { clear(box).append(errorPanel(e)); return; }
    load();
  };
  load();
  return box;
}

export function computersDialog() {
  return dialog({
    title: t('acc.computers'), kind: 'info', ic: 'computer', wide: true,
    build: (close) => ({
      body: [h('p', null, t('sess.lead')), sessionList()],
      foot: [btn(t('sess.unknown'), () => { close(); passwordDialog(); }, { icon: 'key' }), btn(t('close'), () => close(), { cls: 'primary' })],
    }),
  });
}

export function serverLinkDialog() {
  const box = h('div', { class: 'stack' }, loading());
  const load = async () => {
    clear(box).append(loading());
    try {
      const r = await op('server_link', { server: serverId() });
      const ta = h('textarea', { class: 'textarea mono', readonly: true, rows: '3', 'aria-label': t('acc.link') }, r.link);
      ta.addEventListener('focus', () => ta.select());
      clear(box).append(ta, h('div', null, copyBtn(r.link, { label: t('invite.copy'), small: false, cls: 'primary' })),
        h('ol', { class: 'num-list' }, h('li', null, t('slink.1')), h('li', null, t('slink.2')), h('li', null, t('slink.3', { user: me() }))),
        h('p', { class: 'help' }, t('slink.safe')));
    } catch (e) {
      clear(box).append(linkError(e, load));
    }
  };
  load();
  return dialog({
    title: t('acc.link'), kind: 'info', ic: 'link', wide: true,
    build: (close) => ({ body: [h('p', null, t('slink.lead')), box], foot: [btn(t('close'), () => close())] }),
  });
}

/** The card shown until an account from before passwords has one. */
export function passwordCard() {
  if (!S.account || S.account.user.password_set || passwordCard.closed || oldServer()) return null;
  const card = h('div', { class: 'banner accent' }, icon('key', 'ic-lg'),
    h('div', { class: 'txt' }, h('strong', null, t('pw.choose')), h('span', null, t('pw.choose.long'))),
    btn(t('pw.choose'), passwordDialog, { icon: 'key', cls: 'primary' }),
    ibtn('x', t('pw.later'), () => { passwordCard.closed = true; card.remove(); }));
  return card;
}

