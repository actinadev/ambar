// "Tell me when it is free" and "a teammate submitted": both watch the status the app polls anyway.

import { t } from './i18n.js';
import { toast, baseName, firstLine } from './dom.js';
import { S, op, me, ws, notify, hooks } from './core.js';
import { getPref, setPref } from './prefs.js';

const KEY = 'watch';                    // { workspace id: { path: user } }
const all = () => getPref(KEY, {});

export function isWatched(path) {
  const w = ws();
  return !!(w && all()[w.workspace] && path in all()[w.workspace]);
}

export function watchLock(path, user, on) {
  const w = ws();
  if (!w) return;
  const a = all();
  const mine = a[w.workspace] || {};
  if (on) mine[path] = user; else delete mine[path];
  if (Object.keys(mine).length) a[w.workspace] = mine; else delete a[w.workspace];
  setPref(KEY, a);
  if (on) toast(t('watch.set', { user, name: baseName(path) }), 'info');
}

export const submitsOn = () => getPref('notify.submits', true);
export const setSubmits = (v) => setPref('notify.submits', v);

let seenDir = null;
let seenHead = 0;

/** Call after every successful status while online. */
export async function onStatusForNotify(editFiles) {
  const s = S.status;
  if (!s || !s.online) return;
  freed(s, editFiles);
  if (seenDir !== S.dir) { seenDir = S.dir; seenHead = s.head; return; }
  if (s.head <= seenHead) return;
  const from = seenHead;
  seenHead = s.head;
  if (!submitsOn()) return;
  let list;
  try { list = await op('history', { limit: Math.min(50, s.head - from) }, { quiet: true }); } catch { return; }
  const news = list.filter((c) => c.change > from && c.user !== me());
  if (!news.length) return;
  const c = news[0];
  const title = news.length === 1 ? t('note.submit', { user: c.user }) : t('note.submits', { n: news.length });
  const body = firstLine(c.message) || t('hist.nomsg');
  toast(title + ': ' + body, 'info', { label: t('note.look'), fn: () => hooks.go('/history', { change: c.change }) }, 9000);
  notify(title, body);
}

function freed(s, editFiles) {
  const mine = all()[s.workspace.workspace];
  if (!mine) return;
  const held = new Set(s.others.map((l) => l.path));
  for (const [path, user] of Object.entries(mine)) {
    if (held.has(path)) continue;
    watchLock(path, user, false);
    const text = t('watch.free', { name: baseName(path), user });
    toast(text, 'ok', { label: t('act.edit'), fn: () => editFiles([path]) }, 15000);
    notify(t('watch.free.title'), text);
  }
}
