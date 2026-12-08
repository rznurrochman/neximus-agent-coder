import { api, wsUrl } from './api.js';
import { mountTerminal } from './terminal.js';
import { escapeHtml, toast } from './ui.js';
import { upgradeTextarea } from './editor/code-editor.js';
import { confirmDo, dialog, prompt, undoToast } from './vms.js';
import { createBulk } from './bulk.js';

// The Kubernetes page (the desktop app's Kubernetes menu, src/k8s/): kubectl and helm on the Neximus server, against
// a context of a kubeconfig. The bar picks the kubeconfig, context and namespace (sent with every call; the user's
// kubeconfig is never changed); the tabs: the cluster browser (kinds, table, details and actions), YAML (edit,
// diff, dry run, apply; or a file / folder / kustomization of the server), logs (streamed), shells in pods
// (terminals), port-forwards (on 127.0.0.1 of the server), metrics (kubectl top) and Helm.
//
// mountK8s(container) renders the page into the container and returns { show, hide }.

const TABS = [
  ['cluster', 'Cluster'],
  ['yaml', 'YAML'],
  ['logs', 'Logs'],
  ['term', 'Terminal'],
  ['pf', 'Port-forwards'],
  ['metrics', 'Metrics'],
  ['helm', 'Helm'],
];
const AUTO_MS = 10000;
const esc = escapeHtml;
const NEW_MANIFEST = '# A manifest to apply, e.g.\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: example\ndata:\n  key: value\n';

export function mountK8s(root) {
  root.classList.add('nxi-page', 'k8s-page');
  root.innerHTML = `
    <section class="docker-main k8s-main">
      <div class="files-bar docker-bar k8s-bar">
        <span class="type-dot" data-r="dot"></span>
        <label class="k8s-pick"><span class="muted">kubeconfig</span><select data-r="kc" title="The kubeconfig file (of the Neximus server)"></select></label>
        <button class="btn small" data-act="kc-add" title="Add a kubeconfig file of the server to the list">+</button>
        <button class="btn small danger" data-act="kc-del" title="Take this kubeconfig out of the list (the file stays)" hidden>&#10005;</button>
        <label class="k8s-pick"><span class="muted">context</span><select data-r="ctx"></select></label>
        <label class="k8s-pick"><span class="muted">namespace</span><select data-r="ns"></select></label>
        <label class="check small"><input type="checkbox" data-r="auto" /> <span>Auto-refresh</span></label>
        <button class="btn small" data-act="reload" title="Read the kubeconfig and the cluster again">&#8635;</button>
        <span class="status-text" data-r="status"></span>
      </div>
      <div data-r="missing"></div>
      <nav class="docker-tabs k8s-tabs" data-r="tabs">${TABS.map(([k, l]) => `<button class="dtab" data-tab="${k}">${l} <b data-count="${k}"></b></button>`).join('')}</nav>
      <div class="k8s-body" data-r="body">
        <section class="k8s-tab" data-pane="cluster">
          <div class="k8s-cluster">
            <aside class="k8s-kinds" data-r="kinds"></aside>
            <div class="k8s-list">
              <div class="dtools">
                <select data-r="kindpick" class="k8s-kindpick"></select>
                <b data-r="kindtitle"></b>
                <input type="search" data-r="search" placeholder="Filter name, namespace, status…" spellcheck="false" autocomplete="off" />
                <span class="muted" data-r="count"></span>
              </div>
              <p class="linux-note" data-r="error" hidden></p>
              <div class="bulk-bar" data-r="bulk"></div>
              <div class="dtable-wrap" data-r="tablewrap"><table class="dtable k8s-table" data-r="table"></table></div>
              <div class="k8s-sel" data-r="sel">
                <p class="muted" data-r="selhint">Select a row for its details and actions. Double-click: logs of a pod, the objects of a CRD, switch to a namespace.</p>
                <div class="k8s-actions" data-r="actions"></div>
                <pre class="k8s-pre" data-r="detail" hidden></pre>
              </div>
            </div>
          </div>
        </section>
        <section class="k8s-tab" data-pane="yaml" hidden>
          <div class="dtools"><b data-r="ytitle">New manifest</b><span class="spacer"></span>
            <button class="btn small" data-y="reload" title="Load the object again">&#8635; Reload</button>
            <button class="btn small" data-y="diff" title="kubectl diff: what would change">Diff</button>
            <button class="btn small" data-y="dry" title="The API server checks it, nothing is saved">Dry run</button>
            <button class="btn small primary" data-y="apply">Apply</button>
            <button class="btn small" data-y="new">New</button></div>
          <div class="k8s-yaml"><textarea data-r="yeditor" rows="18" spellcheck="false"></textarea></div>
          <details class="k8s-disk"><summary>From the server's disk: a file, a folder, or a kustomization</summary>
            <div class="dtools"><input data-r="ypath" placeholder="A manifest file, a folder, or a kustomization folder (on the server)" spellcheck="false" />
              <label class="check small"><input type="checkbox" data-r="ykust" /> <span>Kustomize (-k)</span></label>
              <label class="check small"><input type="checkbox" data-r="yrec" /> <span>Subfolders (-R)</span></label>
              <button class="btn small" data-y="ddiff">Diff</button><button class="btn small" data-y="ddry">Dry run</button><button class="btn small primary" data-y="dapply">Apply</button></div>
          </details>
          <div class="k8s-out"><b data-r="youttitle">Output</b><pre class="k8s-pre" data-r="yout"></pre></div>
        </section>
        <section class="k8s-tab" data-pane="logs" hidden>
          <div class="dtools"><b data-r="ltitle">No pod chosen</b>
            <select data-r="lcontainer" title="Container"></select>
            <label class="check small"><input type="checkbox" data-r="lfollow" checked /> <span>Follow</span></label>
            <label class="check small"><input type="checkbox" data-r="lprev" /> <span>Previous</span></label>
            <label class="check small"><input type="checkbox" data-r="lts" /> <span>Timestamps</span></label>
            <label class="k8s-tail"><span class="muted">tail</span><input data-r="ltail" value="500" inputmode="numeric" /></label>
            <button class="btn small primary" data-l="load">&#9654; Load</button>
            <button class="btn small" data-l="stop">&#9632; Stop</button></div>
          <div class="dtools"><input type="search" data-r="lsearch" placeholder="Search: only the lines that contain it" spellcheck="false" />
            <button class="btn small" data-l="copy">Copy</button><button class="btn small" data-l="clear">Clear</button><span class="muted" data-r="lstatus"></span></div>
          <pre class="k8s-pre k8s-logs" data-r="ltext"></pre>
        </section>
        <section class="k8s-tab" data-pane="term" hidden>
          <div class="dtools k8s-shelltabs" data-r="shelltabs"></div>
          <div class="k8s-term" data-r="term"><div class="k8s-empty muted"><b>No shell open</b><p>Select a pod in the Cluster tab and click Shell: a shell (bash, else sh) opens in its container here.</p><p>Shells keep running when you switch pages. Closing a tab ends its shell.</p></div></div>
        </section>
        <section class="k8s-tab" data-pane="pf" hidden>
          <div class="dtools"><b>New port-forward</b>
            <select data-r="pftarget" title="A service or a running pod"></select>
            <button class="btn small" data-p="targets" title="Load the services and pods again">&#8635;</button>
            <input data-r="pfremote" class="narrow" placeholder="Port in the cluster" inputmode="numeric" />
            <input data-r="pflocal" class="narrow" placeholder="Local port (empty: same)" inputmode="numeric" />
            <button class="btn small primary" data-p="start">&#9654; Start</button></div>
          <p class="muted k8s-note">Forwards listen on 127.0.0.1 of the Neximus server (for its agents and tools), not on this device, and stop when Neximus quits.</p>
          <div class="k8s-rows" data-r="pflist"></div>
        </section>
        <section class="k8s-tab" data-pane="metrics" hidden>
          <div class="dtools"><b>CPU and memory (kubectl top)</b><button class="btn small" data-m="reload" title="Load again">&#8635;</button><span class="muted" data-r="mstatus"></span></div>
          <p class="linux-note" data-r="merror" hidden></p>
          <div class="k8s-metrics" data-r="mlist"></div>
        </section>
        <section class="k8s-tab" data-pane="helm" hidden>
          <div data-r="hmissing"></div>
          <div class="dtools"><input type="search" data-r="hsearch" placeholder="Filter releases…" spellcheck="false" />
            <label class="check small"><input type="checkbox" data-r="hall" /> <span>All namespaces</span></label>
            <button class="btn small" data-h="refresh" title="Load again">&#8635;</button>
            <span class="spacer"></span>
            <button class="btn small" data-h="repos">Repositories…</button>
            <button class="btn small primary" data-h="install">+ Install chart</button>
            <span class="muted" data-r="hcount"></span></div>
          <p class="linux-note" data-r="herror" hidden></p>
          <div class="dtable-wrap"><table class="dtable k8s-table" data-r="htable"></table></div>
          <div class="k8s-sel"><p class="muted" data-r="hsel">Select a release for its status, values and history.</p>
            <div class="k8s-actions" data-r="hactions" hidden>
              <button class="btn small" data-h="status">Status</button><button class="btn small" data-h="values">Values</button><button class="btn small" data-h="allvalues">All values</button><button class="btn small" data-h="history">History</button>
              <button class="btn small" data-h="upgrade">Upgrade…</button><button class="btn small" data-h="rollback">Rollback…</button><button class="btn small danger" data-h="uninstall">Uninstall</button></div>
            <pre class="k8s-pre" data-r="hout" hidden></pre></div>
        </section>
      </div>
    </section>`;
  const $ = (n) => root.querySelector(`[data-r="${n}"]`);

  // ---------- state ----------
  let status = null; // /api/k8s/status
  let prefs = {};
  let kc = '';
  let ctx = '';
  let ns = 'default';
  let contexts = [];
  let configError = null;
  let namespaces = [];
  let kinds = [];
  const customs = [];
  let kind = 'pods';
  let tab = localStorage.getItem('neximus.k8sTab') || 'cluster';
  let list = null; // the answer of /api/k8s/list
  let listError = null;
  let loading = false;
  let query = '';
  let sortCol = null;
  let sortDesc = false;
  let sel = null; // { namespace, name }
  let detail = null; // 'describe' | 'events' | 'data' | 'secret' | 'reveal' | 'rstatus' | 'rhistory'
  let shown = false;
  let autoTimer = 0;
  let yOrigin = null; // { resource, kind, name, namespace }
  let yEditor = null;
  let logWs = null;
  let logPod = null; // { name, namespace, containers }
  let logLines = [];
  let logEnded = '';
  let shells = [];
  let activeShell = null;
  let term = null;
  let forwards = [];
  let fwdTargets = [];
  let fwdTimer = 0;
  let releases = [];
  let hSel = null;
  let hError = null;

  const scope = () => ({ kc, ctx, ns });
  const qs = (extra = {}) => new URLSearchParams({ ...scope(), ...extra }).toString();
  const res = () => customs.find((c) => c.resource === kind) ?? kinds.find((k) => k.resource === kind) ?? { resource: kind, kind, label: kind, namespaced: true };
  const savePrefs = (p) => {
    Object.assign(prefs, p);
    api('PUT', '/api/k8s/prefs', p).catch(() => {});
  };

  // ---------- bulk actions (web/js/bulk.js; POST /api/k8s/bulk runs each object as its own button does) ----------

  const idOf = (r) => (r.namespace ? `${r.namespace}/${r.name}` : r.name);
  const rowOf = (id) => list?.rows.find((r) => idOf(r) === id);
  const hasBulk = (r) => r !== 'events';
  const RESTARTABLE = ['deployments', 'statefulsets', 'daemonsets'];
  const SCALABLE = ['deployments', 'statefulsets', 'replicasets'];
  const PROTECTED_NS = ['default', 'kube-system', 'kube-public', 'kube-node-lease'];
  let replicas = null; // what the last "Scale…" asked for (null: not asked since the last run)
  const viaBulk = (action, extra = () => ({})) => ({
    chunk: 2,
    runMany: (ids) => {
      const r = res();
      return api('POST', '/api/k8s/bulk', { ...scope(), resource: r.resource, kind: r.kind, namespaced: r.namespaced, action, ids, ...extra() }).then((x) => x.results);
    },
  });
  /** The bulk actions of the kind shown (src/k8s/bulk.rs has the same). */
  function bulkActions(r) {
    const a = [];
    if (!hasBulk(r)) return a;
    if (RESTARTABLE.includes(r))
      a.push({
        name: 'restart', label: 'Restart', verb: 'Restarting', subtitle: 'kubectl rollout restart: the pods of each are replaced one after the other.',
        applies: (id) => (!rowOf(id) ? 'gone' : rowOf(id).extra.paused ? 'its rollout is paused' : true),
        ...viaBulk('restart'),
      });
    if (SCALABLE.includes(r))
      a.push({
        name: 'scale', label: 'Scale', verb: 'Scaling',
        before: async (ids) => {
          const now = ids.map((i) => rowOf(i)?.extra.replicas ?? 1);
          const cur = now.length && now.every((n) => n === now[0]) ? now[0] : 1;
          const v = await prompt(`Scale ${ids.length} ${res().label.toLowerCase()}`, 'Number of replicas for each (0 stops every pod)', String(cur));
          if (v === null) return false;
          if (!/^\d+$/.test(v.trim())) throw new Error('The number of replicas must be a whole number, 0 or more.');
          replicas = Number(v.trim());
          return true;
        },
        applies: (id) => {
          const row = rowOf(id);
          if (!row) return 'gone';
          if (replicas !== null && (row.extra.replicas ?? 1) === replicas) return `already at ${replicas} replicas`;
          if (r === 'replicasets' && row.extra.owner) return `owned by ${row.extra.owner}: scale that instead`;
          return true;
        },
        detail: (id) => `${rowOf(id)?.extra.replicas ?? 1} → ${replicas} replicas`,
        notes: (ids) => (ids.length && replicas === 0 ? ['Scaled to 0: every pod of them stops.'] : []),
        ...viaBulk('scale', () => ({ replicas })),
      });
    const notes = {
      namespaces: 'Everything in these namespaces is deleted with them.',
      persistentvolumeclaims: 'Their data may be deleted too (reclaim policy Delete).',
      persistentvolumes: 'Their data may be deleted too (reclaim policy Delete).',
      nodes: 'Deleting a node only removes it from the cluster; its pods are scheduled elsewhere.',
      customresourcedefinitions: 'Every object of these kinds is deleted with them.',
    }[r];
    a.push({
      name: 'delete', label: 'Delete', verb: 'Deleting', danger: true, subtitle: 'kubectl delete: deleted objects cannot be brought back.',
      applies: (id) => {
        const row = rowOf(id);
        if (!row) return 'gone';
        if (r === 'namespaces' && PROTECTED_NS.includes(row.name)) return 'a system namespace: Kubernetes refuses to delete it';
        if (row.extra.deleting) return 'already being deleted';
        return true;
      },
      warn: (id) => (['pods', 'replicasets', 'jobs'].includes(r) && rowOf(id)?.extra.owner ? `owned by ${rowOf(id).extra.owner}: a new one takes its place` : null),
      notes: () => (notes ? [notes] : []),
      ...viaBulk('delete'),
    });
    return a;
  }
  const kBulk = createBulk({
    one: 'object',
    many: 'objects',
    redraw: () => renderCluster(),
    done: () => {
      replicas = null;
      refreshList();
    },
  });

  // ---------- tools, kubeconfig, contexts, namespaces ----------

  async function loadStatus() {
    const first = !status;
    status = await api('GET', '/api/k8s/status');
    kinds = status.kinds;
    // the remembered choices, the first time (later the page's own choices count: the saves may still be on the way)
    if (first) {
      prefs = status.prefs || {};
      kc = prefs.kubeconfig || '';
      if (kinds.some((k) => k.resource === prefs.kind)) kind = prefs.kind;
      $('auto').checked = prefs.auto !== false;
    }
    if (!status.configs.some((c) => c.id === kc)) kc = '';
    renderMissing();
  }

  function renderMissing() {
    const card = (text, cmd, btn = '') => `<div class="k8s-missing"><p>${esc(text)}</p>${cmd ? `<code>${esc(cmd)}</code>` : ''}${btn}</div>`;
    const cards = [];
    if (!status.kubectl) cards.push(card('kubectl is not installed on the Neximus server: the Kubernetes page runs it for everything (lists, logs, shells, YAML, port-forwards).', status.kubectlHint, '<button class="btn small" data-act="reload">Check again</button>'));
    else if (!kc && !status.defaultExists) cards.push(card(`No kubeconfig at ${status.defaultKubeconfig} on the server. Add a kubeconfig file${status.configs.length ? ' or pick one you added' : ''}, or set $KUBECONFIG before starting Neximus.`, '', '<button class="btn small primary" data-act="kc-add">Add a kubeconfig file…</button>'));
    $('missing').innerHTML = cards.join('');
    $('hmissing').innerHTML = status.helm ? '' : card('helm is not installed on the Neximus server: the Helm tab needs it for releases, charts and repositories.', status.helmHint);
  }

  function renderBar() {
    $('kc').innerHTML = [`<option value="">Default (${esc(status?.defaultKubeconfig ?? '')})</option>`, ...(status?.configs ?? []).map((c) => `<option value="${esc(c.id)}" ${c.id === kc ? 'selected' : ''}>${esc(c.name)}</option>`)].join('');
    root.querySelector('[data-act=kc-del]').hidden = !kc;
    $('ctx').innerHTML = contexts.length ? contexts.map((c) => `<option ${c.name === ctx ? 'selected' : ''}>${esc(c.name)}</option>`).join('') : '<option value="">(no context)</option>';
    const nsList = [...namespaces];
    if (ns && !nsList.includes(ns)) {
      nsList.push(ns);
      nsList.sort();
    }
    $('ns').innerHTML = `<option value="" ${ns ? '' : 'selected'}>All namespaces</option>${nsList.map((n) => `<option ${n === ns ? 'selected' : ''}>${esc(n)}</option>`).join('')}`;
    const st = $('status');
    const cluster = contexts.find((c) => c.name === ctx)?.cluster ?? '';
    const [text, tone] = configError ? ['no kubeconfig context', 'bad'] : listError ? ['cluster error', 'bad'] : list ? [cluster, 'good'] : [loading ? 'loading…' : '', 'muted'];
    st.textContent = text;
    st.dataset.tone = tone;
    $('dot').style.setProperty('--c', tone === 'good' ? 'var(--good)' : tone === 'bad' ? 'var(--bad)' : 'var(--muted)');
  }

  async function reloadAll() {
    try {
      await loadStatus();
    } catch (e) {
      toast(e.message, 'error');
      return;
    }
    if (!status.kubectl) {
      configError = 'kubectl is not installed.';
      renderBar();
      showError(`kubectl is not installed. Install it with: ${status.kubectlHint}`);
      return;
    }
    try {
      const r = await api('GET', `/api/k8s/contexts?${new URLSearchParams({ kc })}`);
      contexts = r.contexts;
      configError = r.error;
      const remembered = prefs[`context:${kc}`];
      const pick = [ctx, remembered, r.current].find((c) => c && contexts.some((x) => x.name === c));
      ctx = pick ?? contexts[0]?.name ?? '';
      // never picked: the context's own namespace
      ns = prefs.namespace ?? (contexts.find((c) => c.name === ctx)?.namespace || 'default');
    } catch (e) {
      contexts = [];
      ctx = '';
      configError = e.message;
    }
    renderBar();
    if (configError) return showError(configError);
    listError = null;
    api('GET', `/api/k8s/namespaces?${qs()}`)
      .then((r) => {
        namespaces = r.namespaces;
        renderBar();
      })
      .catch(() => {}); // a namespace list that is not allowed (RBAC) keeps the one picked
    refreshTab();
  }

  function showError(e) {
    listError = e;
    list = null;
    renderCluster();
  }

  function refreshTab() {
    if (tab === 'cluster') refreshList();
    else if (tab === 'pf') loadTargets();
    else if (tab === 'metrics') loadMetrics();
    else if (tab === 'helm') refreshHelm();
  }

  // ---------- the cluster browser ----------

  function renderKinds() {
    const all = [...kinds, ...customs.map((c) => ({ ...c, group: 'Custom' }))];
    let group = '';
    $('kinds').innerHTML = all
      .map((k) => {
        const head = k.group !== group ? `<div class="k8s-group">${esc((group = k.group))}</div>` : '';
        return `${head}<button class="k8s-kind ${k.resource === kind ? 'active' : ''}" data-kind="${esc(k.resource)}">${k.group === 'Custom' ? '◆ ' : ''}${esc(k.label)}</button>`;
      })
      .join('');
    $('kindpick').innerHTML = all.map((k) => `<option value="${esc(k.resource)}" ${k.resource === kind ? 'selected' : ''}>${esc(k.label)} (${esc(k.group)})</option>`).join('');
    $('kindtitle').textContent = res().label;
  }

  function chooseKind(r) {
    kind = r;
    kBulk.update([], []);
    if (!customs.some((c) => c.resource === r)) savePrefs({ kind: r });
    sel = null;
    detail = null;
    list = null;
    sortCol = null;
    renderCluster();
    refreshList();
  }

  async function refreshList() {
    if (!status?.kubectl || configError) return;
    loading = true;
    renderBar();
    const r = res();
    const extra = { resource: r.resource };
    if (customs.some((c) => c.resource === r.resource)) Object.assign(extra, { kind: r.kind, namespaced: r.namespaced ? '1' : '0' });
    const want = `${kc}|${ctx}|${ns}|${r.resource}`;
    try {
      const next = await api('GET', `/api/k8s/list?${qs(extra)}`);
      if (want !== `${kc}|${ctx}|${ns}|${res().resource}`) return;
      list = next;
      listError = null;
    } catch (e) {
      if (want !== `${kc}|${ctx}|${ns}|${res().resource}`) return;
      list = null;
      listError = e.message;
    } finally {
      loading = false;
    }
    renderBar();
    renderCluster();
  }

  // numbers with units sort by value (2m before 10m, 512Mi before 2Gi), the rest as text
  const sortKey = (cell) => {
    const t = String(cell ?? '').trim();
    const n = parseFloat(t);
    if (!Number.isNaN(n) && /^[\d.]/.test(t)) {
      const unit = t.match(/^[\d.]+\s*([a-zA-Z]*)/)?.[1]?.toLowerCase() ?? '';
      const mult = { s: 1, m: 60, h: 3600, d: 86400, y: 31536000, ki: 1024, mi: 1048576, gi: 1073741824, ti: 1099511627776 }[unit] ?? 1;
      return [0, n * mult, t];
    }
    return [1, 0, t.toLowerCase()];
  };

  function shownRows() {
    if (!list) return [];
    const terms = query.toLowerCase().split(/\s+/).filter(Boolean);
    let rows = list.rows.filter((r) => terms.every((t) => r.cells.join(' ').toLowerCase().includes(t)));
    if (sortCol !== null) {
      rows = [...rows].sort((a, b) => {
        const [x, y] = [sortKey(a.cells[sortCol]), sortKey(b.cells[sortCol])];
        const c = x[0] - y[0] || x[1] - y[1] || (x[2] < y[2] ? -1 : x[2] > y[2] ? 1 : 0);
        return sortDesc ? -c : c;
      });
    }
    return rows;
  }

  function renderCluster() {
    renderKinds();
    const table = $('table');
    $('error').hidden = !listError && !list?.metricsError;
    $('error').textContent = listError || (list?.metricsError ? `kubectl top: ${list.metricsError}` : '');
    root.querySelector('[data-count=cluster]').textContent = list ? list.rows.length : '';
    if (!list) {
      kBulk.update([], []);
      $('bulk').innerHTML = '';
      table.innerHTML = `<tbody><tr><td class="dempty">${listError ? 'No list (see above).' : 'Loading…'}</td></tr></tbody>`;
      $('count').textContent = loading ? 'loading…' : '';
      renderSelection();
      return;
    }
    const rows = shownRows();
    $('count').textContent = `${rows.length}${rows.length !== list.rows.length ? ` of ${list.rows.length}` : ''}`;
    // a phone shows the name, the status (or the first other column) and the age
    const narrow = matchMedia('(max-width: 640px)').matches;
    const cols = list.columns.map((c, i) => ({ ...c, i }));
    const stCol = cols.find((c) => c.title === 'Status') ?? cols.find((c) => c.i > 0 && c.title !== 'Namespace');
    const age = cols.find((c) => c.title === 'Age' || c.title === 'Last seen');
    const vis = narrow ? cols.filter((c) => c.i === 0 || c === stCol || c === age) : cols;
    const tone = (r, i) => r.tones.find((t) => t[0] === i)?.[1];
    // the bulk selection: the actions of this kind, a check column, the bar above the table
    const bulk = hasBulk(res().resource);
    kBulk.actions.splice(0, kBulk.actions.length, ...bulkActions(res().resource));
    Object.assign(kBulk, { one: res().kind.toLowerCase(), many: res().label.toLowerCase() });
    kBulk.update(bulk ? list.rows.map((r) => ({ id: idOf(r), label: idOf(r) })) : [], bulk ? rows.map(idOf) : []);
    $('bulk').innerHTML = kBulk.barHtml();
    table.innerHTML = `<thead><tr>${bulk ? '<th class="bulk-cell"></th>' : ''}${vis.map((c) => `<th data-col="${c.i}" class="${c.right ? 'num' : ''}">${esc(c.title)}${sortCol === c.i ? (sortDesc ? ' ▼' : ' ▲') : ''}</th>`).join('')}</tr></thead><tbody>${
      rows.length
        ? rows
            .map((r) => {
              const on = sel && sel.name === r.name && sel.namespace === r.namespace;
              const id = idOf(r);
              return `<tr data-name="${esc(r.name)}" data-ns="${esc(r.namespace)}" ${bulk ? `data-bulk-row="${esc(id)}"` : ''} class="${on ? 'selected' : ''} ${bulk ? kBulk.rowClass(id) : ''}">${bulk ? `<td class="bulk-cell">${kBulk.checkHtml(id)}</td>` : ''}${vis.map((c) => `<td class="${c.right ? 'num' : ''} ${tone(r, c.i) ? `tone-${tone(r, c.i)}` : ''}" title="${esc(r.cells[c.i])}">${esc(r.cells[c.i])}</td>`).join('')}</tr>`;
            })
            .join('')
        : `<tr><td class="dempty" colspan="${vis.length + (bulk ? 1 : 0)}">${list.rows.length ? 'Nothing matches the filter.' : `No ${esc(res().label)} here.`}</td></tr>`
    }</tbody>`;
    renderSelection();
  }

  const selRow = () => (sel && list ? list.rows.find((r) => r.name === sel.name && r.namespace === sel.namespace) : null);

  function actionsOf(r) {
    const a = [];
    const b = (label, act, title = '', cls = '') => a.push(`<button class="btn small ${cls}" data-k="${act}" title="${esc(title)}">${label}</button>`);
    if (r !== 'events') {
      b('Describe', 'describe', 'kubectl describe');
      b('Events', 'events', 'The events of this object');
    }
    if (r === 'pods') {
      b('Logs', 'logs', 'Logs of a container (follow, previous, search)');
      b('Shell', 'shell', 'A shell in a container, in the Terminal tab');
      b('Port-forward…', 'forward', 'Forward a local port of the server to this pod');
    } else if (r === 'deployments' || r === 'statefulsets') {
      b('Scale…', 'scale', 'Number of replicas');
      b('Restart', 'restart', 'kubectl rollout restart');
      b('Rollout status', 'rstatus');
      b('History', 'rhistory', 'kubectl rollout history');
      b('Undo…', 'undo', 'kubectl rollout undo');
    } else if (r === 'daemonsets') {
      b('Restart', 'restart', 'kubectl rollout restart');
      b('Rollout status', 'rstatus');
      b('History', 'rhistory');
      b('Undo…', 'undo');
    } else if (r === 'replicasets') b('Scale…', 'scale');
    else if (r === 'services') b('Port-forward…', 'forward', 'Forward a local port of the server to this service');
    else if (r === 'secrets') {
      b('Data', 'data', 'The keys, values hidden');
      b(detail === 'reveal' ? 'Hide values' : 'Reveal values', 'reveal', 'Decoded from base64');
    } else if (r === 'configmaps' || r === 'events') b('Data', 'data');
    else if (r === 'customresourcedefinitions') b('Browse objects', 'browse', 'The objects of this kind');
    else if (r === 'namespaces') b('Use this namespace', 'usens');
    if (r !== 'events') {
      b('YAML', 'yaml', 'View and edit as YAML');
      b('Delete…', 'delete', '', 'danger');
    }
    return a.join('');
  }

  function renderSelection() {
    const row = selRow();
    $('selhint').hidden = !!row;
    $('actions').innerHTML = row ? `<b class="k8s-selname">${esc(row.namespace ? `${row.namespace}/` : '')}${esc(row.name)}</b>${actionsOf(res().resource)}` : '';
    if (!row) {
      $('detail').hidden = true;
      detail = null;
    }
  }

  async function showDetail(what) {
    const row = selRow();
    if (!row) return;
    detail = what;
    renderSelection();
    const pre = $('detail');
    pre.hidden = false;
    const r = res();
    if ((r.resource === 'configmaps' && what === 'data') || r.resource === 'events') {
      pre.textContent = row.extra.text;
      return;
    }
    pre.textContent = 'loading…';
    try {
      const out = await api('POST', '/api/k8s/detail', { ...scope(), resource: r.resource, kind: r.kind, namespaced: r.namespaced, name: row.name, namespace: row.namespace, what: what === 'reveal' ? 'secret' : what, reveal: what === 'reveal' });
      if (detail === what) pre.textContent = out.text || '(empty)';
    } catch (e) {
      if (detail === what) pre.textContent = e.message;
    }
  }

  async function change(act, extra, working) {
    const row = selRow();
    const r = res();
    const btn = root.querySelector(`[data-k="${act}"]`);
    if (btn) {
      btn.disabled = true;
      btn.innerHTML = `<span class="nxi-spin"></span> ${esc(working)}`;
    }
    try {
      const out = await api('POST', '/api/k8s/change', { ...scope(), resource: r.resource, kind: r.kind, namespaced: r.namespaced, name: row.name, namespace: row.namespace, act, ...extra });
      toast(out.message, 'ok');
      refreshList();
    } catch (e) {
      toast(e.message, 'error');
      renderSelection();
    }
  }

  async function act(a) {
    const row = selRow();
    if (!row) return;
    const r = res();
    const what = row.namespace ? `${r.kind} ${row.name} in ${row.namespace}` : `${r.kind} ${row.name}`;
    if (['describe', 'events', 'rstatus', 'rhistory'].includes(a)) return showDetail(a);
    if (a === 'data') return showDetail(r.resource === 'secrets' ? 'secret' : 'data');
    if (a === 'reveal') return showDetail(detail === 'reveal' ? 'secret' : 'reveal');
    if (a === 'logs') return openLogs(row);
    if (a === 'shell') return openShell(row);
    if (a === 'forward') return askForward(r, row);
    if (a === 'yaml') return loadYaml({ resource: r.resource, kind: r.kind, name: row.name, namespace: row.namespace });
    if (a === 'browse') {
      const c = row.extra.crd;
      if (!c?.resource || c.resource.startsWith('.')) return;
      if (!customs.some((x) => x.resource === c.resource)) customs.push({ resource: c.resource, kind: c.kind, label: c.kind, namespaced: c.namespaced });
      return chooseKind(c.resource);
    }
    if (a === 'usens') {
      setNamespace(row.name);
      return chooseKind('pods');
    }
    if (a === 'delete') {
      const extra = { namespaces: '\n\nEverything in this namespace is deleted with it.', persistentvolumeclaims: '\n\nIts data may be deleted too (reclaim policy Delete).', persistentvolumes: '\n\nIts data may be deleted too (reclaim policy Delete).', pods: '\n\nA pod of a Deployment, StatefulSet or Job is replaced by a new one.' }[r.resource] ?? '';
      if (await confirmDo(`Delete ${r.kind}`, `Delete ${what}?${extra}`, 'Delete')) change('delete', {}, 'Deleting…');
      return;
    }
    if (a === 'scale') {
      const v = await prompt(`Scale ${r.kind} ${row.name}`, 'Number of replicas (0 stops every pod)', String(row.extra.replicas ?? 1));
      if (v === null) return;
      if (!/^\d+$/.test(v)) return toast('The number of replicas must be a whole number, 0 or more.', 'error');
      if (v === '0' && !(await confirmDo('Scale to 0', `Scale ${r.kind} ${row.name} to 0 replicas? Every pod of it stops.`, 'Scale to 0'))) return;
      return change('scale', { replicas: Number(v) }, 'Scaling…');
    }
    if (a === 'restart') {
      if (await confirmDo('Rollout restart', `Restart every pod of ${r.kind} ${row.name}, one after the other (kubectl rollout restart)?`, 'Restart', false)) change('restart', {}, 'Restarting…');
      return;
    }
    if (a === 'undo') {
      const v = await prompt(`Undo the rollout of ${row.name}`, 'Revision to go back to (empty: the previous one)', '', 'History lists them.');
      if (v === null) return;
      if (v && !/^\d+$/.test(v)) return toast('A revision is a number.', 'error');
      const to = v ? `revision ${v}` : 'the previous revision';
      if (await confirmDo('Rollout undo', `Roll ${r.kind} ${row.name} back to ${to}?`, 'Roll back')) change('undo', { revision: Number(v) || 0 }, 'Rolling back…');
    }
  }

  function setNamespace(n) {
    if (n === ns) return;
    ns = n;
    savePrefs({ namespace: n });
    renderBar();
    list = null;
    sel = null;
    fwdTargets = [];
    refreshTab();
  }

  // ---------- YAML ----------

  function ensureEditor() {
    if (!yEditor) {
      if (!$('yeditor').value) $('yeditor').value = NEW_MANIFEST;
      yEditor = upgradeTextarea($('yeditor'), { language: 'yaml', lineNumbers: true });
    }
    return yEditor;
  }

  function yOut(title, text) {
    $('youttitle').textContent = title;
    $('yout').textContent = text;
  }

  async function loadYaml(o) {
    yOrigin = o;
    setTab('yaml');
    await ensureEditor();
    const title = o.namespace ? `${o.kind} ${o.namespace}/${o.name}` : `${o.kind} ${o.name}`;
    $('ytitle').textContent = `${title} (loading…)`;
    try {
      const r = await api('GET', `/api/k8s/yaml?${new URLSearchParams({ kc, ctx, resource: o.resource, name: o.name, namespace: o.namespace })}`);
      $('yeditor').value = r.yaml;
      yOut('Output', 'Edit the YAML, then Diff to see what changes, Dry run to let the API server check it, Apply to save it.');
    } catch (e) {
      yOut('Error', e.message);
    }
    $('ytitle').textContent = title;
  }

  async function yamlRun(mode, fromDisk) {
    const body = { ...scope(), mode };
    if (fromDisk) Object.assign(body, { path: $('ypath').value, kustomize: $('ykust').checked, recursive: $('yrec').checked });
    else body.yaml = $('yeditor').value;
    const what = fromDisk ? $('ypath').value || 'the path' : 'the editor';
    if (mode === 'apply' && !(await confirmDo('Apply', `Apply ${what} to the cluster of context ${ctx}?`, 'Apply', false))) return;
    yOut(mode === 'diff' ? 'Diff' : mode === 'dry' ? 'Dry run' : 'Apply', 'running…');
    try {
      const r = await api('POST', '/api/k8s/apply', body);
      yOut(r.title, r.text);
      if (r.ok && mode === 'apply') {
        toast('Applied', 'ok');
        list = null;
      }
    } catch (e) {
      yOut('Failed', e.message);
    }
  }

  // ---------- logs ----------

  function openLogs(row) {
    logPod = { name: row.name, namespace: row.namespace, containers: row.extra.containers ?? [] };
    $('ltitle').textContent = `${row.namespace ? `${row.namespace}/` : ''}${row.name}`;
    $('lcontainer').innerHTML = logPod.containers.map((c) => `<option>${esc(c)}</option>`).join('');
    $('lcontainer').hidden = logPod.containers.length < 2;
    setTab('logs');
    startLogs();
  }

  function stopLogs() {
    if (logWs) {
      logWs.onclose = null;
      logWs.close();
      logWs = null;
    }
  }

  function startLogs() {
    if (!logPod) return toast('Pick a pod first: Logs on a pod in the Cluster tab.', 'error');
    stopLogs();
    logLines = [];
    logEnded = '';
    const p = new URLSearchParams({ kc, ctx, pod: logPod.name, namespace: logPod.namespace, container: $('lcontainer').value || '', follow: $('lfollow').checked ? '1' : '0', previous: $('lprev').checked ? '1' : '0', timestamps: $('lts').checked ? '1' : '0', tail: $('ltail').value.trim() });
    const ws = new WebSocket(wsUrl(`/ws/k8s/logs?${p}`));
    logWs = ws;
    ws.onmessage = (ev) => {
      const m = JSON.parse(ev.data);
      if (m.t === 'lines') {
        logLines.push(...m.d);
        if (logLines.length > 10000) logLines.splice(0, logLines.length - 10000);
      } else if (m.t === 'end') logEnded = m.d;
      renderLogs();
    };
    ws.onclose = () => {
      if (logWs !== ws) return;
      logWs = null;
      if (!logEnded) logEnded = 'ended';
      renderLogs();
    };
    renderLogs();
  }

  function renderLogs() {
    const pre = $('ltext');
    const q = $('lsearch').value.toLowerCase();
    const lines = q ? logLines.filter((l) => l.toLowerCase().includes(q)) : logLines;
    const atEnd = pre.scrollTop + pre.clientHeight >= pre.scrollHeight - 30;
    pre.textContent = lines.join('\n');
    if (atEnd) pre.scrollTop = pre.scrollHeight;
    let s = q ? `${lines.length} of ${logLines.length} lines match` : `${logLines.length} lines`;
    if (logEnded) s += logEnded === 'ended' ? ' · ended' : ` · ${logEnded}`;
    else if (logWs && $('lfollow').checked) s += ' · following';
    $('lstatus').textContent = s;
  }

  // ---------- shells ----------

  async function openShell(row) {
    const info = row.extra;
    if (info.status !== 'Running' && !String(info.status).startsWith('Init')) return toast(`${row.name} is ${info.status}: a shell needs a running container.`, 'error');
    let container = info.containers?.[0] ?? '';
    let command = '';
    if ((info.containers?.length ?? 0) > 1) {
      const r = await dialog({
        title: `Shell in ${row.name}`,
        body: `<label class="field"><span>Container</span><select name="container">${info.containers.map((c) => `<option>${esc(c)}</option>`).join('')}</select></label><label class="field"><span>Command (empty: bash when the image has it, else sh)</span><input name="command" placeholder="e.g. /bin/ash" spellcheck="false" /></label>`,
        ok: 'Open shell',
      });
      if (!r) return;
      container = r.container;
      command = r.command;
    }
    try {
      const s = await api('POST', '/api/k8s/shells', { ...scope(), pod: row.name, namespace: row.namespace, container, command });
      activeShell = s.id;
      setTab('term');
    } catch (e) {
      toast(e.message, 'error');
    }
  }

  async function loadShells() {
    try {
      shells = (await api('GET', '/api/k8s/shells')).shells;
    } catch {
      shells = [];
    }
    if (!shells.some((s) => s.id === activeShell)) activeShell = shells[0]?.id ?? null;
    renderShells();
  }

  function renderShells() {
    root.querySelector('[data-count=term]').textContent = shells.length || '';
    $('shelltabs').innerHTML = shells.length
      ? shells.map((s) => `<span class="k8s-shelltab" data-shell="${esc(s.id)}"><button class="btn small ${s.id === activeShell ? 'primary' : ''}" data-sh="pick" title="${esc(s.command)}">${esc(s.title)}${s.live ? '' : ' (ended)'}</button><button class="btn small" data-sh="close" title="Close: ends the shell">&#10005;</button></span>`).join('') + '<button class="btn small" data-sh="copy" title="Copy the selection">Copy</button>'
      : '';
    $('shelltabs').hidden = !shells.length;
    if (tab !== 'term') return;
    const empty = $('term').querySelector('.k8s-empty');
    if (!activeShell) {
      term?.view.dispose();
      term = null;
      $('term').querySelector('.k8s-termhost')?.remove();
      empty.hidden = false;
      return;
    }
    if (term?.id === activeShell) return;
    term?.view.dispose();
    empty.hidden = true;
    $('term').querySelector('.k8s-termhost')?.remove();
    const host = document.createElement('div');
    host.className = 'k8s-termhost';
    $('term').append(host);
    term = { id: activeShell, view: mountTerminal(host, activeShell, { endpoint: '/ws/k8s/term', what: 'shell' }) };
    term.view.focus();
  }

  // ---------- port-forwards ----------

  async function loadTargets() {
    loadForwards();
    if (!status?.kubectl || configError) return;
    try {
      fwdTargets = (await api('GET', `/api/k8s/forward-targets?${qs()}`)).targets;
    } catch (e) {
      fwdTargets = [];
      toast(e.message, 'error');
    }
    $('pftarget').innerHTML = fwdTargets.length ? fwdTargets.map((t, i) => `<option value="${i}">${esc(t.label)}</option>`).join('') : '<option value="">(no service or running pod)</option>';
    $('pfremote').value = fwdTargets[0]?.ports[0] ?? '';
  }

  async function loadForwards() {
    try {
      forwards = (await api('GET', '/api/k8s/forwards')).forwards;
    } catch {
      forwards = [];
    }
    root.querySelector('[data-count=pf]').textContent = forwards.filter((f) => !f.ended).length || '';
    $('pflist').innerHTML = forwards.length
      ? forwards
          .map((f) => {
            const state = f.ended ? `<span class="bad">${esc(f.ended)}</span>` : f.ready ? '<span class="good">forwarding</span>' : '<span class="muted">starting…</span>';
            return `<div class="vm-row" data-fwd="${esc(f.id)}"><code>127.0.0.1:${f.local} → ${esc(f.target)}:${f.remote}</code><span class="muted">${esc(f.namespace)}</span>${state}<span class="vm-row-act"><button class="btn tiny ${f.ended ? '' : 'danger'}" data-p="stop">${f.ended ? 'Remove' : 'Stop'}</button></span></div>`;
          })
          .join('')
      : '<p class="muted k8s-note">No port-forward running.</p>';
    clearTimeout(fwdTimer);
    if (shown && tab === 'pf') fwdTimer = setTimeout(loadForwards, 2000);
  }

  async function startForward(target, namespace, remote, local) {
    try {
      const r = await api('POST', '/api/k8s/forwards', { ...scope(), ns: namespace, target, remote, local });
      toast(r.message, 'ok');
      setTab('pf');
    } catch (e) {
      toast(e.message, 'error');
    }
  }

  async function askForward(r, row) {
    const kindName = r.resource === 'services' ? 'service' : 'pod';
    const ports = row.extra.ports ?? [];
    const remote = ports[0];
    const localOf = (p) => (p >= 1024 ? p : 8000 + p);
    const v = await dialog({
      title: `Port-forward to ${kindName} ${row.name}`,
      body: `<p class="muted nxi-text">${ports.length ? `Its ports: ${ports.join(', ')}` : 'It declares no port: type the one its program listens on.'}</p>
        <div class="grid-2"><label class="field"><span>Port in the cluster</span><input name="remote" value="${remote ?? ''}" inputmode="numeric" /></label><label class="field"><span>Local port (on 127.0.0.1 of the server)</span><input name="local" value="${remote ? localOf(remote) : ''}" inputmode="numeric" /></label></div>`,
      ok: 'Start',
      validate: (x) => (/^\d+$/.test(x.remote) && /^\d+$/.test(x.local) ? null : 'Ports are numbers from 1 to 65535.'),
    });
    if (v) startForward(`${kindName}/${row.name}`, row.namespace, v.remote, v.local);
  }

  // ---------- metrics ----------

  async function loadMetrics() {
    if (!status?.kubectl || configError) return;
    $('mstatus').textContent = 'loading…';
    try {
      const m = await api('GET', `/api/k8s/metrics?${qs()}`);
      $('merror').hidden = !m.error;
      $('merror').textContent = m.error ?? '';
      const level = (p) => (p >= 90 ? 'high' : p >= 70 ? 'mid' : 'low');
      const bar = (label, frac, value, lvl) => `<div class="k8s-meter"><span class="ellipsis" title="${esc(label)}">${esc(label)}</span><span class="mbar"><span style="width:${Math.min(100, Math.max(0, frac * 100)).toFixed(1)}%" data-level="${lvl}"></span></span><code>${esc(value)}</code></div>`;
      const maxCpu = Math.max(1, ...m.pods.map((p) => p.cpuM));
      const maxMem = Math.max(1, ...m.pods.map((p) => p.memBytes));
      const podName = (p) => (ns ? p.name : `${p.namespace}/${p.name}`);
      $('mlist').innerHTML = `
        <section><h4>Nodes</h4>${m.nodes.length ? m.nodes.map((n) => `<div class="k8s-node"><b>${esc(n.name)}</b>${bar('CPU', n.cpuPct / 100, `${n.cpu} · ${n.cpuPct}%`, level(n.cpuPct))}${bar('Memory', n.memPct / 100, `${n.mem} · ${n.memPct}%`, level(n.memPct))}</div>`).join('') : '<p class="muted">No node metrics.</p>'}</section>
        <section><h4>Pods ${ns ? `in ${esc(ns)}` : '(all namespaces)'}: CPU</h4>${m.pods.slice(0, 30).map((p) => bar(podName(p), p.cpuM / maxCpu, p.cpu, 'low')).join('') || '<p class="muted">No pod metrics.</p>'}</section>
        <section><h4>Pods: memory</h4>${[...m.pods].sort((a, b) => b.memBytes - a.memBytes).slice(0, 30).map((p) => bar(podName(p), p.memBytes / maxMem, p.mem, 'low')).join('') || '<p class="muted">No pod metrics.</p>'}</section>`;
      $('mstatus').textContent = `${m.nodes.length} nodes · ${m.pods.length} pods`;
    } catch (e) {
      $('mstatus').textContent = '';
      $('merror').hidden = false;
      $('merror').textContent = e.message;
    }
  }

  // ---------- Helm ----------

  async function refreshHelm() {
    if (!status?.helm) return renderHelm();
    try {
      releases = (await api('GET', `/api/k8s/helm/releases?${qs({ all: $('hall').checked ? '1' : '0' })}`)).releases;
      hError = null;
    } catch (e) {
      releases = [];
      hError = e.message;
    }
    renderHelm();
  }

  function renderHelm() {
    const q = $('hsearch').value.toLowerCase();
    const rows = releases.filter((r) => !q || `${r.name} ${r.namespace} ${r.status} ${r.chart}`.toLowerCase().includes(q));
    $('herror').hidden = !hError;
    $('herror').textContent = hError ?? '';
    $('hcount').textContent = releases.length ? `${rows.length} release${rows.length === 1 ? '' : 's'}` : '';
    root.querySelector('[data-count=helm]').textContent = releases.length || '';
    const narrow = matchMedia('(max-width: 640px)').matches;
    const hide = narrow ? 'k8s-wide' : '';
    $('htable').innerHTML = `<thead><tr><th>Release</th><th class="${hide}">Namespace</th><th class="num ${hide}">Revision</th><th>Status</th><th>Chart</th><th class="${hide}">App version</th><th class="${hide}">Updated</th></tr></thead><tbody>${
      rows.length
        ? rows.map((r) => `<tr data-rel="${esc(r.name)}" data-ns="${esc(r.namespace)}" class="${hSel?.name === r.name && hSel?.namespace === r.namespace ? 'selected' : ''}"><td>${esc(r.name)}</td><td class="${hide}">${esc(r.namespace)}</td><td class="num ${hide}">${r.revision}</td><td class="tone-${r.tone}">${esc(r.status)}</td><td>${esc(r.chart)}</td><td class="${hide}">${esc(r.appVersion)}</td><td class="${hide}">${esc(r.updated)}</td></tr>`).join('')
        : `<tr><td class="dempty" colspan="7">${status?.helm ? 'No release here.' : 'helm is missing.'}</td></tr>`
    }</tbody>`;
    const on = releases.find((r) => r.name === hSel?.name && r.namespace === hSel?.namespace);
    $('hactions').hidden = !on;
    $('hsel').textContent = on ? `${on.name} · ${on.namespace} · revision ${on.revision}` : 'Select a release for its status, values and history.';
  }

  const hOut = (t) => {
    $('hout').hidden = false;
    $('hout').textContent = t;
  };

  function chartDialog(title, upgrade, f) {
    return dialog({
      title,
      wide: true,
      ok: upgrade ? 'Upgrade' : 'Install',
      body: `<label class="field"><span>Release name</span><input name="release" value="${esc(f.release)}" ${upgrade ? 'readonly' : ''} spellcheck="false" /></label>
        <label class="field"><span>Chart: repo/chart (see Repositories), a folder or .tgz of the server, or an oci:// URL</span><span class="vm-pickrow"><input name="chart" value="${esc(f.chart)}" spellcheck="false" /><button type="button" class="btn small" data-search>Search…</button></span></label>
        <select data-found hidden></select>
        <div class="grid-2"><label class="field"><span>Namespace</span><input name="namespace" value="${esc(f.namespace)}" ${upgrade ? 'readonly' : ''} /></label><label class="field"><span>Chart version (empty: the latest)</span><input name="version" /></label></div>
        ${upgrade ? '' : '<label class="check"><input type="checkbox" name="createNamespace" checked /> Create the namespace when it does not exist</label>'}
        <label class="field"><span>Values file of the server (optional)</span><input name="file" spellcheck="false" /></label>
        ${upgrade ? '<label class="check"><input type="checkbox" name="reuse" /> Reuse the release\'s values (--reuse-values), then apply the ones below</label>' : ''}
        <label class="field"><span>Values (YAML, applied after the file)</span><textarea name="values" rows="8" spellcheck="false">${esc(f.values)}</textarea></label>`,
      onOpen(form) {
        upgradeTextarea(form.values, { language: 'yaml' });
        const found = form.querySelector('[data-found]');
        form.querySelector('[data-search]').onclick = async () => {
          try {
            const r = await api('GET', `/api/k8s/helm/search?${qs({ q: form.chart.value })}`);
            if (!r.charts.length) return toast('No chart found in your repositories (add one with Repositories…, then update them).', 'error');
            found.innerHTML = r.charts.map((c) => `<option value="${esc(c.name)}">${esc(c.name)}  ${esc(c.version)} (app ${esc(c.appVersion)})</option>`).join('');
            found.hidden = false;
            form.chart.value = r.charts[0].name;
          } catch (e) {
            toast(e.message, 'error');
          }
        };
        found.onchange = () => (form.chart.value = found.value);
      },
      validate: (v) => (!v.chart.trim() || !v.namespace.trim() ? 'Type the chart and the namespace.' : !upgrade && !/^[a-z0-9][a-z0-9.-]{0,52}$/.test(v.release) ? "The release name must be lowercase letters, digits, '-' or '.', at most 53 characters." : null),
    });
  }

  async function helmChange(body, what) {
    hOut(`${what}…`);
    try {
      const r = await api('POST', '/api/k8s/helm/change', { ...scope(), ...body });
      hOut(r.text);
      toast(r.ok ? `${what}: done` : `${what} failed`, r.ok ? 'ok' : 'error');
      if (r.ok) refreshHelm();
    } catch (e) {
      hOut(e.message);
      toast(`${what} failed`, 'error');
    }
  }

  async function helmAct(a) {
    if (a === 'refresh') return refreshHelm();
    if (a === 'repos') return repos();
    if (a === 'install') {
      if (!status?.helm) return toast(`helm is not installed. ${status?.helmHint ?? ''}`, 'error');
      const f = await chartDialog('Install a chart', false, { release: '', chart: '', namespace: ns || 'default', values: '# values to set, e.g.\n# replicaCount: 2\n' });
      if (f) helmChange({ act: 'install', ...f }, 'Install');
      return;
    }
    const r = releases.find((x) => x.name === hSel?.name && x.namespace === hSel?.namespace);
    if (!r) return;
    const base = { release: r.name, namespace: r.namespace };
    if (['status', 'values', 'allvalues', 'history'].includes(a)) {
      hOut('loading…');
      try {
        hOut((await api('GET', `/api/k8s/helm/show?${qs({ ...base, what: a })}`)).text);
      } catch (e) {
        hOut(e.message);
      }
    } else if (a === 'upgrade') {
      hOut("loading the release's values…");
      const cur = await api('GET', `/api/k8s/helm/show?${qs({ ...base, what: 'rawvalues' })}`).then((x) => x.text, () => '');
      hOut('');
      const f = await chartDialog(`Upgrade ${r.name}`, true, { release: r.name, chart: r.chartName, namespace: r.namespace, values: cur.trim() ? cur : '# values to set, e.g.\n# replicaCount: 2\n' });
      if (f) helmChange({ act: 'upgrade', ...f }, 'Upgrade');
    } else if (a === 'rollback') {
      hOut('loading the history…');
      let h;
      try {
        h = await api('GET', `/api/k8s/helm/show?${qs({ ...base, what: 'history' })}`);
      } catch (e) {
        return hOut(e.message);
      }
      hOut(h.text);
      const older = h.revisions.filter((x) => x.revision !== r.revision).reverse();
      if (!older.length) return toast('This release has no other revision to go back to.', 'error');
      const v = await dialog({
        title: `Roll back ${r.name}`,
        body: `<p class="muted nxi-text">Now at revision ${r.revision}. Pick the revision to go back to: helm makes a new revision with its chart and values.</p><label class="field"><span>Revision</span><select name="rev">${older.map((x) => `<option value="${x.revision}">${x.revision} · ${esc(x.chart)} · ${esc(x.updated)} · ${esc(x.status)}</option>`).join('')}</select></label>`,
        ok: 'Roll back',
        danger: true,
      });
      if (v) helmChange({ act: 'rollback', ...base, revision: Number(v.rev) }, 'Rollback');
    } else if (a === 'uninstall') {
      if (await confirmDo('Uninstall release', `Uninstall ${r.name} from ${r.namespace}? Every resource of the release is deleted (persistent volume claims may stay).`, 'Uninstall')) {
        hSel = null;
        helmChange({ act: 'uninstall', ...base }, 'Uninstall');
      }
    }
  }

  function repos() {
    if (!status?.helm) return toast(`helm is not installed. ${status?.helmHint ?? ''}`, 'error');
    const body = `<div class="vm-sec-head"><button type="button" class="btn small" data-rp="update" title="helm repo update: the latest chart lists">&#8635; Update all</button></div>
      <div class="k8s-repos" data-rp="list"><p class="muted">Loading…</p></div>
      <h4>Add a repository</h4><div class="grid-2"><label class="field"><span>Name</span><input data-rp="name" placeholder="e.g. bitnami" spellcheck="false" /></label><label class="field"><span>URL</span><input data-rp="url" placeholder="https://charts.bitnami.com/bitnami" spellcheck="false" /></label></div>
      <div class="vm-sec-head"><button type="button" class="btn small primary" data-rp="add">Add</button><span class="muted" data-rp="msg"></span></div>`;
    return dialog({
      title: 'Chart repositories',
      body,
      ok: '',
      wide: true,
      onOpen(form) {
        const q = (n) => form.querySelector(`[data-rp=${n}]`);
        const fill = async () => {
          const r = await api('GET', `/api/k8s/helm/repos?${qs()}`).catch(() => ({ repos: [] }));
          q('list').innerHTML = r.repos.length ? r.repos.map((x) => `<div class="vm-row" data-repo="${esc(x.name)}"><b>${esc(x.name)}</b><code class="ellipsis">${esc(x.url)}</code><span class="vm-row-act"><button type="button" class="btn tiny danger" data-rp="rm">Remove</button></span></div>`).join('') : '<p class="muted">No repository yet. Add one below (for example bitnami, https://charts.bitnami.com/bitnami).</p>';
        };
        const run = async (body2) => {
          q('msg').textContent = 'working…';
          try {
            q('msg').textContent = (await api('POST', '/api/k8s/helm/repos', { ...scope(), ...body2 })).text;
          } catch (e) {
            q('msg').textContent = e.message;
          }
          fill();
        };
        form.addEventListener('click', async (e) => {
          const b = e.target.closest('[data-rp]')?.dataset.rp;
          if (b === 'update') run({ act: 'update' });
          else if (b === 'add') {
            await run({ act: 'add', name: q('name').value.trim(), url: q('url').value.trim() });
            q('name').value = '';
            q('url').value = '';
          } else if (b === 'rm') {
            const name = e.target.closest('[data-repo]').dataset.repo;
            if (await confirmDo('Remove repository', `Remove the chart repository ${name}? Releases installed from it keep running.`, 'Remove')) run({ act: 'remove', name });
          }
        });
        fill();
      },
    });
  }

  // ---------- tabs ----------

  function setTab(t) {
    tab = t;
    localStorage.setItem('neximus.k8sTab', t);
    for (const b of root.querySelectorAll('.k8s-tabs .dtab')) b.classList.toggle('active', b.dataset.tab === t);
    for (const p of root.querySelectorAll('[data-pane]')) p.hidden = p.dataset.pane !== t;
    clearTimeout(fwdTimer);
    if (t === 'term') loadShells();
    else {
      term?.view.dispose();
      term = null;
      $('term').querySelector('.k8s-termhost')?.remove();
    }
    if (t === 'yaml') ensureEditor();
    if (!status) return;
    if (t === 'cluster' && !list && !loading) refreshList();
    if (t === 'pf') loadTargets();
    if (t === 'metrics') loadMetrics();
    if (t === 'helm') refreshHelm();
  }

  function autoRefresh() {
    clearTimeout(autoTimer);
    if (!shown) return;
    autoTimer = setTimeout(() => {
      if (shown && $('auto').checked && tab === 'cluster' && !document.hidden) refreshList();
      autoRefresh();
    }, AUTO_MS);
  }

  // ---------- events ----------

  root.addEventListener('click', async (e) => {
    const t = e.target;
    const a = t.closest('[data-act]')?.dataset.act;
    if (a === 'reload') return reloadAll();
    if (a === 'kc-add') {
      const r = await dialog({ title: 'Add a kubeconfig', body: '<label class="field"><span>The path of a kubeconfig file on the Neximus server</span><input name="path" placeholder="/home/you/.kube/other-cluster" spellcheck="false" /></label><label class="field"><span>A name for it (optional)</span><input name="name" /></label>', ok: 'Add', validate: (v) => (v.path.trim() ? null : 'Type the path.') });
      if (!r) return;
      try {
        const doc = await api('POST', '/api/k8s/kubeconfigs', r);
        kc = doc.id;
        ctx = '';
        savePrefs({ kubeconfig: doc.id });
        return reloadAll();
      } catch (er) {
        return toast(er.message, 'error');
      }
    }
    if (a === 'kc-del') {
      const id = kc;
      try {
        const r = await api('DELETE', `/api/k8s/kubeconfigs/${encodeURIComponent(id)}`);
        kc = '';
        ctx = '';
        savePrefs({ kubeconfig: '' });
        undoToast(`${r.removed.name} removed from the list (the file stays)`, async () => {
          await api('POST', '/api/k8s/kubeconfigs/restore', { doc: r.removed });
          kc = id;
          ctx = '';
          savePrefs({ kubeconfig: id });
          reloadAll();
        });
        return reloadAll();
      } catch (er) {
        return toast(er.message, 'error');
      }
    }
    const tb = t.closest('.k8s-tabs .dtab');
    if (tb) return setTab(tb.dataset.tab);
    const k = t.closest('[data-kind]');
    if (k) return chooseKind(k.dataset.kind);
    const th = t.closest('[data-r=table] th[data-col]');
    if (th) {
      const c = Number(th.dataset.col);
      sortDesc = sortCol === c ? !sortDesc : false;
      sortCol = c;
      return renderCluster();
    }
    const tr = t.closest('[data-r=table] tr[data-name]');
    // (a click that toggled the bulk selection, or on a row's checkbox, does not select the row for its details)
    if (tr && (e.defaultPrevented || t.closest('.bulk-check'))) return;
    if (tr) {
      sel = { name: tr.dataset.name, namespace: tr.dataset.ns };
      detail = null;
      return renderCluster();
    }
    const kb = t.closest('[data-k]');
    if (kb) return act(kb.dataset.k);
    const y = t.closest('[data-y]')?.dataset.y;
    if (y === 'new') {
      yOrigin = null;
      await ensureEditor();
      $('yeditor').value = NEW_MANIFEST;
      $('ytitle').textContent = 'New manifest';
      return yOut('Output', '');
    }
    if (y === 'reload') return yOrigin ? loadYaml(yOrigin) : toast('This manifest did not come from the cluster.', 'error');
    if (y) return yamlRun({ diff: 'diff', dry: 'dry', apply: 'apply', ddiff: 'diff', ddry: 'dry', dapply: 'apply' }[y], ['ddiff', 'ddry', 'dapply'].includes(y));
    const l = t.closest('[data-l]')?.dataset.l;
    if (l === 'load') return startLogs();
    if (l === 'stop') {
      stopLogs();
      logEnded = logEnded || 'stopped';
      return renderLogs();
    }
    if (l === 'clear') {
      logLines = [];
      return renderLogs();
    }
    if (l === 'copy') return navigator.clipboard?.writeText($('ltext').textContent).then(() => toast('Copied', 'ok'), () => toast('The browser did not allow copying.', 'error'));
    const sh = t.closest('[data-sh]')?.dataset.sh;
    if (sh === 'pick') {
      activeShell = t.closest('[data-shell]').dataset.shell;
      return renderShells();
    }
    if (sh === 'close') {
      const id = t.closest('[data-shell]').dataset.shell;
      if (term?.id === id) {
        term.view.dispose();
        term = null;
      }
      await api('DELETE', `/api/k8s/shells/${id}`).catch(() => {});
      return loadShells();
    }
    if (sh === 'copy') {
      const s = term?.view.selection();
      if (s) navigator.clipboard?.writeText(s).then(() => toast('Copied', 'ok'));
      return;
    }
    const p = t.closest('[data-p]')?.dataset.p;
    if (p === 'targets') return loadTargets();
    if (p === 'start') {
      const tg = fwdTargets[Number($('pftarget').value)];
      if (!tg) return toast('Pick a service or a pod first (the list loads with this tab; ↻ loads it again).', 'error');
      return startForward(`${tg.kind}/${tg.name}`, tg.namespace, $('pfremote').value.trim(), $('pflocal').value.trim() || null);
    }
    if (p === 'stop') {
      await api('DELETE', `/api/k8s/forwards/${t.closest('[data-fwd]').dataset.fwd}`).catch((er) => toast(er.message, 'error'));
      return loadForwards();
    }
    if (t.closest('[data-m=reload]')) return loadMetrics();
    const h = t.closest('[data-h]')?.dataset.h;
    if (h) return helmAct(h);
    const hr = t.closest('[data-r=htable] tr[data-rel]');
    if (hr) {
      hSel = { name: hr.dataset.rel, namespace: hr.dataset.ns };
      $('hout').hidden = true;
      return renderHelm();
    }
  });
  root.addEventListener('dblclick', (e) => {
    const tr = e.target.closest('[data-r=table] tr[data-name]');
    if (!tr || kBulk.selected().length || e.target.closest('.bulk-check')) return;
    sel = { name: tr.dataset.name, namespace: tr.dataset.ns };
    const r = res().resource;
    if (r === 'pods') act('logs');
    else if (r === 'customresourcedefinitions') act('browse');
    else if (r === 'namespaces') act('usens');
  });
  kBulk.attach($('tablewrap'), $('bulk'));
  $('kc').addEventListener('change', (e) => {
    kc = e.target.value;
    ctx = '';
    savePrefs({ kubeconfig: e.target.value });
    reloadAll();
  });
  $('ctx').addEventListener('change', (e) => {
    ctx = e.target.value;
    savePrefs({ [`context:${kc}`]: ctx });
    list = null;
    reloadAll();
  });
  $('ns').addEventListener('change', (e) => setNamespace(e.target.value));
  $('auto').addEventListener('change', (e) => savePrefs({ auto: e.target.checked }));
  $('kindpick').addEventListener('change', (e) => chooseKind(e.target.value));
  $('search').addEventListener('input', (e) => {
    query = e.target.value;
    renderCluster();
  });
  $('lsearch').addEventListener('input', renderLogs);
  $('hsearch').addEventListener('input', renderHelm);
  $('hall').addEventListener('change', refreshHelm);
  $('pftarget').addEventListener('change', (e) => ($('pfremote').value = fwdTargets[Number(e.target.value)]?.ports[0] ?? ''));

  let started = false;
  return {
    async show() {
      if (shown) return;
      shown = true;
      if (!started) {
        started = true;
        setTab(TABS.some((x) => x[0] === tab) ? tab : 'cluster');
        await reloadAll();
      } else {
        setTab(tab);
        if (tab === 'cluster') refreshList();
      }
      autoRefresh();
    },
    hide() {
      shown = false;
      clearTimeout(autoTimer);
      clearTimeout(fwdTimer);
      stopLogs();
    },
    focusSearch: () => (tab === 'helm' ? $('hsearch') : tab === 'logs' ? $('lsearch') : $('search')).focus(),
  };
}
