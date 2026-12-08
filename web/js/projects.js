import { api } from './api.js';
import { ask } from './files.js';
import { escapeHtml, toast } from './ui.js';

// The projects folders of the server (Settings): every agent's folder lives in one of them, by name, and the
// desktop app sends and gets a project's files with the same names (work/shop there is work/shop here). A new path
// moves the folder's projects there, with their agents (stopped first).

const $ = (id) => document.getElementById(id);
let saved = [];

function row(f = { name: '', path: '', agents: 0, exists: true }) {
  const div = document.createElement('div');
  div.className = 'projects-row';
  div.dataset.agents = f.agents || 0;
  const note = f.name && !f.exists ? '<span class="pill missing" title="The folder does not exist yet: it is made when you apply">new</span>' : f.agents ? `<span class="pill" title="Agents whose folders are in it">${f.agents} agent${f.agents === 1 ? '' : 's'}</span>` : '';
  div.innerHTML = `<input class="projects-name" placeholder="name" maxlength="40" spellcheck="false" autocomplete="off" value="${escapeHtml(f.name)}" title="Letters, digits, - and _: the same name on every machine" />
    <input class="projects-path" placeholder="/srv/neximus/projects" spellcheck="false" autocomplete="off" value="${escapeHtml(f.path)}" />
    <span class="projects-note">${note}</span>
    <button type="button" class="btn small icon projects-del" title="${f.agents ? 'Agents are in it: give it another path to move them instead' : 'Remove this projects folder (its files stay)'}" ${f.agents ? 'disabled' : ''}>✕</button>`;
  div.querySelector('.projects-del').addEventListener('click', () => div.remove());
  return div;
}

async function load() {
  $('projects-error').textContent = '';
  try {
    saved = (await api('GET', '/api/projects-folders')).folders;
  } catch (e) {
    $('projects-error').textContent = e.message;
    return;
  }
  const list = $('projects-folders');
  list.replaceChildren(...(saved.length ? saved : [{ name: 'projects', path: '/srv/neximus/projects', agents: 0, exists: false }]).map(row));
}

function wanted() {
  const folders = {};
  for (const r of $('projects-folders').querySelectorAll('.projects-row')) {
    const name = r.querySelector('.projects-name').value.trim();
    const path = r.querySelector('.projects-path').value.trim();
    if (!name && !path) continue;
    if (name in folders) throw new Error(`The name "${name}" is there twice.`);
    folders[name] = path;
  }
  return folders;
}

// What the change does, in words, for the confirmation.
function describe(c) {
  const items = [];
  for (const m of c.moves) items.push(m.exists ? `<li><b>${escapeHtml(m.name)}</b>: its projects move from <code>${escapeHtml(m.from)}</code> to <code>${escapeHtml(m.to)}</code></li>` : `<li><b>${escapeHtml(m.name)}</b>: now <code>${escapeHtml(m.to)}</code> (${escapeHtml(m.from)} does not exist: nothing to move)</li>`);
  for (const p of c.created) items.push(`<li>New folder <code>${escapeHtml(p)}</code></li>`);
  for (const n of c.removed) items.push(`<li><b>${escapeHtml(n)}</b> is removed from the list (its files stay)</li>`);
  const running = c.agents.filter((a) => a.running);
  let html = items.length ? `<ul class="projects-plan">${items.join('')}</ul>` : '<p>Only the names change.</p>';
  if (c.agents.length) html += `<p>${c.agents.length} agent${c.agents.length === 1 ? '' : 's'} move with ${c.agents.length === 1 ? 'its' : 'their'} folder: ${c.agents.map((a) => escapeHtml(a.name)).join(', ')}.</p>`;
  if (running.length) html += `<p class="warn-text">Stopped first (they run now): ${running.map((a) => escapeHtml(a.name)).join(', ')}. Start them again afterwards.</p>`;
  if (c.moves.some((m) => m.exists)) html += '<p class="muted">On another disk the files are copied, which takes a while for big projects. On the desktop, change the server folder of the same name in Settings &gt; Sync &gt; Workspace files.</p>';
  return html;
}

async function apply() {
  const err = $('projects-error');
  err.textContent = '';
  let folders;
  try {
    folders = wanted();
    const plan = await api('POST', '/api/projects-folders/plan', { folders });
    const r = await ask({ title: 'Change the projects folders', html: describe(plan), buttons: [{ label: 'Apply', value: 'ok', kind: 'primary' }] });
    if (!r) return;
    const btn = $('btn-projects-save');
    btn.disabled = true;
    btn.textContent = 'Applying…';
    try {
      const done = await api('POST', '/api/projects-folders', { folders });
      if (done.error) {
        err.textContent = `${done.error}${done.moved.length ? ` (moved before it: ${done.moved.join(', ')})` : ''}`;
      } else {
        toast(done.moved.length ? `Moved: ${done.moved.join(', ')}${done.agents ? ` (${done.agents} agent${done.agents === 1 ? '' : 's'})` : ''}` : 'Projects folders saved', 'ok');
      }
    } finally {
      btn.disabled = false;
      btn.textContent = 'Apply folders…';
    }
    await load();
  } catch (e) {
    err.textContent = e.message;
  }
}

$('btn-settings').addEventListener('click', load);
$('btn-projects-add').addEventListener('click', () => $('projects-folders').append(row()));
$('btn-projects-save').addEventListener('click', apply);
