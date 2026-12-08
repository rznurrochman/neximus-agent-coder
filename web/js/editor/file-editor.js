// The file editor dialog (#editor-dialog), shared by every menu that edits files: Files (this machine, SFTP, FTP)
// and the Docker / Podman file browsers. One file at a time; the menu says how to save.
//
//   openFileEditor({ path, title, where, info, content, save: async (text) => {}, onSaved })
//     content: the file's text as read (with its BOM / CRLF; they are kept when saving)
//     save(text): writes the text (a string with the file's own line endings and BOM)
import { ask } from '../files.js';
import { escapeHtml, toast } from '../ui.js';
import { createEditor, fileWarning } from './code-editor.js';

const $ = (id) => document.getElementById(id);
const current = { ed: null, path: '', original: '', save: null, onSaved: null, saving: false, token: 0 };
let wired = false;

function wire() {
  if (wired) return;
  wired = true;
  $('editor-form').addEventListener('submit', (e) => {
    e.preventDefault();
    saveFile();
  });
  $('editor-close').addEventListener('click', () => closeFile());
  // Esc asks first when there are unsaved changes
  $('editor-dialog').addEventListener('cancel', (e) => {
    e.preventDefault();
    closeFile();
  });
}

// unsaved: the text, or its line endings / encoding, differ from the file
const dirty = () => Boolean(current.ed) && current.ed.serialize() !== current.original;

function syncState() {
  $('editor-state').textContent = current.saving ? 'saving...' : dirty() ? '● modified' : '';
}

export async function openFileEditor({ path, title, where = '', info = '', content, save, onSaved }) {
  wire();
  if ($('editor-dialog').open && dirty() && !(await confirmDiscard())) return;
  const token = ++current.token;
  current.ed?.destroy();
  Object.assign(current, { ed: null, path, original: content, save, onSaved, saving: false });
  $('editor-title').textContent = title ?? path.slice(path.lastIndexOf('/') + 1);
  $('editor-path').textContent = where ? `${where}:${path}` : path;
  $('editor-path').title = $('editor-path').textContent;
  $('editor-pos').textContent = info;
  $('editor-error').textContent = '';
  $('editor-save').disabled = false;
  const body = $('editor-body');
  body.innerHTML = '';
  if (!$('editor-dialog').open) $('editor-dialog').showModal();
  try {
    const ed = await createEditor(body, {
      value: content,
      filename: path,
      statusBar: 'full',
      warning: fileWarning(content),
      autofocus: true,
      onChange: syncState,
      onSave: () => saveFile(),
    });
    if (token !== current.token) return ed.destroy();
    current.ed = ed;
  } catch (err) {
    body.innerHTML = `<p class="form-error">${escapeHtml(`The editor did not load: ${err.message}`)}</p>`;
  }
  syncState();
}

async function saveFile() {
  if (current.saving || !current.ed || !current.save) return;
  current.saving = true;
  $('editor-save').disabled = true;
  $('editor-error').textContent = '';
  syncState();
  const text = current.ed.serialize();
  try {
    await current.save(text);
    current.original = text;
    toast(`Saved ${current.path}`, 'ok');
    current.onSaved?.();
  } catch (err) {
    $('editor-error').textContent = err.message;
  } finally {
    current.saving = false;
    $('editor-save').disabled = false;
    syncState();
  }
}

async function confirmDiscard() {
  const r = await ask({
    title: 'Unsaved changes',
    html: `<p>Save the changes to <b>${escapeHtml($('editor-title').textContent)}</b>?</p>`,
    buttons: [
      { label: 'Save', value: 'save', kind: 'primary' },
      { label: 'Discard', value: 'discard', kind: 'danger' },
    ],
  });
  if (!r) return false;
  if (r.button === 'save') {
    await saveFile();
    return !dirty();
  }
  return true;
}

async function closeFile() {
  if (dirty() && !(await confirmDiscard())) return current.ed?.focus();
  current.token++;
  current.ed?.destroy();
  current.ed = null;
  $('editor-dialog').close();
}
