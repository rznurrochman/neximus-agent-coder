// Transfers as a link between two devices: this machine on the left, the server on the right, an upload cable on
// top and a download cable below. Every transfer is a packet on its cable, as far along as the transfer is.
//   running   -> moves with the progress, the cable carries a flowing light
//   queued    -> waits at the start, dimmed
//   done      -> arrives with a green check, then fades away
//   error     -> stops where it is, red, with a "!"
//   cancelled -> fades away
import { escapeHtml, formatRate } from './ui.js';

const KEEP_MS = { done: 2800, error: 9000, cancelled: 1400 };
const ICON = {
  local: '<rect x="3" y="4" width="18" height="12" rx="2"/><path d="M8 20h8M12 16v4"/>',
  server: '<rect x="4" y="3" width="16" height="7" rx="2"/><rect x="4" y="14" width="16" height="7" rx="2"/><path d="M8 6.5h.01M8 17.5h.01M12 6.5h4M12 17.5h4"/>',
  file: '<path d="M6 3h8l4 4v14H6Z"/><path d="M14 3v4h4"/>',
  dir: '<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z"/>',
};
const svg = (key) => `<svg viewBox="0 0 24 24" aria-hidden="true">${ICON[key]}</svg>`;
const progress = (j) => (j.state === 'done' ? 1 : j.total ? Math.min(1, j.bytes / j.total) : 0);

export class TransferLink {
  constructor(root, { localLabel = 'This machine' } = {}) {
    this.root = root;
    this.els = new Map();
    root.innerHTML = `
      <div class="tl-dev local"><div class="tl-tile">${svg('local')}</div><div class="tl-name"><b>${escapeHtml(localLabel)}</b><span>local</span></div></div>
      <div class="tl-lanes">
        <div class="tl-lane" data-dir="upload"><i class="tl-cable"></i><span class="tl-rate"></span><div class="tl-pkts"></div></div>
        <div class="tl-lane" data-dir="download"><i class="tl-cable"></i><span class="tl-rate"></span><div class="tl-pkts"></div></div>
        <p class="tl-idle">Link is idle: drag files between the panels to send a packet.</p>
      </div>
      <div class="tl-dev remote"><div class="tl-tile">${svg('server')}</div><div class="tl-name"><b data-server>Server</b><span>remote</span></div></div>`;
    this.lanes = { upload: root.querySelector('[data-dir="upload"]'), download: root.querySelector('[data-dir="download"]') };
    this.serverName = root.querySelector('[data-server]');
    this.jobs = [];
    // finished packets fade on their own, without waiting for the next update
    setInterval(() => this.#render(), 1000);
  }

  // name: the server the Files menu is connected to (the right-hand device when nothing is moving)
  setServer(name) {
    this.server = name;
    this.#render();
  }

  setJobs(jobs) {
    this.jobs = jobs;
    this.#render();
  }

  #render() {
    const now = Date.now();
    const shown = this.jobs.filter((j) => j.state === 'running' || j.state === 'queued' || (KEEP_MS[j.state] && j.endedAt && now - j.endedAt < KEEP_MS[j.state]));
    const rate = { upload: 0, download: 0 };
    const active = { upload: false, download: false };
    for (const j of shown) {
      if (j.state !== 'running') continue;
      rate[j.direction] += j.speed || 0;
      active[j.direction] = true;
    }
    for (const dir of ['upload', 'download']) {
      const lane = this.lanes[dir];
      lane.classList.toggle('active', active[dir]);
      lane.querySelector('.tl-rate').innerHTML = `${dir === 'upload' ? '&#9650;' : '&#9660;'} ${formatRate(rate[dir])}`;
    }
    const servers = [...new Set(shown.map((j) => j.serverName).filter(Boolean))];
    this.serverName.textContent = servers.length > 1 ? `${servers.length} servers` : (servers[0] ?? this.server ?? 'Server');
    this.root.classList.toggle('busy', shown.length > 0);

    const keep = new Set();
    // packets of one lane are spread over two rows, so labels of close transfers don't sit on each other
    const row = { upload: 0, download: 0 };
    for (const j of shown) {
      keep.add(j.id);
      let el = this.els.get(j.id);
      if (!el) {
        el = document.createElement('div');
        el.className = 'tl-pkt';
        el.innerHTML = `<span class="tl-chip"></span><span class="tl-label"><b></b><small></small></span>`;
        this.els.set(j.id, el);
      }
      const lane = this.lanes[j.direction];
      if (el.parentElement !== lane.querySelector('.tl-pkts')) lane.querySelector('.tl-pkts').append(el);
      const p = progress(j);
      const at = j.direction === 'upload' ? p : 1 - p;
      el.style.left = `${(at * 100).toFixed(2)}%`;
      el.style.setProperty('--c', j.color ?? '#6ea2ff');
      el.dataset.state = j.state;
      el.dataset.row = String(row[j.direction]++ % 2);
      el.querySelector('.tl-chip').innerHTML = j.state === 'done' ? '&#10003;' : j.state === 'error' ? '!' : svg(j.dir ? 'dir' : 'file');
      el.querySelector('.tl-label b').textContent = `${j.name}${j.dir ? '/' : ''}`;
      el.querySelector('.tl-label small').textContent =
        j.state === 'running' ? `${Math.floor(p * 100)}% · ${formatRate(j.speed)}` : j.state === 'queued' ? 'waiting' : j.state === 'done' ? 'arrived' : j.state === 'error' ? 'failed' : 'cancelled';
      el.title = `${j.direction === 'upload' ? 'Upload to' : 'Download from'} ${j.serverName ?? 'server'}: ${j.name}`;
    }
    for (const [id, el] of this.els) {
      if (keep.has(id)) continue;
      el.remove();
      this.els.delete(id);
    }
  }
}
