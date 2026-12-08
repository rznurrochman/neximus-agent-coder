import { api } from './api.js';
import { escapeHtml, toast } from './ui.js';

// Settings > Backup & restore: one file with everything Neximus saves (settings, agents, servers, flows, SQL
// connections, run history and SQL scripts). Saved passwords only travel when the backup has a passphrase.

const LABELS = { agents: 'agent', servers: 'server', flows: 'flow', databases: 'SQL connection', todos: 'todo', notes: 'note', konsole: 'Konsole tab', konsoleProfiles: 'Konsole favorite', accounts: 'CLI account' };
const plural = (n, word) => `${n} ${word}${n === 1 ? '' : 's'}`;
const countsText = (counts) => Object.entries(LABELS).map(([key, word]) => plural(counts?.[key] ?? 0, word)).join(', ');
// the passphrase goes in a header, which only carries ASCII: base64 of its UTF-8 bytes
const encodePassphrase = (text) => btoa(String.fromCharCode(...new TextEncoder().encode(text)));

let dialog = null;
let picked = null; // { file, info }
let replaceArmed = null;

function build() {
  dialog = document.createElement('dialog');
  dialog.className = 'dialog backup-dialog';
  dialog.innerHTML = `
    <form method="dialog" autocomplete="off">
      <h3>Backup &amp; restore</h3>
      <section class="backup-part">
        <h4>Back up</h4>
        <p class="muted" data-summary></p>
        <div class="grid-2">
          <label class="field">
            <span>Passphrase <small class="muted">(to include saved passwords and locked notes)</small></span>
            <input type="password" data-pass autocomplete="new-password" placeholder="Empty = without passwords" />
          </label>
          <label class="field">
            <span>Repeat passphrase</span>
            <input type="password" data-pass2 autocomplete="new-password" />
          </label>
        </div>
        <label class="check"><input type="checkbox" data-history checked /><span>Include the run history of flows and the SQL menu's scripts and history</span></label>
        <p class="muted">Saved passwords and the text of locked notes are encrypted for your account on this machine. With a passphrase they are encrypted with it instead, so the backup also restores on another PC or on Linux. Without one they are left out. Notes, their attachments and their history are always included.</p>
        <p class="form-error" data-backup-error></p>
        <div class="dialog-actions"><button type="button" class="btn primary" data-do-backup>Download backup</button></div>
      </section>
      <section class="backup-part">
        <h4>Restore</h4>
        <label class="field">
          <span>Backup file <small class="muted">(.nxbackup)</small></span>
          <input type="file" data-file accept=".nxbackup,.gz,.json,application/gzip,application/json" />
        </label>
        <div data-restore hidden>
          <p class="backup-info" data-info></p>
          <label class="field" data-pass-row>
            <span>Passphrase of the backup</span>
            <input type="password" data-restore-pass autocomplete="off" placeholder="Empty = restore without passwords" />
          </label>
          <div class="shell-options">
            <label class="shell-option"><input type="radio" name="backup-mode" value="merge" checked /><span><b>Merge</b><small>Adds what is in the backup. Items that exist here with the same id are replaced by the backup's; everything else stays.</small></span></label>
            <label class="shell-option"><input type="radio" name="backup-mode" value="replace" /><span><b>Replace everything</b><small>Agents, servers, flows, SQL connections and settings become exactly what the backup holds. Agents that are not in it are stopped and removed.</small></span></label>
          </div>
        </div>
        <p class="form-error" data-restore-error></p>
        <div class="dialog-actions">
          <button type="button" class="btn" data-close-backup>Close</button>
          <button type="button" class="btn primary" data-do-restore disabled>Restore</button>
        </div>
      </section>
    </form>`;
  document.body.append(dialog);
  const q = (sel) => dialog.querySelector(sel);

  q('[data-close-backup]').addEventListener('click', () => dialog.close());

  q('[data-do-backup]').addEventListener('click', async () => {
    const error = q('[data-backup-error]');
    const pass = q('[data-pass]').value;
    error.textContent = '';
    if (pass !== q('[data-pass2]').value) return void (error.textContent = 'The two passphrases are not the same.');
    const button = q('[data-do-backup]');
    button.disabled = true;
    try {
      const res = await fetch('/api/backup/create', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ passphrase: pass, history: q('[data-history]').checked }) });
      if (!res.ok) throw new Error((await res.json().catch(() => null))?.error || `${res.status} ${res.statusText}`);
      const name = /filename="([^"]+)"/.exec(res.headers.get('Content-Disposition') ?? '')?.[1] ?? 'neximus-backup.nxbackup';
      const url = URL.createObjectURL(await res.blob());
      const link = Object.assign(document.createElement('a'), { href: url, download: name });
      document.body.append(link);
      link.click();
      link.remove();
      setTimeout(() => URL.revokeObjectURL(url), 10000);
      q('[data-pass]').value = '';
      q('[data-pass2]').value = '';
      toast(pass ? `Backup saved as ${name}. Keep the passphrase: it cannot be recovered.` : `Backup saved as ${name} (without saved passwords).`, 'ok');
    } catch (err) {
      error.textContent = err.message;
    } finally {
      button.disabled = false;
    }
  });

  q('[data-file]').addEventListener('change', async (e) => {
    const file = e.target.files[0];
    picked = null;
    disarm();
    q('[data-restore]').hidden = true;
    q('[data-do-restore]').disabled = true;
    q('[data-restore-error]').textContent = '';
    if (!file) return;
    try {
      const res = await fetch('/api/backup/inspect', { method: 'POST', headers: { 'Content-Type': 'application/octet-stream' }, body: file });
      const info = await res.json().catch(() => null);
      if (!res.ok) throw new Error(info?.error || `${res.status} ${res.statusText}`);
      picked = { file, info };
      const when = info.createdAt ? new Date(info.createdAt).toLocaleString() : 'an unknown time';
      const from = [info.from?.user && info.from?.host ? `${info.from.user}@${info.from.host}` : info.from?.host, info.from?.platform].filter(Boolean).join(', ');
      const extra = [info.files?.runs && `run history of ${plural(info.files.runs, 'flow')}`, info.files?.sql && plural(info.files.sql, 'SQL file'), info.files?.notes && plural(info.files.notes, 'note attachment')].filter(Boolean).join(', ');
      const passwords = info.needsPassphrase
        ? `${plural(info.passwords, 'saved password')} (and locked notes), encrypted with the backup's passphrase.`
        : 'No saved passwords in this backup: type them again in the server and connection dialogs afterwards.';
      q('[data-info]').innerHTML =
        `<b>${escapeHtml(countsText(info.counts))}</b>${extra ? ` &middot; ${escapeHtml(extra)}` : ''}<br />` +
        `Made ${escapeHtml(when)}${from ? ` on ${escapeHtml(from)}` : ''}.<br />${escapeHtml(passwords)}` +
        (info.otherSystem ? '<br />It comes from another system: folders and key files that do not exist here have to be set again; shells fall back to the default.' : '');
      q('[data-pass-row]').hidden = !info.needsPassphrase;
      q('[data-restore-pass]').value = '';
      q('[data-restore]').hidden = false;
      q('[data-do-restore]').disabled = false;
    } catch (err) {
      q('[data-restore-error]').textContent = err.message;
    }
  });

  const disarm = () => {
    clearTimeout(replaceArmed);
    replaceArmed = null;
    const button = q('[data-do-restore]');
    button.textContent = 'Restore';
    button.classList.remove('danger', 'confirm');
    button.classList.add('primary');
  };
  dialog.addEventListener('change', (e) => e.target.name === 'backup-mode' && disarm());

  q('[data-do-restore]').addEventListener('click', async () => {
    if (!picked) return;
    const error = q('[data-restore-error]');
    const button = q('[data-do-restore]');
    const mode = q('input[name="backup-mode"]:checked').value;
    error.textContent = '';
    // replacing everything is asked twice
    if (mode === 'replace' && !replaceArmed) {
      button.textContent = 'Click again to replace everything';
      button.classList.remove('primary');
      button.classList.add('danger', 'confirm');
      replaceArmed = setTimeout(disarm, 4000);
      return;
    }
    disarm();
    button.disabled = true;
    try {
      const res = await fetch(`/api/backup/restore?mode=${mode}`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/octet-stream', 'X-Neximus-Passphrase': encodePassphrase(q('[data-restore-pass]').value) },
        body: picked.file,
      });
      const data = await res.json().catch(() => null);
      if (!res.ok) throw new Error(data?.error || `${res.status} ${res.statusText}`);
      const notes = [
        data.passwords ? `${plural(data.passwords, 'password')} restored` : '',
        data.passwordsSkipped ? `${plural(data.passwordsSkipped, 'password')} not restored (no passphrase given)` : '',
      ].filter(Boolean).join(', ');
      toast(`Restored: now ${countsText(data.counts)}.${notes ? ` ${notes}.` : ''}`, 'ok');
      dialog.close();
    } catch (err) {
      error.textContent = err.message;
    } finally {
      button.disabled = false;
    }
  });
}

export async function openBackup() {
  if (!dialog) build();
  const q = (sel) => dialog.querySelector(sel);
  picked = null;
  q('[data-file]').value = '';
  q('[data-restore]').hidden = true;
  q('[data-do-restore]').disabled = true;
  for (const sel of ['[data-backup-error]', '[data-restore-error]']) q(sel).textContent = '';
  q('[data-summary]').textContent = 'Reading what is saved...';
  dialog.showModal();
  try {
    const info = await api('GET', '/api/backup');
    q('[data-summary]').textContent = `Saved now: ${countsText(info.counts)}, ${plural(info.passwords, 'saved password')}${info.files?.notes ? `, ${plural(info.files.notes, 'note attachment')}` : ''}.`;
  } catch (err) {
    q('[data-summary]').textContent = err.message;
  }
}
