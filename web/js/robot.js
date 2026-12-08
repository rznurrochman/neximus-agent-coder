// The little robots of the Agents network. Every agent is a small white robot with a dark visor and LED eyes,
// standing in a glowing pod; the hub is their mothership. The SVG below is the same for every robot: colours come
// from CSS variables (--acc LED / accent, --body shell) and everything that moves is animated in agents.css from
// the node's data-mood, data-acc (accessory) and data-pal (companion), plus three one-shot classes set here:
//   arrive    a new agent flies in on its jetpack
//   launch    a stopped agent starts: it lifts off its charging dock and lands in the pod
//   celebrate an agent finished its work (your turn): a little dance and confetti
// Moods (ui.js moodOf): working -> types on a hologram, idle -> breathes and looks around, waiting -> happy eyes and
// waves, stopping -> descends into its dock, off -> sleeps in the charging dock, crashed -> X eyes, sparks, smoke.

export const ACCENTS = ['#4da3ff', '#34d399', '#f59e0b', '#f472b6', '#a78bfa', '#22d3ee', '#f87171', '#facc15'];
export const BODIES = { '#f3f6fb': 'White', '#dfe4ec': 'Silver', '#f4ecdc': 'Cream', '#33394a': 'Midnight', '#1c2130': 'Black' };
export const ROBOT_ACCESSORIES = { none: 'None', antenna: 'Antenna', headphones: 'Headphones', cap: 'Cap' };
export const COMPANIONS = { none: 'None', drone: 'Mini drone', duck: 'Rubber duck' };
const DEFAULT_BODY = '#f3f6fb';

export function hash(str) {
  let h = 2166136261;
  for (let i = 0; i < str.length; i++) h = Math.imul(h ^ str.charCodeAt(i), 16777619);
  return h >>> 0;
}

// Full appearance for an agent: saved `agent.look` fields win, the rest is derived from the agent id and type.
// Looks saved before the robots (shirt colour, desk pet) carry over as accent and companion.
export function resolveLook(agent, types) {
  const seed = hash(agent.id);
  const look = agent.look ?? {};
  const legacyCompanion = look.pet === 'duck' ? 'duck' : look.pet === 'cat' ? 'drone' : 'none';
  return {
    accent: look.accent ?? look.shirt ?? types[agent.type]?.color ?? ACCENTS[0],
    body: look.body ?? DEFAULT_BODY,
    accessory: ROBOT_ACCESSORIES[look.accessory] ? look.accessory : Object.keys(ROBOT_ACCESSORIES)[seed % 4],
    companion: COMPANIONS[look.companion] ? look.companion : legacyCompanion,
  };
}

// True when the look follows the agent type colour (no own accent saved).
export const usesTypeAccent = (look) => !look?.accent && !look?.shirt;

// Puts the look on a node element (the .tnode that holds robotSvg()).
export function applyLook(el, look, seed) {
  el.style.setProperty('--acc', look.accent);
  el.style.setProperty('--body', look.body);
  el.style.setProperty('--d', `${-((seed % 5000) / 1000).toFixed(2)}s`); // robots don't animate in lockstep
  el.dataset.acc = look.accessory;
  el.dataset.pal = look.companion;
  el.classList.toggle('dark-body', isDark(look.body));
}

function isDark(hex) {
  const n = parseInt(hex.slice(1), 16);
  return 0.299 * (n >> 16) + 0.587 * ((n >> 8) & 255) + 0.114 * (n & 255) < 110;
}

const LIVE = new Set(['working', 'idle', 'waiting']);
const ONE_SHOT = { arrive: 1500, launch: 1600, celebrate: 2100 };

// Plays a one-shot animation on a node (restarts it when it is already running).
export function play(el, cls) {
  el.classList.remove(cls);
  void el.offsetWidth; // restart the CSS animation
  el.classList.add(cls);
  clearTimeout(el[`_${cls}`]);
  el[`_${cls}`] = setTimeout(() => el.classList.remove(cls), ONE_SHOT[cls]);
}

// The animation that goes with a change of mood.
export function moodChanged(el, from, to) {
  if (from === to || from == null) return;
  if (to === 'waiting' && from !== 'off' && from !== 'crashed') play(el, 'celebrate');
  else if (LIVE.has(to) && (from === 'off' || from === 'crashed' || from === 'stopping')) play(el, 'launch');
}

// rotate/scale `inner` around (x, y) from CSS: the class sits between two translations
const pivot = (x, y, cls, inner) => `<g transform="translate(${x} ${y})"><g class="${cls}"><g transform="translate(${-x} ${-y})">${inner}</g></g></g>`;

const CONFETTI_COLORS = ['#fde047', '#4ade80', '#60a5fa', '#f472b6', '#fb923c', '#a78bfa'];
const CONFETTI = Array.from({ length: 16 }, (_, i) => {
  const a = -Math.PI / 2 + (i / 15 - 0.5) * Math.PI * 1.6;
  const dist = 22 + ((i * 7) % 13);
  return `<rect x="-1.2" y="-2" width="2.4" height="4" rx=".6" fill="${CONFETTI_COLORS[i % 6]}" style="--tx:${(Math.cos(a) * dist).toFixed(1)}px;--ty:${(Math.sin(a) * dist - 4).toFixed(1)}px;--rot:${(i * 67) % 360}deg;animation-delay:${(i % 4) * 0.05}s"/>`;
}).join('');

const LIMB = (d) => `<path class="rb-limb-edge" d="${d}"/><path class="rb-limb" d="${d}"/>`;

const HEAD = `
  <circle class="rb-ear" cx="-16.6" cy="-33" r="4.3"/><circle class="rb-ear-led" cx="-16.6" cy="-33" r="1.8"/>
  <circle class="rb-ear" cx="16.6" cy="-33" r="4.3"/><circle class="rb-ear-led" cx="16.6" cy="-33" r="1.8"/>
  <rect class="rb-shell" x="-17" y="-50" width="34" height="31" rx="14"/>
  <rect class="rb-shade" x="-17" y="-50" width="34" height="31" rx="14"/>
  <rect class="rb-visor" x="-13" y="-45" width="26" height="20" rx="8.5"/>
  <rect class="rb-visor-alert" x="-13" y="-45" width="26" height="20" rx="8.5"/>
  <g class="rb-eyes">
    <g class="eye-open"><rect x="-8.6" y="-39" width="5" height="7.6" rx="2.5"/><rect x="3.6" y="-39" width="5" height="7.6" rx="2.5"/></g>
    <g class="eye-focus"><rect x="-9" y="-37" width="6" height="3.4" rx="1.7"/><rect x="3" y="-37" width="6" height="3.4" rx="1.7"/></g>
    <g class="eye-happy"><path d="M-9 -33.4Q-6 -39.8-3-33.4M3-33.4Q6-39.8 9-33.4"/></g>
    <g class="eye-x"><path d="M-8.4-38.4l4.8 4.8m0-4.8-4.8 4.8M3.6-38.4l4.8 4.8m0-4.8-4.8 4.8"/></g>
    <g class="eye-sleep"><path d="M-9-35.6Q-6-32.4-3-35.6M3-35.6Q6-32.4 9-35.6"/></g>
  </g>
  <path class="rb-glint" d="M-10.4-40.6q2.6-2.4 6.6-2.6"/>
  <g class="rb-accessory">
    <g class="acc-antenna"><path class="rb-stalk" d="M0-50v-6.6"/><circle class="rb-antenna-led" cy="-58.6" r="2.7"/></g>
    <g class="acc-headphones"><path class="rb-band" d="M-18.4-33Q-19.4-56.6 0-56.6T18.4-33"/><rect class="rb-cup" x="-21.8" y="-40.4" width="7.4" height="14.4" rx="3.7"/><rect class="rb-cup" x="14.4" y="-40.4" width="7.4" height="14.4" rx="3.7"/><rect class="rb-acc-fill" x="-20.2" y="-37.2" width="2" height="8" rx="1"/><rect class="rb-acc-fill" x="18.2" y="-37.2" width="2" height="8" rx="1"/></g>
    <g class="acc-cap"><path class="rb-acc-fill" d="M-15.6-43.4Q-16.2-56.4 0-56.4T15.6-43.4Z"/><path class="rb-shade" d="M-15.6-43.4Q-16.2-56.4 0-56.4T15.6-43.4Z"/><ellipse class="rb-acc-dark" cy="-43.4" rx="18.6" ry="2.8"/><circle class="rb-acc-dark" cy="-56.2" r="1.6"/></g>
  </g>`;

const BOT = `
  <g class="rb-flame"><path d="M-6.9 14.4Q-4.5 25-2.1 14.4Z"/><path class="rb-flame-core" d="M-5.7 14.4Q-4.5 20-3.3 14.4Z"/></g>
  <g class="rb-flame"><path d="M2.1 14.4Q4.5 25 6.9 14.4Z"/><path class="rb-flame-core" d="M3.3 14.4Q4.5 20 5.7 14.4Z"/></g>
  <rect class="rb-shell" x="-7.6" y="1.6" width="5.6" height="10.4" rx="2.6"/>
  <rect class="rb-shell" x="2" y="1.6" width="5.6" height="10.4" rx="2.6"/>
  <rect class="rb-boot" x="-8.8" y="10.4" width="7.8" height="4.4" rx="2.2"/>
  <rect class="rb-boot" x="1" y="10.4" width="7.8" height="4.4" rx="2.2"/>
  <rect class="rb-shell" x="-10.6" y="-17.4" width="21.2" height="21.4" rx="8.4"/>
  <rect class="rb-shade" x="-10.6" y="-17.4" width="21.2" height="21.4" rx="8.4"/>
  <rect class="rb-plate" x="-6.2" y="-12.4" width="12.4" height="9" rx="3.6"/>
  <circle class="rb-core" cy="-7.9" r="2.4"/>
  ${pivot(0, -18, 'rb-head', HEAD)}
  <g class="rb-holo">
    <rect class="rb-holo-screen" x="-15.4" y="-13.6" width="30.8" height="13.4" rx="2.2"/>
    <rect class="rb-holo-line l1" x="-12.4" y="-11" width="15" height="1.5" rx=".75"/>
    <rect class="rb-holo-line l2" x="-12.4" y="-7.8" width="21" height="1.5" rx=".75"/>
    <rect class="rb-holo-line l3" x="-9.4" y="-4.6" width="11" height="1.5" rx=".75"/>
  </g>
  <g class="rb-bits"><rect x="-17" y="-15" width="2" height="2" rx=".5"/><rect x="14.6" y="-16" width="2" height="2" rx=".5"/><rect x="-19" y="-10" width="1.6" height="1.6" rx=".4"/><rect x="17.2" y="-11" width="1.6" height="1.6" rx=".4"/></g>
  ${pivot(-10, -12, 'rb-arm rb-arm-l', `${LIMB('M-10-12-13.6-2')}<circle class="rb-shell" cx="-13.6" cy="-1.6" r="2.9"/>`)}
  ${pivot(10, -12, 'rb-arm rb-arm-r', `${LIMB('M10-12 13.6-2')}<circle class="rb-shell" cx="13.6" cy="-1.6" r="2.9"/>`)}`;

export const ROBOT_SVG = `<svg class="rb" viewBox="-44 -62 88 106" aria-hidden="true">
  <circle class="rb-ring" r="30"/>
  <ellipse class="rb-pad-glow" cy="22" rx="19" ry="5"/>
  <ellipse class="rb-pad" cy="22" rx="17" ry="4.4"/>
  <ellipse class="rb-pad-core" cy="21.6" rx="10" ry="2.2"/>
  <g class="rb-dock-back"><path class="rb-cradle" d="M-15.4 21V1a7 7 0 0 1 7-7h16.8a7 7 0 0 1 7 7v20Z"/><path class="rb-dock-flow" d="M-12.6 19.6V2.2a5 5 0 0 1 5-5h15.2a5 5 0 0 1 5 5v17.4"/></g>
  <ellipse class="rb-shadow" cy="21.6" rx="10" ry="2.2"/>
  <g class="rb-bot">${BOT}</g>
  <g class="rb-dock-front"><rect x="-18.4" y="12.6" width="36.8" height="9.6" rx="4.8"/><path class="rb-bolt" d="M1.2 14-2.8 18h2.8l-1.2 3.4 4.2-4.4H0Z"/></g>
  <g class="rb-battery"><rect class="rb-batt-shell" x="-32" y="-57" width="13.4" height="7.2" rx="2"/><rect class="rb-batt-nub" x="-18.4" y="-54.8" width="1.8" height="2.8" rx=".7"/><rect class="rb-batt-fill" x="-30.6" y="-55.6" width="10.6" height="4.4" rx="1"/></g>
  <g class="rb-sparks"><path d="M12-50l3-4.4-.8 3.2 4.2-3.4M-12.6-48.6l-3.4-4 1 3-4.4-2.6"/></g>
  <g class="rb-smoke"><circle cx="5" cy="-52" r="3"/><circle cx="-3" cy="-52" r="2.4"/><circle cx="1" cy="-52" r="2"/></g>
  <g class="rb-drone"><g class="rb-drone-in">
    <path class="rb-prop" d="M-31.4-36.8h12.8"/><path class="rb-stalk" d="M-25-36.8v2.4"/>
    <ellipse class="rb-shell" cx="-25" cy="-31" rx="6.6" ry="3.3"/><path class="rb-drone-dome" d="M-29.6-31.6a4.6 3.6 0 0 1 9.2 0Z"/>
    <circle class="rb-acc-led" cx="-25" cy="-29.4" r="1.1"/>
  </g></g>
  <g class="rb-duck"><g class="rb-duck-in">
    <ellipse cx="23" cy="17.4" rx="5.2" ry="3.3" fill="#facc15"/><circle cx="25.6" cy="13" r="2.9" fill="#facc15"/>
    <path d="M28 12.8l2.8 1-2.8 1Z" fill="#f97316"/><circle cx="26.4" cy="12.3" r=".65" fill="#1f2937"/>
    <path d="M18.8 16.6q2.2-1.8 4.4 0" fill="none" stroke="#d9a90c" stroke-width=".8"/>
  </g></g>
  <g class="rb-confetti" transform="translate(0 -52)">${CONFETTI}</g>
</svg>`;

// The hub: a mothership with a little captain under its glass dome.
export const MOTHERSHIP_SVG = `<svg class="ms" viewBox="-60 -50 120 100" aria-hidden="true">
  <polygon class="ms-beam" points="-11,10 11,10 24,36 -24,36"/>
  <ellipse class="ms-orbit" cy="4" rx="52" ry="15"/>
  <g class="ms-ship">
    <path class="ms-glass" d="M-19 0a19 19 0 0 1 38 0Z"/>
    <circle class="ms-captain" cy="-7" r="7.4"/><rect class="ms-captain-visor" x="-5.4" y="-10.4" width="10.8" height="7.2" rx="3.2"/>
    <rect class="ms-captain-eye" x="-3.4" y="-8.6" width="2" height="3" rx="1"/><rect class="ms-captain-eye" x="1.4" y="-8.6" width="2" height="3" rx="1"/>
    <path class="ms-glass-glint" d="M-12-6q3-7 10-9"/>
    <ellipse class="ms-hull" cy="4" rx="41" ry="11"/>
    <ellipse class="ms-hull-shade" cy="4" rx="41" ry="11"/>
    <ellipse class="ms-band" cy="7" rx="35" ry="4"/>
    ${Array.from({ length: 9 }, (_, i) => `<circle class="ms-light" cx="${-28 + i * 7}" cy="${(7 + 1.6 * Math.sqrt(1 - ((i - 4) / 4.6) ** 2)).toFixed(1)}" r="1.5" style="animation-delay:${(i * 0.14).toFixed(2)}s"/>`).join('')}
    <ellipse class="ms-glow" cy="14" rx="15" ry="3.4"/>
  </g>
</svg>`;

// Gradients shared by every robot (they do not depend on the colours, so one copy serves all).
export function ensureDefs() {
  if (document.getElementById('rb-defs')) return;
  const holder = document.createElement('div');
  holder.innerHTML = `<svg id="rb-defs" width="0" height="0" style="position:absolute;width:0;height:0;overflow:hidden" aria-hidden="true"><defs>
    <radialGradient id="rb-shade-g" cx=".32" cy=".24" r=".95"><stop offset="0" stop-color="#fff" stop-opacity=".65"/><stop offset=".45" stop-color="#fff" stop-opacity="0"/><stop offset="1" stop-color="#14284f" stop-opacity=".34"/></radialGradient>
    <linearGradient id="rb-visor-g" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#26315a"/><stop offset=".55" stop-color="#0b1022"/><stop offset="1" stop-color="#05070f"/></linearGradient>
    <linearGradient id="ms-beam-g" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#7cc4ff" stop-opacity=".55"/><stop offset="1" stop-color="#2f6bff" stop-opacity="0"/></linearGradient>
    <linearGradient id="ms-hull-g" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#f4f7fc"/><stop offset=".5" stop-color="#c9d3e3"/><stop offset="1" stop-color="#6f7f9c"/></linearGradient>
    <radialGradient id="ms-glass-g" cx=".4" cy=".3" r=".9"><stop offset="0" stop-color="#9fd0ff" stop-opacity=".75"/><stop offset="1" stop-color="#1d4fbf" stop-opacity=".55"/></radialGradient>
  </defs></svg>`;
  document.body.append(holder.firstElementChild);
}

// One robot outside the network: the live preview in the agent dialog.
export class RobotPreview {
  constructor(stage) {
    ensureDefs();
    this.el = document.createElement('div');
    this.el.className = 'tnode robot-solo';
    this.el.innerHTML = `<div class="tnode-tile">${ROBOT_SVG}<span class="tnode-ico"></span></div>`;
    stage.replaceChildren(this.el);
    this.mood = null;
  }

  // look: resolveLook() result; iconHtml: the agent type icon; color: the agent type colour
  set(look, id, mood, iconHtml, color) {
    applyLook(this.el, look, hash(id));
    this.el.style.setProperty('--c', color);
    this.el.querySelector('.tnode-ico').innerHTML = iconHtml;
    const from = this.mood;
    this.mood = mood;
    this.el.dataset.mood = mood;
    if (from === null) play(this.el, 'arrive');
    else moodChanged(this.el, from, mood);
  }
}
