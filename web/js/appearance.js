// Light / Dark / System appearance, chosen per device (this browser or desktop app) and kept in localStorage.
// The inline script in each page's <head> applies the saved choice before the CSS paints; this module
// keeps it up to date: a new choice, the OS switching between light and dark, another window changing it.
// <html data-theme="light|dark"> is the resolved look, data-theme-mode the choice. Listeners get 'neximus:theme'.

const KEY = 'neximus.theme';
export const MODES = ['light', 'dark', 'system'];
export const MODE_LABELS = { light: 'Light', dark: 'Dark', system: 'System' };
const media = window.matchMedia('(prefers-color-scheme: light)');

function read() {
  try {
    const v = localStorage.getItem(KEY);
    return MODES.includes(v) ? v : 'system';
  } catch {
    return 'system';
  }
}

let mode = read();

export const themeMode = () => mode;
/** 'light' or 'dark': what is on screen now. */
export const resolvedTheme = () => (mode === 'system' ? (media.matches ? 'light' : 'dark') : mode);

function apply() {
  const root = document.documentElement;
  const theme = resolvedTheme();
  const changed = root.dataset.theme !== theme || root.dataset.themeMode !== mode;
  root.dataset.theme = theme;
  root.dataset.themeMode = mode;
  let meta = document.querySelector('meta[name="theme-color"]');
  if (!meta) {
    meta = document.createElement('meta');
    meta.name = 'theme-color';
    document.head.append(meta);
  }
  meta.content = theme === 'light' ? '#edf2fa' : '#01030a';
  if (changed) window.dispatchEvent(new CustomEvent('neximus:theme', { detail: { mode, theme } }));
}

export function setThemeMode(next) {
  if (!MODES.includes(next)) return;
  mode = next;
  try {
    localStorage.setItem(KEY, next);
  } catch {}
  apply();
}

/** Light -> Dark -> System -> Light. */
export const cycleThemeMode = () => setThemeMode(MODES[(MODES.indexOf(mode) + 1) % MODES.length]);

export function onThemeChange(fn) {
  const handler = (e) => fn(e.detail);
  window.addEventListener('neximus:theme', handler);
  return () => window.removeEventListener('neximus:theme', handler);
}

media.addEventListener('change', () => mode === 'system' && apply());
// another window of the same dashboard (a pop-out terminal, a second tab) changed it
window.addEventListener('storage', (e) => {
  if (e.key !== KEY) return;
  mode = read();
  apply();
});
apply();
