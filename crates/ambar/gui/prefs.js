// What this window remembers between visits (panel sizes, watched locks, hidden hints).
// Everything goes through here, so that the place it is kept can change in one spot.
// Nothing secret, and nothing the app cannot do without.

const PREFIX = 'ambar.';
const memory = new Map();

export function getPref(key, fallback = null) {
  try {
    const v = localStorage.getItem(PREFIX + key);
    return v == null ? fallback : JSON.parse(v);
  } catch {
    return memory.has(key) ? memory.get(key) : fallback;
  }
}

export function setPref(key, value) {
  memory.set(key, value);
  try {
    if (value == null) localStorage.removeItem(PREFIX + key);
    else localStorage.setItem(PREFIX + key, JSON.stringify(value));
  } catch { /* storage switched off: kept in memory for this session */ }
}
