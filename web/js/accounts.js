import { api } from './api.js';
import { mountTerminal } from './terminal.js';
import { fmtTokens, ago } from './usage.js';
import { escapeHtml, toast } from './ui.js';
import { createBulk } from './bulk.js';

// Accounts menu: several logins per agent CLI (Claude Code, Codex, Gemini, agy, OpenCode). Each account other than
// a CLI's default has a profile folder that shares the chats with the default one. Logging in runs the CLI's own
// login in a terminal here (/ws/account?id=); the links it prints are offered as buttons, a code can be pasted.
// The rotation order decides which account an agent goes on with when its CLI hits a usage limit.

let data = null;
let usage = null;
let visible = false;
let deps = { meta: () => ({}), agents: () => [] };
let shown = null; // { id, term, timer, links }
let usageTimer = null;
let renaming = null; // account id whose name is being edited
let resetting = null; // account id whose quota reset schedule is being edited
let armed = null; // account id whose delete button was clicked once
const seen = new Set(); // notices already shown as a toast
let firstState = true;
let lastJson = '';
const listeners = new Set();

const $ = (id) => document.getElementById(id);
export const accountsView = () => data;
export const onAccounts = (fn) => listeners.add(fn);

// The accounts of one CLI, in rotation order.
export const accountsOf = (cli) => data?.clis?.[cli]?.accounts ?? [];

// The default account of a CLI: the one the agents of the CLI use unless tied to another, and come back to.
export const defaultAccountOf = (cli) => accountsOf(cli).find((a) => a.default) ?? accountsOf(cli).find((a) => a.builtin) ?? null;

// The CLI an agent runs (an agent without one: the CLI it was started with).
const cliOf = (agent) => agent?.accountView?.cli ?? (agent?.type === 'none' ? agent?.startedAs : agent?.type) ?? '';

// The account an agent can go back to now: it was moved off its own account at a usage limit, runs, and its own
// account (the one it is tied to, else the default of its CLI) is signed in and free again. As the desktop app's
// "Back to <account>" on the card.
export function accountReturnTarget(agent) {
  if (!agent?.accountNow || !agent.accountView || !['running', 'stopping'].includes(agent.status?.state)) return null;
  const cli = cliOf(agent);
  const tied = agent.account && accountsOf(cli).find((a) => a.id === agent.account);
  const home = tied || defaultAccountOf(cli);
  if (!home || home.id === agent.accountNow || home.limited || home.status?.loggedIn === false) return null;
  return home;
}

// The "Back to <account>" button of an agent's card (data-action="account-back"), or ''.
export function accountBackHtml(agent) {
  const home = accountReturnTarget(agent);
  if (!home) return '';
  return `<button type="button" class="pill acct back" data-action="account-back" title="Its own account ${escapeHtml(home.name)} is free again: start it again with that one (its chat resumes)">Back to ${escapeHtml(home.name)}</button>`;
}

// The options of the account field of Edit agent: "Follow the default account" (value @default), then each account.
export function accountOptionsHtml(cli) {
  const def = defaultAccountOf(cli);
  const follow = `<option value="@default">Follow the default account${def ? ` (${escapeHtml(def.name)})` : ''}</option>`;
  return (
    follow +
    accountsOf(cli)
      .map((x) => `<option value="${escapeHtml(x.id)}">${escapeHtml(x.name)}${x.status?.email ? ` (${escapeHtml(x.status.email)})` : x.status?.loggedIn === false ? ' (not signed in)' : ''}${x.limited ? ' · at its limit' : ''}</option>`)
      .join('')
  );
}

// What the account field of Edit agent shows for an agent: @default when it follows the default account.
export const accountChoiceOf = (agent) => (agent?.account ? agent.account : '@default');

// The items of an agent's account menu (its card's account pill and its context menu): follow the default, each
// account of its CLI to tie it to, and "Back to <account> now" when that is offered. app.js draws them.
export function accountMenuItems(agent) {
  const acc = agent?.accountView;
  const list = acc ? accountsOf(acc.cli) : [];
  if (list.length < 2) return [];
  const def = defaultAccountOf(acc.cli);
  const follows = !agent.account;
  const items = [
    { act: 'account', account: '@default', icon: 'account', label: `${follows ? '✓ ' : ''}Follow the default account${def ? ` (${def.name})` : ''}`, disabled: follows, title: 'Whichever account is the default of its CLI (Accounts menu)' },
    ...list.map((x) => ({
      act: 'account',
      account: x.id,
      icon: 'account',
      label: `${!follows && agent.account === x.id ? '✓ ' : ''}${x.id === acc.id ? `${x.name} (now)` : `Use ${x.name}`}`,
      disabled: !follows && agent.account === x.id && x.id === acc.id,
      badge: x.limited ? 'limit' : x.default ? 'default' : '',
      title: [x.status?.email, x.limited ? 'at its usage limit' : '', x.status?.loggedIn === false ? 'not signed in' : '', 'ties the agent to this account'].filter(Boolean).join(' · '),
    })),
  ];
  const home = accountReturnTarget(agent);
  if (home) items.push({ act: 'account', account: '@home', icon: 'account', label: `Back to ${home.name} now`, title: 'Its own account is free again: start it again with that one' });
  return items;
}

// ---------- bulk delete (web/js/bulk.js) ----------

// The agents tied to an account (they run with it, or start with it): [{ name, running }].
const usersOf = (id) => deps.agents().filter((ag) => ag.accountView?.id === id).map((ag) => ({ name: ag.name, running: ag.status?.state === 'running' }));
const names = (list) => list.slice(0, 3).join(', ') + (list.length > 3 ? ` +${list.length - 3}` : '');

const bulk = createBulk({
  one: 'account',
  many: 'accounts',
  redraw: () => render(),
  done: async () => {
    try {
      accountsMenu.setState(await api('GET', '/api/accounts'));
    } catch (err) {
      toast(err.message, 'error');
    }
    if (shown && !accountById(shown.id)) closeTerminal();
    render();
  },
  actions: [
    {
      name: 'delete',
      label: 'Delete',
      verb: 'Deleting',
      danger: true,
      subtitle: "Each account's login and profile folder are deleted; the chats stay in the CLI's own folder.",
      applies: (id) => {
        const a = accountById(id);
        if (!a) return 'gone';
        if (a.builtin) return false;
        const running = usersOf(id).filter((u) => u.running).map((u) => u.name);
        if (a.inUse || running.length) return `in use by running ${running.length ? names(running) : 'agent'}: stop it or switch it to another account first`;
        return true;
      },
      warn: (id) => {
        const w = [];
        const later = usersOf(id).map((u) => u.name);
        if (later.length) w.push(`${names(later)} start${later.length === 1 ? 's' : ''} with it: from now on with the CLI's default account`);
        const t = accountById(id)?.terminal?.state;
        if (t === 'running' || t === 'stopping') w.push('its login terminal is stopped');
        return w.length ? w.join('; ') : null;
      },
      detail: (id) => accountById(id)?.status?.email || (accountById(id)?.dir ? `folder ${accountById(id).dir.split('/').pop()}` : null),
      notes: (ids) => {
        const def = ids.map(accountById).filter((a) => a?.default).map((a) => a.name);
        return def.length ? [`${names(def)} ${def.length === 1 ? 'is' : 'are'} the default of its CLI: the CLI's own login becomes the default again.`] : [];
      },
      chunk: 5,
      runMany: (ids) => api('POST', '/api/accounts/bulk', { action: 'delete', ids }).then((r) => r.results),
    },
  ],
});

export const accountsMenu = {
  init(options) {
    deps = { ...deps, ...options };
    const view = $('view-accounts');
    // the bulk bar above the CLIs' lists (made here: index.html stays as it is)
    const bar = document.createElement('div');
    bar.className = 'bulk-bar acc-bulk';
    bar.id = 'accounts-bulk';
    $('accounts-body').before(bar);
    bulk.attach($('accounts-body'), bar);
    view.addEventListener('click', onClick);
    view.addEventListener('change', onChange);
    view.addEventListener('keydown', onKey);
    view.addEventListener('submit', onSubmit);
  },
  setState(next) {
    const same = JSON.stringify(next) === lastJson;
    lastJson = JSON.stringify(next);
    data = next;
    for (const n of next?.notices ?? []) {
      if (seen.has(n.id)) continue;
      seen.add(n.id);
      // notices from before the page was opened are not shown again
      if (!firstState) toast(n.text, n.kind === 'error' ? 'error' : n.kind === 'warn' ? 'warn' : 'ok');
    }
    firstState = false;
    for (const fn of listeners) fn(data);
    if (visible && !same) render();
  },
  show() {
    visible = true;
    if (!data) api('GET', '/api/accounts').then(accountsMenu.setState, (err) => toast(err.message, 'error'));
    loadUsage();
    clearInterval(usageTimer);
    usageTimer = setInterval(() => document.visibilityState === 'visible' && loadUsage(), 60 * 1000);
    render();
  },
  hide() {
    visible = false;
    clearInterval(usageTimer);
  },
  // the agents changed: the "used by" lines
  agentsChanged() {
    if (visible) render();
  },
};

async function loadUsage() {
  try {
    usage = await api('GET', '/api/usage');
    if (visible) render();
  } catch {
    // keep what was shown
  }
}

// ---------- rendering ----------

const CLI_ORDER = ['claude', 'codex', 'gemini', 'agy', 'opencode'];

function statusHtml(a) {
  const s = a.status ?? {};
  if (s.loggedIn === true) {
    const who = [s.email, s.plan].filter(Boolean).join(' · ');
    return `<span class="acc-state ok" title="Signed in">● Signed in${who ? ` <b>${escapeHtml(who)}</b>` : ''}</span>`;
  }
  if (s.loggedIn === false) return '<span class="acc-state off">○ Not signed in</span>';
  return '<span class="acc-state unknown" title="This CLI keeps no readable sign of the login: open it to see">? Sign-in not known</span>';
}

function limitHtml(a) {
  if (!a.limited) return '';
  const until = a.limitedUntil ? new Date(a.limitedUntil) : null;
  const when = until ? until.toLocaleString([], { weekday: 'short', hour: '2-digit', minute: '2-digit' }) : 'its reset';
  return `<span class="acc-limit" title="${escapeHtml(a.limitNote || 'Usage limit reached')}">Limited until ${escapeHtml(when)}
    ${a.limitedUntil ? `<button type="button" class="btn tiny" data-acc="clear" data-id="${a.id}" title="Use it again now">Clear</button>` : ''}</span>`;
}

function usageHtml(a) {
  const u = usage?.byAccount?.[a.id];
  const cells = u
    ? [['5h', u.h5], ['today', u.today], ['7 days', u.d7]].map(([label, w]) => `<span class="u-cell" title="${escapeHtml(`${label}: ${w.total.toLocaleString()} tokens in ${w.requests} responses`)}"><i>${label}</i><b>${fmtTokens(w.total)}</b></span>`).join('')
    : '';
  const limits = a.status?.limits?.list ?? [];
  const bars = limits
    .slice(0, 3)
    .map((l) => {
      const pct = Math.max(0, Math.min(100, l.percent));
      const reset = l.resetsAt ? ` · resets ${new Date(l.resetsAt).toLocaleString([], { weekday: 'short', hour: '2-digit', minute: '2-digit' })}` : '';
      return `<span class="acc-bar" title="${escapeHtml(`${l.kind}: ${pct}% used${reset}`)}"><i>${escapeHtml(l.kind.replace(/_/g, ' '))}</i><span class="acc-track"><span style="width:${pct}%" class="${pct >= 90 ? 'hot' : ''}"></span></span><b>${pct}%</b></span>`;
    })
    .join('');
  const at = a.status?.limits?.at ? `<small class="muted" title="Claude Code updates these numbers while it runs with this account">as of ${ago(a.status.limits.at)}</small>` : '';
  if (!cells && !bars) return '';
  return `<div class="acc-usage">${cells}${bars}${bars ? at : ''}</div>`;
}

function usedBy(a) {
  const names = deps
    .agents()
    .filter((ag) => ag.accountView?.id === a.id)
    .map((ag) => `<span class="acc-agent ${ag.status?.state === 'running' ? 'live' : ''}" title="${ag.status?.state === 'running' ? 'Running with this account' : 'Starts with this account'}">${escapeHtml(ag.name)}</span>`);
  return names.length ? `<div class="acc-used">Agents: ${names.join('')}</div>` : '';
}

function accountHtml(cli, a, i, list) {
  const t = a.terminal ?? {};
  const termLive = t.state === 'running' || t.state === 'stopping';
  const open = shown?.id === a.id;
  const name =
    renaming === a.id
      ? `<form class="acc-rename" data-id="${a.id}"><input name="name" value="${escapeHtml(a.name)}" maxlength="40" aria-label="Account name" /><button class="btn tiny primary">Save</button></form>`
      : `<b class="acc-name ellipsis" title="${escapeHtml(a.name)}">${escapeHtml(a.name)}</b>`;
  const methods = data.clis[cli].loginMethods;
  return `
    <div class="acc-row ${a.limited ? 'limited' : ''} ${a.rotate ? '' : 'out'} ${bulk.rowClass(a.id)}" data-id="${a.id}" ${a.builtin ? '' : `data-bulk-row="${escapeHtml(a.id)}"`}>
      <div class="acc-top">
        ${a.builtin ? '' : bulk.checkHtml(a.id)}
        <span class="acc-order" title="Place in the rotation">${i + 1}</span>
        ${name}
        ${a.default ? '<span class="pill acc-default" title="The default account of this CLI: its agents use it unless tied to another, and come back to it after a usage limit">default</span>' : ''}
        ${a.builtin ? '<span class="pill" title="The CLI\'s normal login and folder">CLI login</span>' : ''}
        ${a.inUse ? '<span class="pill live">in use</span>' : ''}
        ${statusHtml(a)}
        ${limitHtml(a)}
      </div>
      ${usageHtml(a)}
      ${scheduleHtml(a)}
      ${usedBy(a)}
      <div class="acc-actions">
        ${termLive
          ? `<button type="button" class="btn small" data-acc="show" data-id="${a.id}">${open ? 'Terminal' : 'Show terminal'}</button><button type="button" class="btn small danger" data-acc="stop" data-id="${a.id}">Stop</button>`
          : methods
            ? `<select class="acc-method" data-id="${a.id}" aria-label="Login method">${methods.map(([k, label]) => `<option value="${k}">${escapeHtml(label)}</option>`).join('')}</select><button type="button" class="btn small ${a.status?.loggedIn ? '' : 'primary'}" data-acc="login" data-id="${a.id}">${a.status?.loggedIn ? 'Log in again' : 'Log in'}</button>`
            : `<button type="button" class="btn small ${a.status?.loggedIn ? '' : 'primary'}" data-acc="login" data-id="${a.id}">${a.status?.loggedIn ? 'Log in again' : 'Log in'}</button>`}
        ${termLive ? '' : `<button type="button" class="btn small" data-acc="logout" data-id="${a.id}" ${a.status?.loggedIn === false ? 'disabled' : ''}>Log out</button>`}
        <label class="check acc-rotate" title="When an agent of this CLI hits its limit, it may go on with this account"><input type="checkbox" data-acc="rotate" data-id="${a.id}" ${a.rotate ? 'checked' : ''} /><span>In rotation</span></label>
        <span class="spacer"></span>
        <button type="button" class="btn small icon" data-acc="up" data-id="${a.id}" title="Earlier in the rotation" aria-label="Move up" ${i === 0 ? 'disabled' : ''}>↑</button>
        <button type="button" class="btn small icon" data-acc="down" data-id="${a.id}" title="Later in the rotation" aria-label="Move down" ${i === list.length - 1 ? 'disabled' : ''}>↓</button>
        ${a.default ? '' : `<button type="button" class="btn small" data-acc="default" data-id="${a.id}" title="Make this the account the agents of this CLI use unless tied to another">Set as default</button>`}
        <button type="button" class="btn small" data-acc="reset" data-id="${a.id}" title="When the quota of this account comes back">Reset time</button>
        ${a.canFetchUsage ? `<button type="button" class="btn small" data-acc="usage" data-id="${a.id}" ${a.fetching ? 'disabled' : ''} title="Ask the CLI for this account's usage now (no request to a model)">${a.fetching ? 'Reading…' : 'Get usage'}</button>` : ''}
        <button type="button" class="btn small" data-acc="copy" data-id="${a.id}" title="${escapeHtml(a.shell)}">Copy command</button>
        <button type="button" class="btn small" data-acc="rename" data-id="${a.id}">Rename</button>
        ${a.builtin ? '' : `<button type="button" class="btn small danger ${armed === a.id ? 'confirm' : ''}" data-acc="delete" data-id="${a.id}" ${a.inUse ? 'disabled title="An agent runs with it"' : ''}>${armed === a.id ? 'Sure? Delete' : 'Delete'}</button>`}
      </div>
      ${resetting === a.id ? resetFormHtml(a) : ''}
      ${open ? `<div class="acc-term"><div class="cli-term-head"><b>${escapeHtml(data.clis[cli].label)} · ${escapeHtml(a.name)}</b><span class="spacer"></span><button type="button" class="btn small" data-acc="close">Close</button></div><div class="acc-links" id="acc-links"></div><div class="cli-term-body acc-term-body" id="acc-term-body"></div><form class="acc-paste" id="acc-paste"><input name="code" placeholder="Paste the code from the browser here" autocomplete="off" spellcheck="false" aria-label="Code" /><button class="btn small primary">Send</button></form></div>` : ''}
    </div>`;
}

const WEEKDAYS = ['Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday', 'Sunday'];
const when = (ms) => new Date(ms).toLocaleString([], { weekday: 'short', day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit' });

// The quota reset of an account (Accounts menu of the desktop app): every day, week or month at a time.
function scheduleHtml(a) {
  if (!a.resetText) return '';
  return `<div class="acc-schedule" title="An account that hit its limit counts as free again at this time, or at the time its CLI named, whichever is earlier">Quota resets ${escapeHtml(a.resetText)}${a.nextReset ? ` · next ${escapeHtml(when(a.nextReset))}` : ''}</div>`;
}

const pad = (n) => String(n ?? 0).padStart(2, '0');

function resetFormHtml(a) {
  const r = a.reset ?? { kind: '', hour: 0, minute: 0, weekday: 0, day: 1 };
  const kinds = [['', 'No schedule'], ['daily', 'Every day'], ['weekly', 'Every week'], ['monthly', 'Every month']];
  return `<form class="acc-reset" data-id="${a.id}">
    <p class="muted">When the quota of ${escapeHtml(a.name)} comes back, in this server's time.</p>
    <div class="acc-reset-fields">
      <label class="field"><span>Resets</span><select name="kind">${kinds.map(([k, l]) => `<option value="${k}" ${r.kind === k ? 'selected' : ''}>${l}</option>`).join('')}</select></label>
      <label class="field"><span>Time</span><input name="time" type="time" value="${pad(r.hour)}:${pad(r.minute)}" required /></label>
      <label class="field" data-for="weekly"><span>Weekday</span><select name="weekday">${WEEKDAYS.map((d, i) => `<option value="${i}" ${r.weekday === i ? 'selected' : ''}>${d}</option>`).join('')}</select></label>
      <label class="field" data-for="monthly"><span>Day <small class="muted">(1-31; the last day of a shorter month)</small></span><input name="day" type="number" min="1" max="31" value="${r.day ?? 1}" /></label>
    </div>
    <div class="acc-actions"><span class="spacer"></span><button type="button" class="btn small" data-acc="reset-cancel">Cancel</button><button class="btn small primary">Save</button></div>
  </form>`;
}

// Shows the fields of the schedule kind picked (weekday for a week, day for a month).
function syncResetForm(form) {
  const kind = form.elements.kind.value;
  for (const el of form.querySelectorAll('[data-for]')) el.hidden = el.dataset.for !== kind;
  form.elements.time.disabled = !kind;
}

function render() {
  const root = $('accounts-body');
  if (!root || !data) return;
  // the open login terminal is moved, not rebuilt
  const termBody = $('acc-term-body');
  const keep = termBody && shown ? termBody : null;
  if (keep) keep.remove();
  const focusName = document.activeElement?.closest?.('.acc-rename') ? document.activeElement.value : null;
  const pasted = $('acc-paste')?.elements.code.value ?? '';
  const pasteFocused = document.activeElement?.closest?.('#acc-paste') != null;
  // (what is typed in an open reset form stays when the list is drawn again)
  const resetForm = root.querySelector('.acc-reset');
  const resetValues = resetForm ? Object.fromEntries(['kind', 'time', 'weekday', 'day'].map((k) => [k, resetForm.elements[k].value])) : null;
  const types = deps.meta().types ?? {};
  $('accounts-root').textContent = data.profileRoot;
  // the bulk selection: every account but the CLIs' own logins, in the order shown
  const rows = CLI_ORDER.filter((cli) => data.clis[cli]).flatMap((cli) => data.clis[cli].accounts.filter((a) => !a.builtin).map((a) => ({ id: a.id, label: `${a.name} · ${data.clis[cli].label}` })));
  bulk.update(rows, rows.map((r) => r.id));
  if ($('accounts-bulk')) $('accounts-bulk').innerHTML = bulk.barHtml();
  $('accounts-continue').value = document.activeElement === $('accounts-continue') ? $('accounts-continue').value : data.continueText;
  root.innerHTML =
    (data.supported ? '' : '<p class="acc-warn">Accounts need Linux or macOS: their profile folders are made of symlinks.</p>') +
    CLI_ORDER.filter((cli) => data.clis[cli])
      .map((cli) => {
        const c = data.clis[cli];
        const list = c.accounts;
        return `
        <section class="acc-cli" style="--c:${types[cli]?.color ?? '#94a3b8'}">
          <header class="acc-cli-head">
            <span class="type-dot"></span><h3>${escapeHtml(c.label)}</h3>
            <span class="muted">${list.length} account${list.length === 1 ? '' : 's'}</span>
            ${c.installed === false ? '<span class="acc-state off">not installed</span>' : ''}
            <span class="spacer"></span>
            ${list.some((a) => a.canFetchUsage) ? `<button type="button" class="btn small" data-acc="usage-all" data-cli="${cli}" ${list.some((a) => a.fetching) ? 'disabled' : ''} title="Ask the CLI for the usage of each of its accounts now">${list.some((a) => a.fetching) ? 'Reading…' : 'Get usage of all'}</button>` : ''}
            <button type="button" class="btn small primary" data-acc="add" data-cli="${cli}" ${data.supported ? '' : 'disabled'}>+ Add account</button>
          </header>
          ${list.map((a, i) => accountHtml(cli, a, i, list)).join('')}
        </section>`;
      })
      .join('');
  if (keep) {
    const slot = $('acc-term-body');
    slot?.replaceWith(keep);
  } else if (shown) mountShown();
  for (const form of root.querySelectorAll('.acc-reset')) {
    if (resetValues && form.dataset.id === resetForm.dataset.id) for (const [k, v] of Object.entries(resetValues)) form.elements[k].value = v;
    syncResetForm(form);
  }
  if (renaming) {
    const input = root.querySelector('.acc-rename input');
    if (input) {
      if (focusName !== null) input.value = focusName;
      input.focus();
    }
  }
  const paste = $('acc-paste');
  if (paste) {
    paste.elements.code.value = pasted;
    if (pasteFocused) paste.elements.code.focus();
  }
  renderLinks();
}

// ---------- the login terminal ----------

function mountShown() {
  const body = $('acc-term-body');
  if (!body || !shown) return;
  shown.term?.dispose();
  shown.term = mountTerminal(body, shown.id, { endpoint: '/ws/account', what: 'account', theme: deps.meta().settings?.terminalTheme });
  requestAnimationFrame(() => {
    shown?.term?.fit();
    shown?.term?.focus();
    body.scrollIntoView({ block: 'nearest' });
  });
  clearInterval(shown.timer);
  // the sign-in links the CLI prints, as buttons (a long link wraps in the terminal and is hard to copy)
  shown.timer = setInterval(() => {
    if (!shown?.term) return;
    const found = [...new Set(shown.term.text(400).match(/https?:\/\/[^\s'"<>]+/g) ?? [])].filter((u) => /auth|login|oauth|device|code|accounts|signin/i.test(u)).slice(-3);
    if (found.join(' ') !== shown.links.join(' ')) {
      shown.links = found;
      renderLinks();
    }
  }, 1000);
}

function renderLinks() {
  const box = $('acc-links');
  if (!box || !shown) return;
  box.innerHTML = shown.links
    .map((u) => `<div class="acc-link"><a href="${escapeHtml(u)}" target="_blank" rel="noopener noreferrer" class="btn small primary">Open login link</a><code class="ellipsis" title="${escapeHtml(u)}">${escapeHtml(u)}</code><button type="button" class="btn small" data-acc="copy-link" data-url="${escapeHtml(u)}">Copy</button></div>`)
    .join('');
}

function showTerminal(id) {
  if (shown?.id === id) {
    shown.term?.focus();
    return;
  }
  closeTerminal();
  shown = { id, term: null, timer: null, links: [] };
  render();
}

function closeTerminal() {
  if (!shown) return;
  clearInterval(shown.timer);
  shown.term?.dispose();
  shown = null;
}

// ---------- actions ----------

const accountById = (id) => Object.values(data?.clis ?? {}).flatMap((c) => c.accounts).find((a) => a.id === id);

async function copy(text) {
  try {
    await navigator.clipboard.writeText(text);
    toast('Copied', 'ok');
  } catch {
    toast(text);
  }
}

async function onClick(e) {
  const el = e.target.closest('[data-acc]');
  if (!el || el.tagName === 'INPUT') return;
  const { acc, id } = el.dataset;
  if (acc !== 'delete') armed = null;
  try {
    if (acc === 'refresh') {
      accountsMenu.setState(await api('GET', '/api/accounts'));
      loadUsage();
    } else if (acc === 'add') {
      const cli = el.dataset.cli;
      const n = accountsOf(cli).length + 1;
      const account = await api('POST', '/api/accounts', { cli, name: `Account ${n}` });
      renaming = account.id;
      toast(`Added ${account.name}: log in to it next`, 'ok');
    } else if (acc === 'login' || acc === 'logout') {
      const method = el.parentElement.querySelector(`.acc-method[data-id="${CSS.escape(id)}"]`)?.value ?? '';
      await api('POST', `/api/accounts/${encodeURIComponent(id)}/${acc}`, acc === 'login' ? { method } : undefined);
      showTerminal(id);
    } else if (acc === 'show') showTerminal(id);
    else if (acc === 'stop') await api('POST', `/api/accounts/${encodeURIComponent(id)}/stop`);
    else if (acc === 'close') {
      closeTerminal();
      render();
    } else if (acc === 'up' || acc === 'down') await api('POST', `/api/accounts/${encodeURIComponent(id)}/move`, { dir: acc === 'up' ? -1 : 1 });
    else if (acc === 'clear') await api('PUT', `/api/accounts/${encodeURIComponent(id)}`, { clearLimit: true });
    else if (acc === 'default') {
      await api('POST', `/api/accounts/${encodeURIComponent(id)}/default`);
      toast(`${accountById(id)?.name ?? 'The account'} is now the default of its CLI`, 'ok');
    } else if (acc === 'reset') {
      resetting = resetting === id ? null : id;
    } else if (acc === 'reset-cancel') resetting = null;
    else if (acc === 'usage') {
      await api('POST', `/api/accounts/${encodeURIComponent(id)}/usage`);
      toast(`Asking ${accountById(id)?.name ?? 'the account'}'s CLI for its usage…`);
    } else if (acc === 'usage-all') {
      const ids = accountsOf(el.dataset.cli).filter((a) => a.canFetchUsage).map((a) => a.id);
      const { started } = await api('POST', '/api/accounts/usage', { ids });
      toast(started.length ? `Asking for the usage of ${started.length} account${started.length === 1 ? '' : 's'}…` : 'Their usage is being read already');
    } else if (acc === 'copy') copy(accountById(id)?.shell ?? '');
    else if (acc === 'copy-link') copy(el.dataset.url);
    else if (acc === 'rename') {
      renaming = renaming === id ? null : id;
      render();
    } else if (acc === 'delete') {
      if (armed !== id) {
        armed = id;
        render();
        return;
      }
      armed = null;
      if (shown?.id === id) closeTerminal();
      await api('DELETE', `/api/accounts/${encodeURIComponent(id)}`);
      toast('Account deleted', 'ok');
    }
  } catch (err) {
    toast(err.message, 'error');
  }
  if (acc !== 'rename' && acc !== 'delete' && acc !== 'close') render();
}

async function onChange(e) {
  const el = e.target;
  const reset = el.closest('.acc-reset');
  if (reset) return syncResetForm(reset);
  if (el.dataset.acc === 'rotate') {
    try {
      await api('PUT', `/api/accounts/${encodeURIComponent(el.dataset.id)}`, { rotate: el.checked });
    } catch (err) {
      toast(err.message, 'error');
    }
  }
}

function onKey(e) {
  if (e.key === 'Escape' && e.target.closest('.acc-rename')) {
    renaming = null;
    render();
  }
  if (e.key === 'Escape' && e.target.closest('.acc-reset')) {
    resetting = null;
    render();
  }
}

async function onSubmit(e) {
  e.preventDefault();
  const form = e.target;
  try {
    if (form.classList.contains('acc-rename')) {
      const id = form.dataset.id;
      renaming = null;
      await api('PUT', `/api/accounts/${encodeURIComponent(id)}`, { name: form.elements.name.value });
      render();
    } else if (form.classList.contains('acc-reset')) {
      const id = form.dataset.id;
      const f = form.elements;
      const reset = f.kind.value ? { kind: f.kind.value, time: f.time.value, weekday: Number(f.weekday.value), day: Number(f.day.value) } : null;
      const saved = await api('PUT', `/api/accounts/${encodeURIComponent(id)}/reset`, reset ?? { kind: '' });
      resetting = null;
      toast(reset ? `${saved.name}: its quota reset is saved` : `${saved.name}: no reset schedule`, 'ok');
      accountsMenu.setState(await api('GET', '/api/accounts'));
      render();
    } else if (form.id === 'acc-paste') {
      const code = form.elements.code.value.trim();
      if (!code || !shown?.term) return;
      shown.term.paste(code);
      setTimeout(() => shown?.term?.send('\r'), 150);
      form.elements.code.value = '';
      shown.term.focus();
    } else if (form.id === 'accounts-settings') {
      accountsMenu.setState(await api('PUT', '/api/accounts-settings', { continueText: $('accounts-continue').value }));
      toast('Saved', 'ok');
    }
  } catch (err) {
    toast(err.message, 'error');
  }
}
