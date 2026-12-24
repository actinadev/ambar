// Turkish and English; the texts are in tr.js and en.js. Turkish is written for people, not
// translated word by word: everyday words, "sen", short sentences.
//
// GLOSSARY: use these words everywhere, in both languages.
//
//   concept            Türkçe                          English                      Perforce
//   ─────────────────  ──────────────────────────────  ───────────────────────────  ──────────────
//   sync               Son hali al                     Get latest                   Get Latest
//   submit             Gönder / gönderim               Submit                       Submit
//   edit (checkout)    Kilitle                         Lock                         Check Out + Lock
//   unlock             Kilidi bırak                    Release lock                 Unlock / Revert Unchanged
//   force unlock       Kilidi zorla kaldır             Force-release lock
//   revert             Değişikliği geri al             Undo changes                 Revert
//   rollback           Bu hale geri dön                Bring this version back      Rollback
//   restore (trash)    Geri getir                      Restore
//   change (#n)        gönderim                        change                       changelist
//   conflict           çakışma                         conflict                     resolve
//   lock               kilit                           lock
//   lockable file      kilitlenerek çalışılan dosya    lock-to-edit file            +l
//   workspace          bilgisayarındaki kopya          your copy                    workspace
//   shelf / shelve     raf / rafa kaldır               shelf / shelve               Shelve
//   unshelve           raftan indir                    unshelve                     Unshelve
//   trash              çöp                             trash
//   server             sunucu                          server                       depot
//   host a project     projeyi paylaş                  host a project
//   invite             davet                           invite
//   reset invite       parola sıfırlama daveti         password reset invite
//   server link        sunucu bağlantısı               server link
//   sign in / out      giriş yap / çıkış yap           sign in / sign out
//   user name          kullanıcı adı                   user name
//   password           parola                          password
//   session            giriş yapılmış bilgisayar       signed-in computer
//   AI agent           yapay zekâ ajanı ("AI" rozeti)  AI agent ("AI" badge)
//   admin/member/viewer  yönetici / üye / izleyici     admin / member / viewer
//
// In the texts:
//   {name}         a value
//   one|other      plural by {n} (English only)
//   [[lock:kilit]] the word "kilit" with the explanation of `term.lock` (use rich(), not t())
//   **word**       bold (rich() only)
//
// scripts/check-i18n.mjs checks that both languages have the same keys and that no key is missing.

import { tr } from './tr.js';
import { en } from './en.js';

const DICT = { tr, en };
const KEY = 'ambar.lang';
const NUMERIC = new Set(['n', 'total', 'files', 'c', 'o', 's']);
let override = null;

/** 'auto' | 'tr' | 'en' */
export function langSetting() {
  return override || localStorage.getItem(KEY) || 'auto';
}

export function lang() {
  const s = langSetting();
  if (s === 'tr' || s === 'en') return s;
  return (navigator.language || 'en').toLowerCase().startsWith('tr') ? 'tr' : 'en';
}

export function setLang(v) {
  override = null;
  if (v === 'auto') localStorage.removeItem(KEY); else localStorage.setItem(KEY, v);
}

/** For this page load only (hash parameter). */
export function overrideLang(v) {
  if (v === 'tr' || v === 'en' || v === 'auto') override = v;
}

export function has(key) {
  return key in DICT[lang()];
}

/** The text with its plural chosen, before the values are filled in. */
export function template(key, vars) {
  const s = DICT[lang()][key] ?? en[key];
  if (s == null) return key;
  if (!s.includes('|')) return s;
  const [one, other] = s.split('|');
  return vars && vars.n === 1 ? one : other;
}

export function fill(s, vars) {
  if (!vars) return s;
  return s.replace(/\{(\w+)\}/g, (m, k) => {
    if (!(k in vars)) return m;
    const v = vars[k];
    return typeof v === 'number' && NUMERIC.has(k) ? new Intl.NumberFormat(lang()).format(v) : String(v);
  });
}

export function t(key, vars) {
  return fill(template(key, vars), vars);
}
