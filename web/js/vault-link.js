// "From the Vault…" in the edit dialogs of an SSH server (ssh.js), a SQL connection (sql.js) and a Redis/MongoDB
// connection (nosql.js): the record takes its username and password from a Vault item, now and whenever the item
// changes (src/vault: link, propagate). The dialog saves the record as before; commit() then links or unlinks it
// through /api/vault/link, so the menus' own save routes stay as they were.
import { el, esc, openDialog, req } from './sql-api.js';

// The items that can give a login (asked again each time a picker opens: the Vault may have changed meanwhile).
const choices = () => req('GET', '/api/vault/login-choices');

// Opens the picker; resolves with the chosen item ({id, name, username, kind}) or null.
export async function pickVaultLogin(current = '') {
  let list = [];
  let failed = '';
  try {
    list = await choices();
  } catch (err) {
    failed = err.message;
  }
  let chosen = null;
  const r = await openDialog({
    title: 'Login from the Vault',
    html: `<div class="vlink-pick">
      <input type="search" data-q placeholder="Search the Vault..." spellcheck="false" autocomplete="off" />
      <div class="vlink-list" data-list></div>
      <p class="muted">The username and password of the item are copied into this connection when you save, and again whenever the item changes. Manage the items in the Vault menu.</p></div>`,
    buttons: [{ label: 'Use this login', value: 'ok', kind: 'primary' }],
    setup: (d) => {
      const box = d.querySelector('[data-list]');
      const show = () => {
        const q = d.querySelector('[data-q]').value.trim().toLowerCase();
        const rows = list.filter((i) => !q || `${i.name} ${i.username}`.toLowerCase().includes(q));
        box.innerHTML = rows.length
          ? rows.map((i) => `<button type="button" class="nx-item${i.id === (chosen?.id ?? current) ? ' active' : ''}" data-id="${esc(i.id)}"><span>${esc(i.name)}</span><small>${esc(i.username || '(no username)')}</small></button>`).join('')
          : `<p class="${failed ? 'bad' : 'muted'}">${esc(failed || (list.length ? 'Nothing matches.' : 'The Vault has no item with a username or a password yet.'))}</p>`;
      };
      box.addEventListener('click', (e) => {
        const id = e.target.closest('[data-id]')?.dataset.id;
        if (!id) return;
        chosen = list.find((i) => i.id === id) ?? null;
        show();
      });
      box.addEventListener('dblclick', (e) => {
        if (e.target.closest('[data-id]')) d.querySelector('.dialog-actions [type=submit]').click();
      });
      d.querySelector('[data-q]').addEventListener('input', show);
      show();
      d.querySelector('[data-q]').focus();
    },
    submit: () => {
      if (!chosen) throw new Error('Pick an item first.');
      return 'ok';
    },
  });
  return r ? chosen : null;
}

// A "Login from the Vault" row put after `anchor` in a dialog. `inputs`: the username and password fields it
// takes over while linked (read-only, the item's username shown). Returns { load(record), commit(recordId) }.
export function vaultLoginRow({ anchor, collection, userInput, passwordInputs = [] }) {
  const row = el(`<div class="field vlink-row">
      <span>Login from the Vault <small class="muted">(optional)</small></span>
      <div class="vlink-line">
        <span class="vlink-name muted" data-name>Not linked: the username and password above are used.</span>
        <button type="button" class="btn small" data-pick>From the Vault…</button>
        <button type="button" class="btn small" data-unlink hidden>Unlink</button>
      </div>
      <p class="vlink-note" data-note hidden></p>
    </div>`);
  anchor.after(row);
  let original = '';
  let ref = '';
  let name = '';
  let saved = { user: '', placeholders: [] };
  const paint = () => {
    const linked = !!ref;
    row.querySelector('[data-unlink]').hidden = !linked;
    row.querySelector('[data-pick]').textContent = linked ? 'Change…' : 'From the Vault…';
    const label = row.querySelector('[data-name]');
    label.classList.toggle('muted', !linked);
    label.textContent = linked ? `🔒 ${name || 'a Vault item'}` : 'Not linked: the username and password above are used.';
    const note = row.querySelector('[data-note]');
    note.hidden = !linked;
    note.textContent = linked ? `The login comes from the Vault item "${name || ref}": it is copied in when you save and follows the item when it changes. Unlink to type one here.` : '';
    for (const input of [userInput, ...passwordInputs].filter(Boolean)) {
      input.readOnly = linked;
      input.classList.toggle('vlink-locked', linked);
    }
    for (const [i, input] of passwordInputs.entries()) {
      if (!input) continue;
      if (linked) input.value = '';
      input.placeholder = linked ? '(from the Vault)' : saved.placeholders[i] ?? input.placeholder;
    }
  };
  row.querySelector('[data-pick]').addEventListener('click', async () => {
    const item = await pickVaultLogin(ref);
    if (!item) return;
    if (!ref && userInput) saved.user = userInput.value;
    ref = item.id;
    name = item.name;
    if (userInput && item.username) userInput.value = item.username;
    userInput?.dispatchEvent(new Event('input', { bubbles: true }));
    paint();
  });
  row.querySelector('[data-unlink]').addEventListener('click', () => {
    ref = '';
    if (userInput && saved.user) userInput.value = saved.user;
    userInput?.dispatchEvent(new Event('input', { bubbles: true }));
    paint();
  });
  return {
    row,
    // the record being edited (null: a new one); its vaultRef names the item
    async load(record) {
      original = record?.vaultRef ?? '';
      ref = original;
      name = '';
      saved = { user: userInput?.value ?? '', placeholders: passwordInputs.map((i) => i?.placeholder ?? '') };
      paint();
      if (!ref) return;
      try {
        name = (await choices()).find((i) => i.id === ref)?.name ?? '';
        if (!name) name = '(the item is gone: choose another one or unlink)';
      } catch {
        name = '';
      }
      paint();
    },
    linked: () => !!ref,
    // after the record is saved: link it to the chosen item, or unlink it (nothing when unchanged)
    async commit(recordId) {
      if (!recordId || (ref === original && !ref)) return null;
      // linked again even when unchanged: the record just saved gets the item's login back
      const out = await req('POST', '/api/vault/link', { collection, recordId, itemId: ref || null });
      original = ref;
      return out;
    },
  };
}
