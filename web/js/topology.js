// The Agents menu as a network: Neximus in the middle as the hub, every agent a device wired to it with
// right-angled cables. A working agent has packets running along its cable, one waiting for you shows a letter,
// a stopped one hangs on a dashed cable. Pan by dragging the background, zoom with the wheel.
// Every agent is drawn as a little robot in its pod and the hub as their mothership (robot.js, agents.css).
import { escapeHtml, moodOf, statusInfo } from './ui.js';
import { MOTHERSHIP_SVG, ROBOT_SVG, applyLook, ensureDefs, hash, moodChanged, play, resolveLook } from './robot.js';

const TILE = 32; // radius of an agent's pod
const HUB = 34; // half the width of the hub (cables leave the mothership's sides here)
const HUB_Y = 20; // and its top / bottom
const HEAD_ROOM = 64; // the robot's head (and antenna) stick out above its pod
const RADIUS = 14; // of the bends in a cable
const LABEL_W = 190; // room a label takes beside its tile (for fitting)

const ICON = {
  claude: '<path d="M12 3v4M12 17v4M3 12h4M17 12h4M5.6 5.6l2.8 2.8M15.6 15.6l2.8 2.8M18.4 5.6l-2.8 2.8M8.4 15.6l-2.8 2.8"/>',
  agy: '<circle cx="12" cy="12" r="3"/><ellipse cx="12" cy="12" rx="9" ry="4" transform="rotate(-30 12 12)"/>',
  gemini: '<path d="M12 3c.8 4.6 4.4 8.2 9 9-4.6.8-8.2 4.4-9 9-.8-4.6-4.4-8.2-9-9 4.6-.8 8.2-4.4 9-9Z"/>',
  codex: '<path d="M12 3 20 7.5v9L12 21l-8-4.5v-9Z"/><path d="m10 10-2 2 2 2M14 10l2 2-2 2"/>',
  terminal: '<rect x="3" y="4" width="18" height="16" rx="2"/><path d="m7 9 3 3-3 3M13 15h4"/>',
  opencode: '<rect x="5" y="3" width="14" height="18" rx="1"/><rect x="9" y="7" width="6" height="10"/>',
  custom: '<rect x="4" y="4" width="16" height="16" rx="3"/><path d="M9 9h6v6H9z"/>',
  none: '<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z"/><path d="M10.5 11.2a1.6 1.6 0 1 1 2.3 1.4c-.5.3-.8.6-.8 1.1M12 16h.01"/>',
  mail: '<rect x="3" y="5" width="18" height="14" rx="2"/><path d="m3 7 9 6 9-6"/>',
};
export const icon = (key, cls = '') => `<svg class="${cls}" viewBox="0 0 24 24" aria-hidden="true">${ICON[key] ?? ICON.custom}</svg>`;
const clamp = (v, lo, hi) => Math.max(lo, Math.min(hi, v));

export class AgentTopology {
  constructor(root, { types, hubName = 'Neximus', hubSub = '', onSelect = () => {}, onOpen = () => {}, onZoom = () => {} }) {
    this.root = root;
    this.types = types;
    this.onSelect = onSelect;
    this.onOpen = onOpen;
    this.onZoom = onZoom;
    this.agents = [];
    this.todoCounts = new Map();
    this.nodes = new Map(); // id -> { el, x, y, side }
    this.selectedId = null;
    this.focusId = null;
    this.filter = null; // ids that match the sidebar search
    this.typeFilter = null; // one agent type, from the dock
    this.view = { x: 0, y: 0, k: 1 };
    this.userMoved = false;
    this.layoutKey = '';
    this.loaded = false; // robots added after the first render fly in
    ensureDefs();

    root.innerHTML = `
      <div class="topo-world">
        <svg class="topo-wires" overflow="visible" aria-hidden="true"></svg>
        <div class="topo-packets"></div>
        <div class="topo-nodes">
          <div class="tnode hub" data-hub>
            <div class="tnode-tile">${MOTHERSHIP_SVG}</div>
            <div class="tnode-label"><b>${escapeHtml(hubName)}</b><span data-hub-sub>${escapeHtml(hubSub)}</span></div>
          </div>
        </div>
      </div>`;
    this.world = root.querySelector('.topo-world');
    this.svg = root.querySelector('.topo-wires');
    this.packets = root.querySelector('.topo-packets');
    this.nodesEl = root.querySelector('.topo-nodes');
    this.hubSub = root.querySelector('[data-hub-sub]');

    this.nodesEl.addEventListener('click', (e) => {
      const id = e.target.closest('.tnode[data-id]')?.dataset.id;
      if (id) this.onSelect(id);
    });
    this.nodesEl.addEventListener('dblclick', (e) => {
      const id = e.target.closest('.tnode[data-id]')?.dataset.id;
      if (id) this.onOpen(id);
    });
    this.#panAndZoom();
    new ResizeObserver(() => {
      if (!this.root.clientWidth) return;
      if (!this.userMoved) this.fit(false);
      else this.#apply();
    }).observe(root);
  }

  setTypes(types) {
    this.types = types;
  }

  setHub(sub) {
    this.hubSub.textContent = sub;
  }

  setAgents(agents) {
    this.agents = agents;
    const key = agents.map((a) => a.id).join(',');
    if (key !== this.layoutKey) {
      this.layoutKey = key;
      this.#layout();
      if (!this.userMoved) this.fit(false);
    }
    this.#update();
    this.loaded = true;
  }

  setTodoCounts(counts) {
    this.todoCounts = counts;
    this.#update();
  }

  select(id) {
    if (id === this.selectedId) return;
    this.selectedId = id;
    this.#update();
  }

  setFilter(ids) {
    this.filter = ids;
    this.#update();
  }

  setTypeFilter(type) {
    this.typeFilter = type;
    this.#update();
  }

  // The agent whose window is open: it stays bright, the rest of the network steps back.
  setFocus(id) {
    this.focusId = id;
    this.root.classList.toggle('focused', Boolean(id));
    this.#update();
  }

  // ---------- layout ----------

  // Agents sit on one ellipse around the hub (two when there are many), in the order of the list.
  #layout() {
    const n = this.agents.length;
    const pos = [];
    const ring = (count, rx, ry, start) => {
      for (let i = 0; i < count; i++) {
        const a = -Math.PI / 2 + start + (i * 2 * Math.PI) / count;
        pos.push({ x: Math.round(Math.cos(a) * rx), y: Math.round(Math.sin(a) * ry) });
      }
    };
    const R = clamp(260 + n * 18, 300, 520);
    if (n <= 14) ring(n, R, R * 0.64, n % 2 ? 0 : Math.PI / Math.max(n, 1));
    else {
      const inner = Math.ceil(n * 0.4);
      ring(inner, R * 0.72, R * 0.48, Math.PI / inner);
      ring(n - inner, R * 1.35, R * 0.86, 0);
    }

    const keep = new Set();
    this.agents.forEach((agent, i) => {
      const p = pos[i];
      keep.add(agent.id);
      let node = this.nodes.get(agent.id);
      if (!node) {
        const el = document.createElement('div');
        el.className = 'tnode robot';
        el.dataset.id = agent.id;
        el.innerHTML = `
          <div class="tnode-tile">${ROBOT_SVG}<span class="tnode-ico"></span><span class="tnode-mail">${icon('mail')}</span><b class="tnode-todo"></b></div>
          <div class="tnode-label"><b></b><span></span></div>`;
        this.nodesEl.append(el);
        node = { el, mood: null, lookKey: '' };
        this.nodes.set(agent.id, node);
        if (this.loaded) play(el, 'arrive');
      }
      node.x = p.x;
      node.y = p.y;
      node.side = p.x < -8 ? 'left' : 'right';
      node.el.style.transform = `translate(${p.x}px, ${p.y}px)`;
      node.el.dataset.side = node.side;
      node.wire = this.#wire(p);
    });
    for (const [id, node] of this.nodes) {
      if (keep.has(id)) continue;
      node.el.remove();
      this.nodes.delete(id);
    }
    this.svg.innerHTML = this.agents
      .map((a) => {
        const w = this.nodes.get(a.id).wire;
        return `<g class="wire" data-id="${escapeHtml(a.id)}"><path class="wire-glow" d="${w.d}"/><path class="wire-line" d="${w.d}"/><circle class="port" cx="${w.a[0]}" cy="${w.a[1]}" r="4"/><circle class="port" cx="${w.b[0]}" cy="${w.b[1]}" r="4"/></g>`;
      })
      .join('');
    this.packets.innerHTML = '';
    this.packetKey = '';
  }

  // A right-angled cable from a port of the hub to the side of the agent's tile.
  #wire({ x: nx, y: ny }) {
    if (Math.abs(ny) >= Math.abs(nx) * 0.55) {
      const sy = Math.sign(ny) || 1;
      const py = sy * HUB_Y;
      if (Math.abs(nx) <= 22) {
        const px = nx;
        return { d: `M${px} ${py} V${ny - sy * TILE}`, a: [px, py], b: [px, ny - sy * TILE] };
      }
      const px = clamp(nx * 0.07, -24, 24);
      const sx = Math.sign(nx - px);
      const ex = nx - sx * TILE;
      return { d: `M${px} ${py} V${ny - sy * RADIUS} Q${px} ${ny} ${px + sx * RADIUS} ${ny} H${ex}`, a: [px, py], b: [ex, ny] };
    }
    const sx = Math.sign(nx) || 1;
    const px = sx * HUB;
    if (Math.abs(ny) <= 22) {
      const py = ny;
      return { d: `M${px} ${py} H${nx - sx * TILE}`, a: [px, py], b: [nx - sx * TILE, py] };
    }
    const py = clamp(ny * 0.07, -24, 24);
    const sy = Math.sign(ny - py);
    const ey = ny - sy * TILE;
    return { d: `M${px} ${py} H${nx - sx * RADIUS} Q${nx} ${py} ${nx} ${py + sy * RADIUS} V${ey}`, a: [px, py], b: [nx, ey] };
  }

  // ---------- state of each agent ----------

  #update() {
    const live = [];
    for (const agent of this.agents) {
      const node = this.nodes.get(agent.id);
      if (!node) continue;
      const mood = moodOf(agent.status);
      const info = statusInfo(agent.status);
      const type = this.types[agent.type];
      const dim = (this.filter && !this.filter.has(agent.id)) || (this.typeFilter && agent.type !== this.typeFilter);
      const el = node.el;
      const look = resolveLook(agent, this.types);
      const lookKey = `${look.accent}|${look.body}|${look.accessory}|${look.companion}`;
      if (lookKey !== node.lookKey) {
        node.lookKey = lookKey;
        applyLook(el, look, hash(agent.id));
      }
      moodChanged(el, node.mood, mood);
      node.mood = mood;
      el.dataset.mood = mood;
      el.style.setProperty('--c', type?.color ?? '#94a3b8');
      el.classList.toggle('selected', agent.id === this.selectedId);
      el.classList.toggle('focus', agent.id === this.focusId);
      el.classList.toggle('dim', Boolean(dim));
      el.title = `${agent.name}\n${agent.folder}\n${type?.label ?? agent.type} · ${info.label}`;
      const ico = el.querySelector('.tnode-ico');
      if (ico.dataset.type !== agent.type) {
        ico.dataset.type = agent.type;
        ico.innerHTML = icon(ICON[agent.type] ? agent.type : 'custom');
      }
      const label = el.querySelector('.tnode-label');
      label.firstElementChild.textContent = agent.name;
      label.lastElementChild.textContent = `${type?.label ?? agent.type} · ${info.label}`;
      label.lastElementChild.style.color = mood === 'off' ? '' : info.color;
      const open = this.todoCounts.get(agent.id) ?? 0;
      const badge = el.querySelector('.tnode-todo');
      badge.textContent = open ? String(open) : '';
      badge.title = open ? `${open} open todo${open === 1 ? '' : 's'}` : '';

      const wire = this.svg.querySelector(`.wire[data-id="${CSS.escape(agent.id)}"]`);
      if (wire) {
        wire.dataset.mood = mood;
        wire.classList.toggle('selected', agent.id === this.selectedId);
        wire.classList.toggle('focus', agent.id === this.focusId);
        wire.classList.toggle('dim', Boolean(dim));
      }
      if (mood === 'working' || agent.id === this.selectedId) live.push({ id: agent.id, mood, selected: agent.id === this.selectedId });
    }
    this.#packets(live);
  }

  // Packets on the cables of working agents, and a flare on the selected one. Only rebuilt when that set changes,
  // so the animations keep running smoothly between updates.
  #packets(live) {
    const key = live.map((p) => `${p.id}:${p.mood}:${p.selected ? 1 : 0}`).join('|');
    if (key === this.packetKey) return;
    this.packetKey = key;
    this.packets.innerHTML = live
      .map(({ id, mood, selected }) => {
        const d = this.nodes.get(id)?.wire.d;
        if (!d) return '';
        const path = `path('${d}')`;
        const out = [];
        if (mood === 'working') {
          for (let i = 0; i < 2; i++) out.push(`<i class="packet" style="offset-path:${path};animation-delay:${-i * 0.9}s"></i>`);
        }
        if (selected) out.push(`<i class="flare" style="offset-path:${path}"></i>`);
        return out.join('');
      })
      .join('');
  }

  // ---------- view: fit, zoom, pan ----------

  #apply(animate = false) {
    const { x, y, k } = this.view;
    const cx = this.root.clientWidth / 2;
    const cy = this.root.clientHeight / 2;
    this.world.classList.toggle('animate', animate);
    this.world.style.transform = `translate(${cx + x}px, ${cy + y}px) scale(${k})`;
    this.onZoom(k);
  }

  fit(animate = true) {
    const w = this.root.clientWidth;
    const h = this.root.clientHeight;
    if (!w || !h) return;
    let minX = -HUB - 60;
    let maxX = HUB + 60;
    let minY = -HUB - 16;
    let maxY = HUB + 50;
    for (const node of this.nodes.values()) {
      minX = Math.min(minX, node.x - TILE - (node.side === 'left' ? LABEL_W : 0));
      maxX = Math.max(maxX, node.x + TILE + (node.side === 'right' ? LABEL_W : 0));
      minY = Math.min(minY, node.y - HEAD_ROOM);
      maxY = Math.max(maxY, node.y + TILE + 12);
    }
    // room for the tools on the left, the hint on top and the dock at the bottom
    const padL = 84;
    const padR = 30;
    const padT = 56;
    const padB = 110;
    const k = clamp(Math.min((w - padL - padR) / (maxX - minX), (h - padT - padB) / (maxY - minY)), 0.35, 1.2);
    this.view = {
      k,
      x: (padL - padR) / 2 - ((minX + maxX) / 2) * k,
      y: (padT - padB) / 2 - ((minY + maxY) / 2) * k,
    };
    this.userMoved = false;
    this.#apply(animate);
  }

  zoom(factor, at = null) {
    const w = this.root.clientWidth;
    const h = this.root.clientHeight;
    const sx = at ? at[0] : w / 2;
    const sy = at ? at[1] : h / 2;
    const { x, y, k } = this.view;
    const nk = clamp(k * factor, 0.3, 2.5);
    const wx = (sx - w / 2 - x) / k;
    const wy = (sy - h / 2 - y) / k;
    this.view = { k: nk, x: sx - w / 2 - wx * nk, y: sy - h / 2 - wy * nk };
    this.userMoved = true;
    this.#apply(!at);
  }

  // Brings an agent to the left part of the stage, a little larger (its window opens on the right).
  focusOn(id) {
    const node = this.nodes.get(id);
    const w = this.root.clientWidth;
    if (!node || !w) return;
    const k = clamp(this.view.k < 1 ? 1.15 : this.view.k, 1, 1.6);
    const targetX = -w * 0.3;
    this.view = { k, x: targetX - node.x * k, y: -node.y * k };
    this.userMoved = true;
    this.#apply(true);
  }

  #panAndZoom() {
    let drag = null;
    this.root.addEventListener('pointerdown', (e) => {
      if (e.button !== 0 || e.target.closest('.tnode')) return;
      drag = { x: e.clientX, y: e.clientY, vx: this.view.x, vy: this.view.y, moved: false };
      this.root.setPointerCapture(e.pointerId);
    });
    this.root.addEventListener('pointermove', (e) => {
      if (!drag) return;
      const dx = e.clientX - drag.x;
      const dy = e.clientY - drag.y;
      if (!drag.moved && Math.hypot(dx, dy) < 3) return;
      drag.moved = true;
      this.root.classList.add('panning');
      this.view.x = drag.vx + dx;
      this.view.y = drag.vy + dy;
      this.userMoved = true;
      this.#apply();
    });
    const end = () => {
      drag = null;
      this.root.classList.remove('panning');
    };
    this.root.addEventListener('pointerup', end);
    this.root.addEventListener('pointercancel', end);
    this.root.addEventListener(
      'wheel',
      (e) => {
        e.preventDefault();
        const r = this.root.getBoundingClientRect();
        this.zoom(Math.exp(-e.deltaY * 0.0015), [e.clientX - r.left, e.clientY - r.top]);
      },
      { passive: false },
    );
  }
}
