// The API menu (the native app's src/api/view/, ui/api.xml): an API client in the way of Postman. Requests (the
// collections tree, the history and the environments on the left; tabs of requests, the request and its answer on
// the right), the collection Runner, a WebSocket / Server-Sent Events client, a Mock server and webhook catcher,
// and an HTTP Load test. Everything runs on the server (/api/apiclient/*): the same Rust code as the desktop app's.
import { renderMarkdown } from './markdown.js';
import { confirmAction, contextMenu, copyText, debounce, del, downloadUrl, el, enc, esc, followJob, get, openDialog, plural, post, promptText, put, recall, remember, saveText, shown, toast } from './devkit.js';

const TABS_KEY = 'neximus.apiTabs';
const SIDE_KEY = 'neximus.apiSide';
const PAGE_KEY = 'neximus.apiPage';
const PAGES = [
  ['requests', 'Requests'],
  ['runner', 'Runner'],
  ['rt', 'WS · SSE'],
  ['mock', 'Mock'],
  ['load', 'Load'],
];
const REQ_TABS = ['Params', 'Headers', 'Auth', 'Body', 'Pre-request', 'Tests', 'Settings'];
const RESP_TABS = ['Pretty', 'Raw', 'Preview', 'Headers', 'Cookies', 'Tests', 'Console'];
// the auth fields of each kind (src/api/view/editor.rs auth_fields)
const AUTH_FIELDS = {
  basic: [['username', 'Username', 'text', ''], ['password', 'Password', 'secret', '']],
  bearer: [['token', 'Token', 'text', '{{token}}']],
  apikey: [['key', 'Key', 'text', 'X-API-Key'], ['value', 'Value', 'text', '{{apiKey}}'], ['in', 'Add to', [['header', 'Header'], ['query', 'Query parameter']], '']],
  oauth2: [
    ['grant_type', 'Grant', [['client_credentials', 'Client credentials'], ['authorization_code_with_pkce', 'Authorization code (PKCE, in the browser)']], ''],
    ['authUrl', 'Auth URL', 'text', 'https://auth.example.com/authorize'],
    ['accessTokenUrl', 'Token URL', 'text', 'https://auth.example.com/token'],
    ['clientId', 'Client ID', 'text', ''],
    ['clientSecret', 'Client secret', 'secret', '{{clientSecret}}'],
    ['scope', 'Scope', 'text', 'read write'],
    ['redirect_uri', 'Redirect URL', 'text', ''],
    ['client_authentication', 'Client auth', [['header', 'Basic auth header'], ['body', 'In the body']], ''],
    ['addTokenTo', 'Add token to', [['header', 'Header'], ['queryParams', 'Query parameter']], ''],
    ['headerPrefix', 'Header prefix', 'text', 'Bearer'],
    ['accessToken', 'Access token', 'text', 'Get one below, or paste it'],
  ],
};
const SNIPPETS = {
  pre: [['+ header', 'set header X-Request-Id = {{$guid}}'], ['+ variable', 'set var started = now()'], ['+ timestamp', 'set var ts = {{$timestamp}}']],
  test: [['+ status 200', 'assert status == 200'], ['+ time', 'assert time < 500'], ['+ JSON value', 'assert json.id exists'], ['+ header', 'assert header Content-Type contains json'], ['+ save token', 'set env token = json.token']],
};

let root = null;
let S = null; // the server's state (workspaces, collections, environments...)
let page = recall(PAGE_KEY) || 'requests';
let side = recall(SIDE_KEY) || 'cols';
let tabs = [];
let active = -1;
let reqTab = 'Params';
let respTab = 'Pretty';
const expanded = new Set(JSON.parse(recall('neximus.apiExpanded') || '[]'));
let treeFilter = '';
let envEdit = 'globals';
const built = new Set();

const $ = (sel) => root.querySelector(sel);
const methodClass = (m) => `m-${String(m || 'GET').toLowerCase()}`;
const methodTag = (m) => ({ DELETE: 'DEL', OPTIONS: 'OPT' })[String(m).toUpperCase()] ?? String(m).toUpperCase();
const newId = () => (crypto.randomUUID ? crypto.randomUUID() : `${Date.now().toString(16)}-${Math.random().toString(16).slice(2)}`);
const blankReq = (name = 'New request') => ({ id: newId(), name, method: 'GET', url: '', params: [], headers: [], auth: { kind: 'inherit', p: {} }, body: { mode: 'none', raw: '', lang: 'json', urlencoded: [], formdata: [], file: '', gqlQuery: '', gqlVars: '' }, pre: '', test: '', settings: { timeoutMs: 30000, follow: true, verify: true }, desc: '', examples: [] });
const clone = (x) => JSON.parse(JSON.stringify(x));
const tab = () => tabs[active] ?? null;
const dirty = (t) => !t.saved || t.saved !== JSON.stringify(t.req);

export function renderApiClient(container) {
  if (root !== container) {
    root = container;
    build();
  }
  refreshState();
}

function build() {
  root.classList.add('ac-page');
  root.innerHTML = `
    <aside class="nx-side ac-side" id="ac-side"></aside>
    <section class="nx-main ac-main">
      <div class="nx-tabs ac-pages" id="ac-pages"><button type="button" class="btn tiny ac-sidebtn" id="ac-sidebtn" title="Collections, history, environments">☰</button>${PAGES.map(([k, l]) => `<button type="button" data-page="${k}">${l}</button>`).join('')}<span class="spacer"></span>
        <label class="ac-env" title="The environment whose variables the requests use"><span class="muted">Env</span><select id="ac-env"></select></label></div>
      <div class="ac-page-body" id="ac-body"></div>
    </section>`;
  $('#ac-pages').addEventListener('click', (e) => {
    const p = e.target.closest('[data-page]')?.dataset.page;
    if (p) showPage(p);
  });
  $('#ac-sidebtn').addEventListener('click', () => root.toggleAttribute('data-side-open'));
  $('#ac-env').addEventListener('change', async (e) => {
    await post('/api/apiclient/env/active', { id: e.target.value });
    S.activeEnv = e.target.value || null;
    if (side === 'envs') renderCookies();
  });
  restoreTabs();
  showPage(page);
}

async function refreshState() {
  try {
    S = await get('/api/apiclient/state');
  } catch (err) {
    toast(err.message, 'error');
    return;
  }
  const env = $('#ac-env');
  env.innerHTML = `<option value="">No environment</option>${S.environments.map((e) => `<option value="${esc(e.id)}"${e.id === S.activeEnv ? ' selected' : ''}>${esc(e.name)}</option>`).join('')}`;
  renderSide();
  if (page === 'runner') renderRunnerChoices();
  if (page === 'requests' && !root.querySelector('#ac-method option')) renderRequests();
}

function showPage(p) {
  page = PAGES.some(([k]) => k === p) ? p : 'requests';
  remember(PAGE_KEY, page);
  for (const b of $('#ac-pages').querySelectorAll('[data-page]')) b.classList.toggle('active', b.dataset.page === page);
  root.dataset.page = page;
  const body = $('#ac-body');
  for (const c of body.children) c.hidden = c.dataset.p !== page;
  if (!built.has(page)) {
    built.add(page);
    const node = el(`<div class="ac-p" data-p="${page}"></div>`);
    body.append(node);
    ({ requests: buildRequests, runner: buildRunner, rt: buildRt, mock: buildMock, load: buildLoad })[page](node);
  }
  if (page === 'mock') pollMock();
  if (page === 'load') renderRuns();
  if (page === 'runner' && S) renderRunnerChoices();
}

// ---------- the side: collections, history, environments ----------

function renderSide() {
  const s = $('#ac-side');
  if (!s.dataset.built) {
    s.dataset.built = '1';
    s.innerHTML = `
      <div class="sidebar-head">
        <div class="nx-row ac-ws"><select id="ac-ws" title="Workspace"></select><button class="btn tiny" id="ac-ws-menu" type="button" title="Workspaces">⋯</button></div>
        <div class="ac-sidetabs" id="ac-sidetabs"><button data-side="cols">Collections</button><button data-side="hist">History</button><button data-side="envs">Environments</button></div>
      </div>
      <div class="ac-sidebody" id="ac-sidebody"></div>`;
    $('#ac-ws').addEventListener('change', async (e) => {
      S = await post('/api/apiclient/workspace', { action: 'set', name: e.target.value });
      renderSide();
    });
    $('#ac-ws-menu').addEventListener('click', (e) => {
      const r = e.target.getBoundingClientRect();
      const act = async (action, title, value = '') => {
        const name = action === 'delete' ? '' : await promptText({ title, label: 'Name', value });
        if (name === null) return;
        try {
          S = await post('/api/apiclient/workspace', { action, name });
          renderSide();
        } catch (err) {
          toast(err.message, 'error');
        }
      };
      contextMenu(r.left, r.bottom, [
        { label: 'New workspace...', run: () => act('new', 'New workspace') },
        { label: 'Rename workspace...', run: () => act('rename', 'Rename workspace', S.workspace) },
        '-',
        {
          label: 'Delete workspace...',
          danger: true,
          run: async () => {
            if (await confirmAction({ title: 'Delete workspace', html: `<p>Delete the workspace "${esc(S.workspace)}" and its ${plural(S.collections.length, 'collection')}?</p>`, label: 'Delete' })) act('delete');
          },
        },
      ]);
    });
    $('#ac-sidetabs').addEventListener('click', (e) => {
      const k = e.target.closest('[data-side]')?.dataset.side;
      if (!k) return;
      side = k;
      remember(SIDE_KEY, k);
      renderSide();
    });
  }
  $('#ac-ws').innerHTML = S.workspaces.map((w) => `<option${w === S.workspace ? ' selected' : ''}>${esc(w)}</option>`).join('');
  for (const b of $('#ac-sidetabs').children) b.classList.toggle('active', b.dataset.side === side);
  const body = $('#ac-sidebody');
  if (body.dataset.side !== side) {
    body.dataset.side = side;
    body.innerHTML = '';
    ({ cols: buildTree, hist: buildHistory, envs: buildEnvs })[side](body);
  }
  if (side === 'cols') renderTree();
  if (side === 'hist') loadHistory();
  if (side === 'envs') loadEnv();
}

// ----- collections -----

function buildTree(body) {
  body.innerHTML = `
    <div class="nx-row ac-sidebar-bar"><button class="btn tiny primary" data-a="newcol" type="button">+ Collection</button><button class="btn tiny" data-a="import" type="button">Import</button><button class="btn tiny" data-a="paste" type="button" title="Paste a curl command, or a Postman / Insomnia / OpenAPI document">Paste</button><input type="file" data-file hidden accept=".json,.yaml,.yml,.har,.txt" /></div>
    <div class="search"><input type="search" data-q placeholder="Filter requests..." spellcheck="false" autocomplete="off" /></div>
    <div class="ac-tree" data-tree></div>
    <p class="muted ac-hint">Right click (or ⋯) for more</p>`;
  const q = (s) => body.querySelector(s);
  q('[data-q]').addEventListener('input', (e) => {
    treeFilter = e.target.value.trim().toLowerCase();
    renderTree();
  });
  q('[data-a=newcol]').addEventListener('click', async () => {
    const name = await promptText({ title: 'New collection', label: 'Name', value: 'New collection' });
    if (!name) return;
    try {
      const { id } = await post('/api/apiclient/collections', { name });
      expanded.add(id);
      saveExpanded();
      refreshState();
    } catch (err) {
      toast(err.message, 'error');
    }
  });
  q('[data-a=import]').addEventListener('click', () => q('[data-file]').click());
  q('[data-file]').addEventListener('change', async (e) => {
    const f = e.target.files[0];
    e.target.value = '';
    if (f) importText(await f.text(), f.name);
  });
  q('[data-a=paste]').addEventListener('click', async () => {
    const text = await openDialog({
      title: 'Import',
      width: 'mid',
      html: '<p class="muted">A curl command, or a Postman collection / environment, an Insomnia export, an OpenAPI (JSON or YAML) or a HAR file.</p><textarea name="t" rows="12" class="ac-textarea" spellcheck="false" placeholder="curl https://api.example.com/users -H \'Accept: application/json\'"></textarea>',
      buttons: [{ label: 'Import', value: 'ok', kind: 'primary' }],
      submit: (_v, d) => d.querySelector('textarea').value,
    });
    if (text?.trim()) importText(text, 'the text pasted');
  });
  const tree = q('[data-tree]');
  tree.addEventListener('click', (e) => {
    const row = e.target.closest('[data-node]');
    if (!row) return;
    const { col, item, kind } = row.dataset;
    if (e.target.closest('[data-more]')) return nodeMenu(e, col, item || null, kind);
    if (kind === 'req') {
      root.removeAttribute('data-side-open');
      return openSaved(col, item);
    }
    const key = item || col;
    if (expanded.has(key)) expanded.delete(key);
    else expanded.add(key);
    saveExpanded();
    renderTree();
  });
  tree.addEventListener('contextmenu', (e) => {
    const row = e.target.closest('[data-node]');
    if (!row) return;
    e.preventDefault();
    nodeMenu(e, row.dataset.col, row.dataset.item || null, row.dataset.kind);
  });
}

const saveExpanded = () => remember('neximus.apiExpanded', JSON.stringify([...expanded]));

async function importText(text, from) {
  try {
    const r = await post('/api/apiclient/import', { text });
    const parts = [];
    if (r.collections) parts.push(plural(r.collections, 'collection'));
    if (r.environments) parts.push(plural(r.environments, 'environment'));
    toast(`Imported ${parts.join(' and ') || 'nothing'} (${r.kind}) from ${from}.`);
    await refreshState();
    if (r.open) openTab(r.open.req, r.open.col, true);
  } catch (err) {
    toast(err.message, 'error');
  }
}

function matchesFilter(node) {
  if (!treeFilter) return true;
  if (`${node.name} ${node.method ?? ''}`.toLowerCase().includes(treeFilter)) return true;
  return (node.item ?? []).some(matchesFilter);
}

function renderTree() {
  const tree = root.querySelector('[data-tree]');
  if (!tree || !S) return;
  const openId = tab()?.req.id;
  const rows = [];
  const walk = (items, col, depth) => {
    for (const n of items) {
      if (!matchesFilter(n)) continue;
      if (n.folder) {
        const open = expanded.has(n.id) || !!treeFilter;
        rows.push(`<div class="ac-node folder" style="--d:${depth}" data-node data-col="${esc(col)}" data-item="${esc(n.id)}" data-kind="folder"><span class="ac-tw">${open ? '▾' : '▸'}</span><span class="ac-fold">▤</span><span class="ac-name">${esc(n.name)}</span><button class="ac-more" data-more type="button" title="More">⋯</button></div>`);
        if (open) walk(n.item, col, depth + 1);
      } else {
        rows.push(`<div class="ac-node req${n.id === openId ? ' active' : ''}" style="--d:${depth}" data-node data-col="${esc(col)}" data-item="${esc(n.id)}" data-kind="req"><span class="ac-tw"></span><b class="ac-m ${methodClass(n.method)}">${esc(methodTag(n.method))}</b><span class="ac-name">${esc(n.name)}</span>${n.examples ? `<small class="muted" title="Saved examples">${n.examples}</small>` : ''}<button class="ac-more" data-more type="button" title="More">⋯</button></div>`);
      }
    }
  };
  for (const c of S.collections) {
    if (treeFilter && !matchesFilter(c)) continue;
    const open = expanded.has(c.id) || !!treeFilter;
    rows.push(`<div class="ac-node col" data-node data-col="${esc(c.id)}" data-item="" data-kind="col"><span class="ac-tw">${open ? '▾' : '▸'}</span><span class="ac-name">${esc(c.name)}</span><button class="ac-more" data-more type="button" title="More">⋯</button></div>`);
    if (open) {
      walk(c.item, c.id, 1);
      if (!c.item.length) rows.push('<div class="ac-node note" style="--d:1">Empty: ⋯ › New request</div>');
    }
  }
  tree.innerHTML = rows.join('') || `<p class="muted ac-empty">${S.collections.length ? 'No request matches.' : 'No collection yet. Make one, or import a Postman / Insomnia / OpenAPI file or a curl command.'}</p>`;
}

function findNode(col, id) {
  const c = S.collections.find((x) => x.id === col);
  if (!c || !id) return c ?? null;
  const walk = (items) => {
    for (const n of items) {
      if (n.id === id) return n;
      const f = n.folder ? walk(n.item) : null;
      if (f) return f;
    }
    return null;
  };
  return walk(c.item);
}

function folderOptions(colId) {
  const c = S.collections.find((x) => x.id === colId);
  const out = [['', '(top of the collection)']];
  const walk = (items, prefix) => {
    for (const n of items.filter((x) => x.folder)) {
      out.push([n.id, `${prefix}${n.name}`]);
      walk(n.item, `${prefix}${n.name} / `);
    }
  };
  if (c) walk(c.item, '');
  return out;
}

async function nodeAct(col, item, act, extra = {}) {
  try {
    const r = await post(`/api/apiclient/collections/${enc(col)}/node`, { act, item: item ?? '', ...extra });
    await refreshState();
    return r;
  } catch (err) {
    toast(err.message, 'error');
    return null;
  }
}

function nodeMenu(e, col, item, kind) {
  e.preventDefault?.();
  const node = findNode(col, item);
  if (!node) return;
  const x = e.clientX || e.target.getBoundingClientRect().left;
  const y = e.clientY || e.target.getBoundingClientRect().bottom;
  const isReq = kind === 'req';
  const container = isReq ? null : item; // where new things go
  contextMenu(x, y, [
    isReq && { label: 'Open', run: () => openSaved(col, item) },
    isReq && {
      label: 'Open as a new request',
      run: async () => {
        const r = await get(`/api/apiclient/request?col=${enc(col)}&id=${enc(item)}`);
        openTab({ ...r.req, id: newId(), name: `${r.req.name} (copy)` }, null, false);
      },
    },
    !isReq && {
      label: 'New request',
      run: async () => {
        const r = await nodeAct(col, container, 'newreq');
        if (r) {
          expanded.add(container || col);
          saveExpanded();
          renderTree();
          openSaved(col, r.id);
        }
      },
    },
    !isReq && {
      label: 'New folder...',
      run: async () => {
        const name = await promptText({ title: 'New folder', label: 'Name', value: 'New folder' });
        if (name) {
          expanded.add(container || col);
          saveExpanded();
          nodeAct(col, container, 'newfolder', { name });
        }
      },
    },
    '-',
    {
      label: 'Rename...',
      run: async () => {
        const name = await promptText({ title: 'Rename', label: 'Name', value: node.name });
        if (!name) return;
        await nodeAct(col, item, 'rename', { name });
        for (const t of tabs.filter((t) => t.req.id === item)) {
          t.req.name = name;
          if (t.saved) t.saved = JSON.stringify({ ...JSON.parse(t.saved), name });
        }
        persistTabs();
        renderTabs();
        fillRequest();
      },
    },
    { label: 'Duplicate', run: () => nodeAct(col, item, 'dup') },
    !isReq && { label: 'Settings (auth, scripts, variables)...', run: () => settingsDialog(col, item) },
    !isReq && {
      label: 'Run',
      run: () => {
        showPage('runner');
        chooseRun(col, item);
      },
    },
    item && { label: 'Move to...', run: () => moveDialog(col, item, node) },
    !item && {
      label: 'Move to workspace...',
      run: async () => {
        const name = await promptText({ title: 'Move to workspace', label: 'Workspace', hint: 'The name of a workspace (a new one is made).' });
        if (name) {
          await nodeAct(col, null, 'move-ws', { name });
          toast(`Moved to ${name}.`);
        }
      },
    },
    !item && {
      label: 'Mock its examples',
      run: async () => {
        const r = await nodeAct(col, null, 'mock');
        if (r) {
          toast(`${plural(r.added, 'route')} added to the mock server.`);
          showPage('mock');
        }
      },
    },
    !item && { label: 'Export (Postman v2.1)', run: () => downloadUrl(`/api/apiclient/collections/${enc(col)}/export`) },
    isReq && {
      label: 'Copy as curl',
      run: async () => {
        try {
          const r = await get(`/api/apiclient/request?col=${enc(col)}&id=${enc(item)}`);
          const c = await post('/api/apiclient/code', { req: r.req, col, lang: 'curl' });
          copyText(c.code).then(() => toast('Copied as curl.'));
        } catch (err) {
          toast(err.message, 'error');
        }
      },
    },
    '-',
    {
      label: 'Delete',
      danger: true,
      run: async () => {
        const what = item ? node.name : `the collection ${node.name}`;
        if (!(await confirmAction({ title: 'Delete', html: `<p>Delete ${esc(what)}${node.folder || !item ? ' and everything in it' : ''}?</p>`, label: 'Delete' }))) return;
        const r = await nodeAct(col, item, 'delete');
        if (!r) return;
        // open tabs of what is gone become unsaved requests
        for (const t of tabs.filter((t) => r.gone.includes(t.req.id))) {
          t.saved = null;
          t.col = null;
        }
        renderTabs();
        persistTabs();
        undoToast(`${node.name} deleted`, async () => {
          await post(`/api/apiclient/collections/${enc(col)}/node`, { act: 'restore', before: r.before });
          refreshState();
          toast('Restored');
        });
      },
    },
  ]);
}

function undoToast(text, undo) {
  const t = el(`<div class="toast ac-undo"><span>${esc(text)}</span> <button type="button" class="btn tiny">Undo</button></div>`);
  t.querySelector('button').addEventListener('click', () => {
    t.remove();
    undo();
  });
  document.getElementById('toasts').append(t);
  setTimeout(() => t.remove(), 8000);
}

async function moveDialog(col, item, node) {
  const options = [];
  for (const c of S.collections) for (const [fid, label] of folderOptions(c.id)) if (fid !== item) options.push([c.id, fid, `${c.name}${fid ? ` / ${label}` : ''}`]);
  const r = await openDialog({
    title: `Move ${node.name}`,
    html: `<label class="field"><span>To</span><select name="to">${options.map((o, i) => `<option value="${i}">${esc(o[2])}</option>`).join('')}</select></label>`,
    buttons: [{ label: 'Move', value: 'ok', kind: 'primary' }],
    submit: (_v, d) => options[Number(d.querySelector('select').value)],
  });
  if (!r) return;
  await nodeAct(col, item, 'move', { toCol: r[0], toFolder: r[1] });
  for (const t of tabs.filter((t) => t.req.id === item)) t.col = r[0];
  persistTabs();
}

async function settingsDialog(col, item) {
  let s;
  try {
    s = await get(`/api/apiclient/collections/${enc(col)}/settings?item=${enc(item ?? '')}`);
  } catch (err) {
    return toast(err.message, 'error');
  }
  const kinds = S.authKinds.filter(([k]) => !(s.isCollection && k === 'inherit'));
  const auth = clone(s.auth);
  if (s.isCollection && auth.kind === 'inherit') auth.kind = 'noauth';
  await openDialog({
    title: `${s.isCollection ? 'Collection' : 'Folder'}: ${s.name}`,
    width: 'wide',
    html: `<p class="muted">Its auth is used by the requests inside set to "Inherit". Its scripts run around every request inside, before the requests' own.</p>
      <div class="nx-tabs ac-dlg-tabs"><button type="button" class="active" data-t="auth">Auth</button><button type="button" data-t="pre">Pre-request</button><button type="button" data-t="test">Tests</button>${s.isCollection ? '<button type="button" data-t="vars">Variables</button>' : ''}<button type="button" data-t="desc">Description</button></div>
      <div class="ac-dlg-body">
        <div data-pane="auth"><label class="field"><span>Type</span><select name="kind">${kinds.map(([k, l]) => `<option value="${k}"${k === auth.kind ? ' selected' : ''}>${esc(l)}</option>`).join('')}</select></label><div data-auth></div></div>
        <div data-pane="pre" hidden><textarea name="pre" rows="12" class="ac-textarea" spellcheck="false" placeholder="set header X-Trace = {{$guid}}">${esc(s.pre)}</textarea></div>
        <div data-pane="test" hidden><textarea name="test" rows="12" class="ac-textarea" spellcheck="false" placeholder="assert status < 500">${esc(s.test)}</textarea></div>
        ${s.isCollection ? `<div data-pane="vars" hidden><p class="muted">One per line: name = value</p><textarea name="vars" rows="11" class="ac-textarea" spellcheck="false" placeholder="baseUrl = https://api.example.com">${esc(s.vars)}</textarea></div>` : ''}
        <div data-pane="desc" hidden><textarea name="desc" rows="12" class="ac-textarea" spellcheck="false">${esc(s.desc)}</textarea></div>
      </div>`,
    buttons: [{ label: 'Save', value: 'ok', kind: 'primary' }],
    setup: (d) => {
      const drawAuth = () => authForm(d.querySelector('[data-auth]'), auth, () => {});
      drawAuth();
      d.querySelector('[name=kind]').addEventListener('change', (e) => {
        auth.kind = e.target.value;
        drawAuth();
      });
      d.querySelector('.ac-dlg-tabs').addEventListener('click', (e) => {
        const t = e.target.closest('[data-t]')?.dataset.t;
        if (!t) return;
        for (const b of d.querySelectorAll('.ac-dlg-tabs button')) b.classList.toggle('active', b.dataset.t === t);
        for (const p of d.querySelectorAll('[data-pane]')) p.hidden = p.dataset.pane !== t;
      });
    },
    submit: async (_v, d) => {
      const f = (n) => d.querySelector(`[name=${n}]`)?.value ?? '';
      await put(`/api/apiclient/collections/${enc(col)}/settings?item=${enc(item ?? '')}`, { auth, pre: f('pre'), test: f('test'), vars: f('vars'), desc: f('desc') });
      toast('Saved.');
      return true;
    },
  });
}

// ----- history -----

let historyRows = [];

function buildHistory(body) {
  body.innerHTML = `
    <div class="nx-row ac-sidebar-bar"><div class="search ac-grow"><input type="search" data-q placeholder="Filter the history..." spellcheck="false" autocomplete="off" /></div><button class="btn tiny danger" data-clear type="button" title="Clear the history">Clear</button></div>
    <div class="ac-hist" data-hist></div>
    <p class="muted ac-hint">Click to open it again</p>`;
  body.querySelector('[data-q]').addEventListener('input', debounce(loadHistory, 200));
  body.querySelector('[data-clear]').addEventListener('click', async () => {
    if (!(await confirmAction({ title: 'Clear the history', html: '<p>Every request of the history is forgotten.</p>', label: 'Clear' }))) return;
    await del('/api/apiclient/history');
    loadHistory();
  });
  body.querySelector('[data-hist]').addEventListener('click', async (e) => {
    const row = e.target.closest('[data-i]');
    if (!row) return;
    const h = historyRows[Number(row.dataset.i)];
    if (e.target.closest('[data-del]')) {
      await del(`/api/apiclient/history/${enc(h.id)}`);
      return loadHistory();
    }
    root.removeAttribute('data-side-open');
    openTab({ ...h.req, id: newId() }, null, false);
  });
}

async function loadHistory() {
  const list = root.querySelector('[data-hist]');
  if (!list) return;
  const q = root.querySelector('#ac-sidebody [data-q]')?.value ?? '';
  try {
    historyRows = (await get(`/api/apiclient/history?q=${enc(q)}`)).history;
  } catch (err) {
    list.innerHTML = `<p class="bad">${esc(err.message)}</p>`;
    return;
  }
  const when = (ms) => {
    const d = new Date(ms);
    const p = (n) => String(n).padStart(2, '0');
    return `${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
  };
  list.innerHTML = historyRows.length
    ? historyRows
        .map((h, i) => {
          const status = h.status ?? (h.error ? 'error' : '–');
          return `<div class="ac-hrow" data-i="${i}" title="${esc(h.name)}"><b class="ac-m ${methodClass(h.method)}">${esc(methodTag(h.method))}</b><span class="ac-st ${h.status >= 400 || h.error ? 'bad' : h.status ? 'good' : ''}">${esc(status)}</span><span class="ac-url">${esc(h.url)}</span><small class="muted">${when(h.time)}</small><button class="ac-more" data-del type="button" title="Forget">✕</button></div>`;
        })
        .join('')
    : '<p class="muted ac-empty">Nothing sent yet.</p>';
}

// ----- environments and cookies -----

let envDoc = null;

function buildEnvs(body) {
  body.innerHTML = `
    <div class="nx-row ac-sidebar-bar"><select data-env class="ac-grow"></select><button class="btn tiny" data-new type="button" title="New environment">+</button><button class="btn tiny" data-menu type="button" title="More">⋯</button></div>
    <p class="muted ac-note">Initial values are shared when exported; current values are what requests use. Secret values are kept encrypted.</p>
    <div data-vars class="ac-vars"></div>
    <div class="nx-row"><button class="btn tiny" data-addvar type="button">+ Variable</button><button class="btn tiny primary" data-save type="button">Save</button><span class="spacer"></span><button class="btn tiny" data-dyn type="button">Dynamic variables</button></div>
    <h4 class="nx-row">Cookies <small class="muted" data-cookiesof></small><span class="spacer"></span><button class="btn tiny" data-addcookie type="button">+</button><button class="btn tiny danger" data-clearcookies type="button">Clear</button></h4>
    <p class="muted ac-note">Kept per environment (the globals when none is picked) and sent with the requests that match.</p>
    <div data-cookies class="ac-cookies"></div>`;
  const q = (s) => body.querySelector(s);
  q('[data-env]').addEventListener('change', (e) => {
    envEdit = e.target.value;
    loadEnv();
  });
  q('[data-new]').addEventListener('click', async () => {
    const name = await promptText({ title: 'New environment', label: 'Name', value: 'New environment' });
    if (!name) return;
    const { id } = await post('/api/apiclient/env', { name });
    envEdit = id;
    refreshState();
  });
  q('[data-menu]').addEventListener('click', (e) => {
    const r = e.target.getBoundingClientRect();
    const globals = envEdit === 'globals';
    contextMenu(r.left, r.bottom, [
      !globals && {
        label: 'Rename...',
        run: async () => {
          const name = await promptText({ title: 'Rename environment', label: 'Name', value: envDoc?.name ?? '' });
          if (name) {
            await put(`/api/apiclient/env/${enc(envEdit)}`, { name, values: readVars() });
            refreshState();
          }
        },
      },
      !globals && {
        label: 'Duplicate',
        run: async () => {
          const { id } = await post(`/api/apiclient/env/${enc(envEdit)}/action`, { act: 'dup' });
          envEdit = id;
          refreshState();
        },
      },
      {
        label: 'Reset current values',
        run: async () => {
          await post(`/api/apiclient/env/${enc(envEdit)}/action`, { act: 'reset' });
          loadEnv();
        },
      },
      { label: 'Export (Postman)', run: () => downloadUrl(`/api/apiclient/env/${enc(envEdit)}/export`) },
      !globals && '-',
      !globals && {
        label: 'Delete',
        danger: true,
        run: async () => {
          if (!(await confirmAction({ title: 'Delete environment', html: `<p>Delete "${esc(envDoc?.name)}" and its variables and cookies?</p>`, label: 'Delete' }))) return;
          await del(`/api/apiclient/env/${enc(envEdit)}`);
          envEdit = 'globals';
          refreshState();
        },
      },
    ]);
  });
  q('[data-addvar]').addEventListener('click', () => {
    envDoc.values = readVars();
    envDoc.values.push({ key: '', initial: '', current: '', enabled: true, secret: false });
    renderVars();
    body.querySelector('.ac-var:last-child input[data-k=key]')?.focus();
  });
  q('[data-save]').addEventListener('click', async () => {
    try {
      await put(`/api/apiclient/env/${enc(envEdit)}`, { name: envDoc.name, values: readVars() });
      toast('Saved.');
      loadEnv();
    } catch (err) {
      toast(err.message, 'error');
    }
  });
  q('[data-dyn]').addEventListener('click', () =>
    openDialog({ title: 'Dynamic variables', html: `<table class="nx-table">${S.dynamic.map(([k, d]) => `<tr><td><code>{{${esc(k)}}}</code></td><td>${esc(d)}</td></tr>`).join('')}</table>`, buttons: [], cancelLabel: 'Close' }),
  );
  q('[data-vars]').addEventListener('click', (e) => {
    const i = e.target.closest('[data-delvar]')?.dataset.delvar;
    if (i == null) return;
    envDoc.values = readVars();
    envDoc.values.splice(Number(i), 1);
    renderVars();
  });
  q('[data-vars]').addEventListener('change', (e) => {
    if (e.target.dataset.k === 'secret') {
      envDoc.values = readVars();
      renderVars();
    }
  });
  q('[data-addcookie]').addEventListener('click', async () => {
    const r = await openDialog({
      title: 'Add a cookie',
      html: `<label class="field"><span>Name</span><input name="name" /></label><label class="field"><span>Value</span><input name="value" /></label><div class="dt-row"><label class="field"><span>Domain</span><input name="domain" placeholder="api.example.com" /></label><label class="field"><span>Path</span><input name="path" value="/" /></label></div>`,
      buttons: [{ label: 'Add', value: 'ok', kind: 'primary' }],
      submit: (_v, d) => post('/api/apiclient/cookies', Object.fromEntries(['name', 'value', 'domain', 'path'].map((n) => [n, d.querySelector(`[name=${n}]`).value]))),
    });
    if (r) renderCookies(r.cookies);
  });
  q('[data-clearcookies]').addEventListener('click', async () => renderCookies((await del('/api/apiclient/cookies')).cookies));
  q('[data-cookies]').addEventListener('click', async (e) => {
    const i = e.target.closest('[data-delcookie]')?.dataset.delcookie;
    if (i != null) renderCookies((await del(`/api/apiclient/cookies/${i}`)).cookies);
  });
}

async function loadEnv() {
  const sel = root.querySelector('#ac-sidebody [data-env]');
  if (!sel) return;
  if (envEdit !== 'globals' && !S.environments.some((e) => e.id === envEdit)) envEdit = 'globals';
  sel.innerHTML = `<option value="globals">Globals</option>${S.environments.map((e) => `<option value="${esc(e.id)}"${e.id === envEdit ? ' selected' : ''}>${esc(e.name)}</option>`).join('')}`;
  try {
    envDoc = await get(`/api/apiclient/env/${enc(envEdit)}`);
  } catch (err) {
    toast(err.message, 'error');
    return;
  }
  renderVars();
  renderCookies();
}

function renderVars() {
  const box = root.querySelector('#ac-sidebody [data-vars]');
  box.innerHTML = envDoc.values.length
    ? `<div class="ac-var head"><span></span><span>Variable</span><span>Initial</span><span>Current</span><span title="Secret">Secret</span><span></span></div>${envDoc.values
        .map(
          (v, i) => `<div class="ac-var" data-i="${i}"><input type="checkbox" data-k="enabled"${v.enabled ? ' checked' : ''} title="On / off" /><input data-k="key" value="${esc(v.key)}" placeholder="name" spellcheck="false" /><input data-k="initial" value="${esc(v.initial)}" type="${v.secret ? 'password' : 'text'}" spellcheck="false" /><input data-k="current" value="${esc(v.current)}" type="${v.secret ? 'password' : 'text'}" spellcheck="false" /><input type="checkbox" data-k="secret"${v.secret ? ' checked' : ''} title="Secret: kept encrypted, hidden as typed" /><button class="ac-more" data-delvar="${i}" type="button" title="Delete">✕</button></div>`,
        )
        .join('')}`
    : '<p class="muted ac-empty">No variable yet.</p>';
}

function readVars() {
  return [...root.querySelectorAll('#ac-sidebody .ac-var[data-i]')].map((row) => {
    const v = (k) => row.querySelector(`[data-k=${k}]`);
    return { key: v('key').value, initial: v('initial').value, current: v('current').value, enabled: v('enabled').checked, secret: v('secret').checked };
  });
}

async function renderCookies(list) {
  const box = root.querySelector('#ac-sidebody [data-cookies]');
  if (!box) return;
  if (!list) {
    const r = await get('/api/apiclient/cookies');
    list = r.cookies;
    root.querySelector('#ac-sidebody [data-cookiesof]').textContent = `of ${r.of ?? 'Globals'}`;
  }
  box.innerHTML = list.length
    ? list.map((c, i) => `<div class="ac-cookie" title="${esc(`${c.domain}${c.path}${c.expires ? ` · expires ${c.expires}` : ' · session'}`)}"><b>${esc(c.name)}</b><code>${esc(c.value)}</code><small class="muted">${esc(c.domain)}</small><button class="ac-more" data-delcookie="${i}" type="button" title="Delete">✕</button></div>`).join('')
    : '<p class="muted ac-empty">No cookie.</p>';
}

// ---------- the request tabs ----------

function persistTabs() {
  remember(TABS_KEY, JSON.stringify({ tabs: tabs.map((t) => ({ req: t.req, col: t.col, saved: t.saved })), active }));
}

function restoreTabs() {
  try {
    const s = JSON.parse(recall(TABS_KEY) || 'null');
    if (s?.tabs) {
      tabs = s.tabs.map((t) => ({ ...t, resp: null, busy: false }));
      active = Math.min(s.active ?? 0, tabs.length - 1);
    }
  } catch {
    tabs = [];
  }
}

function openTab(req, col, isSaved, preview = false) {
  // a request already open is shown again
  const at = tabs.findIndex((t) => t.req.id === req.id && (t.col ?? null) === (col ?? null));
  if (at >= 0) {
    active = at;
  } else {
    const t = { req: clone(req), col: col ?? null, saved: isSaved ? JSON.stringify(req) : null, resp: null, busy: false, preview };
    // a preview tab (single click in the tree) that is unchanged gives its place
    const p = tabs.findIndex((x) => x.preview && !dirty(x) && !x.busy);
    if (preview && p >= 0) {
      tabs[p] = t;
      active = p;
    } else {
      tabs.push(t);
      active = tabs.length - 1;
    }
  }
  if (page !== 'requests') showPage('requests');
  persistTabs();
  renderRequests();
}

async function openSaved(col, id) {
  try {
    const r = await get(`/api/apiclient/request?col=${enc(col)}&id=${enc(id)}`);
    openTab(r.req, r.col, true, true);
  } catch (err) {
    toast(err.message, 'error');
  }
}

async function closeTab(i) {
  const t = tabs[i];
  if (t && dirty(t) && t.req.url && !(await confirmAction({ title: 'Close the tab?', html: `<p>"${esc(t.req.name)}" has changes that are not saved.</p>`, label: 'Close without saving' }))) return;
  tabs.splice(i, 1);
  if (active >= tabs.length) active = tabs.length - 1;
  persistTabs();
  renderRequests();
}

function renderTabs() {
  const strip = root.querySelector('#ac-tabstrip');
  if (!strip) return;
  strip.innerHTML = `${tabs
    .map(
      (t, i) => `<div class="ac-tab${i === active ? ' active' : ''}${t.preview ? ' preview' : ''}" data-tab="${i}" title="${esc(t.req.url || t.req.name)}"><b class="ac-m ${methodClass(t.req.method)}">${esc(methodTag(t.req.method))}</b><span>${esc(t.req.name)}</span>${t.busy ? '<i class="ac-spin">◌</i>' : dirty(t) ? '<i class="ac-dirty" title="Not saved">●</i>' : ''}<button type="button" class="ac-x" data-close="${i}" title="Close">×</button></div>`,
    )
    .join('')}<button type="button" class="ac-tab new" data-newtab title="New request">+</button>`;
}

// ---------- the Requests page ----------

function buildRequests(node) {
  node.innerHTML = `
    <div class="ac-tabstrip" id="ac-tabstrip"></div>
    <div class="ac-noreq nx-empty" id="ac-noreq"><b>No request open</b>Open one from a collection or the history, or start a new one.<p><button class="btn primary small" type="button" data-newtab>+ New request</button></p></div>
    <div class="ac-editor" id="ac-editor">
      <div class="ac-urlbar">
        <select id="ac-method"></select>
        <input id="ac-url" placeholder="https://api.example.com/users/{{id}}" spellcheck="false" autocomplete="off" />
        <button class="btn primary" id="ac-send" type="button" title="Send (Ctrl+Enter)">Send</button>
      </div>
      <div class="ac-namebar">
        <input id="ac-name" placeholder="Request name" spellcheck="false" />
        <button class="btn small" data-act="save" type="button" title="Save (Ctrl+S)">Save</button>
        <button class="btn small" data-act="saveas" type="button" title="Save a copy in a collection">Save as...</button>
        <button class="btn small" data-act="code" type="button" title="The request as code">Code</button>
        <button class="btn small" data-act="curl" type="button" title="Copy as curl">curl</button>
        <button class="btn small" data-act="load" type="button" title="Load-test this request">Load test</button>
      </div>
      <p class="ac-vars-used muted" id="ac-varsused"></p>
      <div class="ac-split" id="ac-split">
        <div class="ac-reqpane">
          <div class="nx-tabs" id="ac-reqtabs">${REQ_TABS.map((t) => `<button type="button" data-rt="${t}">${t}<i data-count="${t}"></i></button>`).join('')}</div>
          <div class="ac-reqbody" id="ac-reqbody"></div>
        </div>
        <div class="ac-resppane">
          <div class="ac-respbar"><b id="ac-status" class="ac-status">No answer yet</b><span class="muted" id="ac-time"></span><span class="muted" id="ac-size"></span><span class="spacer"></span><button class="btn tiny" data-act="copyresp" type="button">Copy</button><button class="btn tiny" data-act="saveresp" type="button">File</button><button class="btn tiny" data-act="example" type="button" title="Save this answer as an example of the request">Example</button></div>
          <p class="muted ac-timing" id="ac-timing"></p>
          <div class="nx-tabs" id="ac-resptabs">${RESP_TABS.map((t) => `<button type="button" data-st="${t}">${t}<i data-rcount="${t}"></i></button>`).join('')}</div>
          <div class="ac-respbody" id="ac-respbody"></div>
        </div>
      </div>
    </div>`;
  const q = (s) => node.querySelector(s);
  q('#ac-tabstrip').addEventListener('click', (e) => {
    if (e.target.closest('[data-newtab]')) return openTab(blankReq(), null, false);
    const c = e.target.closest('[data-close]');
    if (c) return closeTab(Number(c.dataset.close));
    const t = e.target.closest('[data-tab]');
    if (t) {
      active = Number(t.dataset.tab);
      persistTabs();
      renderRequests();
    }
  });
  q('#ac-tabstrip').addEventListener('auxclick', (e) => {
    const t = e.target.closest('[data-tab]');
    if (t && e.button === 1) closeTab(Number(t.dataset.tab));
  });
  q('#ac-tabstrip').addEventListener('dblclick', (e) => {
    const t = e.target.closest('[data-tab]');
    if (t) {
      tabs[Number(t.dataset.tab)].preview = false;
      renderTabs();
    }
  });
  q('#ac-noreq [data-newtab]').addEventListener('click', () => openTab(blankReq(), null, false));
  q('#ac-method').addEventListener('change', (e) => edit((r) => (r.method = e.target.value)));
  q('#ac-url').addEventListener('input', (e) =>
    edit((r) => {
      r.url = e.target.value;
      r.params = paramsFromUrl(r.url, r.params);
    }, 'url'),
  );
  q('#ac-url').addEventListener('keydown', (e) => {
    if (e.key === 'Enter') send();
  });
  q('#ac-name').addEventListener('input', (e) => edit((r) => (r.name = e.target.value), 'name'));
  q('#ac-send').addEventListener('click', send);
  q('#ac-reqtabs').addEventListener('click', (e) => {
    const t = e.target.closest('[data-rt]')?.dataset.rt;
    if (t) {
      reqTab = t;
      renderReqBody();
    }
  });
  q('#ac-resptabs').addEventListener('click', (e) => {
    const t = e.target.closest('[data-st]')?.dataset.st;
    if (t) {
      respTab = t;
      renderResponse();
    }
  });
  node.addEventListener('click', (e) => {
    const act = e.target.closest('[data-act]')?.dataset.act;
    if (act) actions[act]?.(e);
  });
  document.addEventListener('keydown', (e) => {
    if (!shown(node) || !(e.ctrlKey || e.metaKey)) return;
    if (e.key === 's') {
      e.preventDefault();
      actions.save();
    }
    if (e.key === 'Enter') {
      e.preventDefault();
      send();
    }
  });
  renderRequests();
}

// the tab's request changed: the dirty mark, the tab, and (unless the change came from it) the fields
function edit(f, from = '') {
  const t = tab();
  if (!t) return;
  f(t.req);
  t.preview = false;
  persistTabs();
  renderTabs();
  if (from !== 'url' && from !== 'name') fillRequest();
  if (from === 'url' && reqTab === 'Params') renderReqBody();
  countBadges();
  showVarsUsed();
}

// ---------- params kept in step with the URL (as the desktop's params_from_url / url_with_params) ----------

function splitQuery(url) {
  const hash = url.indexOf('#');
  const noHash = hash >= 0 ? url.slice(0, hash) : url;
  const q = noHash.indexOf('?');
  if (q < 0) return [noHash, []];
  const pairs = noHash
    .slice(q + 1)
    .split('&')
    .filter((p) => p !== '')
    .map((p) => {
      const i = p.indexOf('=');
      return i < 0 ? [p, ''] : [p.slice(0, i), p.slice(i + 1)];
    });
  return [noHash.slice(0, q), pairs];
}

function paramsFromUrl(url, old) {
  const [, pairs] = splitQuery(url);
  const out = pairs.map(([k, v]) => {
    const prev = old.find((p) => p.enabled && p.key === k);
    return { key: k, value: v, enabled: true, desc: prev?.desc ?? '', file: false };
  });
  // the unticked ones stay (they are not in the URL)
  return out.concat(old.filter((p) => !p.enabled && p.key));
}

function urlWithParams(url, params) {
  const hash = url.indexOf('#');
  const frag = hash >= 0 ? url.slice(hash) : '';
  const [base] = splitQuery(url);
  const on = params.filter((p) => p.enabled && p.key);
  return `${base}${on.length ? `?${on.map((p) => (p.value === '' ? p.key : `${p.key}=${p.value}`)).join('&')}` : ''}${frag}`;
}

// ---------- filling the editor ----------

function renderRequests() {
  if (!root.querySelector('#ac-editor')) return;
  const m = root.querySelector('#ac-method');
  if (!m.options.length) m.innerHTML = (S?.methods ?? ['GET', 'POST', 'PUT', 'PATCH', 'DELETE', 'HEAD', 'OPTIONS']).map((x) => `<option>${x}</option>`).join('');
  renderTabs();
  const t = tab();
  root.querySelector('#ac-noreq').hidden = !!t;
  root.querySelector('#ac-editor').hidden = !t;
  if (!t) return;
  fillRequest();
  renderReqBody();
  renderResponse();
  if (side === 'cols') renderTree();
}

function fillRequest() {
  const t = tab();
  if (!t) return;
  const r = t.req;
  const m = root.querySelector('#ac-method');
  if (![...m.options].some((o) => o.value === r.method)) m.append(el(`<option>${esc(r.method)}</option>`));
  m.value = r.method;
  m.className = methodClass(r.method);
  const url = root.querySelector('#ac-url');
  if (url.value !== r.url) url.value = r.url;
  const name = root.querySelector('#ac-name');
  if (name.value !== r.name) name.value = r.name;
  const send = root.querySelector('#ac-send');
  send.disabled = t.busy;
  send.textContent = t.busy ? 'Sending...' : 'Send';
  countBadges();
  showVarsUsed();
}

function countBadges() {
  const r = tab()?.req;
  if (!r) return;
  const n = (list) => list.filter((k) => k.enabled && k.key).length;
  const set = (k, v) => {
    const i = root.querySelector(`[data-count="${k}"]`);
    if (i) i.textContent = v ? String(v) : '';
  };
  set('Params', n(r.params));
  set('Headers', n(r.headers));
  set('Body', r.body.mode !== 'none' ? '•' : '');
  set('Auth', r.auth.kind !== 'inherit' && r.auth.kind !== 'noauth' ? '•' : '');
  set('Pre-request', r.pre.trim() ? '•' : '');
  set('Tests', r.test.trim() ? '•' : '');
}

function showVarsUsed() {
  const t = tab();
  const box = root.querySelector('#ac-varsused');
  if (!t || !box) return;
  const r = t.req;
  const text = [r.url, ...r.headers.map((h) => `${h.key} ${h.value}`), r.body.raw, ...Object.values(r.auth.p ?? {})].join(' ');
  const names = [...new Set([...text.matchAll(/\{\{\s*([^{}\s]+)\s*\}\}/g)].map((m) => m[1]))];
  const missing = t.resp?.missing ?? [];
  box.textContent = names.length ? `Variables: ${names.map((n) => `{{${n}}}`).join(' ')}${missing.length ? ` · no value for ${missing.join(', ')}` : ''}` : '';
}

function renderReqBody() {
  const t = tab();
  if (!t) return;
  for (const b of root.querySelectorAll('#ac-reqtabs [data-rt]')) b.classList.toggle('active', b.dataset.rt === reqTab);
  const body = root.querySelector('#ac-reqbody');
  const r = t.req;
  body.innerHTML = '';
  if (reqTab === 'Params') {
    body.append(el('<p class="muted ac-note">Query parameters: kept in step with the URL. Unticked rows are not sent.</p>'));
    body.append(
      kvTable(r.params, (list) =>
        edit((x) => {
          x.params = list;
          x.url = urlWithParams(x.url, list);
          root.querySelector('#ac-url').value = x.url;
        }, 'name'),
      ),
    );
  } else if (reqTab === 'Headers') {
    body.append(kvTable(r.headers, (list) => edit((x) => (x.headers = list), 'name')));
    body.append(el(`<p class="muted ac-note">Added when sent: Host, User-Agent, Accept, Accept-Encoding, the auth's header, the body's Content-Type and the jar's Cookie (when they are not set here).</p>`));
  } else if (reqTab === 'Auth') {
    const kinds = S?.authKinds ?? [['inherit', 'Inherit from parent']];
    const box = el(`<div class="ac-auth"><label class="dt-field"><span>Type</span><select data-kind>${kinds.map(([k, l]) => `<option value="${k}"${k === r.auth.kind ? ' selected' : ''}>${esc(l)}</option>`).join('')}</select></label><div data-fields></div></div>`);
    body.append(box);
    box.querySelector('[data-kind]').addEventListener('change', (e) => {
      edit((x) => (x.auth.kind = e.target.value), 'name');
      renderReqBody();
    });
    authForm(box.querySelector('[data-fields]'), r.auth, () => edit(() => {}, 'name'));
    if (r.auth.kind === 'inherit') {
      const note = el('<p class="muted ac-note">The auth of the folder or the collection is used.</p>');
      box.append(note);
      if (t.col)
        post('/api/apiclient/code', { req: r, col: t.col, lang: 'curl' })
          .then((c) => c.inheritedFrom && (note.textContent = `The auth of ${c.inheritedFrom} is used.`))
          .catch(() => {});
    }
    if (r.auth.kind === 'oauth2') {
      const b = el('<div class="nx-row"><button class="btn small" type="button">Get new access token</button><span class="muted" data-state></span></div>');
      box.append(b);
      b.querySelector('button').addEventListener('click', async () => {
        const st = b.querySelector('[data-state]');
        st.textContent = 'Asking for a token...';
        try {
          const tok = await post('/api/apiclient/oauth', { req: r, col: t.col });
          if (tok.auth) edit((x) => (x.auth = tok.auth), 'name');
          else edit((x) => (x.auth.p.accessToken = tok.accessToken), 'name');
          renderReqBody();
          toast(`Got a ${tok.kind} token${tok.expiresIn ? `, expires in ${tok.expiresIn} s` : ''}.`);
        } catch (err) {
          st.textContent = err.message;
        }
      });
    }
  } else if (reqTab === 'Body') {
    renderBodyTab(body, r);
  } else if (reqTab === 'Pre-request' || reqTab === 'Tests') {
    const pre = reqTab === 'Pre-request';
    const box = el(`<div class="ac-script"><div class="nx-row"><span class="muted">${pre ? 'Runs before the request is sent.' : 'Runs on the answer.'}</span>${SNIPPETS[pre ? 'pre' : 'test'].map(([l, line]) => `<button class="btn tiny" type="button" data-snip="${esc(line)}">${esc(l)}</button>`).join('')}<button class="btn tiny" type="button" data-help>Syntax</button></div><textarea class="ac-code" spellcheck="false" placeholder="${pre ? 'set header X-Request-Id = {{$guid}}' : 'assert status == 200'}"></textarea></div>`);
    const ta = box.querySelector('textarea');
    ta.value = pre ? r.pre : r.test;
    const keep = () => edit((x) => (pre ? (x.pre = ta.value) : (x.test = ta.value)), 'name');
    ta.addEventListener('input', keep);
    box.addEventListener('click', (e) => {
      const line = e.target.closest('[data-snip]')?.dataset.snip;
      if (line) {
        ta.value = ta.value.trim() ? `${ta.value.trimEnd()}\n${line}` : line;
        keep();
      }
      if (e.target.closest('[data-help]')) openDialog({ title: 'NxScript', width: 'wide', html: `<div class="md ac-help">${renderMarkdown(S?.scriptHelp ?? '')}</div>`, buttons: [], cancelLabel: 'Close' });
    });
    body.append(box);
  } else if (reqTab === 'Settings') {
    const box = el(`<div class="ac-settings">
      <label class="dt-field"><span>Timeout (ms)</span><input type="number" min="0" step="1000" data-k="timeoutMs" value="${r.settings.timeoutMs}" style="--w:120px" /></label>
      <label class="check"><input type="checkbox" data-k="follow"${r.settings.follow ? ' checked' : ''} /> Follow redirects</label>
      <label class="check"><input type="checkbox" data-k="verify"${r.settings.verify ? ' checked' : ''} /> Verify TLS certificates</label>
      <label class="field"><span>Description</span><textarea data-k="desc" rows="6" class="ac-textarea"></textarea></label></div>`);
    box.querySelector('[data-k=desc]').value = r.desc;
    box.addEventListener('input', (e) => {
      const k = e.target.dataset.k;
      edit((x) => {
        if (k === 'desc') x.desc = e.target.value;
        else if (k === 'timeoutMs') x.settings.timeoutMs = Math.max(0, Number(e.target.value) || 0);
        else x.settings[k] = e.target.checked;
      }, 'name');
    });
    body.append(box);
  }
  countBadges();
}

// A table of key / value rows (params, headers, form fields), a new empty row always at the end; `files` adds the
// file toggle of multipart forms.
function kvTable(list, onChange, { files = false } = {}) {
  const rows = clone(list);
  const box = el('<div class="ac-kv"></div>');
  const draw = () => {
    const all = [...rows, { key: '', value: '', enabled: true, desc: '', file: false, blank: true }];
    box.innerHTML = `<div class="ac-kvrow head"><span></span><span>Key</span><span>Value</span><span>Description</span><span></span></div>${all
      .map(
        (k, i) =>
          `<div class="ac-kvrow${k.blank ? ' blank' : ''}" data-i="${i}"><input type="checkbox" data-k="enabled"${k.enabled ? ' checked' : ''}${k.blank ? ' disabled' : ''} title="Sent or not" /><input data-k="key" value="${esc(k.key)}" placeholder="Key" spellcheck="false" /><span class="ac-kvval">${files ? `<label class="ac-file" title="A file of the server: its value is the path"><input type="checkbox" data-k="file"${k.file ? ' checked' : ''} />file</label>` : ''}<input data-k="value" value="${esc(k.value)}" placeholder="${files && k.file ? '/path/on/the/server' : 'Value'}" spellcheck="false" /></span><input data-k="desc" value="${esc(k.desc)}" placeholder="Description" spellcheck="false" />${k.blank ? '<span></span>' : `<button class="ac-more" data-del="${i}" type="button" title="Delete">✕</button>`}</div>`,
      )
      .join('')}`;
  };
  draw();
  box.addEventListener('input', (e) => {
    const row = e.target.closest('[data-i]');
    if (!row) return;
    const i = Number(row.dataset.i);
    const k = e.target.dataset.k;
    const value = e.target.type === 'checkbox' ? e.target.checked : e.target.value;
    if (i === rows.length) {
      // typing in the empty row makes it a row, and a new empty one follows
      rows.push({ key: '', value: '', enabled: true, desc: '', file: false });
      rows[i][k] = value;
      const caret = e.target.selectionStart;
      draw();
      const inp = box.querySelector(`[data-i="${i}"] [data-k="${k}"]`);
      inp?.focus();
      if (caret != null && inp?.setSelectionRange) inp.setSelectionRange(caret, caret);
    } else rows[i][k] = value;
    onChange(clone(rows));
  });
  box.addEventListener('change', (e) => {
    if (e.target.dataset.k === 'file') draw();
  });
  box.addEventListener('click', (e) => {
    const d = e.target.closest('[data-del]');
    if (!d) return;
    rows.splice(Number(d.dataset.del), 1);
    draw();
    onChange(clone(rows));
  });
  return box;
}

function authForm(box, auth, changed) {
  box.innerHTML = '';
  const fields = AUTH_FIELDS[auth.kind] ?? [];
  auth.p ??= {};
  for (const [k, label, kind, ph] of fields) {
    const value = auth.p[k] ?? '';
    let f;
    if (Array.isArray(kind)) {
      f = el(`<label class="field ac-af"><span>${esc(label)}</span><select data-k="${k}">${kind.map(([v, l]) => `<option value="${v}"${v === value ? ' selected' : ''}>${esc(l)}</option>`).join('')}</select></label>`);
      if (!value) auth.p[k] = kind[0][0];
    } else f = el(`<label class="field ac-af"><span>${esc(label)}</span><input data-k="${k}" type="${kind === 'secret' ? 'password' : 'text'}" value="${esc(value)}" placeholder="${esc(k === 'redirect_uri' ? (S?.redirect ?? '') : ph)}" spellcheck="false" autocomplete="off" /></label>`);
    box.append(f);
  }
  if (auth.kind === 'oauth2') box.append(el('<p class="muted ac-note">In the web version only the client-credentials grant gets a token here; for the authorization-code grant paste a token in "Access token".</p>'));
  box.oninput = box.onchange = (e) => {
    const k = e.target.dataset.k;
    if (!k) return;
    auth.p[k] = e.target.value;
    changed();
  };
}

function renderBodyTab(body, r) {
  const modes = S?.bodyModes ?? [['none', 'None']];
  const langs = S?.rawLangs ?? [['json', 'JSON']];
  const bar = el(`<div class="nx-row ac-bodybar"><select data-mode>${modes.map(([k, l]) => `<option value="${k}"${k === r.body.mode ? ' selected' : ''}>${esc(l)}</option>`).join('')}</select>${r.body.mode === 'raw' ? `<select data-lang>${langs.map(([k, l]) => `<option value="${k}"${k === r.body.lang ? ' selected' : ''}>${esc(l)}</option>`).join('')}</select><button class="btn tiny" data-beautify type="button">Beautify</button>` : ''}</div>`);
  body.append(bar);
  bar.querySelector('[data-mode]').addEventListener('change', (e) => {
    edit((x) => (x.body.mode = e.target.value), 'name');
    renderReqBody();
  });
  bar.querySelector('[data-lang]')?.addEventListener('change', (e) => edit((x) => (x.body.lang = e.target.value), 'name'));
  const mode = r.body.mode;
  if (mode === 'none') body.append(el('<p class="muted ac-note">This request has no body.</p>'));
  if (mode === 'raw') {
    const ta = el('<textarea class="ac-code" spellcheck="false" placeholder="{ &quot;name&quot;: &quot;{{name}}&quot; }"></textarea>');
    ta.value = r.body.raw;
    const keep = () => edit((x) => (x.body.raw = ta.value), 'name');
    ta.addEventListener('input', keep);
    ta.addEventListener('keydown', (e) => {
      if (e.key === 'Tab' && !e.shiftKey) {
        e.preventDefault();
        ta.setRangeText('  ', ta.selectionStart, ta.selectionEnd, 'end');
        keep();
      }
    });
    bar.querySelector('[data-beautify]').addEventListener('click', async () => {
      // the JSON formatter of DevToys (the server's), which keeps the keys' order
      const res = await post('/api/devtoys/run', { key: 'json', vals: { mode: 'Format (2 spaces)' }, input: ta.value });
      if (res.error) return toast(res.error, 'error');
      ta.value = res.output;
      keep();
    });
    body.append(ta);
  }
  if (mode === 'urlencoded') body.append(kvTable(r.body.urlencoded, (list) => edit((x) => (x.body.urlencoded = list), 'name')));
  if (mode === 'formdata') {
    body.append(el('<p class="muted ac-note">Tick "file" to send a file: its value is a path on the server.</p>'));
    body.append(kvTable(r.body.formdata, (list) => edit((x) => (x.body.formdata = list), 'name'), { files: true }));
  }
  if (mode === 'file') {
    const f = el(`<label class="field"><span>A file of the server (its path): the body is its bytes</span><input value="${esc(r.body.file)}" placeholder="/home/me/data.bin" spellcheck="false" /></label>`);
    f.querySelector('input').addEventListener('input', (e) => edit((x) => (x.body.file = e.target.value), 'name'));
    body.append(f);
  }
  if (mode === 'graphql') {
    const g = el('<div class="ac-gql"><span class="muted">Query</span><textarea class="ac-code" data-q spellcheck="false" placeholder="query { users { id name } }"></textarea><span class="muted">Variables (JSON)</span><textarea class="ac-code small" data-v spellcheck="false" placeholder="{ }"></textarea></div>');
    g.querySelector('[data-q]').value = r.body.gqlQuery;
    g.querySelector('[data-v]').value = r.body.gqlVars;
    g.addEventListener('input', () =>
      edit((x) => {
        x.body.gqlQuery = g.querySelector('[data-q]').value;
        x.body.gqlVars = g.querySelector('[data-v]').value;
      }, 'name'),
    );
    body.append(g);
  }
}

// ---------- sending, saving, code ----------

async function send() {
  const t = tab();
  if (!t || t.busy) return;
  if (!t.req.url.trim()) return toast('Type a URL first.', 'error');
  t.busy = true;
  t.preview = false;
  renderTabs();
  fillRequest();
  root.querySelector('#ac-status').textContent = 'Sending...';
  root.querySelector('#ac-status').className = 'ac-status';
  try {
    const r = await post('/api/apiclient/send', { req: t.req, col: t.col });
    t.resp = r;
    if (r.auth) t.req.auth = r.auth;
  } catch (err) {
    t.resp = { notSent: err.message, pre: { tests: [], logs: [], errors: [] }, tests: { tests: [], logs: [], errors: [] } };
  }
  t.busy = false;
  persistTabs();
  if (tab() === t) {
    fillRequest();
    renderResponse();
    if (reqTab === 'Auth') renderReqBody();
  }
  renderTabs();
  if (side === 'hist') loadHistory();
  if (side === 'envs') loadEnv();
}

const actions = {
  save: () => saveTab(false),
  saveas: () => saveTab(true),
  code: () => codeDialog(),
  curl: async () => {
    const t = tab();
    if (!t) return;
    try {
      const c = await post('/api/apiclient/code', { req: t.req, col: t.col, lang: 'curl' });
      copyText(c.code).then(() => toast('Copied as curl.'));
    } catch (err) {
      toast(err.message, 'error');
    }
  },
  load: () => {
    const t = tab();
    if (!t) return;
    showPage('load');
    useForLoad(t.req, t.col);
  },
  copyresp: () => {
    const r = tab()?.resp?.resp;
    if (r?.text != null) copyText(r.text).then(() => toast('Copied'));
  },
  saveresp: () => {
    const r = tab()?.resp?.resp;
    if (!r) return;
    const ext = r.ctype.includes('json') ? 'json' : r.ctype.includes('html') ? 'html' : r.ctype.includes('xml') ? 'xml' : 'txt';
    if (r.base64) {
      const bytes = Uint8Array.from(atob(r.base64), (c) => c.charCodeAt(0));
      const url = URL.createObjectURL(new Blob([bytes], { type: r.ctype || 'application/octet-stream' }));
      const a = el(`<a download="response.${ext}" href="${url}" hidden></a>`);
      document.body.append(a);
      a.click();
      a.remove();
      setTimeout(() => URL.revokeObjectURL(url), 30000);
    } else saveText(`response.${ext}`, r.text ?? '');
  },
  example: async () => {
    const t = tab();
    if (!t?.resp?.resp) return toast('Send the request first.', 'warn');
    if (!t.col || !t.saved) return toast('Save the request in a collection first.', 'warn');
    const name = await promptText({ title: 'Save as example', label: 'Name', value: `${t.resp.resp.status} ${t.resp.resp.reason}` });
    if (name === null) return;
    try {
      const r = await post('/api/apiclient/example', { req: t.req, col: t.col, resp: t.resp.resp, name });
      t.req.examples = r.req.examples;
      t.saved = JSON.stringify({ ...JSON.parse(t.saved), examples: r.req.examples });
      persistTabs();
      toast('Example saved (the mock server can answer with it).');
      refreshState();
    } catch (err) {
      toast(err.message, 'error');
    }
  },
};

async function saveTab(asNew) {
  const t = tab();
  if (!t) return;
  const inPlace = !asNew && t.col && t.saved;
  let body = { req: t.req, col: t.col };
  if (!inPlace) {
    const cols = S.collections;
    const r = await openDialog({
      title: 'Save request',
      html: `<label class="field"><span>Name</span><input name="name" value="${esc(t.req.name)}" /></label>
        <label class="field"><span>Collection</span><select name="col">${cols.map((c) => `<option value="${esc(c.id)}"${c.id === t.col ? ' selected' : ''}>${esc(c.name)}</option>`).join('')}<option value="">New collection...</option></select></label>
        <label class="field" data-newcol hidden><span>New collection</span><input name="newcol" placeholder="Name" /></label>
        <label class="field"><span>Folder</span><select name="folder"></select></label>`,
      buttons: [{ label: 'Save', value: 'ok', kind: 'primary' }],
      setup: (d) => {
        const col = d.querySelector('[name=col]');
        const fill = () => {
          d.querySelector('[data-newcol]').hidden = !!col.value;
          d.querySelector('[name=folder]').innerHTML = folderOptions(col.value)
            .map(([id, l]) => `<option value="${esc(id)}">${esc(l)}</option>`)
            .join('');
        };
        col.addEventListener('change', fill);
        fill();
      },
      submit: (_v, d) => ({ name: d.querySelector('[name=name]').value, col: d.querySelector('[name=col]').value, folder: d.querySelector('[name=folder]').value, newCollection: d.querySelector('[name=newcol]').value }),
    });
    if (!r) return;
    body = { req: { ...t.req, name: r.name.trim() || t.req.name }, col: r.col || null, folder: r.folder, newCollection: r.newCollection, asNew: true };
  }
  try {
    const saved = await post('/api/apiclient/save', body);
    t.req = saved.req;
    t.col = saved.col;
    t.saved = JSON.stringify(saved.req);
    t.preview = false;
    persistTabs();
    expanded.add(saved.col);
    saveExpanded();
    renderRequests();
    refreshState();
    toast('Saved.');
  } catch (err) {
    toast(err.message, 'error');
  }
}

async function codeDialog() {
  const t = tab();
  if (!t) return;
  const langs = S?.langs ?? [['curl', 'curl']];
  let lang = recall('neximus.apiCodeLang') || 'curl';
  await openDialog({
    title: 'Code',
    width: 'wide',
    html: `<div class="nx-row"><select data-lang>${langs.map(([k, l]) => `<option value="${k}"${k === lang ? ' selected' : ''}>${esc(l)}</option>`).join('')}</select><button class="btn small" type="button" data-copy>Copy</button></div><pre class="nx-pre ac-codeout" data-out>...</pre>`,
    buttons: [],
    cancelLabel: 'Close',
    setup: (d) => {
      const out = d.querySelector('[data-out]');
      const load = async () => {
        try {
          out.textContent = (await post('/api/apiclient/code', { req: t.req, col: t.col, lang })).code;
        } catch (err) {
          out.textContent = err.message;
        }
      };
      d.querySelector('[data-lang]').addEventListener('change', (e) => {
        lang = e.target.value;
        remember('neximus.apiCodeLang', lang);
        load();
      });
      d.querySelector('[data-copy]').addEventListener('click', () => copyText(out.textContent).then(() => toast('Copied')));
      load();
    },
  });
}

// ---------- the answer ----------

const kb = (n) => (n < 1024 ? `${n} B` : n < 1048576 ? `${(n / 1024).toFixed(1)} KB` : `${(n / 1048576).toFixed(1)} MB`);

function renderResponse() {
  const t = tab();
  if (!t || !root.querySelector('#ac-respbody')) return;
  for (const b of root.querySelectorAll('#ac-resptabs [data-st]')) b.classList.toggle('active', b.dataset.st === respTab);
  const status = root.querySelector('#ac-status');
  const body = root.querySelector('#ac-respbody');
  const ex = t.resp;
  const setCount = (k, v, bad = false) => {
    const i = root.querySelector(`[data-rcount="${k}"]`);
    if (i) {
      i.textContent = v ? String(v) : '';
      i.classList.toggle('bad', bad);
    }
  };
  for (const k of RESP_TABS) setCount(k, '');
  root.querySelector('#ac-time').textContent = '';
  root.querySelector('#ac-size').textContent = '';
  root.querySelector('#ac-timing').textContent = '';
  status.className = 'ac-status';
  if (!ex) {
    status.textContent = t.busy ? 'Sending...' : 'No answer yet';
    body.innerHTML = '<p class="muted ac-empty">Send the request to see its answer.</p>';
    return;
  }
  const tests = [...(ex.pre?.tests ?? []), ...(ex.tests?.tests ?? [])];
  const failed = tests.filter((x) => !x.passed).length;
  if (tests.length) setCount('Tests', `${tests.length - failed}/${tests.length}`, failed > 0);
  const r = ex.resp;
  if (ex.skipped) status.textContent = 'Skipped by the pre-request script';
  else if (ex.error) {
    status.textContent = `Error: ${ex.error.msg}`;
    status.classList.add('bad');
  } else if (!r) {
    status.textContent = `Not sent: ${ex.notSent ?? ''}`;
    status.classList.add('bad');
  } else {
    status.textContent = `${r.status} ${r.reason || ''}`.trim();
    status.classList.add(r.status < 400 ? 'good' : 'bad');
    root.querySelector('#ac-time').textContent = `${Math.round(r.timing.total)} ms`;
    root.querySelector('#ac-size').textContent = `${kb(r.size)}${r.wireSize && r.wireSize !== r.size ? ` (${kb(r.wireSize)} on the wire)` : ''}`;
    const tm = r.timing;
    root.querySelector('#ac-timing').textContent = `DNS ${tm.dns.toFixed(1)} · Connect ${tm.connect.toFixed(1)} · TLS ${tm.tls.toFixed(1)} · First byte ${tm.firstByte.toFixed(1)} · Download ${tm.download.toFixed(1)} · Total ${tm.total.toFixed(1)} ms${r.redirects.length ? `  ·  ${plural(r.redirects.length, 'redirect')}` : ''}`;
    setCount('Headers', r.headers.length);
    setCount('Cookies', r.cookies.length);
  }
  const logs = [...(ex.pre?.logs ?? []), ...(ex.tests?.logs ?? [])];
  const errors = [...(ex.pre?.errors ?? []), ...(ex.tests?.errors ?? [])];
  if (errors.length) setCount('Console', errors.length, true);
  body.innerHTML = '';
  const pre = (text, cls = '') => {
    const p = el(`<pre class="nx-pre ac-out ${cls}"></pre>`);
    p.textContent = text;
    return p;
  };
  const table = (rows, head) => el(`<table class="nx-table">${head ? `<thead><tr>${head.map((h) => `<th>${esc(h)}</th>`).join('')}</tr></thead>` : ''}<tbody>${rows.map((row) => `<tr>${row.map((c) => `<td>${esc(c)}</td>`).join('')}</tr>`).join('')}</tbody></table>`);
  const isJson = r?.pretty && (r.ctype.includes('json') || /^\s*[[{]/.test(r.text ?? ''));
  switch (respTab) {
    case 'Pretty':
      if (!r) body.append(pre(ex.error?.msg ?? ex.notSent ?? 'No answer.'));
      else if (r.text == null) body.append(pre(`(a binary body of ${kb(r.size)}, ${r.ctype || 'no type'}: File keeps it)`));
      else {
        body.append(pre(r.pretty ?? r.text));
        if (isJson) colorJson(body.querySelector('pre'));
      }
      if (r?.truncated) body.append(el('<p class="muted">The body is longer than 4 MB: File has all of it.</p>'));
      break;
    case 'Raw':
      body.append(pre(r ? (r.text ?? '(binary)') : ''));
      break;
    case 'Preview':
      if (r?.isHtml && r.text != null) {
        // a sandbox without scripts: the page of the answer cannot reach this one
        const f = el('<iframe class="ac-preview" sandbox="" referrerpolicy="no-referrer" title="Preview of the answer"></iframe>');
        f.srcdoc = r.text;
        body.append(f);
      } else if (r?.ctype.startsWith('image/') && r.base64) {
        body.append(el(`<img class="ac-img" alt="The answer" src="data:${esc(r.ctype)};base64,${r.base64}" />`));
      } else body.append(pre(r?.text?.slice(0, 200000) ?? ''));
      break;
    case 'Headers':
      if (r) body.append(table(r.headers, ['Name', 'Value']));
      break;
    case 'Cookies':
      if (r) body.append(r.cookies.length ? table(r.cookies.map((c) => [c.name, c.value, c.domain, c.path, c.expires ?? 'Session']), ['Name', 'Value', 'Domain', 'Path', 'Expires']) : el('<p class="muted">No cookie set by this answer.</p>'));
      break;
    case 'Tests':
      body.append(
        tests.length
          ? el(`<div class="ac-tests">${tests.map((x) => `<div class="${x.passed ? 'good' : 'bad'}">${x.passed ? '✓' : '✗'} ${esc(x.name)}${x.message ? ` <span class="muted">— ${esc(x.message)}</span>` : ''}</div>`).join('')}</div>`)
          : el('<p class="muted">No test. Write them in the Tests tab of the request (assert status == 200).</p>'),
      );
      break;
    case 'Console': {
      const lines = [];
      const s = ex.sent;
      if (s) {
        lines.push(`${s.method} ${s.url}`);
        for (const [k, v] of r?.sentHeaders?.length ? r.sentHeaders : s.headers) lines.push(`${k}: ${v}`);
        if (s.body) lines.push('', s.body);
        else if (s.bodySize) lines.push('', `(${s.bodySize} bytes)`);
      }
      if (r?.redirects.length) lines.push('', ...r.redirects.map((u) => `→ ${u}`));
      if (ex.missing?.length) lines.push('', `No value for: ${ex.missing.join(', ')}`);
      if (logs.length) lines.push('', '— log —', ...logs);
      if (errors.length) lines.push('', '— script errors —', ...errors);
      body.append(pre(lines.join('\n')));
      break;
    }
  }
  showVarsUsed();
}

// colours of a pretty JSON answer (keys, strings, numbers, literals), on the text already escaped
function colorJson(preEl) {
  if (!preEl || preEl.textContent.length > 600000) return;
  preEl.innerHTML = esc(preEl.textContent).replace(/(&quot;(?:[^&]|&(?!quot;))*?&quot;)(\s*:)?|\b(true|false|null)\b|(-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?)/g, (m, str, colon, lit, num) => {
    if (str) return colon ? `<span class="j-key">${str}</span>${colon}` : `<span class="j-str">${str}</span>`;
    if (lit) return `<span class="j-lit">${lit}</span>`;
    return `<span class="j-num">${num}</span>`;
  });
}

// ---------- Runner ----------

let runJob = null;
let runRows = [];
let runCsv = '';

function buildRunner(node) {
  node.innerHTML = `
    <div class="nx-bar">
      <label class="dt-field"><span>Collection</span><select data-col></select></label>
      <label class="dt-field"><span>Folder</span><select data-folder></select></label>
      <label class="dt-field"><span>Iterations</span><input type="number" min="1" value="1" data-iter style="--w:70px" /></label>
      <label class="dt-field"><span>Delay (ms)</span><input type="number" min="0" value="0" data-delay style="--w:80px" /></label>
      <label class="check dt-check"><input type="checkbox" data-stopfail /> Stop at the first failure</label>
      <label class="check dt-check"><input type="checkbox" data-keep /> Keep variable changes</label>
      <button class="btn small" type="button" data-pickdata title="A CSV or JSON file: one iteration per row, its columns as variables">Data file...</button><input type="file" data-datafile hidden accept=".csv,.json,.txt" />
      <span class="muted" data-dataname></span>
      <button class="btn small primary" type="button" data-go>Run</button>
      <button class="btn small danger" type="button" data-stop hidden>Stop</button>
      <span class="spacer"></span>
      <button class="btn tiny" type="button" data-json>Export JSON</button><button class="btn tiny" type="button" data-csv>Export CSV</button>
    </div>
    <p class="ac-run-sum" data-sum><span class="muted">Choose a collection (or a folder) and Run: its requests are sent in order, with their scripts and tests.</span></p>
    <div class="ac-run-split"><div class="ac-run-rows" data-rows></div><pre class="nx-pre ac-run-detail" data-detail>Click a row for its failures.</pre></div>`;
  const q = (s) => node.querySelector(s);
  let data = '';
  q('[data-col]').addEventListener('change', () => fillFolders());
  q('[data-pickdata]').addEventListener('click', () => q('[data-datafile]').click());
  q('[data-datafile]').addEventListener('change', async (e) => {
    const f = e.target.files[0];
    e.target.value = '';
    data = f ? await f.text() : '';
    q('[data-dataname]').textContent = f ? `${f.name} (iterations: its rows)` : '';
  });
  q('[data-go]').addEventListener('click', async () => {
    if (runJob) return;
    runRows = [];
    runCsv = '';
    drawRows();
    try {
      const r = await post('/api/apiclient/run', { col: q('[data-col]').value, folder: q('[data-folder]').value, iterations: Number(q('[data-iter]').value) || 1, delay: Number(q('[data-delay]').value) || 0, stopOnFailure: q('[data-stopfail]').checked, keep: q('[data-keep]').checked, data });
      q('[data-go]').disabled = true;
      q('[data-stop]').hidden = false;
      const started = Date.now();
      runJob = followJob(r.job, {
        onProgress: (p) => {
          runRows = p.rows;
          drawRows(p.planned, null);
        },
      });
      const end = await runJob.done;
      runJob = null;
      q('[data-go]').disabled = false;
      q('[data-stop]').hidden = true;
      if (end.error) return toast(end.error, 'error');
      runRows = end.result.rows;
      runCsv = end.result.csv;
      drawRows(end.result.planned, `${end.result.stopped ? 'Stopped after' : 'Done in'} ${((Date.now() - started) / 1000).toFixed(1)} s`);
    } catch (err) {
      runJob = null;
      toast(err.message, 'error');
    }
  });
  q('[data-stop]').addEventListener('click', () => runJob?.stop());
  q('[data-json]').addEventListener('click', () => saveText('run.json', JSON.stringify(runRows, null, 2), 'application/json'));
  q('[data-csv]').addEventListener('click', () => saveText('run.csv', runCsv, 'text/csv'));
  q('[data-rows]').addEventListener('click', (e) => {
    const tr = e.target.closest('[data-i]');
    if (!tr) return;
    for (const x of q('[data-rows]').querySelectorAll('tr.sel')) x.classList.remove('sel');
    tr.classList.add('sel');
    const r = runRows[Number(tr.dataset.i)];
    q('[data-detail]').textContent = [`${r.method} ${r.url}`, `status ${r.status ?? '–'} · ${r.ms} ms · ${r.size} bytes`, r.error ? `error: ${r.error}` : null, '', ...(r.failures.length ? r.failures : ['No failure.'])].filter((x) => x !== null).join('\n');
  });
  renderRunnerChoices();
}

function renderRunnerChoices() {
  const sel = root.querySelector('.ac-p[data-p=runner] [data-col]');
  if (!sel || !S) return;
  const keep = sel.value;
  sel.innerHTML = S.collections.map((c) => `<option value="${esc(c.id)}"${c.id === keep ? ' selected' : ''}>${esc(c.name)}</option>`).join('') || '<option value="">(no collection)</option>';
  fillFolders();
}

function fillFolders(want) {
  const n = root.querySelector('.ac-p[data-p=runner]');
  if (!n || !S) return;
  const col = n.querySelector('[data-col]').value;
  const f = n.querySelector('[data-folder]');
  const keep = want ?? f.value;
  f.innerHTML = folderOptions(col)
    .map(([id, l]) => `<option value="${esc(id)}"${id === keep ? ' selected' : ''}>${esc(id ? l : '(all of it)')}</option>`)
    .join('');
}

function chooseRun(col, folder) {
  const n = root.querySelector('.ac-p[data-p=runner]');
  if (!n) return;
  n.querySelector('[data-col]').value = col;
  fillFolders(folder ?? '');
}

function drawRows(planned, state) {
  const n = root.querySelector('.ac-p[data-p=runner]');
  const rows = runRows;
  n.querySelector('[data-rows]').innerHTML = rows.length
    ? `<table class="nx-table"><thead><tr><th>#</th><th>Request</th><th>Status</th><th>ms</th><th>Tests</th><th>Error</th></tr></thead><tbody>${rows
        .map((r, i) => `<tr data-i="${i}"><td class="muted">${r.iteration}</td><td><b class="ac-m ${methodClass(r.method)}">${esc(methodTag(r.method))}</b> ${esc(r.name)}</td><td class="${r.status >= 400 ? 'bad' : r.status ? 'good' : ''}">${r.status ?? (r.skipped ? 'skip' : '–')}</td><td>${Math.round(r.ms)}</td><td class="${r.failed ? 'bad' : 'good'}">${r.passed + r.failed ? `${r.passed}/${r.passed + r.failed}` : ''}</td><td class="bad">${esc(r.error)}</td></tr>`)
        .join('')}</tbody></table>`
    : '';
  if (!rows.length) return;
  const passed = rows.reduce((a, r) => a + r.passed, 0);
  const failed = rows.reduce((a, r) => a + r.failed, 0);
  const errors = rows.filter((r) => r.error).length;
  const sent = rows.filter((r) => r.status != null);
  const avg = sent.length ? sent.reduce((a, r) => a + r.ms, 0) / sent.length : 0;
  const sum = n.querySelector('[data-sum]');
  sum.className = `ac-run-sum ${passed + failed || errors ? (failed === 0 && errors === 0 ? 'good' : 'bad') : ''}`;
  sum.textContent = `${state ? `${state} · ` : 'Running... · '}${plural(rows.length, 'request')}${planned ? ` of about ${planned}` : ''} · tests: ${passed} passed, ${failed} failed · average ${Math.round(avg)} ms${errors ? ` · ${errors} not answered` : ''}`;
}

// ---------- WebSocket / SSE ----------

let rtJob = null;
let rtId = null;
let rtLog = [];

function buildRt(node) {
  node.innerHTML = `
    <div class="nx-bar">
      <select data-mode><option value="ws">WebSocket</option><option value="sse">Server-Sent Events</option></select>
      <input data-url class="ac-grow" placeholder="wss://echo.example.com or https://example.com/events" spellcheck="false" />
      <button class="btn small primary" type="button" data-connect>Connect</button>
      <button class="btn small" type="button" data-close hidden>Disconnect</button>
      <span class="ac-rt-state" data-state>Not connected</span>
    </div>
    <div class="ac-rt">
      <div class="ac-rt-left">
        <span class="muted">Headers (Name: value, one per line; {{variables}} work)</span>
        <textarea data-headers class="ac-code small" spellcheck="false" placeholder="Authorization: Bearer {{token}}"></textarea>
        <div class="nx-row"><b>Messages</b><span class="muted" data-count></span><span class="spacer"></span><button class="btn tiny" type="button" data-clear>Clear</button><button class="btn tiny" type="button" data-copyall>Copy</button></div>
        <div class="ac-rt-log" data-log></div>
        <textarea data-msg class="ac-code small" spellcheck="false" placeholder="A message ({{variables}} work)"></textarea>
        <div class="nx-row"><button class="btn small primary" type="button" data-send="text">Send text</button><button class="btn small" type="button" data-send="json">Send JSON</button><button class="btn small" type="button" data-send="ping">Ping</button></div>
      </div>
      <div class="ac-rt-right"><b>Selected message</b><pre class="nx-pre" data-view>Click a message.</pre></div>
    </div>`;
  const q = (s) => node.querySelector(s);
  const state = (text, on) => {
    const s = q('[data-state]');
    s.textContent = text;
    s.classList.toggle('good', on);
    q('[data-connect]').hidden = on;
    q('[data-close]').hidden = !on;
  };
  const draw = () => {
    const box = q('[data-log]');
    const atEnd = box.scrollTop + box.clientHeight >= box.scrollHeight - 4;
    box.innerHTML = rtLog
      .slice(-2000)
      .map((m, i) => `<div class="ac-rt-msg ${m.dir === '↑' ? 'up' : m.dir === '↓' ? 'down' : m.dir === '✗' ? 'err' : 'info'}" data-i="${i}"><span class="muted">${new Date(m.time).toLocaleTimeString()}</span><b>${esc(m.dir)}</b><span>${esc(m.text.length > 300 ? `${m.text.slice(0, 300)}...` : m.text)}</span></div>`)
      .join('');
    q('[data-count]').textContent = rtLog.length ? String(rtLog.length) : '';
    if (atEnd) box.scrollTop = box.scrollHeight;
  };
  q('[data-connect]').addEventListener('click', async () => {
    if (rtJob) return;
    let buf = '';
    try {
      const r = await post('/api/apiclient/rt/connect', { mode: q('[data-mode]').value, url: q('[data-url]').value, headers: q('[data-headers]').value });
      rtId = r.job;
      state('Connecting...', true);
      rtJob = followJob(r.job, {
        every: 250,
        onOut: (text) => {
          buf += text;
          let nl;
          while ((nl = buf.indexOf('\n')) >= 0) {
            const line = buf.slice(0, nl);
            buf = buf.slice(nl + 1);
            try {
              rtLog.push(JSON.parse(line));
            } catch {
              // not a message
            }
          }
          if (rtLog.length > 5000) rtLog = rtLog.slice(-4000);
          draw();
        },
        onProgress: (p) => p.state && state(p.state, true),
      });
      const end = await rtJob.done;
      if (end.error) rtLog.push({ dir: '✗', text: end.error, time: Date.now() });
      draw();
    } catch (err) {
      toast(err.message, 'error');
    }
    rtJob = null;
    rtId = null;
    state('Closed', false);
  });
  q('[data-close]').addEventListener('click', () => rtJob?.stop());
  q('[data-clear]').addEventListener('click', () => {
    rtLog = [];
    draw();
  });
  q('[data-copyall]').addEventListener('click', () => copyText(rtLog.map((m) => `${new Date(m.time).toLocaleTimeString()} ${m.dir} ${m.text}`).join('\n')).then(() => toast('Copied')));
  q('[data-log]').addEventListener('click', (e) => {
    const m = rtLog.slice(-2000)[Number(e.target.closest('[data-i]')?.dataset.i)];
    if (!m) return;
    let text = m.text;
    try {
      text = JSON.stringify(JSON.parse(text), null, 2);
    } catch {
      // as it is
    }
    q('[data-view]').textContent = text;
  });
  node.addEventListener('click', async (e) => {
    const kind = e.target.closest('[data-send]')?.dataset.send;
    if (!kind) return;
    if (!rtId) return toast('Not connected.', 'error');
    try {
      const r = await post(`/api/apiclient/rt/${enc(rtId)}/send`, { kind, text: q('[data-msg]').value });
      rtLog.push({ dir: '↑', text: r.sent, time: Date.now() });
      draw();
    } catch (err) {
      toast(err.message, 'error');
    }
  });
}

// ---------- Mock server ----------

let mockRoutes = [];
let mockReceived = [];
let mockTimer = 0;
let mockSel = null;

function buildMock(node) {
  node.innerHTML = `
    <div class="nx-bar">
      <select data-bind title="Where it listens"><option value="127.0.0.1">127.0.0.1 (this machine)</option><option value="0.0.0.0">0.0.0.0 (the network)</option></select>
      <label class="dt-field"><span>Port</span><input type="number" min="1" max="65535" value="8089" data-port style="--w:80px" /></label>
      <button class="btn small primary" type="button" data-start>Start</button><button class="btn small" type="button" data-stop hidden>Stop</button>
      <span class="ac-rt-state" data-state>Stopped</span>
      <button class="btn tiny" type="button" data-copyurl>Copy URL</button>
    </div>
    <p class="muted ac-note">It listens on the server running Neximus: a webhook catcher (every request is kept and answered) and a mock of an API (the routes below answer first).</p>
    <div class="ac-mock">
      <div class="ac-mock-recv">
        <div class="nx-row"><b>Received</b><span class="muted" data-count>0</span><span class="spacer"></span><button class="btn tiny" type="button" data-export>Export</button><button class="btn tiny" type="button" data-clear>Clear</button></div>
        <div class="ac-mock-list" data-list></div>
      </div>
      <div class="ac-mock-detail">
        <pre class="nx-pre" data-detail>Select a request.</pre>
        <div class="nx-row"><input data-replayurl class="ac-grow" placeholder="Replay to: http://localhost:3000" spellcheck="false" /><button class="btn tiny" type="button" data-replay>Replay</button><button class="btn tiny" type="button" data-open>Open as request</button><button class="btn tiny" type="button" data-mockthis>Mock this path</button></div>
        <span class="muted" data-replaystate></span>
      </div>
    </div>
    <div class="nx-row ac-routes-head"><b>Mock routes</b><span class="muted">first match answers · /users/:id, *, /files/** · {{id}} in the answer</span><span class="spacer"></span><button class="btn tiny" type="button" data-addroute>+ Route</button><button class="btn tiny" type="button" data-fromex>From examples...</button></div>
    <div class="ac-routes" data-routes></div>`;
  const q = (s) => node.querySelector(s);
  q('[data-start]').addEventListener('click', async () => {
    try {
      await post('/api/apiclient/mock/start', { bind: q('[data-bind]').value, port: Number(q('[data-port]').value) });
      pollMock(true);
    } catch (err) {
      toast(err.message, 'error');
    }
  });
  q('[data-stop]').addEventListener('click', async () => {
    await post('/api/apiclient/mock/stop');
    pollMock(true);
  });
  q('[data-copyurl]').addEventListener('click', () => copyText(`http://${location.hostname}:${q('[data-port]').value}`).then(() => toast("Copied (the server's address, the mock's port)")));
  q('[data-clear]').addEventListener('click', async () => {
    await post('/api/apiclient/mock/clear');
    mockReceived = [];
    mockSel = null;
    drawReceived();
  });
  q('[data-export]').addEventListener('click', () => saveText('received.json', JSON.stringify(mockReceived, null, 2), 'application/json'));
  q('[data-list]').addEventListener('click', (e) => {
    const n = Number(e.target.closest('[data-n]')?.dataset.n);
    if (!n) return;
    mockSel = mockReceived.find((c) => c.n === n) ?? null;
    drawReceived();
  });
  q('[data-replay]').addEventListener('click', async () => {
    if (!mockSel) return toast('Select a request first.', 'error');
    const st = q('[data-replaystate]');
    st.textContent = 'Sending...';
    try {
      const r = await post('/api/apiclient/mock/replay', { n: mockSel.n, base: q('[data-replayurl]').value });
      st.textContent = `→ ${r.status} in ${Math.round(r.ms)} ms · ${r.size} bytes (${r.url})`;
    } catch (err) {
      st.textContent = `✗ ${err.message}`;
    }
  });
  q('[data-open]').addEventListener('click', () => {
    if (!mockSel) return;
    const req = blankReq(`${mockSel.method} ${mockSel.target.split('?')[0]}`);
    req.method = mockSel.method;
    req.url = `http://127.0.0.1:${q('[data-port]').value}${mockSel.target}`;
    req.params = paramsFromUrl(req.url, []);
    const skip = ['host', 'content-length', 'connection', 'transfer-encoding', 'accept-encoding'];
    req.headers = mockSel.headers.filter((h) => !skip.includes(h.key.toLowerCase())).map((h) => ({ key: h.key, value: h.value, enabled: true, desc: '', file: false }));
    if (mockSel.body) req.body = { ...req.body, mode: 'raw', raw: mockSel.body, lang: /^\s*[[{]/.test(mockSel.body) ? 'json' : 'text' };
    openTab(req, null, false);
  });
  q('[data-mockthis]').addEventListener('click', async () => {
    if (!mockSel) return;
    const r = await routeDialog({ id: newId(), enabled: true, name: '', method: mockSel.method, path: mockSel.target.split('?')[0], status: 200, headers: [{ key: 'Content-Type', value: 'application/json' }], body: '{}', delayMs: 0 });
    if (r) saveRoutes([...mockRoutes, r]);
  });
  q('[data-addroute]').addEventListener('click', async () => {
    const r = await routeDialog({ id: newId(), enabled: true, name: '', method: 'GET', path: '/hello', status: 200, headers: [{ key: 'Content-Type', value: 'application/json' }], body: '{ "hello": "world" }', delayMs: 0 });
    if (r) saveRoutes([...mockRoutes, r]);
  });
  q('[data-fromex]').addEventListener('click', async () => {
    if (!S?.collections.length) return toast('No collection in this workspace.', 'error');
    const col = await openDialog({
      title: 'Routes from examples',
      html: `<p class="muted">Each saved example answers its request's method and path (the {{variables}} of the path match any segment).</p><select name="c">${S.collections.map((c) => `<option value="${esc(c.id)}">${esc(c.name)}</option>`).join('')}</select>`,
      buttons: [{ label: 'Add routes', value: 'ok', kind: 'primary' }],
      submit: (_v, d) => d.querySelector('select').value,
    });
    if (!col) return;
    const r = await post('/api/apiclient/mock/from-collection', { col });
    toast(`${plural(r.added, 'route')} added.`);
    pollMock(true);
  });
  q('[data-routes]').addEventListener('click', async (e) => {
    const b = e.target.closest('[data-ract]');
    if (!b) return;
    const i = Number(b.dataset.i);
    const list = clone(mockRoutes);
    if (b.dataset.ract === 'edit') {
      const r = await routeDialog(list[i]);
      if (!r) return;
      list[i] = r;
    }
    if (b.dataset.ract === 'toggle') list[i].enabled = !list[i].enabled;
    if (b.dataset.ract === 'up' && i > 0) [list[i - 1], list[i]] = [list[i], list[i - 1]];
    if (b.dataset.ract === 'del') list.splice(i, 1);
    saveRoutes(list);
  });
}

async function saveRoutes(list) {
  try {
    await post('/api/apiclient/mock/routes', { routes: list });
    mockRoutes = list;
    drawRoutes();
  } catch (err) {
    toast(err.message, 'error');
  }
}

function routeDialog(r) {
  const methods = ['*', 'GET', 'POST', 'PUT', 'PATCH', 'DELETE', 'HEAD', 'OPTIONS'];
  return openDialog({
    title: 'Mock route',
    width: 'mid',
    html: `<label class="field"><span>Name</span><input name="name" value="${esc(r.name)}" placeholder="optional" /></label>
      <div class="dt-row"><label class="field"><span>Method</span><select name="method">${methods.map((m) => `<option${m === String(r.method).toUpperCase() ? ' selected' : ''}>${m}</option>`).join('')}</select></label><label class="field ac-grow"><span>Path</span><input name="path" value="${esc(r.path)}" placeholder="/users/:id" /></label></div>
      <div class="dt-row"><label class="field"><span>Status</span><input name="status" type="number" min="100" max="599" value="${r.status}" /></label><label class="field"><span>Delay (ms)</span><input name="delay" type="number" min="0" max="120000" step="100" value="${r.delayMs}" /></label></div>
      <label class="field"><span>Headers (Name: value)</span><textarea name="headers" rows="3" class="ac-textarea">${esc(r.headers.map((h) => `${h.key}: ${h.value}`).join('\n'))}</textarea></label>
      <label class="field"><span>Body · {{id}} for a :id of the path, {{$guid}}, {{$timestamp}}...</span><textarea name="body" rows="8" class="ac-textarea">${esc(r.body)}</textarea></label>`,
    buttons: [{ label: 'OK', value: 'ok', kind: 'primary' }],
    submit: (_v, d) => {
      const f = (n) => d.querySelector(`[name=${n}]`).value;
      const path = f('path').trim();
      return {
        ...r,
        name: f('name').trim(),
        method: f('method'),
        path: path.startsWith('/') ? path : `/${path}`,
        status: Math.min(599, Math.max(100, Number(f('status')) || 200)),
        delayMs: Math.max(0, Number(f('delay')) || 0),
        headers: f('headers')
          .split('\n')
          .map((l) => l.split(':'))
          .filter((p) => p.length > 1 && p[0].trim())
          .map(([k, ...v]) => ({ key: k.trim(), value: v.join(':').trim() })),
        body: f('body'),
      };
    },
  });
}

async function pollMock(once = false) {
  clearTimeout(mockTimer);
  const node = root.querySelector('.ac-p[data-p=mock]');
  if (!node) return;
  try {
    const last = mockReceived.at(-1)?.n ?? 0;
    const m = await get(`/api/apiclient/mock?after=${last}`);
    // (the list was cleared on the server, or it restarted)
    if (m.count === 0 || (m.first != null && mockReceived.length && m.first > (mockReceived.at(-1)?.n ?? 0))) mockReceived = [];
    mockReceived.push(...m.received);
    if (mockReceived.length > 2000) mockReceived = mockReceived.slice(-2000);
    const q = (s) => node.querySelector(s);
    q('[data-start]').hidden = m.running;
    q('[data-stop]').hidden = !m.running;
    q('[data-bind]').disabled = m.running;
    q('[data-port]').disabled = m.running;
    if (document.activeElement !== q('[data-port]')) q('[data-port]').value = m.port;
    const st = q('[data-state]');
    st.textContent = m.running ? `Listening on http://${m.bind}:${m.port}` : 'Stopped';
    st.classList.toggle('good', m.running);
    if (JSON.stringify(m.routes) !== JSON.stringify(mockRoutes)) {
      mockRoutes = m.routes;
      drawRoutes();
    }
    if (m.received.length || once || !q('[data-list]').childElementCount) drawReceived();
  } catch (err) {
    if (once) toast(err.message, 'error');
  }
  mockTimer = setTimeout(() => {
    if (shown(node) && page === 'mock') pollMock();
  }, 1500);
}

function drawReceived() {
  const node = root.querySelector('.ac-p[data-p=mock]');
  const q = (s) => node.querySelector(s);
  q('[data-count]').textContent = String(mockReceived.length);
  q('[data-list]').innerHTML = mockReceived.length
    ? `<table class="nx-table"><thead><tr><th>#</th><th>Time</th><th>Method</th><th>Path</th><th>Answer</th></tr></thead><tbody>${[...mockReceived]
        .reverse()
        .slice(0, 500)
        .map((c) => `<tr data-n="${c.n}" class="${mockSel?.n === c.n ? 'sel' : ''}"><td class="muted">${c.n}</td><td>${new Date(c.time).toLocaleTimeString()}</td><td><b class="ac-m ${methodClass(c.method)}">${esc(methodTag(c.method))}</b></td><td><code>${esc(c.target)}</code></td><td>${c.status} ${esc(c.route || 'receipt')}</td></tr>`)
        .join('')}</tbody></table>`
    : '<p class="muted ac-empty">Nothing received yet. Send a request to the mock (Copy URL).</p>';
  const c = mockSel;
  let body = c?.body ?? '';
  try {
    body = JSON.stringify(JSON.parse(body), null, 2);
  } catch {
    // as it is
  }
  q('[data-detail]').textContent = c ? `${c.method} ${c.target} HTTP/1.1\n${c.headers.map((h) => `${h.key}: ${h.value}`).join('\n')}\n\n${body}\n\n— from ${c.remote} at ${new Date(c.time).toLocaleTimeString()} · answered ${c.status} ${c.route ? `by ${c.route}` : '(default receipt)'}` : 'Select a request.';
}

function drawRoutes() {
  const box = root.querySelector('.ac-p[data-p=mock] [data-routes]');
  box.innerHTML = mockRoutes.length
    ? `<table class="nx-table"><thead><tr><th>On</th><th>Method</th><th>Path</th><th>Status</th><th>Delay</th><th>Name</th><th></th></tr></thead><tbody>${mockRoutes
        .map(
          (r, i) =>
            `<tr class="${r.enabled ? '' : 'off'}"><td>${r.enabled ? '✓' : '–'}</td><td><b class="ac-m ${methodClass(r.method)}">${esc(r.method)}</b></td><td><code>${esc(r.path)}</code></td><td>${r.status}</td><td>${r.delayMs ? `${r.delayMs} ms` : ''}</td><td>${esc(r.name)}</td><td class="ac-ract"><button class="btn tiny" data-ract="edit" data-i="${i}" type="button">Edit</button><button class="btn tiny" data-ract="toggle" data-i="${i}" type="button">On / off</button><button class="btn tiny" data-ract="up" data-i="${i}" type="button" title="Up">↑</button><button class="btn tiny danger" data-ract="del" data-i="${i}" type="button" title="Delete">✕</button></td></tr>`,
        )
        .join('')}</tbody></table>`
    : '<p class="muted ac-empty">No route: every request gets the default receipt.</p>';
}

// ---------- Load test ----------

let loadJob = null;
let loadPicked = null;

function buildLoad(node) {
  node.innerHTML = `
    <div class="nx-bar">
      <select data-method>${['GET', 'POST', 'PUT', 'PATCH', 'DELETE', 'HEAD', 'OPTIONS'].map((m) => `<option>${m}</option>`).join('')}</select>
      <input data-url class="ac-grow" placeholder="https://staging.example.com/health" spellcheck="false" />
      <button class="btn small" type="button" data-pick>From a request...</button>
    </div>
    <p class="muted ac-note" data-source hidden></p>
    <div class="nx-bar">
      <label class="dt-field"><span>Users</span><input type="number" min="1" max="2000" value="10" data-users style="--w:70px" /></label>
      <select data-mode><option value="duration">For a duration (s)</option><option value="count">For a number of requests</option></select>
      <input type="number" min="1" value="10" data-amount style="width:80px" />
      <label class="dt-field"><span>Ramp-up (s)</span><input type="number" min="0" value="0" data-ramp style="--w:60px" /></label>
      <label class="dt-field"><span>Pause (ms)</span><input type="number" min="0" value="0" data-think style="--w:70px" /></label>
      <button class="btn small primary" type="button" data-go>Start</button><button class="btn small danger" type="button" data-stop hidden>Stop</button>
      <span class="muted" data-state></span>
    </div>
    <div class="ac-load">
      <p class="warn ac-note">Only load-test servers you own or may test. Each user opens a new connection for each request.</p>
      <div class="dt-cards" data-tiles></div>
      <div class="nx-card"><div class="nx-row"><b>Per second</b><span class="ac-leg rps">— requests/s</span><span class="ac-leg mean">— mean ms</span><span class="ac-leg p95">— p95 ms</span></div><div data-plot class="ac-plot"></div></div>
      <div class="ac-load-tables"><div><b>Status codes</b><div data-codes></div></div><div><b>Errors by kind</b><div data-errs></div></div></div>
      <div class="nx-row"><b>Earlier runs</b><span class="muted">click one to compare the newest run with it</span><span class="spacer"></span><button class="btn tiny" type="button" data-forget>Forget</button></div>
      <div data-runs></div>
      <b>Compared with the selected earlier run</b>
      <div data-compare></div>
    </div>`;
  const q = (s) => node.querySelector(s);
  q('[data-url]').addEventListener('input', () => {
    loadPicked = null;
    q('[data-source]').hidden = true;
  });
  q('[data-pick]').addEventListener('click', async () => {
    const options = [];
    for (const c of S?.collections ?? []) {
      const walk = (items, prefix) => {
        for (const n of items) {
          if (n.folder) walk(n.item, `${prefix}${n.name} / `);
          else options.push([c.id, n.id, `${c.name} / ${prefix}${n.method} ${n.name}`]);
        }
      };
      walk(c.item, '');
    }
    if (!options.length) return toast('No saved request in this workspace.', 'error');
    const pick = await openDialog({
      title: 'Load-test a request',
      html: `<p class="muted">Its URL, headers, auth and body, with the variables of the active environment. Scripts do not run during a load test.</p><select name="r">${options.map((o, i) => `<option value="${i}">${esc(o[2])}</option>`).join('')}</select>`,
      buttons: [{ label: 'Use it', value: 'ok', kind: 'primary' }],
      submit: (_v, d) => options[Number(d.querySelector('select').value)],
    });
    if (!pick) return;
    const r = await get(`/api/apiclient/request?col=${enc(pick[0])}&id=${enc(pick[1])}`);
    useForLoad(r.req, r.col);
  });
  q('[data-go]').addEventListener('click', async () => {
    if (loadJob) return;
    try {
      const body = { method: q('[data-method]').value, url: q('[data-url]').value, http: loadPicked?.http, name: loadPicked?.label ?? '', users: Number(q('[data-users]').value), mode: q('[data-mode]').value, amount: Number(q('[data-amount]').value), ramp: Number(q('[data-ramp]').value), think: Number(q('[data-think]').value) };
      const r = await post('/api/apiclient/load/start', body);
      q('[data-go]').disabled = true;
      q('[data-stop]').hidden = false;
      q('[data-state]').textContent = 'Running...';
      loadJob = followJob(r.job, {
        every: 500,
        onProgress: (p) => {
          drawLoad(p.summary, p.series, p.finished);
          q('[data-state]').textContent = `${p.finished ? 'Done in' : 'Running for'} ${Math.round(p.elapsed)} s`;
        },
      });
      const end = await loadJob.done;
      loadJob = null;
      q('[data-go]').disabled = false;
      q('[data-stop]').hidden = true;
      if (end.error) toast(end.error, 'error');
      renderRuns();
    } catch (err) {
      loadJob = null;
      toast(err.message, 'error');
    }
  });
  q('[data-stop]').addEventListener('click', () => loadJob?.stop());
  q('[data-forget]').addEventListener('click', async () => {
    await del('/api/apiclient/load/runs');
    renderRuns();
  });
  q('[data-runs]').addEventListener('click', (e) => {
    const i = e.target.closest('[data-i]')?.dataset.i;
    if (i != null) renderRuns(Number(i));
  });
  drawLoad(null, []);
}

async function useForLoad(req, col) {
  if (!built.has('load')) showPage('load');
  const node = root.querySelector('.ac-p[data-p=load]');
  try {
    const r = await post('/api/apiclient/load/request', { req, col });
    loadPicked = r;
    node.querySelector('[data-method]').value = r.http.method;
    node.querySelector('[data-url]').value = r.http.url;
    const s = node.querySelector('[data-source]');
    s.textContent = r.label;
    s.hidden = false;
  } catch (err) {
    toast(err.message, 'error');
  }
}

const ms = (v) => (v >= 1000 ? `${(v / 1000).toFixed(2)} s` : `${Math.round(v)} ms`);

function drawLoad(s, series, finished = false) {
  const node = root.querySelector('.ac-p[data-p=load]');
  const q = (x) => node.querySelector(x);
  const tile = (l, v) => `<div class="dt-total"><span class="muted">${l}</span><b>${v}</b></div>`;
  q('[data-tiles]').innerHTML = s
    ? [tile('Requests/s', s.rps.toFixed(1)), tile('Requests', s.requests), tile('p50', ms(s.p50)), tile('p90', ms(s.p90)), tile('p95', ms(s.p95)), tile('p99', ms(s.p99)), tile('Errors', `${s.errors} (${s.requests ? ((s.errors * 100) / s.requests).toFixed(1) : '0.0'}%)`), tile('Users', s.active)].join('')
    : ['Requests/s', 'Requests', 'p50', 'p90', 'p95', 'p99', 'Errors', 'Users'].map((l) => tile(l, '–')).join('');
  const kv = (o) => {
    const e = Object.entries(o ?? {});
    return e.length ? `<table class="nx-table">${e.map(([k, v]) => `<tr><td>${esc(k)}</td><td>${v}</td></tr>`).join('')}</table>` : '<p class="muted">–</p>';
  };
  q('[data-codes]').innerHTML = kv(s?.statuses);
  q('[data-errs]').innerHTML = kv(s?.errorsByKind);
  // the lines per second (the last second, still filling, waits while it runs)
  const pts = finished ? series : series.slice(0, Math.max(0, series.length - 1));
  if (pts.length < 2) {
    q('[data-plot]').innerHTML = '<p class="muted">The numbers per second show here while it runs.</p>';
    return;
  }
  const W = 640;
  const H = 180;
  const maxR = Math.max(1, ...pts.map((p) => p[0]));
  const maxL = Math.max(1, ...pts.map((p) => Math.max(p[1], p[2])));
  const x = (i) => 36 + (i * (W - 46)) / (pts.length - 1);
  const line = (k, max) => pts.map((p, i) => `${i ? 'L' : 'M'}${x(i).toFixed(1)},${(H - 16 - (p[k] / max) * (H - 30)).toFixed(1)}`).join('');
  q('[data-plot]').innerHTML = `<svg viewBox="0 0 ${W} ${H}" role="img" aria-label="Requests per second and latency"><line x1="36" x2="${W - 10}" y1="${H - 16}" y2="${H - 16}" class="grid" /><path class="rps" d="${line(0, maxR)}" /><path class="mean" d="${line(1, maxL)}" /><path class="p95" d="${line(2, maxL)}" /><text x="2" y="12">${maxR.toFixed(0)}/s</text><text x="${W - 80}" y="12">${ms(maxL)}</text><text x="36" y="${H - 2}">0 s</text><text x="${W - 40}" y="${H - 2}">${pts.length} s</text></svg>`;
}

async function renderRuns(withIndex) {
  const node = root.querySelector('.ac-p[data-p=load]');
  if (!node) return;
  let r;
  try {
    r = await get(`/api/apiclient/load/runs${withIndex != null ? `?with=${withIndex}` : ''}`);
  } catch {
    return;
  }
  node.querySelector('[data-runs]').innerHTML = r.runs.length
    ? `<table class="nx-table"><thead><tr><th>When</th><th>URL</th><th>Users</th><th>Req/s</th><th>p95</th><th>Errors</th></tr></thead><tbody>${r.runs
        .map((x, i) => `<tr data-i="${i}" class="${i === withIndex ? 'sel' : ''}"><td>${esc((x.at ?? '').slice(0, 16).replace('T', ' '))}</td><td><code>${esc(x.url)}</code></td><td>${x.users}</td><td>${Number(x.rps).toFixed(1)}</td><td>${ms(x.p95)}</td><td>${x.errors}</td></tr>`)
        .join('')}</tbody></table>`
    : '<p class="muted">No run yet.</p>';
  node.querySelector('[data-compare]').innerHTML = r.compare
    ? `<table class="nx-table"><thead><tr><th></th><th>This run</th><th>Other</th><th>Change</th></tr></thead><tbody>${r.compare
        .map((c) => `<tr><td>${esc(c.label)}</td><td>${c.this.toFixed(1)}</td><td>${c.other.toFixed(1)}</td><td class="${c.better ? 'good' : 'bad'}">${c.better ? '✓' : '✗'} ${c.change >= 0 ? '+' : ''}${c.change.toFixed(1)}${c.label.includes('Errors') ? ' pts' : ' %'} ${c.better ? 'better' : 'worse'}</td></tr>`)
        .join('')}</tbody></table>`
    : '<p class="muted">Run again to compare.</p>';
}
