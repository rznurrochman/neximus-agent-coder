import { Terminal } from '/vendor/xterm/lib/xterm.mjs';
import { FitAddon } from '/vendor/xterm-addon-fit/lib/addon-fit.mjs';
import { WebglAddon } from '/vendor/xterm-addon-webgl/lib/addon-webgl.mjs';
import { wsUrl } from './api.js';
import { THEMES, themeFor } from './themes.js';
import { onThemeChange } from './appearance.js';
import { attachExtraKeys } from './extra-keys.js';

// The terminal font (Settings > Terminal): a key of TERMINAL_FONTS or a font name typed in, and a size in px. Every
// choice falls back to JetBrains Mono, which ships with Neximus (public/fonts), so a phone or another PC without the
// font still gets a sharp monospace font with the same cell width, and a symbols Nerd Font for prompt icons.
// Only "Mono" Nerd Fonts are listed: the plain ones draw icons two cells wide, which overlap the next letter.
export const TERMINAL_FONTS = {
  jetbrains: { label: 'JetBrains Mono (built in)', family: "'JetBrains Mono'" },
  caskaydia: { label: 'CaskaydiaCove Nerd Font Mono', family: "'CaskaydiaCove Nerd Font Mono', 'CaskaydiaCove NFM'" },
  jetbrainsNerd: { label: 'JetBrainsMono Nerd Font Mono', family: "'JetBrainsMono Nerd Font Mono', 'JetBrainsMono NFM'" },
  meslo: { label: 'MesloLGS NF', family: "'MesloLGS NF', 'MesloLGM Nerd Font Mono'" },
  cascadia: { label: 'Cascadia Mono', family: "'Cascadia Mono'" },
  fira: { label: 'Fira Code', family: "'Fira Code', 'FiraCode Nerd Font Mono'" },
  hack: { label: 'Hack', family: "'Hack', 'Hack Nerd Font Mono'" },
  dejavu: { label: 'DejaVu Sans Mono', family: "'DejaVu Sans Mono'" },
  consolas: { label: 'Consolas', family: 'Consolas' },
  menlo: { label: 'Menlo / SF Mono', family: "Menlo, 'SF Mono'" },
  system: { label: "This device's monospace", family: 'monospace' },
};
export const TERMINAL_FONT_SIZES = [11, 12, 13, 14, 15, 16, 17, 18, 20];
const FALLBACK = "'JetBrains Mono', 'Symbols Nerd Font Mono', 'Symbols Nerd Font', 'Segoe UI Symbol', monospace";
let font = { family: `${TERMINAL_FONTS.jetbrains.family}, ${FALLBACK}`, size: 14 };
const mounted = new Set(); // the terminals on this page, re-styled when the font changes

export function fontFamilyOf(choice) {
  const known = TERMINAL_FONTS[choice];
  const typed = !known && String(choice ?? '').trim().replace(/['";{}]/g, '');
  const first = known ? known.family : typed ? `'${typed}'` : TERMINAL_FONTS.jetbrains.family;
  return first === 'monospace' ? 'monospace' : `${first}, ${FALLBACK}`;
}

// Applies the terminal font of the settings to every terminal on the page (and to the ones mounted later).
export function setTerminalFont(settings = {}) {
  const size = Number(settings.terminalFontSize);
  font = { family: fontFamilyOf(settings.terminalFont), size: size >= 8 && size <= 32 ? size : 14 };
  const ready = loadFonts();
  for (const m of mounted) ready.then(() => m.restyle());
}

// The built-in font is a web font: xterm measures its cells once, so it must have loaded first (or the cells come
// out the width of the fallback font, and letters overlap or drift apart). Waits at most 1.5 s.
function loadFonts() {
  if (!document.fonts?.load) return Promise.resolve();
  const want = [`${font.size}px ${font.family}`, `bold ${font.size}px ${font.family}`];
  return Promise.race([Promise.all(want.map((f) => document.fonts.load(f).catch(() => {}))), new Promise((r) => setTimeout(r, 1500))]);
}

// True when this device has the font (it draws differently from both generic fallbacks).
export function fontInstalled(family) {
  if (family === 'monospace') return true;
  const ctx = document.createElement('canvas').getContext('2d');
  if (!ctx) return true;
  const sample = 'mmmmmmmmmmlli10OQ@#';
  return ['monospace', 'serif'].some((base) => {
    ctx.font = `32px ${base}`;
    const a = ctx.measureText(sample).width;
    ctx.font = `32px ${family.split(',')[0]}, ${base}`;
    return ctx.measureText(sample).width !== a;
  });
}

// Attaches an xterm.js view to a pseudo-terminal on the server: an agent's (/ws/term) or an SSH session's (/ws/ssh).
export function mountTerminal(container, id, { theme = 'auto', endpoint = '/ws/term', what = 'agent' } = {}) {
  const term = new Terminal({
    fontFamily: font.family,
    fontSize: font.size,
    cursorBlink: true,
    scrollback: 5000,
    customGlyphs: true,
    // icons and symbols wider than a cell are drawn smaller instead of over the next letter
    rescaleOverlappingGlyphs: true,
    theme: themeFor(theme),
  });
  const fit = new FitAddon();
  term.loadAddon(fit);
  container.style.background = themeFor(theme).background;
  // 'auto' follows the dashboard: repaint when Light / Dark flips
  let themeKey = theme;
  const stopFollowing = onThemeChange(() => {
    if (themeKey !== 'auto' && themeKey in THEMES) return;
    term.options.theme = themeFor(themeKey);
    container.style.background = themeFor(themeKey).background;
  });

  // GPU renderer: faster, and draws Powerline/box glyphs itself so prompts look right without a Nerd Font. When the
  // GPU context is lost (driver reset, too many contexts) it is made again rather than left on the slow DOM renderer.
  let webgl = null;
  const useWebgl = () => {
    try {
      webgl = new WebglAddon();
      webgl.onContextLoss(() => {
        webgl?.dispose();
        webgl = null;
        if (!disposed) setTimeout(useWebgl, 500);
      });
      term.loadAddon(webgl);
    } catch {
      webgl = null; // no WebGL: the default DOM renderer still works
    }
  };
  let opened = false;
  // the key row of touch screens (Esc, Tab, Ctrl, arrows...), once the terminal has its text area
  let keys = null;
  const open = () => {
    if (opened || disposed) return;
    opened = true;
    term.open(container);
    keys = attachExtraKeys(term, (d) => send({ t: 'in', d }));
    useWebgl();
    doFit();
  };
  loadFonts().then(open);

  let ws = null;
  let disposed = false;
  let retry = 0;

  const send = (msg) => {
    if (ws?.readyState !== WebSocket.OPEN) return false;
    ws.send(JSON.stringify(msg));
    return true;
  };
  // The size goes to the program once dragging stops: every new size makes a full-screen program (Claude Code, vim)
  // draw its whole screen again, which during a drag is dozens of redraws a second.
  let sizeTimer = 0;
  let sentSize = '';
  const sendSize = () => {
    clearTimeout(sizeTimer);
    sizeTimer = setTimeout(() => {
      const size = `${term.cols}x${term.rows}`;
      if (size === sentSize && ws?.readyState === WebSocket.OPEN) return;
      if (send({ t: 'resize', cols: term.cols, rows: term.rows })) sentSize = size;
    }, 90);
  };
  // fitted at most once a frame while the container is being resized
  let fitFrame = 0;
  const doFit = () => {
    if (!opened || fitFrame) return;
    fitFrame = requestAnimationFrame(() => {
      fitFrame = 0;
      if (!disposed && container.clientWidth > 0 && container.clientHeight > 0) fit.fit();
    });
  };

  const connect = () => {
    ws = new WebSocket(wsUrl(`${endpoint}?id=${encodeURIComponent(id)}`));
    ws.onopen = () => {
      retry = 0;
      sentSize = '';
      doFit();
      sendSize();
    };
    ws.onmessage = (ev) => {
      const msg = JSON.parse(ev.data);
      if (msg.t === 'replay') {
        term.reset();
        term.write(msg.d);
      } else if (msg.t === 'reset') {
        term.reset();
        sendSize();
      } else if (msg.t === 'out') {
        term.write(msg.d);
      }
    };
    ws.onclose = (ev) => {
      if (disposed) return;
      if (ev.code === 4404) {
        term.write(`\r\n\x1b[31m[neximus] this ${what} no longer exists\x1b[0m\r\n`);
        return;
      }
      setTimeout(connect, Math.min(5000, 400 * 2 ** retry++));
    };
  };

  term.onData((d) => send({ t: 'in', d: keys ? keys.input(d) : d }));
  term.onResize(sendSize);
  const observer = new ResizeObserver(doFit);
  observer.observe(container);
  connect();

  const view = {
    focus: () => term.focus(),
    fit: doFit,
    selection: () => term.getSelection(),
    // what the terminal shows and keeps in its scrollback, as plain text (the last `max` lines)
    text(max = 2000) {
      const buffer = term.buffer.active;
      const lines = [];
      for (let i = Math.max(0, buffer.length - max); i < buffer.length; i++) {
        const line = buffer.getLine(i);
        if (!line) continue;
        // a long line the terminal wrapped is one line again
        if (line.isWrapped && lines.length) lines[lines.length - 1] += line.translateToString(false);
        else lines.push(line.translateToString(false));
      }
      return lines.map((l) => l.trimEnd()).join('\n').replace(/\s+$/, '');
    },
    // types text as a paste (bracketed when the program asked for it, so line breaks don't submit early)
    paste: (text) => term.paste(text),
    // types raw input, as keystrokes (e.g. "\r" for Enter)
    send: (d) => send({ t: 'in', d }),
    setTheme(key) {
      themeKey = key;
      term.options.theme = themeFor(key);
      container.style.background = themeFor(key).background;
    },
    // the font of the settings changed: new cell size, so the program gets the new rows and columns
    restyle() {
      if (disposed) return;
      term.options.fontFamily = font.family;
      term.options.fontSize = font.size;
      webgl?.clearTextureAtlas?.();
      doFit();
    },
    dispose() {
      disposed = true;
      mounted.delete(view);
      clearTimeout(sizeTimer);
      cancelAnimationFrame(fitFrame);
      stopFollowing();
      observer.disconnect();
      keys?.dispose();
      ws?.close();
      term.dispose();
    },
  };
  mounted.add(view);
  return view;
}
