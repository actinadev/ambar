// Before a project is open: the start screen, hosting, joining, signing in, getting a project.

import { t } from './i18n.js';
import { h, icon, btn, ibtn, chip, clear, fmtBytes, fmtNum, toast, field, textField, checkbox, append } from './dom.js';
import { S, op, act, pickFolder, loading, errorPanel, problems, hooks, refreshStart, refreshHosting, extLink, OpError } from './core.js';
import { startServer, oldServerNotice } from './actions.js';
import { inviteForm, viaTailscale } from './invite.js';
import { passwordField, newPassword, loginError, forgot, forgetServer } from './auth.js';
import { lookControls, installApp } from './settings.js';
import { updateNotice } from './update.js';

function page(...kids) {
  return h('main', { class: 'start', id: 'main' }, kids);
}

const serverOf = (id) => S.start.servers.find((x) => x.server_id === id);
const folderName = (p) => p.replace(/\\/g, '/').replace(/\/+$/, '').split('/').pop();

// ───────────────────────────── Start ─────────────────────────────

export function StartView() {
  const s = S.start;
  const first = !s.servers.length && !s.workspaces.length;
  const choice = (to, ic, key) => h('button', { type: 'button', class: 'choice', onclick: () => hooks.go(to) }, icon(ic, 'ic-xl'),
    h('span', { class: 'b' }, h('strong', null, t(key)), h('span', null, t(key + '.long'))), icon('chevron'));
  const choices = h('div', { class: 'choices' + (first ? '' : ' compact') },
    choice('/host', 'server', 'start.host'), choice('/join', 'link', 'start.join'), choice('/signin', 'key', 'start.signin'));
  const known = s.workspaces.length ? h('section', { class: 'known' }, h('h2', null, t('start.known')), h('div', { class: 'boxed' }, s.workspaces.map((w) => h('button', { type: 'button', class: 'wsrow', onclick: () => hooks.openWorkspace(w.root) },
    icon('folder', 'ic-lg'), h('span', { class: 'b' }, h('strong', null, w.project), h('span', { class: 'r' }, w.root)),
    serverOf(w.server_id) ? h('span', { class: 'muted small' }, serverOf(w.server_id).name) : null, icon('chevron'))))) : null;
  const servers = s.servers.length ? h('section', { class: 'known' }, h('h2', null, t('start.servers')), h('div', { class: 'boxed' }, s.servers.map((sv) => h('div', { class: 'wsrow' }, icon('server', 'ic-lg'),
    h('span', { class: 'b' }, h('strong', null, sv.name), h('span', { class: 'r' }, sv.user, ' · ', t('role.' + sv.role))),
    btn(t('start.get_project'), () => hooks.go('/get', { server: sv.server_id }), { icon: 'sync', cls: 'sm' }),
    s.hosting && s.hosting.server_id === sv.server_id ? null : ibtn('x', t('forget.btn'), () => forgetServer(sv.server_id), { cls: 'sm' }))))) : null;
  const again = async () => { await startServer(t('srv.starting')); await Promise.all([refreshStart(), refreshHosting()]); hooks.render(); };
  const canInstall = S.app && S.app.can_install && !S.app.installed;
  return { el: page(
    h('div', { class: 'start-in' + (first ? ' first' : '') },
      h('header', { class: 'start-head' }, h('span', { class: 'logo' }, icon('logo')), h('div', null, h('h1', null, 'Ambar'), h('p', null, t('start.tagline')))),
      !s.hosting && s.hosting_error ? errorPanel(new OpError(s.hosting_error), again, t('host.error')) : null,
      updateNotice(), oldServerNotice(),
      known, servers,
      h('section', { class: 'known' }, h('h2', null, t(first ? 'start.first' : 'start.else')), choices),
      h('footer', { class: 'start-foot' }, lookControls(),
        canInstall ? h('div', { class: 'set-row' }, h('span', { class: 'help grow' }, t('inst.short')), btn(t('inst.btn'), async () => { if (await installApp()) hooks.render(); }, { icon: 'plus', cls: 'sm' })) : null))) };
}

// ───────────────────────────── shared bits ─────────────────────────────

function wizard(title, labels, cur, onback) {
  return [h('div', { class: 'wiz-top' }, onback ? btn(t('back'), onback, { icon: 'back', cls: 'sm ghost' }) : null, h('h1', { id: 'vh' }, title)),
    labels ? h('ol', { class: 'steps', 'aria-label': t('wiz.steps') }, labels.map((l, i) =>
      h('li', { 'aria-current': i + 1 === cur ? 'step' : null, class: i + 1 < cur ? 'done' : '' }, h('span', { class: 'n' }, i + 1 < cur ? icon('check') : String(i + 1)), l))) : null].filter(Boolean);
}

function folderField(value, onChange, label, help) {
  const input = h('input', { class: 'input mono', value, placeholder: t('folder.ph'), autocomplete: 'off', spellcheck: 'false' });
  input.addEventListener('input', () => onChange(input.value));
  const el = field(label, h('div', { class: 'pick' }, input, btn(t('folder.pick'), async () => {
    const p = await pickFolder();
    if (p) { input.value = p; el.setError(null); onChange(p); }
  }, { icon: 'folder' })), help);
  return el;
}

export function tailscalePanel(ts, recheck) {
  if (ts && ts.running) {
    return h('div', { class: 'notice ok ts' }, icon('check'), h('div', { class: 'body' }, h('strong', null, t('ts.ok')), h('span', { class: 'mono small' }, [ts.dns_name, ts.address].filter(Boolean).join(' · '))));
  }
  const missing = !ts || !ts.installed;
  return h('div', { class: 'notice warn ts' }, icon('alert'), h('div', { class: 'body' },
    h('strong', null, t(missing ? 'ts.missing' : 'ts.stopped')),
    missing ? h('ol', { class: 'num-list' }, h('li', null, t('ts.install.1'), ' ', extLink('https://tailscale.com/download')), h('li', null, t('ts.install.2')), h('li', null, t('ts.install.3')))
      : h('ol', { class: 'num-list' }, h('li', null, t('ts.login.1')), h('li', null, t('ts.login.2'))),
    h('div', null, btn(t('ts.recheck'), recheck, { icon: 'refresh', cls: 'sm' }))));
}

// ───────────────────────────── Host ─────────────────────────────

const freshHost = () => ({ step: 1, name: '', user: '', folder: '', project: '', edited: false, mode: 'tailscale', ws: null, scan: null, message: '' });
let H = freshHost();

export function HostView() {
  const root = h('div', { class: 'wizard' });
  const el = page(root);
  let tsTimer = null;
  // Someone who already hosts has a server, a name and a password; they only add a project.
  const hosting = () => S.start.hosting;

  function render() {
    clearInterval(tsTimer);
    clear(root);
    const labels = hosting() && H.step === 1 ? [t('host.s.project'), t('host.s.first'), t('host.s.invite')] : [t('host.s.account'), t('host.s.project'), t('host.s.first'), t('host.s.invite')];
    const at = labels.length === 3 ? 1 : H.step;
    append(root, wizard(t('start.host'), labels, at, H.step === 1 ? () => hooks.go('/start') : H.step === 2 && !hosting() ? () => { H.step = 1; render(); } : null));
    root.append(H.step === 1 && !hosting() ? account() : H.step <= 2 ? project() : H.step === 3 ? firstSubmit() : invite());
  }

  function account() {
    const name = textField(t('host.team'), H.name, { ph: t('host.team.ph'), help: t('host.team.help'), autofocus: true, oninput: (v) => { H.name = v; } });
    const user = textField(t('host.you'), H.user, { ph: t('host.you.ph'), help: t('host.you.help'), autocomplete: 'username', oninput: (v) => { H.user = v; np.one.repaint(); } });
    const np = newPassword(() => user.input.value, { label: t('signin.password') });
    const tsBox = h('div');
    const paintTs = () => clear(tsBox).append(tailscalePanel(S.start.tailscale, async () => { await refreshStart(); paintTs(); }));
    paintTs();
    tsTimer = setInterval(async () => {
      if (!tsBox.isConnected || S.start.tailscale && S.start.tailscale.running) return;
      await refreshStart();
      paintTs();
    }, 5000);
    const radio = (value, extra, badge) => h('label', { class: 'radio' },
      h('input', { type: 'radio', name: 'mode', value, checked: H.mode === value, onchange: () => { H.mode = value; } }),
      h('span', { class: 'b' }, h('span', { class: 't' }, t('mode.' + value), badge), h('span', { class: 'd' }, t('mode.' + value + '.long', { port: 7420 })), extra));
    return h('form', { class: 'form', novalidate: true, onsubmit: (e) => {
      e.preventDefault();
      if (!H.name.trim()) { name.setError(t('required')); return; }
      if (!H.user.trim()) { user.setError(t('required')); return; }
      const pw = np.check();
      if (!pw) return;
      createServer(pw, user, np);
    } },
    h('p', { class: 'help' }, t('host.lead')),
    h('div', { class: 'form-row' }, name, user),
    h('div', { class: 'form-row' }, np.els),
    h('p', { class: 'help' }, t('host.pw.help')),
    h('fieldset', { class: 'stack' }, h('legend', { class: 'field-label' }, t('host.mode')), h('div', { class: 'radios' },
      radio('tailscale', tsBox, chip(t('recommended'), 'ok')), radio('lan'), radio('public', h('span', { class: 'warn-text small' }, t('mode.public.warn'))))),
    h('div', { class: 'form-acts' }, btn(t('host.go'), null, { icon: 'server', cls: 'primary', type: 'submit' })));
  }

  async function createServer(password, user, np) {
    const r = await startServer(t('busy.host'), { name: H.name.trim(), user: H.user.trim(), password, mode: H.mode }, (e) => {
      if (e.code === 'password_required') { np.one.setError(t('pw.refused')); return true; }
      if (e.code === 'invalid') {
        if (/password/i.test(e.message)) np.one.setError(t('pw.refused')); else user.setError(t('host.user.bad'));
        return true;
      }
      return false;
    });
    if (!r) return;
    await Promise.all([refreshStart(), refreshHosting()]);
    if (!S.start.hosting) S.start.hosting = { server_id: r.server_id, name: r.name, addresses: r.addresses, port: r.port };
    H.step = 2;
    render();
  }

  function project() {
    const proj = textField(t('host.project'), H.project, { help: t('host.project.help'), oninput: (v) => { H.project = v; H.edited = true; } });
    const folder = folderField(H.folder, (v) => { H.folder = v; if (!H.edited) { H.project = folderName(v); proj.input.value = H.project; } }, t('host.folder'), t('host.folder.help'));
    return h('form', { class: 'form', novalidate: true, onsubmit: (e) => {
      e.preventDefault();
      if (!H.folder.trim()) { folder.setError(t('required')); return; }
      create();
    } },
    h('div', { class: 'notice ok' }, icon('server'), h('div', { class: 'body' }, h('strong', null, t('host.running', { name: hosting().name })), h('span', null, t('host.running.long')))),
    folder, proj,
    h('div', { class: 'form-acts' }, btn(t('host.create'), null, { icon: 'chevron', cls: 'primary', type: 'submit' })));
  }

  async function create() {
    const ok = await act(t('busy.create'), async () => {
      const args = { dir: H.folder.trim() };
      if (H.project.trim()) args.name = H.project.trim();
      if (hosting().server_id) args.server = hosting().server_id;
      H.ws = await op('create', args, { dir: null });
      const st = await op('status', {}, { dir: H.ws.root });
      H.scan = { files: st.changes.length, size: st.changes.reduce((a, f) => a + (f.size || 0), 0), lockable: st.changes.filter((f) => f.lockable).length };
      return true;
    });
    if (ok) { await refreshStart(); H.step = 3; render(); }
  }

  function firstSubmit() {
    const sc = H.scan;
    const msg = textField(t('submit.label'), H.message || t('host.first.msg'), { max: 200, oninput: (v) => { H.message = v; } });
    const stat = (v, l) => h('div', null, h('strong', null, v), h('span', null, l));
    return h('div', { class: 'form' },
      h('div', { class: 'notice ok' }, icon('check'), h('div', { class: 'body' }, h('strong', null, t('host.created', { name: H.ws.project.name })),
        h('span', null, H.ws.project.engine === 'other' ? t('host.engine.none') : t('host.engine', { engine: t('engine.' + H.ws.project.engine) })))),
      h('p', null, t(sc.files ? 'host.first.long' : 'host.first.empty')),
      sc.files ? h('div', { class: 'bigstat' }, stat(fmtNum(sc.files), t('host.files')), stat(fmtBytes(sc.size), t('host.size')), stat(fmtNum(sc.lockable), t('host.lockable'))) : null,
      sc.size > 5e9 || sc.files > 20000 ? h('div', { class: 'notice info' }, icon('info'), h('div', { class: 'body' }, t('host.first.big'))) : null,
      sc.files ? msg : null,
      h('div', { class: 'form-acts' }, btn(t(sc.files ? 'host.skip' : 'next'), () => { H.step = 4; render(); }, { cls: sc.files ? '' : 'primary' }),
        sc.files ? btn(t('host.first.go', { n: sc.files }), async () => {
          const r = await act(t('busy.submit'), () => op('submit', { message: (H.message || '').trim() || t('host.first.msg') }, { dir: H.ws.root }));
          if (r) { toast(t('submit.done', { change: r.change, n: r.files })); H.step = 4; render(); }
        }, { icon: 'submit', cls: 'primary' }) : null));
  }

  function invite() {
    return h('div', { class: 'form' },
      h('h2', null, t('host.invite')), h('p', { class: 'help' }, t('invite.lead')),
      inviteForm({ server: H.ws.server_id || hosting() && hosting().server_id, dir: H.ws.root }),
      h('div', { class: 'form-acts' }, btn(t('host.open'), () => { const root0 = H.ws.root; H = freshHost(); hooks.openWorkspace(root0); }, { icon: 'chevron', cls: 'primary' })));
  }

  render();
  return { el, destroy: () => clearInterval(tsTimer) };
}

// ───────────────────────────── links ─────────────────────────────

/** What chat programs do to links: whitespace, quotes, <…>, trailing slash. */
export function cleanLink(s) {
  return (s || '').replace(/\s+/g, '').replace(/^[<"'`]+|[>"'`]+$/g, '').replace(/\/+$/, '');
}

/** {kind: 'join'|'server', a: [addresses], p: port, n: name} or null. */
export function decodeLink(s) {
  const m = /^ambar:\/\/(join|server)\/([A-Za-z0-9_-]+)$/.exec(cleanLink(s));
  if (!m) return null;
  try {
    const b = m[2].replace(/-/g, '+').replace(/_/g, '/');
    const bytes = Uint8Array.from(atob(b + '='.repeat((4 - b.length % 4) % 4)), (c) => c.charCodeAt(0));
    const j = JSON.parse(new TextDecoder().decode(bytes));
    return j && Array.isArray(j.a) && j.a.every((a) => typeof a === 'string') ? { kind: m[1], a: j.a, p: j.p, n: typeof j.n === 'string' ? j.n : '' } : null;
  } catch {
    return null;
  }
}

/** Below a link box: what the link is, and Tailscale's state when it needs it. */
function linkPreview(box, value, want, repaint) {
  clear(box);
  if (!value.trim()) return null;
  const link = decodeLink(value);
  if (!link) {
    box.append(h('div', { class: 'notice bad' }, icon('alert'), h('div', { class: 'body' }, h('strong', null, t('join.bad')), h('span', null, t('join.bad.hint')))));
    return null;
  }
  if (link.kind !== want) {
    box.append(h('div', { class: 'notice info' }, icon('info'), h('div', { class: 'body' }, h('span', null, t(link.kind === 'server' ? 'join.is_server' : 'signin.is_invite')),
      h('div', null, btn(t(link.kind === 'server' ? 'start.signin' : 'start.join'), () => hooks.go(link.kind === 'server' ? '/signin' : '/join', { link: cleanLink(value) }), { cls: 'sm primary' })))));
    return null;
  }
  const ts = S.start.tailscale;
  if (viaTailscale(link.a) && !(ts && ts.running)) box.append(tailscalePanel(ts, async () => { await refreshStart(); repaint(); }));
  return link;
}

/** After signing in: back to the open project of that server, or on to choosing one. */
function afterLogin(entry) {
  S.signedOut = false;
  S.account = null;
  const open = S.start.workspaces.find((w) => w.root === S.dir && w.server_id === entry.server_id) || S.start.workspaces.find((w) => w.server_id === entry.server_id);
  if (open) hooks.openWorkspace(open.root); else hooks.go('/get', { server: entry.server_id });
}

// ───────────────────────────── Join ─────────────────────────────

const J = { link: '', name: '', edited: false };

export function JoinView(params) {
  if (params.link) Object.assign(J, { link: params.link, name: '', edited: false });
  const root = h('div', { class: 'wizard' });
  const el = page(root);
  const box = h('div', { class: 'stack' });
  const errBox = h('div');
  const link = h('textarea', { class: 'textarea mono', rows: '3', placeholder: 'ambar://join/…', spellcheck: 'false', autofocus: !J.link });
  link.value = J.link;
  const linkF = field(t('join.link'), link, t('join.link.help'));
  const name = textField(t('signin.user'), J.name, { help: t('join.name.help'), autocomplete: 'username', oninput: (v) => { J.name = v; J.edited = true; pw.repaint(); } });
  const pw = passwordField(t('signin.password'), { rules: () => name.input.value, autocomplete: 'new-password' });
  const remember = checkbox(t('signin.remember'), true, null, t('signin.remember.long'));
  const rest = h('div', { class: 'stack-lg' }, h('div', { class: 'form-row' }, name, pw),
    h('div', { class: 'notice info' }, icon('key'), h('div', { class: 'body' }, h('strong', null, t('join.pw.which')), h('ul', { class: 'bullets' }, h('li', null, t('join.pw.new')), h('li', null, t('join.pw.have')), h('li', null, t('join.pw.reset'))))),
    remember);
  const paint = () => {
    const d = linkPreview(box, link.value, 'join', paint);
    if (d && d.n && !J.edited) { J.name = d.n; name.input.value = d.n; }
    if (d) box.prepend(h('p', { class: 'ok-text' }, icon('check'), d.n ? t('join.ok', { name: d.n }) : t('join.ok.noname')));
    rest.hidden = !d;
    pw.repaint();
    return d;
  };
  link.addEventListener('input', () => { J.link = link.value; paint(); });
  const go = async () => {
    if (!paint()) { linkF.setError(link.value.trim() ? null : t('required')); return; }
    if (!name.input.value.trim()) { name.setError(t('required')); return; }
    if (!pw.valid()) { pw.setError(t('pw.weak')); return; }
    clear(errBox);
    const r = await act(t('busy.join'), () => op('join', { link: cleanLink(link.value), name: name.input.value.trim(), password: pw.input.value, remember: remember.input.checked }, { dir: null, quiet: true }), { onError: (e) => {
      const only = e.code === 'invalid' && /(?:to the account|a new password for) (.+?), not /.exec(e.message);
      if (only) {
        J.name = only[1];
        name.input.value = only[1];
        name.setError(t('join.err.only', { name: only[1] }));
      } else if (e.code === 'invalid' && /password/i.test(e.message)) pw.setError(t('pw.refused'));
      else if (e.code === 'invalid' && /user name/i.test(e.message)) name.setError(t('host.user.bad'));
      else if (e.code === 'already_exists' && /already has an account/.test(e.message)) linkF.setError(t('join.err.role'));
      else if (e.code === 'bad_login') pw.setError(t('join.err.have', { name: name.input.value.trim() }));
      else if (e.code === 'password_required') pw.setError(t('join.err.need'));
      else if (e.code === 'unauthorized') linkF.setError(t('join.err.used'));
      else if (e.code === 'already_exists') name.setError(t('join.err.taken', { name: name.input.value.trim() }));
      else clear(errBox).append(errorPanel(e));
      return true;
    } });
    if (!r) return;
    Object.assign(J, { link: '', name: '', edited: false });
    await refreshStart();
    hooks.go('/get', { server: r.server_id, from: 'join' });
  };
  append(root, wizard(t('start.join'), [t('join.s1'), t('join.s2'), t('join.s3')], 1, () => hooks.go('/start')));
  root.append(h('form', { class: 'form', novalidate: true, onsubmit: (e) => { e.preventDefault(); go(); } }, linkF, box, rest, errBox,
    h('div', { class: 'form-acts' }, btn(t('join.go'), null, { icon: 'link', cls: 'primary', type: 'submit' }))));
  paint();
  return { el };
}

// ───────────────────────────── Sign in ─────────────────────────────

export function SignInView(params) {
  const servers = S.start.servers;
  let pickedId = params.link || params.other ? '' : params.server || (servers[0] && servers[0].server_id) || '';
  const root = h('div', { class: 'wizard narrow' });
  const box = h('div', { class: 'stack' });
  const errBox = h('div');
  const link = h('textarea', { class: 'textarea mono', rows: '3', placeholder: 'ambar://server/…', spellcheck: 'false' });
  link.value = params.link || '';
  const linkF = field(t('signin.link'), link, t('signin.link.help'));
  const user = textField(t('signin.user'), serverOf(pickedId)?.user || '', { autocomplete: 'username' });
  const pw = passwordField(t('signin.password'));
  const remember = checkbox(t('signin.remember'), true, null, t('signin.remember.long'));
  const pick = servers.length ? h('select', { class: 'select', onchange: () => { pickedId = pick.value; user.input.value = serverOf(pickedId)?.user || ''; paint(); } },
    servers.map((s) => h('option', { value: s.server_id, selected: s.server_id === pickedId }, s.name)), h('option', { value: '', selected: !pickedId }, t('signin.other'))) : null;
  const paint = () => {
    linkF.hidden = !!pickedId;
    if (pickedId) { clear(box); return true; }
    return linkPreview(box, link.value, 'server', paint);
  };
  link.addEventListener('input', paint);
  const go = async () => {
    if (!paint()) { linkF.setError(link.value.trim() ? null : t('required')); return; }
    if (!user.input.value.trim()) { user.setError(t('required')); return; }
    if (!pw.input.value) { pw.setError(t('required')); return; }
    clear(errBox);
    const args = { user: user.input.value.trim(), password: pw.input.value, remember: remember.input.checked };
    if (pickedId) args.server = pickedId; else args.link = cleanLink(link.value);
    const r = await act(t('busy.signin'), () => op('login', args, { dir: null, quiet: true }), { onError: (e) => { loginError(e, pw, errBox); return true; } });
    if (!r) return;
    await refreshStart();
    toast(t('signin.done'));
    afterLogin(r);
  };
  append(root, wizard(t('signin.title'), null, 0, () => hooks.go('/start')));
  root.append(h('form', { class: 'form', novalidate: true, onsubmit: (e) => { e.preventDefault(); go(); } },
    pick ? field(t('signin.server'), pick) : null, linkF, box, user, pw, remember, forgot(), errBox,
    h('div', { class: 'form-acts' }, btn(t('signin.btn'), null, { icon: 'key', cls: 'primary', type: 'submit' }))));
  paint();
  requestAnimationFrame(() => (pickedId || params.link ? user.input.value ? pw.input : user.input : link).focus());
  return { el: page(root) };
}

// ───────────────────────────── Get a project ─────────────────────────────

export function GetView(params) {
  const server = serverOf(params.server) || S.start.servers[0];
  const root = h('div', { class: 'wizard' });
  const el = page(root);
  if (!server) { requestAnimationFrame(() => hooks.go('/start')); return { el }; }
  let project = null;
  let folder = '';
  const top = (step) => append(clear(root), wizard(t(params.from ? 'start.join' : 'start.get_project'), params.from ? [t('join.s1'), t('join.s2'), t('join.s3')] : [t('join.s2'), t('join.s3')], params.from ? step + 1 : step, step === 1 ? () => hooks.go('/start') : null));

  function choose() {
    top(1);
    const box = h('div', { class: 'radios' }, loading());
    const folderF = folderField(folder, (v) => { folder = v; }, t('join.folder'), t('join.folder.help'));
    const go = btn(t('join.clone'), null, { icon: 'sync', cls: 'primary', type: 'submit', disabled: true });
    root.append(h('form', { class: 'form', novalidate: true, onsubmit: (e) => { e.preventDefault(); if (!folder.trim()) { folderF.setError(t('required')); return; } clone(); } },
      h('div', { class: 'notice ok' }, icon('server'), h('div', { class: 'body' }, h('strong', null, t('join.connected', { name: server.name })), h('span', null, t('join.as', { user: server.user, role: t('role.' + server.role) })))),
      h('fieldset', { class: 'stack' }, h('legend', { class: 'field-label' }, t('join.project')), box), folderF,
      h('div', { class: 'form-acts' }, go)));
    const load = async () => {
      try {
        const list = await op('projects', { server: server.server_id }, { dir: null });
        clear(box);
        if (!list.length) { box.append(h('div', { class: 'notice warn' }, icon('info'), h('div', { class: 'body' }, t('join.noprojects')))); return; }
        const here = (p) => S.start.workspaces.find((w) => w.server_id === server.server_id && w.project === p.name);
        project = (list.find((p) => !here(p)) || list[0]).name;
        for (const p of list) {
          const w = here(p);
          box.append(h('label', { class: 'radio' }, h('input', { type: 'radio', name: 'proj', value: p.name, checked: project === p.name, onchange: () => { project = p.name; } }),
            h('span', { class: 'b' }, h('span', { class: 't' }, p.name, chip(t('engine.' + p.engine)), w ? chip(t('join.have'), 'info') : null),
              h('span', { class: 'd' }, t('join.projmeta', { n: p.files, size: fmtBytes(p.size) }), w ? ' · ' + w.root : '')),
            w ? btn(t('fa.open'), (e) => { e.preventDefault(); hooks.openWorkspace(w.root); }, { cls: list.every(here) ? 'sm primary' : 'sm' }) : null));
        }
        // Everything is here already (after a password reset, say): opening it is the way on.
        go.classList.toggle('primary', !list.every(here));
        go.disabled = false;
      } catch (e) { clear(box).append(errorPanel(e, load)); }
    };
    load();
  }

  async function clone() {
    const r = await act(t('busy.clone'), () => op('clone', { project, dir: folder.trim(), server: server.server_id }, { dir: null }));
    if (!r) return;
    await refreshStart();
    top(2);
    const skipped = r.skipped || [];
    root.append(h('div', { class: 'form' },
      h('div', { class: 'notice ok' }, icon('check'), h('div', { class: 'body' }, h('strong', null, t('join.done', { name: project })), h('span', null, t('join.done.long', { n: r.updated, size: fmtBytes(r.downloaded_bytes) })))),
      skipped.length ? h('div', { class: 'notice warn' }, icon('alert'), h('div', { class: 'body' }, h('strong', null, t('sync.skipped', { n: skipped.length })), h('ul', { class: 'bullets small' }, problems(skipped).slice(0, 20).map((p) => h('li', null, p.path, ': ', p.msg))))) : null,
      h('h2', null, t('join.how')), h('ol', { class: 'num-list' }, h('li', null, t('join.how.1')), h('li', null, t('join.how.2')), h('li', null, t('join.how.3'))),
      h('div', { class: 'form-acts' }, btn(t('host.open'), () => hooks.openWorkspace(r.root || folder.trim()), { icon: 'chevron', cls: 'primary' }))));
  }

  choose();
  return { el };
}
