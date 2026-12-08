// What another app shared to Neximus for Android (text, links, photos, files): a sheet that says what came in and
// where it goes. To an agent: the text is typed into its CLI (POST /api/agents/{id}/input) and the files are put
// in its folder (the agent file manager's upload). To Notes: a new note, or added at the end of a note, with the
// files as attachments. Either way the app is told the share is done, so it is not offered again.
import { openDialog } from './devkit.js';
import { shareDone, shareFileUrl } from './native.js';
import { escapeHtml, formatBytes, isLive, toast } from './ui.js';

const enc = encodeURIComponent;
const handled = new Set(); // shares open or finished: the app sends a share again on each reconnect until done
let deps = { agents: () => [], notes: () => [] };

export function initShareSheet(d) {
  deps = { ...deps, ...d };
}

async function json(method, url, body) {
  const res = await fetch(url, {
    method,
    headers: body === undefined ? {} : { 'Content-Type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const data = res.status === 204 ? null : await res.json().catch(() => null);
  if (!res.ok) throw Object.assign(new Error(data?.error || `${res.status} ${res.statusText}`), { status: res.status });
  return data;
}

// The shared file from the app's cache, as a File with its name and type.
async function fetchShared(share, f) {
  const res = await fetch(shareFileUrl(share.id, f.index));
  if (!res.ok) throw new Error(`${f.name}: ${res.status} ${res.statusText}`);
  const blob = await res.blob();
  const name = f.name || res.headers.get('X-File-Name') || `shared-${f.index}`;
  return new File([blob], name, { type: f.mime || blob.type || 'application/octet-stream' });
}

// "photo.jpg" taken: "photo (2).jpg", "photo (3).jpg"...
const numbered = (name, n) => (/\.[^./]+$/.test(name) ? name.replace(/(\.[^./]+)$/, ` (${n})$1`) : `${name} (${n})`);

// The folder in the agent's folder, made one level at a time (one that is there already is fine).
async function ensureDir(agentId, dir) {
  let at = '';
  for (const part of dir.split('/').filter(Boolean)) {
    try {
      await json('POST', `/api/agents/${enc(agentId)}/files/create`, { dir: at, name: part, kind: 'folder' });
    } catch (err) {
      if (err.status !== 409) throw err;
    }
    at = at ? `${at}/${part}` : part;
  }
}

async function uploadToAgent(agentId, dir, file) {
  const clean = dir.replace(/^\/+|\/+$/g, '');
  for (let n = 1; n < 50; n++) {
    const name = n === 1 ? file.name : numbered(file.name, n);
    const rel = clean ? `${clean}/${name}` : name;
    const res = await fetch(`/api/agents/${enc(agentId)}/files/upload?path=${enc(rel)}`, { method: 'PUT', body: file, headers: { 'Content-Type': 'application/octet-stream' } });
    if (res.status === 409) continue; // a file of that name is there: the next number
    if (!res.ok) throw new Error(`${file.name}: ${(await res.json().catch(() => null))?.error ?? `${res.status} ${res.statusText}`}`);
    return rel;
  }
  throw new Error(`${file.name}: too many files of that name.`);
}

async function attachToNote(noteId, file) {
  const res = await fetch(`/api/notes/${enc(noteId)}/attachments?name=${enc(file.name)}`, { method: 'PUT', headers: { 'Content-Type': 'application/octet-stream' }, body: file });
  if (!res.ok) throw new Error(`${file.name}: ${(await res.json().catch(() => null))?.error ?? `${res.status} ${res.statusText}`}`);
}

// The text of a share: its subject (a page title, a mail subject) over the text, when they differ.
function textOf(share) {
  const text = String(share.text ?? '').trim();
  const subject = String(share.subject ?? '').trim();
  return subject && !text.includes(subject) ? `${subject}\n\n${text}`.trim() : text;
}

function summaryHtml(share) {
  const text = textOf(share);
  const files = share.files ?? [];
  const parts = [];
  if (text) parts.push(`<div class="shr-text">${escapeHtml(text.length > 600 ? `${text.slice(0, 600)}…` : text)}</div>`);
  if (files.length)
    parts.push(
      `<ul class="shr-files">${files.map((f) => `<li><span class="shr-name">${escapeHtml(f.name || 'file')}</span><small class="muted">${escapeHtml(f.mime || '')}${f.size ? ` · ${formatBytes(f.size)}` : ''}</small></li>`).join('')}</ul>`,
    );
  return parts.join('') || '<p class="muted">Nothing came with it.</p>';
}

export async function openShareSheet(share) {
  if (!share?.id || handled.has(share.id)) return;
  handled.add(share.id);
  const text = textOf(share);
  const files = share.files ?? [];
  const agents = [...deps.agents()].sort((a, b) => Number(isLive(b.status ?? {})) - Number(isLive(a.status ?? {})) || String(a.name).localeCompare(String(b.name)));
  const notes = deps.notes().filter((n) => !n.locked);
  const agentName = (a) => `${a.name}${isLive(a.status ?? {}) ? '' : ' (stopped)'}`;
  const noteName = (n) => `${n.title || 'Untitled'}${n.agentId ? ` · ${deps.agents().find((a) => a.id === n.agentId)?.name ?? 'agent'}` : ''}`;
  const what = [text && 'text', files.length && `${files.length} file${files.length === 1 ? '' : 's'}`].filter(Boolean).join(' and ') || 'something';
  const html = `
    <p class="muted">Another app shared ${escapeHtml(what)} with Neximus.</p>
    <div class="shr-what">${summaryHtml(share)}</div>
    <div class="shr-dest" role="radiogroup" aria-label="Where it goes">
      <label><input type="radio" name="shr-dest" value="agent" ${agents.length ? 'checked' : 'disabled'} /><span>To an agent</span></label>
      <label><input type="radio" name="shr-dest" value="new-note" ${agents.length ? '' : 'checked'} /><span>New note</span></label>
      <label><input type="radio" name="shr-dest" value="append" ${notes.length ? '' : 'disabled'} /><span>Add to a note</span></label>
    </div>
    <div class="shr-opts" data-for="agent">
      <label class="field"><span>Agent</span><select data-r="agent">${agents.map((a) => `<option value="${escapeHtml(a.id)}">${escapeHtml(agentName(a))}</option>`).join('')}</select></label>
      ${text ? '<label class="shr-check"><input type="checkbox" data-r="submit" /><span>Press Enter after the text (otherwise it waits in the prompt for you)</span></label>' : ''}
      ${files.length ? '<label class="field"><span>Folder for the files <small class="muted">(in the agent\'s folder; empty: its top)</small></span><input data-r="dir" placeholder="e.g. uploads" spellcheck="false" autocomplete="off" /></label>' : ''}
      ${files.length && text ? '<p class="muted small">The text is typed into its CLI and the files go into its folder.</p>' : ''}
    </div>
    <div class="shr-opts" data-for="new-note" hidden>
      <label class="field"><span>Title</span><input data-r="title" maxlength="120" value="${escapeHtml(String(share.subject || (text.split('\n')[0] || 'Shared').slice(0, 80)))}" /></label>
      <label class="field"><span>Agent <small class="muted">(optional: a note of that agent)</small></span><select data-r="note-agent"><option value="">No agent (a global note)</option>${agents.map((a) => `<option value="${escapeHtml(a.id)}">${escapeHtml(a.name)}</option>`).join('')}</select></label>
    </div>
    <div class="shr-opts" data-for="append" hidden>
      <label class="field"><span>Note</span><select data-r="note">${notes.map((n) => `<option value="${escapeHtml(n.id)}">${escapeHtml(noteName(n))}</option>`).join('')}</select></label>
    </div>
    ${files.length ? '<p class="muted small" data-r="note-files" hidden>The files become attachments of the note.</p>' : ''}`;
  const sync = (d) => {
    const dest = d.querySelector('[name=shr-dest]:checked')?.value;
    for (const box of d.querySelectorAll('.shr-opts')) box.hidden = box.dataset.for !== dest;
    const nf = d.querySelector('[data-r=note-files]');
    if (nf) nf.hidden = dest === 'agent';
  };
  try {
    await openDialog({
      title: 'Shared to Neximus',
      html,
      width: 'mid',
      buttons: [{ label: 'Send', value: 'send', kind: 'primary' }],
      cancelLabel: 'Discard',
      setup: (d) => {
        d.classList.add('shr-dialog');
        d.querySelector('.shr-dest').addEventListener('change', () => sync(d));
        sync(d);
      },
      submit: async (_v, d) => {
        const dest = d.querySelector('[name=shr-dest]:checked')?.value;
        const pick = (r) => d.querySelector(`[data-r=${r}]`);
        const got = [];
        for (const f of files) got.push(await fetchShared(share, f));
        if (dest === 'agent') {
          const agent = deps.agents().find((a) => a.id === pick('agent')?.value);
          if (!agent) throw new Error('Pick an agent.');
          if (text && !isLive(agent.status ?? {})) throw new Error(`${agent.name} is stopped: start it first, so the text can be typed into its CLI.`);
          const dir = pick('dir')?.value.trim().replace(/\\/g, '/').replace(/^\/+|\/+$/g, '') ?? '';
          if (got.length && dir) await ensureDir(agent.id, dir);
          const put = [];
          for (const file of got) put.push(await uploadToAgent(agent.id, dir, file));
          if (text) {
            await json('POST', `/api/agents/${enc(agent.id)}/input`, { text, submit: Boolean(pick('submit')?.checked) });
          }
          toast(`${[text && 'Text typed into', put.length && `${put.length} file${put.length === 1 ? '' : 's'} put in the folder of`].filter(Boolean).join(' and ')} ${agent.name}.`, 'ok');
        } else if (dest === 'new-note') {
          // the subject is the title already: the body is the text alone
          const noteBody = String(share.text ?? '').trim() || text;
          const note = await json('POST', '/api/notes', { agentId: pick('note-agent')?.value || '', title: pick('title')?.value.trim() || 'Shared', body: noteBody ? `${noteBody}\n` : '', tags: ['shared'] });
          for (const file of got) await attachToNote(note.id, file);
          toast(`New note "${note.title || 'Shared'}".`, 'ok');
        } else if (dest === 'append') {
          const id = pick('note')?.value;
          if (!id) throw new Error('Pick a note.');
          const stamp = new Date().toLocaleString(undefined, { year: 'numeric', month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' });
          if (text) await json('POST', `/api/notes/${enc(id)}/append`, { text, heading: `### Shared · ${stamp}` });
          for (const file of got) await attachToNote(id, file);
          toast('Added to the note.', 'ok');
        } else {
          throw new Error('Pick where it goes.');
        }
        return 'sent';
      },
    });
  } finally {
    await shareDone(share.id);
  }
}
