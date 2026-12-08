// Terminal colour schemes (ANSI palette) for the embedded CLI. Keys match TERMINAL_THEMES on the server.
// 'auto' follows the dashboard's Light / Dark appearance: Neximus Light or Neximus.
import { resolvedTheme } from './appearance.js';

const palette = (colors) => {
  const names = ['black', 'red', 'green', 'yellow', 'blue', 'magenta', 'cyan', 'white'];
  const out = {};
  names.forEach((n, i) => {
    out[n] = colors[i];
    out[`bright${n[0].toUpperCase()}${n.slice(1)}`] = colors[i + 8];
  });
  return out;
};

export const THEMES = {
  auto: {
    label: 'Auto (follow app)',
    get theme() {
      return THEMES[resolvedTheme() === 'light' ? 'neximus-light' : 'neximus'].theme;
    },
  },
  neximus: {
    label: 'Neximus',
    theme: {
      background: '#060912',
      foreground: '#e6e8f0',
      cursor: '#7cb2ff',
      cursorAccent: '#060912',
      selectionBackground: '#1e3a6b',
      ...palette([
        '#1a2233', '#ff5470', '#4ade80', '#facc15', '#60a5fa', '#c084fc', '#22d3ee', '#e5e7eb',
        '#64748b', '#fca5a5', '#86efac', '#fde68a', '#93c5fd', '#d8b4fe', '#67e8f9', '#ffffff',
      ]),
    },
  },
  'neximus-light': {
    label: 'Neximus Light',
    theme: {
      background: '#fbfcff',
      foreground: '#1b2540',
      cursor: '#2f6bff',
      cursorAccent: '#fbfcff',
      selectionBackground: '#cfdcfb',
      ...palette([
        '#1b2540', '#d1243f', '#11823b', '#9a6700', '#1f5fe0', '#8a3ffc', '#0b7a8c', '#b9c3d6',
        '#5d6b86', '#e5485f', '#1a9c4b', '#b58100', '#3b78ff', '#a259ff', '#0f93a8', '#8c97ad',
      ]),
    },
  },
  'one-half-light': {
    label: 'One Half Light',
    theme: {
      background: '#fafafa',
      foreground: '#383a42',
      cursor: '#526fff',
      selectionBackground: '#e5e5e6',
      ...palette([
        '#383a42', '#e45649', '#50a14f', '#c18401', '#0184bc', '#a626a4', '#0997b3', '#a0a1a7',
        '#4f525e', '#e06c75', '#3e953a', '#b07a00', '#61afef', '#c678dd', '#56b6c2', '#bdbec2',
      ]),
    },
  },
  'one-half-dark': {
    label: 'One Half Dark',
    theme: {
      background: '#282c34',
      foreground: '#dcdfe4',
      cursor: '#a3b3cc',
      selectionBackground: '#474e5d',
      ...palette([
        '#282c34', '#e06c75', '#98c379', '#e5c07b', '#61afef', '#c678dd', '#56b6c2', '#dcdfe4',
        '#5a6374', '#e06c75', '#98c379', '#e5c07b', '#61afef', '#c678dd', '#56b6c2', '#dcdfe4',
      ]),
    },
  },
  dracula: {
    label: 'Dracula',
    theme: {
      background: '#282a36',
      foreground: '#f8f8f2',
      cursor: '#f8f8f2',
      selectionBackground: '#44475a',
      ...palette([
        '#21222c', '#ff5555', '#50fa7b', '#f1fa8c', '#bd93f9', '#ff79c6', '#8be9fd', '#f8f8f2',
        '#6272a4', '#ff6e6e', '#69ff94', '#ffffa5', '#d6acff', '#ff92df', '#a4ffff', '#ffffff',
      ]),
    },
  },
  catppuccin: {
    label: 'Catppuccin Mocha',
    theme: {
      background: '#1e1e2e',
      foreground: '#cdd6f4',
      cursor: '#f5e0dc',
      selectionBackground: '#585b70',
      ...palette([
        '#45475a', '#f38ba8', '#a6e3a1', '#f9e2af', '#89b4fa', '#f5c2e7', '#94e2d5', '#bac2de',
        '#585b70', '#f38ba8', '#a6e3a1', '#f9e2af', '#89b4fa', '#f5c2e7', '#94e2d5', '#a6adc8',
      ]),
    },
  },
  'tokyo-night': {
    label: 'Tokyo Night',
    theme: {
      background: '#1a1b26',
      foreground: '#c0caf5',
      cursor: '#c0caf5',
      selectionBackground: '#33467c',
      ...palette([
        '#15161e', '#f7768e', '#9ece6a', '#e0af68', '#7aa2f7', '#bb9af7', '#7dcfff', '#a9b1d6',
        '#414868', '#f7768e', '#9ece6a', '#e0af68', '#7aa2f7', '#bb9af7', '#7dcfff', '#c0caf5',
      ]),
    },
  },
  campbell: {
    label: 'Campbell (Windows)',
    theme: {
      background: '#0c0c0c',
      foreground: '#cccccc',
      cursor: '#ffffff',
      selectionBackground: '#3a3a3a',
      ...palette([
        '#0c0c0c', '#c50f1f', '#13a10e', '#c19c00', '#0037da', '#881798', '#3a96dd', '#cccccc',
        '#767676', '#e74856', '#16c60c', '#f9f1a5', '#3b78ff', '#b4009e', '#61d6d6', '#f2f2f2',
      ]),
    },
  },
};

export const themeFor = (key) => (THEMES[key] ?? THEMES.auto).theme;

// The 16 ANSI colours, for previews in Settings.
export const swatches = (key) => {
  const t = themeFor(key);
  const names = ['black', 'red', 'green', 'yellow', 'blue', 'magenta', 'cyan', 'white'];
  return [...names.map((n) => t[n]), ...names.map((n) => t[`bright${n[0].toUpperCase()}${n.slice(1)}`])];
};
