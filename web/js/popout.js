import { api, subscribeEvents } from './api.js';
import { mountTerminal, setTerminalFont } from './terminal.js';
import { fillKonsoleHead, fillSshHead, fillTerminalHead, isLive, toast } from './ui.js';

// A terminal in a window of its own: an agent's CLI, an SSH session (kind=ssh) or a Konsole tab (kind=konsole).
const params = new URLSearchParams(location.search);
const id = params.get('id');
const kind = ['ssh', 'konsole'].includes(params.get('kind')) ? params.get('kind') : 'agent';
const KINDS = {
  agent: { list: 'agents', what: 'Agent', title: 'CLI', endpoint: '/ws/term', api: 'agents', actions: ['stop', 'start'] },
  ssh: { list: 'servers', what: 'Server', title: 'SSH', endpoint: '/ws/ssh', api: 'servers', actions: ['disconnect', 'connect'] },
  konsole: { list: 'konsole', what: 'Tab', title: 'Konsole', endpoint: '/ws/konsole', api: 'konsole/tabs', actions: ['stop', 'start'] },
};
const k = KINDS[kind];
const meta = await api('GET', '/api/meta');
let item = null; // the agent, SSH server or Konsole tab shown in this window
let busy = false;
setTerminalFont(meta.settings);
let theme = meta.settings.terminalTheme;
const term = mountTerminal(document.getElementById('drawer-term'), id, { theme, endpoint: k.endpoint, what: k.what.toLowerCase() });

const fill = () => (kind === 'ssh' ? fillSshHead(item, busy) : kind === 'konsole' ? fillKonsoleHead(item, busy) : fillTerminalHead(item, meta, busy));

subscribeEvents({
  [k.list]: (view) => {
    const list = kind === 'konsole' ? view.tabs : view;
    item = list.find((x) => x.id === id) ?? null;
    if (!item) {
      document.getElementById('drawer-title').textContent = `${k.what} not found`;
      return;
    }
    document.title = `${item.name || item.display} - Neximus ${k.title}`;
    if (kind === 'konsole' && (item.theme || meta.settings.terminalTheme) !== theme) {
      theme = item.theme || meta.settings.terminalTheme;
      term.setTheme(theme);
    }
    fill();
  },
});

document.getElementById('drawer-toggle').addEventListener('click', async () => {
  if (!item) return;
  busy = true;
  fill();
  const action = isLive(item.status) ? k.actions[0] : k.actions[1];
  try {
    const result = await api('POST', `/api/${k.api}/${encodeURIComponent(id)}/${action}`);
    if (result?.warning) toast(result.warning, 'error');
  } catch (err) {
    toast(err.message, 'error');
  } finally {
    busy = false;
    fill();
    term.focus();
  }
});

term.focus();
