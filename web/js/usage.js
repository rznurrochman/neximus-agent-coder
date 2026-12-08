import { api } from './api.js';
import { escapeHtml } from './ui.js';

// Token usage of the agent CLIs (Claude Code, Codex, Gemini), read by the server from the logs each CLI keeps on this
// machine. Shown above the agent list (per CLI) and on each agent (its folder).

let data = null;
let timer = null;
const listeners = new Set();
const REFRESH_MS = 60 * 1000;

export const onUsage = (fn) => listeners.add(fn);
export const usageOf = (agentId) => data?.byAgent?.[agentId] ?? null;

export async function refreshUsage() {
  try {
    data = await api('GET', '/api/usage');
    for (const fn of listeners) fn(data);
  } catch {
    // the server is away: keep what was shown
  }
}

// Polls while the page is visible; `active()` says whether the Agents view is on screen.
export function startUsage(active) {
  const tick = () => {
    if (document.visibilityState === 'visible' && active()) refreshUsage();
  };
  clearInterval(timer);
  timer = setInterval(tick, REFRESH_MS);
  document.addEventListener('visibilitychange', tick);
  refreshUsage();
}

export function fmtTokens(n) {
  if (!n) return '0';
  if (n < 1000) return String(n);
  const units = [
    [1e9, 'B'],
    [1e6, 'M'],
    [1e3, 'k'],
  ];
  const [div, unit] = units.find(([d]) => n >= d);
  const v = n / div;
  return `${v >= 100 ? Math.round(v) : v.toFixed(1).replace(/\.0$/, '')}${unit}`;
}

export function ago(t) {
  if (!t) return 'never';
  const s = Math.max(0, (Date.now() - t) / 1000);
  if (s < 60) return 'just now';
  if (s < 3600) return `${Math.floor(s / 60)} min ago`;
  if (s < 86400) return `${Math.floor(s / 3600)} h ago`;
  return `${Math.floor(s / 86400)} d ago`;
}

const breakdown = (w) => `${fmtTokens(w.total)} tokens in ${w.requests} responses\ninput ${fmtTokens(w.input)} · output ${fmtTokens(w.output)} · cache ${fmtTokens(w.cache)}`;
const cell = (label, w) => `<span class="u-cell" title="${escapeHtml(`${label}: ${breakdown(w)}`)}"><i>${label}</i><b>${fmtTokens(w.total)}</b></span>`;

function limitBar(label, l) {
  if (!l) return '';
  const reset = l.resetsAt && l.resetsAt <= Date.now();
  const pct = reset ? 0 : Math.min(100, Math.round(l.usedPercent));
  const win = l.windowMinutes ? (l.windowMinutes >= 1440 ? `${Math.round(l.windowMinutes / 1440)}d` : `${Math.round(l.windowMinutes / 60)}h`) : label;
  const when = reset ? 'window has reset since' : l.resetsAt ? `resets ${new Date(l.resetsAt).toLocaleString()}` : '';
  return `<div class="u-limit" title="${escapeHtml(`Plan limit, ${win} window: ${pct}% used${when ? `, ${when}` : ''}`)}"><i>${win}</i><span class="u-bar"><span style="width:${pct}%" data-level="${pct >= 90 ? 'high' : pct >= 70 ? 'mid' : 'low'}"></span></span><b>${reset ? '–' : `${pct}%`}</b></div>`;
}

// The panel above the agent list: one row per CLI that is installed or has left usage logs.
export function usagePanelHtml(types) {
  if (!data) return '<div class="u-empty muted">Reading usage...</div>';
  const rows = Object.entries(data.tools).filter(([, t]) => t.installed || t.lastAt);
  if (!rows.length) return '<div class="u-empty muted">No agent CLI is installed yet. Install one in Settings.</div>';
  return rows
    .map(([key, t]) => {
      const type = types[key];
      const head = `<div class="u-head"><span class="type-dot"></span><b>${escapeHtml(type?.label ?? key)}</b><span class="muted" title="Last response logged">${t.available ? ago(t.lastAt) : ''}</span></div>`;
      if (!t.available) return `<div class="u-row" style="--c:${type?.color ?? '#94a3b8'}">${head}<div class="u-note muted">${escapeHtml(t.note || 'No usage log found yet.')}</div></div>`;
      const models = t.topModels?.length ? `<div class="u-note muted" title="Top models, last 30 days">${t.topModels.map((m) => `${escapeHtml(m.model)} ${fmtTokens(m.total)}`).join(' · ')}</div>` : '';
      const limits = t.rateLimits ? limitBar('5h', t.rateLimits.primary) + limitBar('week', t.rateLimits.secondary) : '';
      return `<div class="u-row" style="--c:${type?.color ?? '#94a3b8'}">${head}<div class="u-cells">${cell('5h', t.h5)}${cell('today', t.today)}${cell('7d', t.d7)}${cell('30d', t.d30)}</div>${limits}${models}</div>`;
    })
    .join('');
}

// The Usage rows of an agent's Info tab.
export function agentUsageRows(agent, row) {
  const u = usageOf(agent.id);
  if (!u) {
    const t = data?.tools?.[agent.type];
    if (t && !t.available && t.note) return row('Usage', t.note, false);
    return '';
  }
  const w = (label, x) => row(`Usage, ${label}`, `${fmtTokens(x.total)} tokens · ${x.requests} responses (in ${fmtTokens(x.input)}, out ${fmtTokens(x.output)}, cache ${fmtTokens(x.cache)})`, false);
  return w('last 5 hours', u.h5) + w('today', u.today) + w('7 days', u.d7) + w('30 days', u.d30) + row('Last used', u.lastAt ? `${ago(u.lastAt)} · ${new Date(u.lastAt).toLocaleString()}` : 'not in the last 30 days', false);
}

// A short pill for the agent card: today's tokens in its folder.
export function agentUsagePill(agent) {
  const u = usageOf(agent.id);
  if (!u?.today?.total) return '';
  return `<span class="pill usage-pill" title="${escapeHtml(`Today in this folder: ${breakdown(u.today)}`)}">${fmtTokens(u.today.total)} today</span>`;
}

export const usageStamp = (agentId) => JSON.stringify(usageOf(agentId)?.today ?? null) + (data?.generatedAt ?? '');
