// The extra key row of the terminals on touch screens (and in the Android app): a phone keyboard has no Esc, Tab,
// Ctrl, Alt or arrows, which shells, vim and the agent CLIs need. One row for the whole page, shown above the
// keyboard while a terminal has the focus; every terminal of terminal.js hooks itself in with attachExtraKeys().
// Ctrl and Alt are sticky: they apply to the next key, from the row or from the phone's keyboard.
import { isTouch } from './native.js';

const KEYS = [
  ['Esc', 'esc'],
  ['Tab', 'tab'],
  ['Ctrl', 'ctrl'],
  ['Alt', 'alt'],
  ['↑', 'up'],
  ['↓', 'down'],
  ['←', 'left'],
  ['→', 'right'],
  ['/', '/'],
  ['|', '|'],
  ['~', '~'],
  ['-', '-'],
  ['Home', 'home'],
  ['End', 'end'],
  ['PgUp', 'pgup'],
  ['PgDn', 'pgdn'],
];
// cursor keys: the letter of CSI / SS3 sequences; Home / End too
const CURSOR = { up: 'A', down: 'B', right: 'C', left: 'D', home: 'H', end: 'F' };
const TILDE = { pgup: 5, pgdn: 6 };

let row = null;
let active = null; // { term, send } of the focused terminal
const mods = { ctrl: false, alt: false };
let hideTimer = 0;

function build() {
  row = document.createElement('div');
  row.className = 'xkeys';
  row.hidden = true;
  row.setAttribute('role', 'toolbar');
  row.setAttribute('aria-label', 'Terminal keys');
  row.innerHTML = KEYS.map(([label, key]) => `<button type="button" class="xkey${key === 'ctrl' || key === 'alt' ? ' mod' : ''}" data-key="${key}" tabindex="-1" aria-label="${label === '|' ? 'Pipe' : label}"${key === 'ctrl' || key === 'alt' ? ' aria-pressed="false"' : ''}>${label}</button>`).join('');
  // a press must not take the focus from the terminal: the phone's keyboard would close
  row.addEventListener('pointerdown', (e) => e.preventDefault());
  row.addEventListener('mousedown', (e) => e.preventDefault());
  row.addEventListener('click', (e) => {
    const b = e.target.closest('[data-key]');
    if (!b || !active) return;
    press(b.dataset.key);
    active.term.focus();
  });
  document.body.append(row);
  const vv = window.visualViewport;
  vv?.addEventListener('resize', place);
  vv?.addEventListener('scroll', place);
  addEventListener('resize', place);
}

// Sits on top of the keyboard: when the browser only shrinks the visual viewport, the row follows it.
function place() {
  if (!row || row.hidden) return;
  const vv = window.visualViewport;
  const below = vv ? Math.max(0, window.innerHeight - vv.height - vv.offsetTop) : 0;
  row.style.bottom = `${Math.round(below)}px`;
}

function paintMods() {
  for (const k of ['ctrl', 'alt']) {
    const b = row?.querySelector(`[data-key="${k}"]`);
    if (!b) continue;
    b.classList.toggle('on', mods[k]);
    b.setAttribute('aria-pressed', String(mods[k]));
  }
}

function clearMods() {
  if (!mods.ctrl && !mods.alt) return;
  mods.ctrl = false;
  mods.alt = false;
  paintMods();
}

// The xterm modifier number of a CSI sequence: 1 + shift(1) + alt(2) + ctrl(4)
const modNumber = () => 1 + (mods.alt ? 2 : 0) + (mods.ctrl ? 4 : 0);

function press(key) {
  if (key === 'ctrl' || key === 'alt') {
    mods[key] = !mods[key];
    paintMods();
    return;
  }
  const { term, send } = active;
  let data;
  if (key in CURSOR) {
    const m = modNumber();
    const appMode = term.modes?.applicationCursorKeysMode;
    data = m > 1 ? `\x1b[1;${m}${CURSOR[key]}` : appMode ? `\x1bO${CURSOR[key]}` : `\x1b[${CURSOR[key]}`;
  } else if (key in TILDE) {
    const m = modNumber();
    data = m > 1 ? `\x1b[${TILDE[key]};${m}~` : `\x1b[${TILDE[key]}~`;
  } else if (key === 'esc') {
    data = mods.alt ? '\x1b\x1b' : '\x1b';
  } else if (key === 'tab') {
    data = mods.alt ? '\x1b\t' : '\t';
  } else {
    data = applyMods(key);
  }
  clearMods();
  send(data);
}

// Ctrl and Alt on typed text: Ctrl+C is ETX, Alt+x is ESC x. Applies to one key press, so pasted text (more than
// one character) goes through untouched and keeps the modifiers for the next key.
function applyMods(data) {
  if (!mods.ctrl && !mods.alt) return data;
  if ([...data].length !== 1) return data;
  let out = data;
  if (mods.ctrl) {
    const c = data.toLowerCase();
    if (c >= 'a' && c <= 'z') out = String.fromCharCode(c.charCodeAt(0) - 96);
    else if (c === ' ' || c === '@' || c === '2') out = '\x00';
    else if (c === '[' || c === '3') out = '\x1b';
    else if (c === '\\' || c === '4') out = '\x1c';
    else if (c === ']' || c === '5') out = '\x1d';
    else if (c === '^' || c === '6') out = '\x1e';
    else if (c === '_' || c === '-' || c === '7' || c === '/') out = '\x1f';
    else if (c === '?' || c === '8') out = '\x7f';
  }
  if (mods.alt) out = `\x1b${out}`;
  return out;
}

function show(entry) {
  clearTimeout(hideTimer);
  if (!row) build();
  active = entry;
  if (row.hidden) {
    row.hidden = false;
    document.body.classList.add('xkeys-on');
  }
  place();
}

function hideSoon(entry) {
  clearTimeout(hideTimer);
  hideTimer = setTimeout(() => {
    if (active !== entry || !row) return;
    active = null;
    clearMods();
    row.hidden = true;
    document.body.classList.remove('xkeys-on');
  }, 150);
}

// Hooks a terminal (an xterm.js Terminal that is open) to the row. `send` types raw input into its program.
// Returns `input(data)`: what the terminal's own onData must pass through, so a sticky Ctrl / Alt applies to the
// next key typed on the phone's keyboard; and `dispose()`.
export function attachExtraKeys(term, send) {
  const entry = { term, send };
  const textarea = term.textarea;
  const onFocus = () => isTouch() && show(entry);
  const onBlur = () => hideSoon(entry);
  textarea?.addEventListener('focus', onFocus);
  textarea?.addEventListener('blur', onBlur);
  if (textarea && document.activeElement === textarea) onFocus();
  return {
    input(data) {
      if (active !== entry || (!mods.ctrl && !mods.alt) || [...data].length !== 1) return data;
      const out = applyMods(data);
      clearMods();
      return out;
    },
    dispose() {
      textarea?.removeEventListener('focus', onFocus);
      textarea?.removeEventListener('blur', onBlur);
      if (active === entry) hideSoon(entry);
    },
  };
}
