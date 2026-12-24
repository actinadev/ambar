// Theme: 'dark' (default), 'light' or 'system' (follows prefers-color-scheme).

const KEY = 'ambar.theme';
const media = window.matchMedia('(prefers-color-scheme: light)');
let override = null;

export function themeSetting() {
  return override || localStorage.getItem(KEY) || 'dark';
}

export function applyTheme() {
  const s = themeSetting();
  const eff = s === 'system' ? (media.matches ? 'light' : 'dark') : s;
  document.documentElement.dataset.theme = eff;
  return eff;
}

export function setTheme(v) {
  override = null;
  localStorage.setItem(KEY, v);
  applyTheme();
}

/** For one page load only (hash parameter), not stored. */
export function overrideTheme(v) {
  if (v === 'dark' || v === 'light' || v === 'system') override = v;
  applyTheme();
}

export function currentTheme() {
  return document.documentElement.dataset.theme;
}

media.addEventListener('change', applyTheme);
