import { api } from './api.js';
import { ask, confirmHostKey } from './files.js';
import { askLocalSudo } from './sudo.js';
import { mountTerminal } from './terminal.js';
import { dockerSessionInfo, escapeHtml, fillDockerHead, formatBytes, toast } from './ui.js';
import { openFileEditor } from './editor/file-editor.js';
import { createBulk } from './bulk.js';

// The Docker and Podman menus: the engine on this machine or on a saved SSH server. Containers, images, volumes (with
// disk usage, backup, restore and clone), terminals (exec and logs) and a file manager inside a container or a volume. Both menus are made by createEngineMenu; the Podman view is a
// copy of the Docker view's markup with "podman-" ids, and the Run and editor dialogs are shared by the two.

const byId = (id) => document.getElementById(id);
const LOCAL = 'local';
const SECTIONS = ['containers', 'images', 'volumes', 'networks', 'terminal', 'files'];
const VOLUME_ROOT = '/volume'; // where the server mounts a browsed volume in its helper container
const KIND_COLORS = { local: '#60a5fa', bind: '#fbbf24', nfs: '#34d399', cifs: '#f472b6' };
const kindColor = (kind) => KIND_COLORS[kind] ?? '#a78bfa';

function recall(key) {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

function remember(key, value) {
  try {
    if (value == null) localStorage.removeItem(key);
    else localStorage.setItem(key, value);
  } catch {
    // storage unavailable
  }
}

// which menu opened the shared Run / editor dialog; the other menu's listeners ignore it
const dialogOwner = { run: null, editor: null, volume: null };

function createEngineMenu(cfg) {
  const { key, name: ENGINE, cli: CLI, color: LOCAL_COLOR } = cfg;
  const $ = (id) => byId(cfg.id(id));
  const root = byId(`view-${key}`);
  const stored = (what) => `neximus.${key}${what}`;

  let getMeta = () => ({});
  let servers = [];
  let docker = { hosts: {}, sessions: [], pulls: [] }; // the live state of this menu's engine
  let hostId = recall(stored('Host')) || LOCAL;
  let section = SECTIONS.includes(recall(stored('Section'))) ? recall(stored('Section')) : 'containers';
  let visible = false;
  let connecting = false;
  let triedLocal = false;
  let containers = [];
  let images = [];
  let volumes = [];
  let networks = [];
  let networkQuery = '';
  let volumeQuery = '';
  let volumeFilter = recall(stored('VolumeFilter')) || 'all';
  let flashVolume = null; // a volume to point at once (from a container's mounts)
  let restoreTarget = null;
  let usage = { host: null, at: 0, data: null, loading: false, error: null }; // `system df` of the current host
  let loaded = { host: null, revision: -1 };
  let loading = false;
  let loadAgain = false;
  let listError = null;
  let containerQuery = '';
  let containerFilter = recall(stored('Filter')) || 'all';
  let imageQuery = '';
  let activeSession = recall(stored('Session'));
  let pane = null; // { id, term }
  const pending = new Set();
  const pullStates = new Map(); // pull id -> last seen state, to announce finished pulls once

  // the file manager of one container
  // the file manager of one container, or of one volume (cid null, volume set; the server mounts it at VOLUME_ROOT)
  const fm = { cid: null, volume: null, root: '/', cwd: null, parent: null, entries: [], selected: new Set(), anchor: null, loading: false, error: null, token: 0, readOnly: false, partial: false, note: '' };

  // ---------- hosts ----------

  const sshServers = () => servers.filter((s) => (s.protocol ?? 'ssh') === 'ssh');
  const target = (s) => `${s.username ? `${s.username}@` : ''}${s.host}${s.port ? `:${s.port}` : ''}`;
  // texts that differ between Windows and Linux are functions of "is this machine Linux?"
  const linux = () => (getMeta().platform ?? 'windows') !== 'windows';
  const pick = (text) => (typeof text === 'function' ? text(linux()) : text);
  // DOCKER_HOST=ssh://... makes "This PC" another machine, reached over SSH
  const localSsh = () => {
    const value = cfg.metaLocal ? getMeta()[cfg.metaLocal] : '';
    return /^ssh:\/\//i.test(value ?? '') ? value : null;
  };
  const hostsList = () => [
    { id: LOCAL, name: linux() ? 'This machine' : 'This PC', color: LOCAL_COLOR, detail: localSsh() ?? pick(cfg.localDetail) },
    ...sshServers().map((s) => ({ id: s.id, name: s.name, color: s.color, detail: target(s) })),
  ];
  const hostOf = (id) => hostsList().find((h) => h.id === id) ?? { id, name: 'removed server', color: '#94a3b8', detail: '' };
  const status = (id = hostId) => docker.hosts[id] ?? { connected: false };
  const connected = () => Boolean(status().connected);
  const base = (id = hostId) => `/api/${key}/${encodeURIComponent(id)}`;
  const containerUrl = (cid) => `${base()}/containers/${encodeURIComponent(cid)}`;
  const findContainer = (cid) => containers.find((c) => c.id === cid);
  const findVolume = (name) => volumes.find((v) => v.name === name);
  const volumeUrl = (name) => `${base()}/volumes/${encodeURIComponent(name)}`;
  const shortId = (id) => String(id ?? '').replace(/^sha256:/, '').slice(0, 12);

  // ---------- bulk actions (web/js/bulk.js; the server's POST .../bulk runs each id as its single route does) ----------

  const live = (c) => ['running', 'paused', 'restarting'].includes(c?.state);
  const names = (list) => list.slice(0, 3).join(', ') + (list.length > 3 ? ` +${list.length - 3}` : '');
  /** runMany for an action of the bulk route: 2 ids per call, for the progress and Cancel (a stop can take 10 s). */
  const viaBulk = (action, options = () => ({})) => ({
    chunk: 2,
    runMany: (ids, o) => api('POST', `${base()}/bulk`, { action, ids, options: options(o) }).then((r) => r.results),
  });
  const afterRun = () => {
    refresh();
    loadUsage({ force: true });
  };
  const imageUsers = (id) => containers.filter((c) => c.imageId === id);
  const netUsers = (name) => containers.filter((c) => (c.networks ?? []).includes(name));
  const imageLabel = (i) => i.tags[0] ?? `${shortId(i.id)} (untagged)`;

  const cBulk = createBulk({
    one: 'container',
    many: 'containers',
    redraw: () => renderContainers(),
    done: afterRun,
    actions: [
      { name: 'start', label: 'Start', verb: 'Starting', applies: (id) => (!findContainer(id) ? 'gone' : findContainer(id).state === 'running' ? 'already running' : findContainer(id).state === 'paused' ? 'paused: use Unpause' : true), ...viaBulk('container.start') },
      { name: 'stop', label: 'Stop', verb: 'Stopping', applies: (id) => (live(findContainer(id)) ? true : 'not running'), ...viaBulk('container.stop') },
      { name: 'restart', label: 'Restart', verb: 'Restarting', applies: (id) => (!findContainer(id) ? 'gone' : findContainer(id).state === 'paused' ? 'paused: use Unpause' : true), ...viaBulk('container.restart') },
      {
        name: 'delete',
        label: 'Delete',
        verb: 'Deleting',
        danger: true,
        subtitle: 'Deleted containers cannot be brought back; their images and named volumes stay.',
        options: [
          { key: 'force', label: 'Force: stop running containers first (-f)', tip: 'Without it, running containers are skipped' },
          { key: 'volumes', label: 'Also delete their anonymous volumes (-v)', tip: 'Named volumes always stay' },
        ],
        applies: (id, o) => (!findContainer(id) ? 'gone' : live(findContainer(id)) && !o.force ? 'running: tick Force to stop and delete it' : true),
        warn: (id, o) => (live(findContainer(id)) && o.force ? 'running: it is stopped first' : null),
        detail: (id) => findContainer(id)?.image ?? null,
        notes: (ids) => {
          const projects = [...new Set(ids.map((id) => findContainer(id)?.project).filter(Boolean))];
          return projects.length ? [`Part of compose project${projects.length > 1 ? 's' : ''} ${projects.join(', ')}: compose up makes them again.`] : [];
        },
        ...viaBulk('container.delete', (o) => ({ force: Boolean(o.force), volumes: Boolean(o.volumes) })),
      },
    ],
  });

  const iBulk = createBulk({
    one: 'image',
    many: 'images',
    redraw: () => renderImages(),
    done: afterRun,
    actions: [
      {
        name: 'delete',
        label: 'Delete',
        verb: 'Deleting',
        danger: true,
        subtitle: 'Deleted images can be pulled again.',
        options: [{ key: 'force', label: 'Force: also images used by stopped containers or with several tags', tip: 'docker rmi -f' }],
        applies: (id) => {
          if (!images.some((i) => i.id === id)) return 'gone';
          const running = imageUsers(id).filter(live).map((c) => c.name);
          return running.length ? `used by running ${names(running)}` : true;
        },
        warn: (id, o) => {
          const w = [];
          const stopped = imageUsers(id).map((c) => c.name);
          const img = images.find((i) => i.id === id);
          if (stopped.length) w.push(`used by stopped ${names(stopped)}${o.force ? '' : ': needs Force'}`);
          if (img?.tags.length > 1) w.push(`${img.tags.length} tags (${names(img.tags)})${o.force ? '' : ': needs Force'}`);
          return w.join('; ') || null;
        },
        detail: (id) => formatBytes(images.find((i) => i.id === id)?.size ?? 0),
        ...viaBulk('image.delete', (o) => ({ force: Boolean(o.force) })),
      },
      {
        // "Delete unused": images no container uses (or only the untagged ones); unused, so forced
        name: 'delete-unused',
        label: 'Delete unused',
        verb: 'Deleting',
        danger: true,
        hidden: true,
        subtitle: 'Images no container uses (as docker image prune -a). They can be pulled again.',
        options: [{ key: 'dangling', label: 'Only dangling (untagged) images', tip: 'As docker image prune without -a' }],
        applies: (id, o) => {
          const img = images.find((i) => i.id === id);
          return Boolean(img) && !imageUsers(id).length && !(o.dangling && img.tags.length);
        },
        detail: (id) => formatBytes(images.find((i) => i.id === id)?.size ?? 0),
        ...viaBulk('image.delete', () => ({ force: true })),
      },
    ],
  });

  const vBulk = createBulk({
    one: 'volume',
    many: 'volumes',
    redraw: () => renderVolumes(),
    done: afterRun,
    actions: [
      {
        name: 'delete',
        label: 'Delete',
        verb: 'Deleting',
        danger: true,
        subtitle: 'The data in them is gone for good.',
        applies: (name) => {
          if (!findVolume(name)) return 'gone';
          const users = [...new Set((volumeUsers().get(name) ?? []).map((u) => u.c.name))];
          return users.length ? `in use by ${names(users)}: delete the container first` : true;
        },
        detail: (name) => {
          const s = usage.host === hostId ? usage.data?.volumeSizes?.[name]?.size : null;
          return s >= 0 && s != null ? formatBytes(s) : null;
        },
        ...viaBulk('volume.delete'),
      },
    ],
  });

  const nBulk = createBulk({
    one: 'network',
    many: 'networks',
    redraw: () => renderNetworks(),
    done: () => refresh(),
    actions: [
      {
        name: 'delete',
        label: 'Delete',
        verb: 'Deleting',
        danger: true,
        applies: (id) => {
          const n = networks.find((x) => x.id === id);
          if (!n) return 'gone';
          if (n.builtin) return 'built-in network: never deleted';
          const running = netUsers(n.name).filter(live).map((c) => c.name);
          return running.length ? `used by running ${names(running)}` : true;
        },
        warn: (id) => {
          const n = networks.find((x) => x.id === id);
          const stopped = n ? netUsers(n.name).map((c) => c.name) : [];
          return stopped.length ? `attached to stopped ${names(stopped)}: it will not start without it` : null;
        },
        detail: (id) => networks.find((x) => x.id === id)?.driver ?? null,
        ...viaBulk('network.delete'),
      },
    ],
  });

  // System prune: its "ids" are the kinds it frees, in the order they run (containers first)
  const PRUNE = [
    ['containers', 'Stopped containers'],
    ['images', 'Unused images'],
    ['volumes', 'Unused volumes'],
    ['networks', 'Unused networks'],
    ['build-cache', 'Build cache'],
  ];
  let pruneFreed = 0;
  const pBulk = createBulk({
    one: 'kind',
    many: 'kinds',
    redraw: () => {},
    done: (s) => {
      if (s.outcomes.some((o) => o.ok)) toast(`System prune freed ${formatBytes(pruneFreed)} in all`, 'ok');
      pruneFreed = 0;
      afterRun();
    },
    actions: [],
  });
  function pruneAction(d, cache) {
    const users = volumeUsers();
    const unusedImages = images.filter((i) => !imageUsers(i.id).length);
    const counts = {
      containers: containers.filter((c) => !live(c)).length,
      images: unusedImages.length,
      dangling: unusedImages.filter((i) => !i.tags.length).length,
      volumes: volumes.filter((v) => !users.has(v.name)).length,
      networks: networks.filter((n) => !n.builtin && !netUsers(n.name).length).length,
    };
    const kinds = PRUNE.filter(([k]) => k !== 'build-cache' || cache);
    return {
      name: 'prune',
      label: 'Prune',
      verb: 'Pruning',
      hidden: true,
      subtitle: 'Frees disk space. What is deleted cannot be brought back (images can be pulled again).',
      options: [...kinds.map(([k, label]) => ({ key: k, label, default: k !== 'volumes' })), { key: 'imagesAll', label: 'Images: every unused one, not only dangling (-a)' }],
      applies: (k, o) => Boolean(o[k]),
      detail: (k, o) => {
        if (k === 'containers') return `${counts.containers} · about ${formatBytes(d.containers?.reclaimable ?? 0)}`;
        if (k === 'images') return o.imagesAll ? `${counts.images} · about ${formatBytes(d.images?.reclaimable ?? 0)}` : `${counts.dangling} · about ${formatBytes(d.dangling ?? 0)}`;
        if (k === 'volumes') return `${counts.volumes} · about ${formatBytes(d.volumes?.reclaimable ?? 0)}`;
        if (k === 'networks') return `${counts.networks} to delete`;
        return `${formatBytes(d.buildCache?.reclaimable ?? 0)} reclaimable`;
      },
      warn: (k) => (k === 'volumes' ? 'the data in unused volumes is gone for good' : null),
      chunk: 1,
      runMany: (ids, o) =>
        api('POST', `${base()}/bulk`, { action: 'prune', ids, options: { imagesAll: Boolean(o.imagesAll) } }).then((r) =>
          r.results.map((x) => {
            if (!x.ok) return x;
            pruneFreed += x.result?.reclaimed ?? 0;
            const n = x.result?.deleted ?? 0;
            return { ...x, detail: x.id === 'networks' ? `${n} deleted` : `${n} deleted, ${formatBytes(x.result?.reclaimed ?? 0)} freed` };
          }),
        ),
    };
  }
  async function systemPrune() {
    if (!connected()) return toast(`Not connected to ${ENGINE}. Click Connect first.`, 'error');
    if (!(usage.host === hostId && usage.data && Date.now() - usage.at < 30000)) {
      toast('Measuring disk usage…');
      await loadUsage({ force: true });
    }
    const d = usage.host === hostId ? usage.data : null;
    if (!d) return toast(usage.error ? `Disk usage: ${usage.error}` : 'Could not measure the disk usage.', 'error');
    const a = pruneAction(d, d.hasBuildCache !== false);
    pBulk.actions.splice(0, pBulk.actions.length, a);
    const kinds = PRUNE.filter(([k]) => k !== 'build-cache' || d.hasBuildCache !== false);
    pBulk.update(kinds.map(([id, label]) => ({ id, label })), kinds.map(([id]) => id));
    pBulk.open('prune', kinds.map(([id]) => id));
  }

  const bulkOf = { containers: cBulk, images: iBulk, volumes: vBulk, networks: nBulk };
  /** "Delete unused" of a tab: stopped containers, images no container uses, unused volumes and networks. */
  function deleteUnused(tab) {
    const users = volumeUsers();
    const ids = {
      containers: () => containers.filter((c) => !live(c)).map((c) => c.id),
      images: () => images.filter((i) => !imageUsers(i.id).length).map((i) => i.id),
      volumes: () => volumes.filter((v) => !users.has(v.name)).map((v) => v.name),
      networks: () => networks.filter((n) => !n.builtin && !netUsers(n.name).length).map((n) => n.id),
    }[tab]();
    if (!ids.length) return toast({ containers: 'No stopped containers.', images: 'Every image is used by a container.', volumes: 'Every volume is used by a container.', networks: 'Every network is built in or in use.' }[tab]);
    bulkOf[tab].open(tab === 'images' ? 'delete-unused' : 'delete', ids);
  }
  /** "Delete all" of a tab, confirmed by typing the engine's command name. */
  function deleteAll(tab) {
    const ids = { containers: () => containers.map((c) => c.id), images: () => images.map((i) => i.id), volumes: () => volumes.map((v) => v.name), networks: () => networks.map((n) => n.id) }[tab]();
    if (!ids.length) return toast('Nothing to delete.');
    bulkOf[tab].open('delete', ids, { word: CLI });
  }

  function init({ meta }) {
    getMeta = meta;
    for (const tab of root.querySelectorAll('.dtab')) tab.classList.toggle('active', tab.dataset.section === section);
  }

  function setServers(list) {
    servers = list;
    if (!hostsList().some((h) => h.id === hostId)) selectHost(LOCAL);
    render();
  }

  function setState(state) {
    docker = state;
    const st = status();
    if (!st.connected && loaded.host === hostId) {
      containers = [];
      images = [];
      volumes = [];
      networks = [];
      usage = { host: null, at: 0, data: null, loading: false, error: null };
      loaded = { host: null, revision: -1 };
      fm.cwd = null;
      fm.entries = [];
    } else if (st.connected && visible && (loaded.host !== hostId || loaded.revision !== st.revision)) {
      refresh();
    }
    for (const p of docker.pulls) {
      const before = pullStates.get(p.id);
      pullStates.set(p.id, p.state);
      if (before === 'running' && p.state === 'done') toast(`Pulled ${p.image}`, 'ok');
      else if (before === 'running' && p.state === 'error') toast(`Could not pull ${p.image}: ${p.error}`, 'error');
    }
    render();
  }

  function show() {
    visible = true;
    if (!connected() && hostId === LOCAL && !localSsh() && !triedLocal && !status().connecting) {
      triedLocal = true;
      connect(undefined, { quiet: true });
    } else if (connected()) refresh();
    if (section === 'volumes') loadUsage();
    render();
    requestAnimationFrame(() => {
      pane?.term.fit();
      if (section === 'terminal') pane?.term.focus();
    });
  }

  function hide() {
    visible = false;
  }

  const setTheme = (theme) => pane?.term.setTheme(theme);

  function focusSearch() {
    const input = section === 'images' ? $('di-search') : section === 'volumes' ? $('dv-search') : section === 'networks' ? $('dn-search') : $('dc-search');
    if (!['images', 'volumes', 'networks'].includes(section)) setSection('containers');
    input.focus();
    input.select();
  }

  function selectHost(id) {
    if (id === hostId) return;
    hostId = id;
    remember(stored('Host'), id);
    containers = [];
    images = [];
    volumes = [];
    networks = [];
    usage = { host: null, at: 0, data: null, loading: false, error: null };
    loaded = { host: null, revision: -1 };
    listError = null;
    Object.assign(fm, { cid: null, volume: null, root: '/', cwd: null, parent: null, entries: [], error: null, readOnly: false, note: '' });
    fm.selected.clear();
    if (connected()) refresh();
    render();
  }

  async function connect(trustHostKey, { quiet = false } = {}) {
    const id = hostId;
    if (connecting) return;
    connecting = true;
    render();
    try {
      const res = await fetch(`${base(id)}/connect`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ trustHostKey }) });
      const data = await res.json().catch(() => null);
      if (res.status === 409 && data?.hostKey) {
        connecting = false;
        if (await confirmHostKey(servers.find((s) => s.id === id), data.hostKey)) return connect(data.hostKey.fingerprint);
        return;
      }
      // this machine's socket is closed to our user: the server goes through sudo and needs its password
      if (res.status === 403 && data?.needsSudo && !quiet) {
        connecting = false;
        if (await askLocalSudo(data.error)) return connect(trustHostKey);
        throw new Error(`${ENGINE} on this machine needs root: connect again and type the sudo password.`);
      }
      if (!res.ok) throw new Error(data?.error || `${res.status} ${res.statusText}`);
      docker.hosts[id] = data; // the live state follows
      if (!quiet) toast(`Connected to ${ENGINE} on ${hostOf(id).name}`, 'ok');
      if (id === hostId) refresh();
    } catch (err) {
      docker.hosts[id] = { connected: false, error: err.message };
      if (!quiet) toast(err.message, 'error');
    } finally {
      connecting = false;
      render();
    }
  }

  async function disconnect() {
    const id = hostId;
    const live = docker.sessions.filter((s) => s.hostId === id && s.state === 'running').length;
    if (live) {
      const r = await ask({
        title: 'Disconnect?',
        html: `<p>${live} terminal or log session${live > 1 ? 's' : ''} on <b>${escapeHtml(hostOf(id).name)}</b> will end.</p>`,
        buttons: [{ label: 'Disconnect', value: 'yes', kind: 'danger' }],
      });
      if (!r) return;
    }
    try {
      await api('POST', `${base(id)}/disconnect`);
      docker.hosts[id] = { connected: false };
      if (id === LOCAL) triedLocal = true;
    } catch (err) {
      toast(err.message, 'error');
    }
    render();
  }

  // Containers, images and volumes of the current host; the live state's revision says when the engine changed something.
  async function refresh() {
    if (!connected()) return;
    if (loading) {
      loadAgain = true;
      return;
    }
    loading = true;
    const id = hostId;
    const revision = status().revision;
    try {
      // an engine without the volumes or networks API still shows its containers and images
      const [c, i, v, n] = await Promise.all([
        api('GET', `${base(id)}/containers`),
        api('GET', `${base(id)}/images`),
        api('GET', `${base(id)}/volumes`).catch(() => []),
        api('GET', `${base(id)}/networks`).catch(() => []),
      ]);
      if (id !== hostId) return;
      containers = c;
      images = i;
      volumes = v;
      networks = n;
      loaded = { host: id, revision };
      listError = null;
      if ((fm.cid && !findContainer(fm.cid)) || (fm.volume && !findVolume(fm.volume))) Object.assign(fm, { cid: null, volume: null, root: '/', cwd: null, entries: [] });
    } catch (err) {
      if (id === hostId) listError = err.message;
    } finally {
      loading = false;
      render();
      if (loadAgain) {
        loadAgain = false;
        refresh();
      }
    }
    if (visible && section === 'files') ensureFiles();
    if (visible && section === 'volumes') loadUsage();
  }

  // Sizes come from `system df`, which can take a while on a big host: measured when the Volumes tab opens (at most
  // once a minute), on its refresh button and after a volume changed.
  async function loadUsage({ force = false } = {}) {
    if (!connected()) return;
    const u = usage;
    if (u.loading || (!force && u.host === hostId && Date.now() - u.at < 60000)) return;
    const id = hostId;
    Object.assign(u, { host: id, loading: true, error: null });
    renderUsage();
    renderVolumes();
    try {
      u.data = await api('GET', `${base(id)}/df`);
      u.at = Date.now();
    } catch (err) {
      u.error = err.message;
    } finally {
      u.loading = false;
      if (u === usage) {
        renderUsage();
        renderVolumes();
      }
    }
  }

  // ---------- rendering ----------

  function render() {
    renderBar();
    renderSections();
    renderContainers();
    renderImages();
    renderVolumes();
    renderNetworks();
    renderUsage();
    renderPulls();
    renderTerminal();
    renderFiles();
    renderBadge();
  }

  function renderBar() {
    const h = hostOf(hostId);
    const st = status();
    $('docker-host').innerHTML = hostsList()
      .map((x) => `<option value="${x.id}" ${x.id === hostId ? 'selected' : ''}>${escapeHtml(x.name)}  (${escapeHtml(x.detail)})${docker.hosts[x.id]?.connected ? '  ●' : ''}</option>`)
      .join('');
    $('docker-dot').style.setProperty('--c', h.color);
    const busy = connecting || st.connecting;
    const el = $('docker-status');
    el.textContent = busy ? 'connecting...' : st.connected ? 'connected' : 'not connected';
    el.style.color = busy ? '#fb923c' : st.connected ? '#4ade80' : '#9ca3af';
    el.dataset.mood = busy ? 'stopping' : st.connected ? 'idle' : 'off';
    $('docker-info').textContent = st.connected ? `${ENGINE} ${st.version} · ${st.os} · ${st.via}` : '';
    $('docker-info').title = $('docker-info').textContent;
    $('docker-prune').hidden = !st.connected;
    const button = $('docker-connect');
    button.textContent = st.connected ? 'Disconnect' : 'Connect';
    button.classList.toggle('primary', !st.connected);
    button.disabled = busy;
  }

  function renderSections() {
    const on = connected();
    for (const tab of root.querySelectorAll('.dtab')) tab.classList.toggle('active', tab.dataset.section === section);
    for (const el of root.querySelectorAll('.dsection')) el.hidden = el.dataset.section !== section || (!on && section !== 'terminal');
    const offline = $('docker-offline');
    offline.hidden = on || section === 'terminal';
    if (offline.hidden) return;
    const st = status();
    const h = hostOf(hostId);
    const busy = connecting || st.connecting;
    const local = hostId === LOCAL;
    offline.innerHTML = busy
      ? `<b>Connecting to ${ENGINE} on ${escapeHtml(h.name)}...</b>`
      : `<b>${escapeHtml(h.name)}</b>
         <p>${local && !localSsh() ? pick(cfg.localText) : `${ENGINE} on ${escapeHtml(h.detail)}, over SSH`} &middot; not connected</p>
         <button class="btn primary" data-act-connect>Connect</button>
         ${st.error ? `<p class="form-error">${escapeHtml(st.error)}</p>` : ''}
         <p class="muted">${local && localSsh() ? cfg.localSshHint : local ? pick(cfg.localHint) : cfg.remoteHint}</p>`;
  }

  const STATE_COLORS = { running: '#4ade80', paused: '#facc15', restarting: '#fb923c', created: '#93c5fd', removing: '#fb923c', exited: '#9ca3af', dead: '#f87171' };
  const exitCodeOf = (c) => Number(/Exited \((\d+)\)/.exec(c.status)?.[1] ?? 0);
  const stateColor = (c) => (c.state === 'exited' && exitCodeOf(c) !== 0 ? '#f87171' : (STATE_COLORS[c.state] ?? '#9ca3af'));
  const stateMood = (c) => ({ running: 'working', paused: 'waiting', restarting: 'stopping', removing: 'stopping' })[c.state] ?? (c.state === 'exited' && exitCodeOf(c) ? 'crashed' : 'off');

  const FILTERS = {
    all: { label: 'All', test: () => true },
    running: { label: 'Running', test: (c) => c.state === 'running' },
    stopped: { label: 'Stopped', test: (c) => c.state !== 'running' },
  };

  function ago(ms) {
    if (!ms) return '';
    const s = Math.max(0, (Date.now() - ms) / 1000);
    if (s < 60) return 'just now';
    if (s < 3600) return `${Math.floor(s / 60)} min ago`;
    if (s < 86400) return `${Math.floor(s / 3600)} h ago`;
    if (s < 86400 * 60) return `${Math.floor(s / 86400)} days ago`;
    return new Date(ms).toLocaleDateString();
  }

  function containerMatches(c) {
    if (!(FILTERS[containerFilter] ?? FILTERS.all).test(c)) return false;
    const terms = containerQuery.toLowerCase().split(/\s+/).filter(Boolean);
    const haystack = [c.name, c.image, c.state, c.status, c.project, shortId(c.id), ...c.ports.map((p) => p.text)].join(' ').toLowerCase();
    return terms.every((t) => haystack.includes(t));
  }

  function renderContainers() {
    const count = (key) => containers.filter(FILTERS[key].test).length;
    $('dc-filters').innerHTML = Object.entries(FILTERS)
      .map(([key, f]) => `<button class="chip ${containerFilter === key ? 'active' : ''}" data-filter="${key}" data-mood="${key}">${f.label} <b>${count(key)}</b></button>`)
      .join('');
    const running = count('running');
    $('dcount-containers').textContent = containers.length ? `${running}/${containers.length}` : '';
    const table = $('dc-table');
    const shownIds = containers.filter(containerMatches).map((c) => c.id);
    cBulk.update(containers.map((c) => ({ id: c.id, label: c.name })), shownIds);
    $('dc-bulk').innerHTML = connected() ? cBulk.barHtml() : '';
    if (listError && !containers.length) {
      table.innerHTML = `<tbody><tr><td class="dempty"><p class="form-error">${escapeHtml(listError)}</p></td></tr></tbody>`;
      return;
    }
    if (!containers.length) {
      table.innerHTML = `<tbody><tr><td class="dempty">${loading || loaded.host !== hostId ? 'Loading...' : 'No containers yet. Click <b>+ Run container</b> to start one.'}</td></tr></tbody>`;
      return;
    }
    // grouped by compose project; containers without one come last
    const shown = containers.filter(containerMatches).sort((a, b) => !a.project - !b.project || a.project.localeCompare(b.project) || a.name.localeCompare(b.name));
    cBulk.update(
      containers.map((c) => ({ id: c.id, label: c.name })),
      shown.map((c) => c.id),
    );
    $('dc-bulk').innerHTML = cBulk.barHtml();
    if (!shown.length) {
      table.innerHTML = `<tbody><tr><td class="dempty">No containers match.</td></tr></tbody>`;
      return;
    }
    const local = hostId === LOCAL && !localSsh(); // published ports open on localhost
    table.innerHTML =
      '<thead><tr><th class="bulk-cell"></th><th>Name</th><th>Image</th><th>State</th><th>Ports</th><th>Created</th><th></th></tr></thead><tbody>' +
      shown
        .map((c) => {
          const busy = pending.has(c.id);
          const on = c.state === 'running';
          const paused = c.state === 'paused';
          const ports = c.ports
            .map((p) => (local && p.public ? `<a class="port" href="http://localhost:${p.public}" target="_blank" rel="noopener" title="Open http://localhost:${p.public}">${escapeHtml(p.text)}</a>` : `<span class="port">${escapeHtml(p.text)}</span>`))
            .join('');
          const b = (act, label, extra = '') => `<button class="btn tiny ${extra}" data-act="${act}" ${busy ? 'disabled' : ''}>${label}</button>`;
          const lifecycle = on
            ? b('stop', 'Stop') + b('restart', 'Restart') + b('pause', 'Pause')
            : paused
              ? b('unpause', 'Unpause', 'primary') + b('stop', 'Stop')
              : b('start', 'Start', 'primary');
          return `
          <tr data-id="${c.id}" data-bulk-row="${c.id}" class="${busy ? 'busy' : ''} ${cBulk.rowClass(c.id)}" style="--c:${stateColor(c)}">
            <td class="bulk-cell">${cBulk.checkHtml(c.id)}</td>
            <td class="cname">
              <div class="row"><span class="type-dot"></span><b class="ellipsis" title="${escapeHtml(c.name)}">${escapeHtml(c.name)}</b>${c.project ? `<span class="pill stack" title="Compose project">${escapeHtml(c.project)}</span>` : ''}</div>
              <code class="muted">${shortId(c.id)}</code>
            </td>
            <td class="cimage"><code class="ellipsis" title="${escapeHtml(c.image)}">${escapeHtml(c.image)}</code></td>
            <td class="cstate"><span class="status-text" data-mood="${stateMood(c)}" style="color:${stateColor(c)}">${escapeHtml(c.state)}</span><div class="muted">${escapeHtml(c.status)}</div></td>
            <td class="cports">${ports || '<span class="muted">-</span>'}</td>
            <td class="muted nowrap">${ago(c.created)}</td>
            <td class="cactions">
              <div class="btn-group">${lifecycle}</div>
              <div class="btn-group">${on ? b('terminal', 'Terminal', 'term') : ''}${b('logs', 'Logs')}${b('files', 'Files', 'files')}</div>
              <div class="btn-group">${b('inspect', 'Inspect')}<button class="btn tiny danger" data-act="delete" ${busy ? 'disabled' : ''}>Delete</button></div>
            </td>
          </tr>`;
        })
        .join('') +
      '</tbody>';
  }

  function renderImages() {
    $('dcount-images').textContent = images.length ? String(images.length) : '';
    const table = $('di-table');
    const allImages = images.map((i) => ({ id: i.id, label: imageLabel(i) }));
    if (!images.length) {
      iBulk.update(allImages, []);
      $('di-bulk').innerHTML = '';
      table.innerHTML = `<tbody><tr><td class="dempty">${loading || loaded.host !== hostId ? 'Loading...' : 'No images yet. Pull one above.'}</td></tr></tbody>`;
      return;
    }
    const terms = imageQuery.toLowerCase().split(/\s+/).filter(Boolean);
    const shown = images
      .filter((i) => terms.every((t) => [...i.tags, shortId(i.id)].join(' ').toLowerCase().includes(t)))
      .sort((a, b) => (a.tags[0] ?? '~').localeCompare(b.tags[0] ?? '~'));
    iBulk.update(
      allImages,
      shown.map((i) => i.id),
    );
    $('di-bulk').innerHTML = iBulk.barHtml();
    if (!shown.length) {
      table.innerHTML = `<tbody><tr><td class="dempty">No images match.</td></tr></tbody>`;
      return;
    }
    table.innerHTML =
      '<thead><tr><th class="bulk-cell"></th><th>Tags</th><th>ID</th><th>Size</th><th>Created</th><th>Used by</th><th></th></tr></thead><tbody>' +
      shown
        .map((i) => {
          const users = containers.filter((c) => c.imageId === i.id);
          const busy = pending.has(i.id);
          return `
          <tr data-id="${escapeHtml(i.id)}" data-bulk-row="${escapeHtml(i.id)}" class="${busy ? 'busy' : ''} ${iBulk.rowClass(i.id)}">
            <td class="bulk-cell">${iBulk.checkHtml(i.id)}</td>
            <td class="itags">${i.tags.length ? i.tags.map((t) => `<span class="itag">${escapeHtml(t)}</span>`).join('') : '<span class="muted">&lt;none&gt;</span>'}</td>
            <td><code class="muted">${shortId(i.id)}</code></td>
            <td class="nowrap">${formatBytes(i.size)}</td>
            <td class="muted nowrap">${ago(i.created)}</td>
            <td class="ellipsis" title="${escapeHtml(users.map((c) => c.name).join(', '))}">${users.length ? `${users.length} container${users.length > 1 ? 's' : ''}` : '<span class="muted">unused</span>'}</td>
            <td class="cactions"><div class="btn-group">
              <button class="btn tiny primary" data-act="run" ${busy ? 'disabled' : ''}>Run</button>
              <button class="btn tiny danger" data-act="delete" ${busy ? 'disabled' : ''}>Delete</button>
            </div></td>
          </tr>`;
        })
        .join('') +
      '</tbody>';
  }

  // volume name -> the containers that mount it (with where and how)
  function volumeUsers() {
    const users = new Map();
    for (const c of containers)
      for (const m of c.mounts ?? []) {
        if (m.type !== 'volume' || !m.name) continue;
        if (!users.has(m.name)) users.set(m.name, []);
        users.get(m.name).push({ c, destination: m.destination, rw: m.rw });
      }
    return users;
  }
  const volumeLabel = (v) => (v.anonymous ? shortId(v.name) : v.name);
  const VOLUME_FILTERS = {
    all: { label: 'All', test: () => true },
    used: { label: 'In use', test: (v, users) => users.has(v.name) },
    unused: { label: 'Unused', test: (v, users) => !users.has(v.name) },
  };
  // where a volume's data lives, as text
  function volumeWhere(v) {
    if (v.kind === 'nfs') return `${/(?:^|,)addr=([^,]+)/.exec(v.options.o ?? '')?.[1] ?? ''}${v.device}`;
    if (v.kind === 'bind' || v.kind === 'cifs') return v.device;
    return v.mountpoint;
  }
  function volumeSize(v) {
    const known = usage.host === hostId ? usage.data?.volumeSizes?.[v.name] : null;
    if (known) return known.size >= 0 ? formatBytes(known.size) : '<span class="muted" title="Not measured (network or other driver)">-</span>';
    return usage.loading ? '<span class="muted">...</span>' : '<span class="muted">-</span>';
  }

  function renderVolumes() {
    const users = volumeUsers();
    $('dcount-volumes').textContent = volumes.length ? String(volumes.length) : '';
    $('dv-filters').innerHTML = Object.entries(VOLUME_FILTERS)
      .map(([key, f]) => `<button class="chip ${volumeFilter === key ? 'active' : ''}" data-filter="${key}" data-mood="${key === 'used' ? 'running' : key === 'unused' ? 'stopped' : 'all'}">${f.label} <b>${volumes.filter((v) => f.test(v, users)).length}</b></button>`)
      .join('');
    const table = $('dv-table');
    const allVolumes = volumes.map((v) => ({ id: v.name, label: volumeLabel(v) }));
    if (!volumes.length) {
      vBulk.update(allVolumes, []);
      $('dv-bulk').innerHTML = '';
      table.innerHTML = `<tbody><tr><td class="dempty">${loading || loaded.host !== hostId ? 'Loading...' : 'No volumes yet. Click <b>+ Create volume</b>, or run a container with one.'}</td></tr></tbody>`;
      return;
    }
    const terms = volumeQuery.toLowerCase().split(/\s+/).filter(Boolean);
    const shown = volumes.filter((v) => {
      if (!(VOLUME_FILTERS[volumeFilter] ?? VOLUME_FILTERS.all).test(v, users)) return false;
      const haystack = [v.name, v.kind, v.driver, v.project, volumeWhere(v), ...(users.get(v.name) ?? []).map((u) => u.c.name)].join(' ').toLowerCase();
      return terms.every((t) => haystack.includes(t));
    });
    vBulk.update(
      allVolumes,
      shown.map((v) => v.name),
    );
    $('dv-bulk').innerHTML = vBulk.barHtml();
    if (!shown.length) {
      table.innerHTML = `<tbody><tr><td class="dempty">No volumes match.</td></tr></tbody>`;
      return;
    }
    table.innerHTML =
      '<thead><tr><th class="bulk-cell"></th><th>Name</th><th>Used by</th><th>Size</th><th>Where</th><th>Created</th><th></th></tr></thead><tbody>' +
      shown
        .map((v) => {
          const busy = pending.has(`v:${v.name}`);
          const list = users.get(v.name) ?? [];
          const b = (act, label, extra = '', title = '') => `<button class="btn tiny ${extra}" data-act="${act}" ${busy ? 'disabled' : ''} ${title ? `title="${title}"` : ''}>${label}</button>`;
          const who = list.length
            ? list
                .slice(0, 3)
                .map((u) => `<a href="#" class="vuser" data-container="${escapeHtml(u.c.name)}" style="--c:${stateColor(u.c)}" title="${escapeHtml(`${u.c.name} (${u.c.state}) at ${u.destination}${u.rw ? '' : ', read-only'}`)}">${escapeHtml(u.c.name)}</a>`)
                .join('') + (list.length > 3 ? `<span class="muted"> +${list.length - 3}</span>` : '')
            : '<span class="muted">unused</span>';
          const where = volumeWhere(v);
          return `
          <tr data-name="${escapeHtml(v.name)}" data-bulk-row="${escapeHtml(v.name)}" class="${busy ? 'busy' : ''} ${flashVolume === v.name ? 'flash' : ''} ${vBulk.rowClass(v.name)}" style="--c:${kindColor(v.kind)}">
            <td class="bulk-cell">${vBulk.checkHtml(v.name)}</td>
            <td class="cname">
              <div class="row"><b class="ellipsis" title="${escapeHtml(v.name)}">${escapeHtml(volumeLabel(v))}</b>${v.anonymous ? '<span class="pill vanon" title="Made by a container without a name">anonymous</span>' : ''}${v.project ? `<span class="pill stack" title="Compose project">${escapeHtml(v.project)}</span>` : ''}</div>
              <span class="pill vkind" style="--c:${kindColor(v.kind)}">${escapeHtml(v.kind)}</span>
            </td>
            <td class="vusers">${who}</td>
            <td class="nowrap">${volumeSize(v)}</td>
            <td class="vwhere"><code class="muted ellipsis" title="${escapeHtml(where)}">${escapeHtml(where)}</code></td>
            <td class="muted nowrap">${ago(v.created)}</td>
            <td class="cactions">
              <div class="btn-group">${b('files', 'Files', 'files', 'Browse and edit the files in it')}${b('backup', 'Backup', '', 'Download everything in it as .tar.gz')}${b('restore', 'Restore', '', 'Unpack a .tar or .tar.gz into it')}</div>
              <div class="btn-group">${b('clone', 'Clone', '', 'Copy it to a new volume')}${b('details', 'Details')}<button class="btn tiny danger" data-act="delete" ${busy ? 'disabled' : ''}>Delete</button></div>
            </td>
          </tr>`;
        })
        .join('') +
      '</tbody>';
    if (flashVolume) {
      table.querySelector('tr.flash')?.scrollIntoView({ block: 'nearest' });
      flashVolume = null;
    }
  }

  function networkMatches(n) {
    const terms = networkQuery.toLowerCase().split(/\s+/).filter(Boolean);
    const haystack = [n.name, n.driver, n.scope, shortId(n.id), ...netUsers(n.name).map((c) => c.name)].join(' ').toLowerCase();
    return terms.every((t) => haystack.includes(t));
  }

  // The Networks tab: name, driver, scope and the containers attached; the built-in ones cannot be selected.
  function renderNetworks() {
    $('dcount-networks').textContent = networks.length ? String(networks.length) : '';
    const table = $('dn-table');
    const shown = networks.filter(networkMatches);
    nBulk.update(
      networks.map((n) => ({ id: n.id, label: n.name })),
      shown.filter((n) => !n.builtin).map((n) => n.id),
    );
    $('dn-bulk').innerHTML = nBulk.barHtml();
    if (!networks.length) {
      table.innerHTML = `<tbody><tr><td class="dempty">${loading || loaded.host !== hostId ? 'Loading...' : 'No networks (this engine may not have the networks API).'}</td></tr></tbody>`;
      return;
    }
    if (!shown.length) {
      table.innerHTML = `<tbody><tr><td class="dempty">No networks match.</td></tr></tbody>`;
      return;
    }
    table.innerHTML =
      '<thead><tr><th class="bulk-cell"></th><th>Name</th><th>Driver</th><th>Scope</th><th>Containers</th><th>Created</th><th></th></tr></thead><tbody>' +
      shown
        .map((n) => {
          const users = netUsers(n.name);
          const busy = pending.has(`n:${n.id}`);
          const who = users.length
            ? users
                .slice(0, 4)
                .map((c) => `<a href="#" class="vuser" data-container="${escapeHtml(c.name)}" style="--c:${stateColor(c)}" title="${escapeHtml(`${c.name} (${c.state})`)}">${escapeHtml(c.name)}</a>`)
                .join('') + (users.length > 4 ? `<span class="muted"> +${users.length - 4}</span>` : '')
            : '<span class="muted">none</span>';
          return `
          <tr data-id="${escapeHtml(n.id)}" ${n.builtin ? 'class="bulk-noselect"' : `data-bulk-row="${escapeHtml(n.id)}" class="${busy ? 'busy' : ''} ${nBulk.rowClass(n.id)}"`} style="--c:${n.builtin ? 'var(--line-strong)' : LOCAL_COLOR}">
            <td class="bulk-cell">${n.builtin ? '' : nBulk.checkHtml(n.id)}</td>
            <td class="cname"><div class="row"><b class="ellipsis" title="${escapeHtml(n.name)}">${escapeHtml(n.name)}</b>${n.builtin ? '<span class="pill" title="The engine\'s own network: it cannot be deleted">built in</span>' : ''}${n.internal ? '<span class="pill">internal</span>' : ''}</div><code class="muted">${shortId(n.id)}</code></td>
            <td><code>${escapeHtml(n.driver)}</code></td>
            <td class="muted">${escapeHtml(n.scope)}</td>
            <td class="vusers">${who}</td>
            <td class="muted nowrap">${n.created ? ago(n.created) : ''}</td>
            <td class="cactions">${n.builtin ? '' : `<button class="btn tiny danger" data-act="delete" ${busy ? 'disabled' : ''}>Delete</button>`}</td>
          </tr>`;
        })
        .join('') +
      '</tbody>';
  }

  function renderUsage() {
    const el = $('dv-usage');
    const d = usage.host === hostId ? usage.data : null;
    el.classList.toggle('loading', usage.loading);
    if (!connected() || (!d && !usage.loading && !usage.error)) {
      el.innerHTML = '';
      return;
    }
    if (!d) {
      el.innerHTML = `<div class="du-card du-wide">${usage.error ? `<span class="form-error">Disk usage: ${escapeHtml(usage.error)}</span>` : `<span class="muted">Measuring disk usage on ${escapeHtml(hostOf(hostId).name)}...</span>`}</div>`;
      return;
    }
    const cards = [
      ['Images', d.images, '#7cc4ff', 'in use'],
      ['Containers', d.containers, '#4ade80', 'running'],
      ['Volumes', d.volumes, '#fbbf24', 'in use'],
      ['Build cache', d.buildCache, '#c4b5fd', 'in use'],
    ];
    const total = cards.reduce((n, [, x]) => n + (x.size || 0), 0);
    el.title = `${ENGINE} uses ${formatBytes(total)} in all${usage.at ? ` (measured ${new Date(usage.at).toLocaleTimeString()})` : ''}`;
    el.innerHTML = cards
      .map(
        ([label, x, color, active]) => `
        <div class="du-card" style="--c:${color}">
          <span class="du-label">${label}</span>
          <b>${formatBytes(x.size || 0)}</b>
          <span class="muted">${x.count ? `${x.active} of ${x.count} ${active}` : 'none'}</span>
          <span class="du-free ${x.reclaimable > 0 ? '' : 'none'}">${formatBytes(x.reclaimable || 0)} reclaimable</span>
        </div>`,
      )
      .join('');
  }

  function renderPulls() {
    const pulls = docker.pulls.filter((p) => p.hostId === hostId);
    const finished = pulls.some((p) => p.state !== 'running');
    $('di-pulls').hidden = !pulls.length;
    $('di-pulls').innerHTML =
      pulls
        .map((p) => {
          const pct = p.state === 'done' ? 100 : p.total ? Math.floor((p.current / p.total) * 100) : 0;
          const detail =
            p.state === 'running'
              ? `${escapeHtml(p.status)}${p.layerCount ? ` · ${p.layersDone}/${p.layerCount} layers` : ''}${p.total ? ` · ${formatBytes(p.current)} / ${formatBytes(p.total)}` : ''}`
              : p.state === 'done'
                ? escapeHtml(p.status)
                : `<span class="terr">${escapeHtml(p.state === 'cancelled' ? 'cancelled' : p.error ?? 'failed')}</span>`;
          return `
          <div class="tjob" data-id="${p.id}" data-state="${p.state}" style="--c:${LOCAL_COLOR}">
            <span class="tdir down">&#9660;</span>
            <div class="tmain">
              <div class="tline"><b class="ellipsis">${escapeHtml(p.image)}</b></div>
              <div class="tbar"><i style="width:${pct}%"></i></div>
              <div class="tstats">${detail}</div>
            </div>
            ${p.state === 'running' ? '<button class="tab-close" data-cancel title="Cancel">&#10005;</button>' : `<span class="tstate">${p.state === 'done' ? '✓' : p.state === 'error' ? '!' : '-'}</span>`}
          </div>`;
        })
        .join('') + (finished ? '<button class="btn tiny" data-clear-pulls>Clear finished</button>' : '');
  }

  function renderTerminal() {
    const sessions = docker.sessions;
    if (!sessions.some((s) => s.id === activeSession)) activeSession = sessions.at(-1)?.id ?? null;
    remember(stored('Session'), activeSession);
    const running = containers.filter((c) => c.state === 'running');
    const select = $('dt-container');
    const chosen = select.value;
    select.innerHTML = running.length ? running.map((c) => `<option value="${c.id}">${escapeHtml(c.name)}</option>`).join('') : `<option value="">${connected() ? 'No running containers' : 'Not connected'}</option>`;
    if (running.some((c) => c.id === chosen)) select.value = chosen;
    for (const id of ['dt-container', 'dt-command', 'dt-user', 'dt-open', 'dt-logs']) $(id).disabled = !running.length;

    const live = sessions.filter((s) => s.state === 'running').length;
    $('dcount-terminal').textContent = sessions.length ? (live === sessions.length ? String(live) : `${live}/${sessions.length}`) : '';
    $('dt-tabs').hidden = !sessions.length;
    $('dt-tabs').innerHTML = sessions
      .map((s) => {
        const h = hostOf(s.hostId);
        return `
        <div class="ssh-tab ${s.id === activeSession ? 'active' : ''} ${s.state === 'running' ? 'live' : ''}" data-id="${s.id}" style="--c:${h.color}" title="${escapeHtml(`${s.containerName} on ${h.name} - ${dockerSessionInfo(s).label}`)}">
          <span class="type-dot"></span><span class="ellipsis">${escapeHtml(s.containerName)}${s.kind === 'logs' ? ' <i>logs</i>' : ''}</span>
          <button class="tab-close" data-close-tab title="Close (ends the session)">&#10005;</button>
        </div>`;
      })
      .join('');

    const session = sessions.find((s) => s.id === activeSession);
    $('dt-pane').hidden = !session;
    $('dt-empty').hidden = Boolean(session);
    if (!session) {
      unmountPane();
      return;
    }
    // xterm measures its cells when it opens, so only mount it while it is on screen
    if (visible && section === 'terminal' && pane?.id !== session.id) {
      unmountPane();
      pane = { id: session.id, term: mountTerminal($('dt-term'), session.id, { theme: getMeta().settings?.terminalTheme, endpoint: `/ws/${key}`, what: 'session' }) };
      requestAnimationFrame(() => {
        pane?.term.fit();
        pane?.term.focus();
      });
    }
    const h = hostOf(session.hostId);
    fillDockerHead(session, { color: h.color, hostName: h.name, cli: CLI }, pending.has(session.id), cfg.id('dt'));
  }

  function unmountPane() {
    pane?.term.dispose();
    pane = null;
    $('dt-pane').classList.remove('max');
  }

  function renderBadge() {
    const live = docker.sessions.filter((s) => s.state === 'running').length;
    const pulling = docker.pulls.filter((p) => p.state === 'running').length;
    const badge = $('docker-live-count');
    badge.textContent = pulling ? `${pulling}▼` : live ? String(live) : '';
    badge.title = pulling ? `${pulling} image pull${pulling > 1 ? 's' : ''} running` : live ? `${live} terminal session${live > 1 ? 's' : ''}` : '';
  }

  // ---------- sections, host bar ----------

  function setSection(next) {
    if (!SECTIONS.includes(next)) return;
    section = next;
    remember(stored('Section'), section);
    render();
    if (section === 'files') ensureFiles();
    if (section === 'volumes') loadUsage();
    if (section === 'terminal')
      requestAnimationFrame(() => {
        pane?.term.fit();
        pane?.term.focus();
      });
  }

  $('docker-tabs').addEventListener('click', (e) => {
    const tab = e.target.closest('[data-section]');
    if (tab) setSection(tab.dataset.section);
  });
  $('docker-host').addEventListener('change', (e) => {
    selectHost(e.target.value);
    if (!connected() && e.target.value === LOCAL && !localSsh()) connect(undefined, { quiet: true });
  });
  $('docker-connect').addEventListener('click', () => (connected() ? disconnect() : connect()));
  $('docker-offline').addEventListener('click', (e) => {
    if (e.target.closest('[data-act-connect]')) connect();
  });

  // ---------- containers ----------

  async function busy(id, fn) {
    pending.add(id);
    render();
    try {
      return await fn();
    } catch (err) {
      toast(err.message, 'error');
      return null;
    } finally {
      pending.delete(id);
      render();
    }
  }

  const ACTION_DONE = { start: 'started', stop: 'stopped', restart: 'restarted', pause: 'paused', unpause: 'unpaused' };

  async function containerAction(c, act) {
    if (ACTION_DONE[act]) {
      const ok = await busy(c.id, () => api('POST', `${containerUrl(c.id)}/${act}`).then(() => true));
      if (ok) toast(`${c.name} ${ACTION_DONE[act]}`, 'ok');
      refresh();
    } else if (act === 'terminal') openTerminal(c.id);
    else if (act === 'logs') openLogs(c.id);
    else if (act === 'files') openFilesOf(`c:${c.id}`);
    else if (act === 'inspect') inspect(c);
    // the bulk dialog for this one (a running one has Force ticked, as the old button forced it)
    else if (act === 'delete') cBulk.open('delete', [c.id], { preset: { force: live(c) } });
  }

  // The container's mounts (a volume opens in the Volumes tab), then its JSON.
  async function inspect(c) {
    const data = await busy(c.id, () => api('GET', containerUrl(c.id)));
    if (!data) return;
    const mounts = data.Mounts ?? [];
    const source = (m) => {
      if (m.Type === 'volume' && m.Name) {
        const v = findVolume(m.Name);
        return `<a href="#" data-volume="${escapeHtml(m.Name)}" title="Show this volume">${escapeHtml(v ? volumeLabel(v) : m.Name)}</a>${v && v.kind !== 'local' ? ` <span class="muted">(${escapeHtml(v.kind)})</span>` : ''}`;
      }
      return `<code>${escapeHtml(m.Source ?? '')}</code>`;
    };
    const table = mounts.length
      ? `<div class="mount-wrap"><table class="mount-table"><thead><tr><th>Type</th><th>Volume / source</th><th>In the container</th><th>Mode</th></tr></thead><tbody>${mounts
          .map((m) => `<tr><td><span class="pill" style="--c:${m.Type === 'volume' ? kindColor(findVolume(m.Name)?.kind ?? 'local') : m.Type === 'bind' ? kindColor('bind') : '#94a3b8'}">${escapeHtml(m.Type ?? '')}</span></td><td>${source(m)}</td><td><code>${escapeHtml(m.Destination ?? '')}</code></td><td>${m.RW === false ? 'read-only' : 'read-write'}</td></tr>`)
          .join('')}</tbody></table></div>`
      : '<p class="muted">No volumes or folders mounted.</p>';
    openWide({ title: `Inspect ${c.name}`, html: `<h4 class="inspect-h">Mounts</h4>${table}<h4 class="inspect-h">JSON</h4><pre class="inspect">${escapeHtml(JSON.stringify(data, null, 2))}</pre>` });
  }

  $('dc-table').addEventListener('click', (e) => {
    const button = e.target.closest('[data-act]');
    const row = e.target.closest('tr[data-id]');
    const c = row && findContainer(row.dataset.id);
    if (button && c) containerAction(c, button.dataset.act);
  });
  $('dc-table').addEventListener('dblclick', (e) => {
    const row = e.target.closest('tr[data-id]');
    const c = row && !e.target.closest('button, a') && findContainer(row.dataset.id);
    if (c) (c.state === 'running' ? openTerminal(c.id) : openLogs(c.id));
  });
  $('dc-filters').addEventListener('click', (e) => {
    const chip = e.target.closest('[data-filter]');
    if (!chip) return;
    containerFilter = containerFilter === chip.dataset.filter && chip.dataset.filter !== 'all' ? 'all' : chip.dataset.filter;
    remember(stored('Filter'), containerFilter);
    renderContainers();
  });
  for (const [id, set] of [
    ['dc-search', (v) => ((containerQuery = v), renderContainers())],
    ['di-search', (v) => ((imageQuery = v), renderImages())],
    ['dv-search', (v) => ((volumeQuery = v), renderVolumes())],
    ['dn-search', (v) => ((networkQuery = v), renderNetworks())],
  ]) {
    const input = $(id);
    input.addEventListener('input', () => set(input.value.trim()));
    input.addEventListener('keydown', (e) => {
      if (e.key !== 'Escape') return;
      input.value = '';
      set('');
      input.blur();
    });
  }
  $('dc-refresh').addEventListener('click', refresh);
  $('di-refresh').addEventListener('click', refresh);
  $('dn-refresh').addEventListener('click', refresh);
  $('docker-prune').addEventListener('click', systemPrune);
  // the bulk parts of each tab: row checkboxes, the bar, Ctrl+A / Esc / Delete, "Delete unused" / "Delete all"
  for (const [tab, b, list, bar] of [
    ['containers', cBulk, 'dc-table', 'dc-bulk'],
    ['images', iBulk, 'di-table', 'di-bulk'],
    ['volumes', vBulk, 'dv-table', 'dv-bulk'],
    ['networks', nBulk, 'dn-table', 'dn-bulk'],
  ]) {
    b.attach($(list).closest('.dsection'), $(bar));
    $(list).closest('.dsection').addEventListener('click', (e) => {
      const btn = e.target.closest('[data-unused], [data-all]');
      if (!btn) return;
      if (!connected()) return toast(`Not connected to ${ENGINE}. Click Connect first.`, 'error');
      if (btn.dataset.unused) deleteUnused(tab);
      else deleteAll(tab);
    });
  }
  $('dn-table').addEventListener('click', (e) => {
    const link = e.target.closest('[data-container]');
    if (link) {
      e.preventDefault();
      return showContainer(link.dataset.container);
    }
    const button = e.target.closest('[data-act="delete"]');
    const row = e.target.closest('tr[data-id]');
    if (button && row) nBulk.open('delete', [row.dataset.id]);
  });
  $('dc-run').addEventListener('click', () => openRunDialog());

  // ---------- images ----------

  $('di-table').addEventListener('click', async (e) => {
    const button = e.target.closest('[data-act]');
    const row = e.target.closest('tr[data-id]');
    const image = row && images.find((i) => i.id === row.dataset.id);
    if (!button || !image) return;
    const label = image.tags[0] ?? shortId(image.id);
    if (button.dataset.act === 'run') return openRunDialog({ image: image.tags[0] ?? image.id });
    if (button.dataset.act === 'delete') iBulk.open('delete', [image.id]);
  });

  $('di-pull-form').addEventListener('submit', async (e) => {
    e.preventDefault();
    const image = $('di-pull').value.trim();
    if (!image) return;
    try {
      await api('POST', `${base()}/images/pull`, { image });
      $('di-pull').value = '';
    } catch (err) {
      toast(err.message, 'error');
    }
  });

  $('di-pulls').addEventListener('click', async (e) => {
    try {
      if (e.target.closest('[data-clear-pulls]')) await api('POST', `/api/${key}/pulls/clear`);
      const job = e.target.closest('[data-cancel]') && e.target.closest('.tjob');
      if (job) await api('POST', `/api/${key}/pulls/${encodeURIComponent(job.dataset.id)}/cancel`);
    } catch (err) {
      toast(err.message, 'error');
    }
  });

  // ---------- volumes ----------

  // Running containers of a volume: restore and clone offer to stop them while they work.
  const runningUsers = (v) => [...new Map((volumeUsers().get(v.name) ?? []).filter((u) => u.c.state === 'running').map((u) => [u.c.id, u.c])).values()];
  const usersWarning = (users, what) =>
    users.length
      ? `<p class="warn-note">${users.map((c) => `<b>${escapeHtml(c.name)}</b>`).join(', ')} ${users.length > 1 ? 'are' : 'is'} running and use${users.length > 1 ? '' : 's'} this volume: what ${users.length > 1 ? 'they write' : 'it writes'} during the ${what} can leave the data inconsistent (a database most of all).</p>
         <label class="check small"><input type="checkbox" data-stop-users /><span>Stop ${users.length > 1 ? 'them' : 'it'} first, and start ${users.length > 1 ? 'them' : 'it'} again afterwards</span></label>`
      : '';

  async function withStopped(users, fn) {
    const stopped = [];
    try {
      for (const c of users) {
        await api('POST', `${containerUrl(c.id)}/stop`);
        stopped.push(c);
      }
      return await fn();
    } finally {
      for (const c of stopped) await api('POST', `${containerUrl(c.id)}/start`).catch((err) => toast(`${c.name} did not start again: ${err.message}`, 'error'));
    }
  }

  function showVolume(name) {
    volumeQuery = name;
    $('dv-search').value = name;
    volumeFilter = 'all';
    flashVolume = name;
    setSection('volumes');
  }

  function showContainer(name) {
    containerQuery = name;
    $('dc-search').value = name;
    containerFilter = 'all';
    setSection('containers');
  }

  function volumeAction(v, act) {
    if (act === 'files') return openFilesOf(`v:${v.name}`);
    if (act === 'backup') return backupVolume(v);
    if (act === 'restore') {
      restoreTarget = v.name;
      return $('dv-restore-file').click();
    }
    if (act === 'clone') return cloneVolume(v);
    if (act === 'details') return volumeDetails(v);
    if (act === 'delete') return deleteVolume(v);
  }

  function backupVolume(v) {
    const a = document.createElement('a');
    a.href = `${volumeUrl(v.name)}/backup`;
    a.download = '';
    document.body.append(a);
    a.click();
    a.remove();
    toast(`Backing up ${volumeLabel(v)}: the browser saves it as .tar.gz`);
  }

  $('dv-restore-file').addEventListener('change', async (e) => {
    const file = e.target.files[0];
    e.target.value = '';
    const v = findVolume(restoreTarget);
    if (!file || !v) return;
    const users = runningUsers(v);
    const r = await ask({
      title: `Restore into ${volumeLabel(v)}`,
      html: `<p>Unpack <b>${escapeHtml(file.name)}</b> (${formatBytes(file.size)}) into the volume <b>${escapeHtml(v.name)}</b>.</p>
        <div class="restore-modes">
          <label class="check small"><input type="radio" name="restore-mode" value="merge" checked /><span><b>Merge</b>: unpack over what is there. Files with the same name are overwritten, the others stay.</span></label>
          <label class="check small"><input type="radio" name="restore-mode" value="replace" /><span><b>Replace</b>: delete everything in the volume first, so it holds exactly what the archive has.</span></label>
        </div>
        ${usersWarning(users, 'restore')}`,
      buttons: [{ label: 'Restore', value: 'ok', kind: 'danger' }],
    });
    if (!r) return;
    const body = byId('files-dialog-body');
    const replace = body.querySelector('input[name="restore-mode"]:checked')?.value === 'replace';
    const stop = body.querySelector('[data-stop-users]')?.checked ? users : [];
    toast(`Restoring ${file.name} into ${volumeLabel(v)}...`);
    const ok = await busy(`v:${v.name}`, () =>
      withStopped(stop, async () => {
        const res = await fetch(`${volumeUrl(v.name)}/restore${replace ? '?replace=1' : ''}`, { method: 'PUT', headers: { 'Content-Type': 'application/octet-stream' }, body: file });
        if (!res.ok) throw new Error((await res.json().catch(() => null))?.error || `${res.status} ${res.statusText}`);
        return true;
      }),
    );
    if (!ok) return;
    toast(`Restored ${file.name} into ${volumeLabel(v)}`, 'ok');
    loadUsage({ force: true });
    if (fm.volume === v.name && fm.cwd != null) loadFiles(fm.cwd);
  });

  async function cloneVolume(v) {
    const users = runningUsers(v);
    const r = await ask({
      title: `Clone ${volumeLabel(v)}`,
      html: `<p class="muted">A new local volume gets a copy of everything in <b>${escapeHtml(v.name)}</b> (owners, permissions and links kept).</p>${usersWarning(users, 'copy')}`,
      input: { label: 'Name of the copy', value: `${v.anonymous ? shortId(v.name) : v.name}-copy` },
      buttons: [{ label: 'Clone', value: 'ok', kind: 'primary' }],
    });
    const name = r?.value.trim();
    if (!name) return;
    const stop = byId('files-dialog-body').querySelector('[data-stop-users]')?.checked ? users : [];
    toast(`Copying ${volumeLabel(v)} to ${name}...`);
    const copy = await busy(`v:${v.name}`, () => withStopped(stop, () => api('POST', `${volumeUrl(v.name)}/clone`, { name })));
    if (!copy) return;
    toast(`Copied ${volumeLabel(v)} to ${copy.name}`, 'ok');
    await refresh();
    loadUsage({ force: true });
    showVolume(copy.name);
  }

  async function volumeDetails(v) {
    const data = await busy(`v:${v.name}`, () => api('GET', volumeUrl(v.name)));
    if (!data) return;
    const list = volumeUsers().get(v.name) ?? [];
    const lines = (obj) => Object.entries(obj ?? {}).map(([k, val]) => `${k}=${val}`).join('\n');
    const row = (label, value, raw = false) => (value ? `<dt>${label}</dt><dd>${raw ? value : escapeHtml(value)}</dd>` : '');
    const known = usage.host === hostId ? usage.data?.volumeSizes?.[v.name] : null;
    const html = `<dl class="vdetail">
        ${row('Name', data.Name)}
        ${row('Driver', `${data.Driver}${v.kind !== data.Driver ? ` (${v.kind})` : ''}`)}
        ${row('Device', v.device)}
        ${row('Mountpoint', data.Mountpoint)}
        ${row('Scope', data.Scope)}
        ${row('Created', v.created ? new Date(v.created).toLocaleString() : '')}
        ${row('Size', known ? (known.size >= 0 ? formatBytes(known.size) : 'not measured') : '')}
        ${row('Used by', list.length ? list.map((u) => `<a href="#" data-container="${escapeHtml(u.c.name)}">${escapeHtml(u.c.name)}</a> <span class="muted">at</span> <code>${escapeHtml(u.destination)}</code>${u.rw ? '' : ' <span class="muted">(read-only)</span>'}`).join('<br>') : '<span class="muted">no container</span>', true)}
        ${row('Labels', lines(data.Labels) ? `<pre>${escapeHtml(lines(data.Labels))}</pre>` : '', true)}
        ${row('Options', lines(data.Options) ? `<pre>${escapeHtml(lines(data.Options))}</pre>` : '', true)}
      </dl>
      <details class="vjson"><summary>JSON</summary><pre class="inspect">${escapeHtml(JSON.stringify(data, null, 2))}</pre></details>`;
    openWide({ title: `Volume ${volumeLabel(v)}`, html });
  }

  // ask() in the wide dialog; links to a container or a volume in it close it and go there
  function openWide(options) {
    const dialog = byId('files-dialog');
    const body = byId('files-dialog-body');
    const onClick = (e) => {
      const link = e.target.closest('[data-container], [data-volume]');
      if (!link) return;
      e.preventDefault();
      dialog.close('');
      if (link.dataset.volume) showVolume(link.dataset.volume);
      else showContainer(link.dataset.container);
    };
    dialog.classList.add('wide');
    body.addEventListener('click', onClick);
    return ask(options).finally(() => {
      dialog.classList.remove('wide');
      body.removeEventListener('click', onClick);
    });
  }

  function deleteVolume(v) {
    vBulk.open('delete', [v.name]);
  }

  $('dv-table').addEventListener('click', (e) => {
    const link = e.target.closest('[data-container]');
    if (link) {
      e.preventDefault();
      return showContainer(link.dataset.container);
    }
    const button = e.target.closest('[data-act]');
    const row = e.target.closest('tr[data-name]');
    const v = row && findVolume(row.dataset.name);
    if (button && v) volumeAction(v, button.dataset.act);
  });
  $('dv-table').addEventListener('dblclick', (e) => {
    const row = e.target.closest('tr[data-name]');
    const v = row && !e.target.closest('button, a') && findVolume(row.dataset.name);
    if (v) openFilesOf(`v:${v.name}`);
  });
  $('dv-filters').addEventListener('click', (e) => {
    const chip = e.target.closest('[data-filter]');
    if (!chip) return;
    volumeFilter = volumeFilter === chip.dataset.filter && chip.dataset.filter !== 'all' ? 'all' : chip.dataset.filter;
    remember(stored('VolumeFilter'), volumeFilter);
    renderVolumes();
  });
  $('dv-refresh').addEventListener('click', () => {
    refresh();
    loadUsage({ force: true });
  });
  $('dv-create').addEventListener('click', () => openVolumeDialog());

  // ---------- create volume (the shared dialog) ----------

  const volForm = byId('volume-form');
  const volField = (name) => volForm.elements.namedItem(name);
  const VOLUME_KINDS = {
    local: { hint: () => `${ENGINE} keeps the data in its own storage on the host (${ENGINE === 'Docker' ? '/var/lib/docker/volumes' : 'Podman\'s volume folder'}).` },
    bind: {
      hint: () => `The folder must already exist on the host ${ENGINE} runs on (${hostId === LOCAL ? 'this machine' : hostOf(hostId).name}). Deleting the volume leaves the folder and its files.`,
      options: '',
    },
    nfs: {
      path: ['Export path', '/exports/data'],
      options: 'rw,nfsvers=4 (default)',
      hint: () => `The host ${ENGINE} runs on mounts the share when a container starts: it needs the NFS client (nfs-common / nfs-utils). Rootless Podman cannot mount NFS.`,
    },
    cifs: {
      path: ['Share', 'backups (or backups/sub/folder)'],
      options: 'vers=3.0,file_mode=0777,dir_mode=0777 (default)',
      hint: () => `Needs cifs-utils on the host ${ENGINE} runs on. The password is kept in the volume's options, so anyone who can use ${ENGINE} there can read it (${CLI} volume inspect). Rootless Podman cannot mount CIFS.`,
    },
  };

  function openVolumeDialog() {
    dialogOwner.volume = key;
    volForm.reset();
    byId('volume-error').textContent = '';
    syncVolumeForm();
    byId('volume-dialog').showModal();
    volField('name').focus();
  }

  function volumeInput() {
    const v = (name) => volField(name).value.trim();
    const kind = v('kind');
    return { kind, name: v('name'), path: kind === 'bind' ? v('hostPath') : v('path'), server: v('server'), username: v('username'), password: volField('password').value, domain: v('domain'), options: v('options'), labels: volField('labels').value };
  }

  function syncVolumeForm() {
    if (dialogOwner.volume !== key) return;
    const input = volumeInput();
    const spec = VOLUME_KINDS[input.kind] ?? VOLUME_KINDS.local;
    for (const el of volForm.querySelectorAll('[data-for]')) el.hidden = !el.dataset.for.split(' ').includes(input.kind);
    if (spec.path) {
      volForm.querySelector('[data-path-label]').textContent = spec.path[0];
      volField('path').placeholder = spec.path[1];
    }
    volField('options').placeholder = spec.options ?? '';
    byId('volume-hint').textContent = spec.hint();
    // the same options the server sends (the password shown as ***)
    const o = [];
    const extra = input.options;
    let device = '';
    let type = '';
    if (input.kind === 'bind') {
      type = 'none';
      o.push('bind', extra);
      device = input.path || '<folder>';
    } else if (input.kind === 'nfs') {
      type = 'nfs';
      o.push(`addr=${input.server || '<server>'}`, extra || 'rw,nfsvers=4');
      device = `:${input.path || '<export>'}`;
    } else if (input.kind === 'cifs') {
      type = 'cifs';
      o.push(`addr=${input.server || '<server>'}`, input.username && `username=${input.username}`, input.password && 'password=***', input.domain && `domain=${input.domain}`, extra || 'vers=3.0,file_mode=0777,dir_mode=0777');
      device = `//${input.server || '<server>'}/${(input.path || '<share>').replace(/^[\\/]+/, '')}`;
    }
    const labels = input.labels.split(/\r?\n/).map((l) => l.trim()).filter(Boolean);
    byId('volume-preview').textContent = [
      `${CLI} volume create`,
      type && `--opt type=${type} --opt o=${shellQuote(o.filter(Boolean).join(','))} --opt device=${shellQuote(device)}`,
      ...labels.map((l) => `--label ${shellQuote(l)}`),
      input.name,
    ]
      .filter(Boolean)
      .join(' ');
  }
  volForm.addEventListener('input', syncVolumeForm);
  volForm.addEventListener('change', syncVolumeForm);

  volForm.addEventListener('submit', async (e) => {
    if (dialogOwner.volume !== key) return;
    e.preventDefault();
    const button = byId('volume-submit');
    button.disabled = true;
    byId('volume-error').textContent = '';
    try {
      const v = await api('POST', `${base()}/volumes`, volumeInput());
      byId('volume-dialog').close();
      toast(`Volume ${volumeLabel(v)} created`, 'ok');
      await refresh();
      loadUsage({ force: true });
      showVolume(v.name);
    } catch (err) {
      byId('volume-error').textContent = err.message;
    } finally {
      button.disabled = false;
    }
  });

  // ---------- run container ----------

  const runForm = byId('run-form');
  const runField = (name) => runForm.elements.namedItem(name);

  function openRunDialog({ image = '' } = {}) {
    dialogOwner.run = key;
    runForm.reset();
    const pickVolume = runField('volPick');
    pickVolume.innerHTML = volumes.length
      ? '<option value="">Pick a volume...</option>' + volumes.map((v) => `<option value="${escapeHtml(v.name)}">${escapeHtml(volumeLabel(v))}${v.kind !== 'local' ? ` (${escapeHtml(v.kind)})` : ''}</option>`).join('')
      : '<option value="">No volumes yet</option>';
    for (const name of ['volPick', 'volPath', 'volRo']) runField(name).disabled = !volumes.length;
    byId('run-vol-pick').querySelector('[data-vol-add]').disabled = !volumes.length;
    runField('name').placeholder = `${ENGINE} picks one`;
    runField('image').value = image;
    byId('run-error').textContent = '';
    syncRunForm();
    byId('run-dialog').showModal();
    runField(image ? 'name' : 'image').focus();
  }

  const shellQuote = (s) => (/[\s"'$`\\]/.test(s) ? `'${s.replace(/'/g, `'\\''`)}'` : s);

  function syncRunForm() {
    if (dialogOwner.run !== key) return;
    const v = (name) => runField(name).value.trim();
    const lines = (name) => v(name).split(/\r?\n/).map((l) => l.trim()).filter(Boolean);
    const parts = [
      `${CLI} run -d`,
      v('name') && `--name ${shellQuote(v('name'))}`,
      ...v('ports').split(/[\s,]+/).filter(Boolean).map((p) => `-p ${p}`),
      ...lines('env').map((l) => `-e ${shellQuote(l)}`),
      ...lines('volumes').map((l) => `-v ${shellQuote(l)}`),
      v('restart') !== 'no' && `--restart ${v('restart')}`,
      runField('interactive').checked && '-it',
      runField('autoRemove').checked && v('restart') === 'no' && '--rm',
      v('image') || '<image>',
      v('command'),
    ];
    byId('run-preview').textContent = parts.filter(Boolean).join(' ');
  }
  runForm.addEventListener('input', syncRunForm);
  runForm.addEventListener('change', syncRunForm);

  // "Add volume": an existing volume, where it goes and :ro, as one more line of Volumes
  function addRunVolume() {
    const name = runField('volPick').value;
    const dest = runField('volPath').value.trim();
    if (!name) return (byId('run-error').textContent = 'Pick a volume first.');
    if (!dest.startsWith('/')) return (byId('run-error').textContent = 'Mount the volume at an absolute path in the container, e.g. /data.');
    const line = `${name}:${dest}${runField('volRo').checked ? ':ro' : ''}`;
    const field = runField('volumes');
    const current = field.value.replace(/\s+$/, '');
    field.value = current ? `${current}\n${line}` : line;
    runField('volPick').value = '';
    runField('volPath').value = '';
    runField('volRo').checked = false;
    byId('run-error').textContent = '';
    syncRunForm();
  }
  byId('run-vol-pick').addEventListener('click', (e) => {
    if (dialogOwner.run === key && e.target.closest('[data-vol-add]')) addRunVolume();
  });
  runField('volPath').addEventListener('keydown', (e) => {
    if (dialogOwner.run !== key || e.key !== 'Enter') return;
    e.preventDefault();
    addRunVolume();
  });

  runForm.addEventListener('submit', async (e) => {
    if (dialogOwner.run !== key) return;
    e.preventDefault();
    const body = Object.fromEntries(['image', 'name', 'ports', 'env', 'volumes', 'command', 'restart'].map((k) => [k, runField(k).value]));
    body.interactive = runField('interactive').checked;
    body.autoRemove = runField('autoRemove').checked;
    const button = byId('run-submit');
    button.disabled = true;
    button.textContent = 'Starting...';
    byId('run-error').textContent = '';
    try {
      const { warnings } = await api('POST', `${base()}/containers`, body);
      byId('run-dialog').close();
      toast(`${body.name.trim() || body.image.trim()} is running`, 'ok');
      for (const w of warnings) toast(w);
      refresh();
    } catch (err) {
      byId('run-error').textContent = err.message;
    } finally {
      button.disabled = false;
      button.textContent = 'Run';
    }
  });

  // ---------- terminals ----------

  async function openTerminal(cid, options = {}) {
    const session = await busy(cid, () => api('POST', `${containerUrl(cid)}/terminal`, options));
    if (!session) return;
    docker.sessions = [...docker.sessions.filter((s) => s.id !== session.id), session];
    activeSession = session.id;
    setSection('terminal');
  }

  async function openLogs(cid) {
    const session = await busy(cid, () => api('POST', `${containerUrl(cid)}/logs`));
    if (!session) return;
    docker.sessions = [...docker.sessions.filter((s) => s.id !== session.id), session];
    activeSession = session.id;
    setSection('terminal');
  }

  $('dt-form').addEventListener('submit', (e) => {
    e.preventDefault();
    const cid = $('dt-container').value;
    if (cid) openTerminal(cid, { command: $('dt-command').value, user: $('dt-user').value });
  });
  $('dt-logs').addEventListener('click', () => {
    const cid = $('dt-container').value;
    if (cid) openLogs(cid);
  });

  $('dt-tabs').addEventListener('click', async (e) => {
    const tab = e.target.closest('.ssh-tab');
    if (!tab) return;
    if (!e.target.closest('[data-close-tab]')) {
      activeSession = tab.dataset.id;
      renderTerminal();
      pane?.term.focus();
      return;
    }
    try {
      await api('DELETE', `/api/${key}/sessions/${encodeURIComponent(tab.dataset.id)}`);
      docker.sessions = docker.sessions.filter((s) => s.id !== tab.dataset.id);
      renderTerminal();
    } catch (err) {
      toast(err.message, 'error');
    }
  });

  $('dt-toggle').addEventListener('click', async () => {
    const session = docker.sessions.find((s) => s.id === activeSession);
    if (!session) return;
    await busy(session.id, () => api('POST', `/api/${key}/sessions/${encodeURIComponent(session.id)}/${session.state === 'running' ? 'stop' : 'reopen'}`));
    pane?.term.focus();
  });
  $('dt-max').addEventListener('click', () => {
    $('dt-pane').classList.toggle('max');
    requestAnimationFrame(() => pane?.term.fit());
  });

  // ---------- files inside a container ----------

  const joinPath = (dir, name) => (dir === '/' ? `/${name}` : `${dir}/${name}`);
  const entryOf = (name) => fm.entries.find((e) => e.name === name);
  const selectedEntries = () => fm.entries.filter((e) => fm.selected.has(e.name));
  // what the file manager shows: "c:<container id>" or "v:<volume name>"
  const targetKey = () => (fm.volume ? `v:${fm.volume}` : fm.cid ? `c:${fm.cid}` : '');
  const hasTarget = () => Boolean(fm.cid || fm.volume);
  const targetName = () => (fm.volume ? `volume ${volumeLabel(findVolume(fm.volume) ?? { name: fm.volume })}` : findContainer(fm.cid)?.name ?? 'the container');
  const fileUrl = () => (fm.volume ? `${volumeUrl(fm.volume)}/files` : `${containerUrl(fm.cid)}/files`);
  // a remembered path: containers keep their old key (the bare id)
  const pathKey = () => stored(`Path.${fm.volume ? `v:${fm.volume}` : fm.cid}`);

  function openFilesOf(value) {
    if (targetKey() !== value) selectTarget(value);
    setSection('files');
  }

  function selectTarget(value) {
    const text = String(value ?? '');
    const volume = text.startsWith('v:') ? text.slice(2) : null;
    const cid = volume ? null : (text.startsWith('c:') ? text.slice(2) : text) || null; // an old saved value is a bare id
    Object.assign(fm, { cid, volume, root: volume ? VOLUME_ROOT : '/', cwd: null, parent: null, entries: [], error: null, readOnly: false, partial: false, note: '' });
    fm.selected.clear();
    remember(stored(`Files.${hostId}`), targetKey() || null);
    renderFiles();
    if (hasTarget()) openStart();
  }

  // The Files section shows the last container or volume used on this host, else the first running container.
  function ensureFiles() {
    if (!connected() || (!containers.length && !volumes.length)) return;
    if (!hasTarget()) {
      const saved = recall(stored(`Files.${hostId}`)) ?? '';
      const savedVolume = saved.startsWith('v:') && findVolume(saved.slice(2));
      const savedContainer = findContainer(saved.replace(/^c:/, ''));
      const first = containers.find((c) => c.state === 'running') ?? containers[0];
      selectTarget(savedVolume ? saved : savedContainer ? `c:${savedContainer.id}` : first ? `c:${first.id}` : `v:${volumes[0].name}`);
    } else if (fm.cwd == null && !fm.loading && !fm.error) openStart();
  }

  async function openStart() {
    const saved = recall(pathKey());
    const ok = await loadFiles(saved || fm.root);
    if (!ok && saved && saved !== fm.root) loadFiles(fm.root);
  }

  async function loadFiles(dir, { keepSelection = false } = {}) {
    if (!hasTarget() || !connected()) return false;
    const token = ++fm.token;
    const url = fileUrl();
    const key = pathKey();
    fm.loading = true;
    renderFiles();
    try {
      const data = await api('POST', `${url}/list`, { path: dir });
      if (token !== fm.token) return false;
      const changedDir = data.path !== fm.cwd;
      Object.assign(fm, { cwd: data.path, parent: data.parent, readOnly: data.readOnly, partial: data.partial, note: data.note ?? '', error: null });
      fm.entries = data.entries.sort((a, b) => (a.dir === b.dir ? a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: 'base' }) : a.dir ? -1 : 1));
      if (changedDir || !keepSelection) fm.selected.clear();
      else for (const name of fm.selected) if (!entryOf(name)) fm.selected.delete(name);
      remember(key, fm.cwd);
      return true;
    } catch (err) {
      if (token !== fm.token) return false;
      if (fm.cwd == null) fm.error = err.message;
      toast(err.message, 'error');
      return false;
    } finally {
      if (token === fm.token) {
        fm.loading = false;
        renderFiles();
      }
    }
  }

  const pad = (n) => String(n).padStart(2, '0');
  function formatDate(ms) {
    if (!ms) return '';
    const d = new Date(ms);
    return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
  }

  function renderFiles() {
    const select = $('df-container');
    const current = targetKey();
    const option = (value, label) => `<option value="${escapeHtml(value)}" ${value === current ? 'selected' : ''}>${label}</option>`;
    select.innerHTML =
      (containers.length ? `<optgroup label="Containers">${containers.map((c) => option(`c:${c.id}`, `${escapeHtml(c.name)}  (${escapeHtml(c.state)})`)).join('')}</optgroup>` : '') +
        (volumes.length ? `<optgroup label="Volumes">${volumes.map((v) => option(`v:${v.name}`, `${escapeHtml(volumeLabel(v))}${v.kind !== 'local' ? `  (${escapeHtml(v.kind)})` : ''}`)).join('')}</optgroup>` : '') || '<option value="">No containers or volumes</option>';
    select.disabled = !containers.length && !volumes.length;
    const c = fm.volume ? findVolume(fm.volume) : findContainer(fm.cid);
    const note = $('df-note');
    note.textContent = !c
      ? ''
      : fm.volume
        ? `Volume ${volumeLabel(c)}, mounted at ${VOLUME_ROOT} in a small helper container (busybox) while you work in it.`
        : fm.readOnly
        ? `${/not running/.test(fm.note) ? 'Container is not running' : 'No shell in this container'}: this list was read from an archive${fm.partial ? ' and is incomplete (very large folder)' : ''}. Adding, uploading, editing and downloading work; ${/not running/.test(fm.note) ? 'start it to' : 'it cannot'} rename, delete or chmod.`
        : '';
    note.title = note.textContent;

    const input = $('df-path');
    if (document.activeElement !== input) input.value = fm.cwd ?? '';
    input.disabled = !c;
    const chosen = selectedEntries();
    for (const b of $('df-pane').querySelectorAll('[data-act]')) {
      const act = b.dataset.act;
      const single = act === 'edit' || act === 'rename' || act === 'chmod' || act === 'download';
      b.disabled =
        !c ||
        fm.loading ||
        fm.cwd == null ||
        (act === 'up' && fm.parent == null) ||
        (b.dataset.need && (!chosen.length || (single && chosen.length !== 1))) ||
        (act === 'edit' && chosen[0]?.dir) ||
        (b.dataset.live !== undefined && fm.readOnly);
    }
    $('df-pane').classList.toggle('loading', fm.loading);

    const rows = $('df-rows');
    const empty = $('df-empty');
    if (!c) {
      rows.innerHTML = '';
      empty.hidden = false;
      empty.innerHTML = containers.length || volumes.length ? '<p class="muted">Pick a container or a volume above.</p>' : '<b>No containers or volumes</b><p>Run a container or create a volume first.</p>';
      $('df-sel').textContent = '';
      return;
    }
    if (fm.error && fm.cwd == null) {
      rows.innerHTML = '';
      empty.hidden = false;
      empty.innerHTML = `<p class="form-error">${escapeHtml(fm.error)}</p><button class="btn small" data-act-root>Open ${escapeHtml(fm.root)}</button>`;
      return;
    }
    empty.hidden = !(fm.cwd != null && !fm.entries.length && !fm.loading);
    empty.innerHTML = '<p class="muted">This folder is empty. Drop files here to upload them.</p>';
    const up = fm.parent != null ? '<div class="frow up" data-up><span class="ficon up"></span><span class="fname">..</span><span></span><span></span><span></span><span></span></div>' : '';
    rows.innerHTML =
      up +
      fm.entries
        .map(
          (e) => `<div class="frow ${fm.selected.has(e.name) ? 'sel' : ''}" data-name="${escapeHtml(e.name)}" title="${escapeHtml(e.name)}${e.link ? ' (link)' : ''}">
            <span class="ficon ${e.dir ? 'dir' : 'file'}${e.link ? ' link' : ''}"></span>
            <span class="fname ellipsis">${escapeHtml(e.name)}</span>
            <span class="fsize">${e.dir ? '' : formatBytes(e.size)}</span>
            <span class="fdate">${formatDate(e.mtime)}</span>
            <span class="fperm">${escapeHtml(e.perms ?? '')}</span>
            <span class="fperm ellipsis">${escapeHtml(e.owner ?? '')}</span>
          </div>`,
        )
        .join('');
    const bytes = chosen.reduce((sum, e) => sum + (e.dir ? 0 : e.size ?? 0), 0);
    $('df-sel').textContent = chosen.length ? `${chosen.length} selected${bytes ? ` · ${formatBytes(bytes)}` : ''}` : `${fm.entries.length} item${fm.entries.length === 1 ? '' : 's'}`;
  }

  $('df-container').addEventListener('change', (e) => selectTarget(e.target.value));
  $('df-path').addEventListener('keydown', (e) => {
    if (e.key === 'Enter') {
      const p = e.target.value.trim();
      if (fm.volume && p !== VOLUME_ROOT && !p.startsWith(`${VOLUME_ROOT}/`)) toast(`Paths of a volume start with ${VOLUME_ROOT}`, 'error');
      else if (p.startsWith('/')) loadFiles(p);
      else toast('Type an absolute path, e.g. /etc', 'error');
    } else if (e.key === 'Escape') {
      e.target.value = fm.cwd ?? '';
      e.target.blur();
    }
  });

  function openEntry(e) {
    if (e.dir) loadFiles(joinPath(fm.cwd, e.name));
    else openEditor(joinPath(fm.cwd, e.name));
  }

  const list = $('df-list');
  list.addEventListener('click', (e) => {
    if (e.target.closest('[data-act-root]')) return loadFiles(fm.root);
    // a double click is read here, not from 'dblclick': the first click re-renders the rows, so that event would
    // go to a row that is no longer in the page
    const double = e.detail === 2 && !e.shiftKey && !e.ctrlKey && !e.metaKey;
    if (e.target.closest('[data-up]')) return double && fm.parent != null && loadFiles(fm.parent);
    const row = e.target.closest('.frow[data-name]');
    if (double && row) {
      const entry = entryOf(row.dataset.name);
      return entry && openEntry(entry);
    }
    if (!row) {
      if (!e.target.closest('.fhead')) {
        fm.selected.clear();
        renderFiles();
      }
      return;
    }
    const name = row.dataset.name;
    const names = fm.entries.map((x) => x.name);
    if (e.shiftKey && fm.anchor && names.includes(fm.anchor)) {
      const [a, b] = [names.indexOf(fm.anchor), names.indexOf(name)].sort((x, y) => x - y);
      if (!e.ctrlKey) fm.selected.clear();
      for (const n of names.slice(a, b + 1)) fm.selected.add(n);
    } else if (e.ctrlKey || e.metaKey) {
      if (fm.selected.has(name)) fm.selected.delete(name);
      else fm.selected.add(name);
      fm.anchor = name;
    } else {
      fm.selected = new Set([name]);
      fm.anchor = name;
    }
    renderFiles();
  });
  list.addEventListener('keydown', (e) => {
    if (e.target !== list) return;
    const chosen = selectedEntries();
    if (e.key === 'Enter' && chosen.length === 1) openEntry(chosen[0]);
    else if (e.key === 'Backspace' && fm.parent != null) loadFiles(fm.parent);
    else if (e.key === 'Delete' && chosen.length && !fm.readOnly) fileAction('delete');
    else if (e.key === 'F2' && chosen.length === 1 && !fm.readOnly) fileAction('rename');
    else if (e.key === 'F5') fileAction('refresh');
    else if (e.key === 'a' && (e.ctrlKey || e.metaKey)) {
      fm.selected = new Set(fm.entries.map((x) => x.name));
      renderFiles();
    } else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      const names = fm.entries.map((x) => x.name);
      if (!names.length) return;
      const at = names.indexOf(fm.anchor);
      const next = names[Math.max(0, Math.min(names.length - 1, at === -1 ? 0 : at + (e.key === 'ArrowDown' ? 1 : -1)))];
      fm.selected = new Set([next]);
      fm.anchor = next;
      renderFiles();
      list.querySelector(`.frow[data-name="${CSS.escape(next)}"]`)?.scrollIntoView({ block: 'nearest' });
    } else return;
    e.preventDefault();
  });

  // files dropped from Explorer are uploaded into the open folder
  list.addEventListener('dragover', (e) => {
    if (!hasTarget() || fm.cwd == null || ![...e.dataTransfer.types].includes('Files')) return;
    e.preventDefault();
    list.classList.add('drop');
  });
  list.addEventListener('dragleave', (e) => {
    if (!list.contains(e.relatedTarget)) list.classList.remove('drop');
  });
  list.addEventListener('drop', (e) => {
    list.classList.remove('drop');
    if (!hasTarget() || fm.cwd == null) return;
    e.preventDefault();
    const folders = [...e.dataTransfer.items].filter((i) => i.webkitGetAsEntry?.()?.isDirectory).length;
    if (folders) toast('Folders cannot be dropped here; drop the files inside them.', 'error');
    const files = [...e.dataTransfer.files].filter((f, i) => !e.dataTransfer.items[i]?.webkitGetAsEntry?.()?.isDirectory);
    if (files.length) uploadFiles(files);
  });

  $('df-pane').addEventListener('click', (e) => {
    const button = e.target.closest('button[data-act]');
    if (button && !button.disabled) fileAction(button.dataset.act);
  });
  $('df-upload').addEventListener('change', (e) => {
    const files = [...e.target.files];
    e.target.value = '';
    if (files.length) uploadFiles(files);
  });

  // url: fileUrl() of the container or volume, taken when the action started
  async function putFile(url, p, body, { create = false } = {}) {
    const res = await fetch(`${url}/upload?path=${encodeURIComponent(p)}${create ? '&create=1' : ''}`, {
      method: 'PUT',
      headers: { 'Content-Type': 'application/octet-stream' },
      body,
    });
    if (!res.ok) throw new Error((await res.json().catch(() => null))?.error || `${res.status} ${res.statusText}`);
  }

  async function uploadFiles(files) {
    const url = fileUrl();
    const dir = fm.cwd;
    const existing = new Set(fm.entries.map((e) => e.name));
    const clash = files.filter((f) => existing.has(f.name));
    if (clash.length) {
      const r = await ask({
        title: 'Already there',
        html: `<p>${clash.length} file${clash.length > 1 ? 's' : ''} already exist${clash.length > 1 ? '' : 's'} in <code>${escapeHtml(dir)}</code>:</p><ul class="clash">${clash.slice(0, 6).map((f) => `<li>${escapeHtml(f.name)}</li>`).join('')}</ul>`,
        buttons: [{ label: 'Overwrite', value: 'overwrite', kind: 'primary' }, ...(clash.length < files.length ? [{ label: 'Skip those', value: 'skip' }] : [])],
      });
      if (!r) return;
      if (r.button === 'skip') files = files.filter((f) => !existing.has(f.name));
    }
    const total = files.reduce((sum, f) => sum + f.size, 0);
    toast(`Uploading ${files.length} file${files.length > 1 ? 's' : ''} (${formatBytes(total)})...`);
    let done = 0;
    for (const file of files) {
      try {
        await putFile(url, joinPath(dir, file.name), file);
        done++;
      } catch (err) {
        toast(`${file.name}: ${err.message}`, 'error');
      }
    }
    if (done) toast(`Uploaded ${done} file${done > 1 ? 's' : ''}`, 'ok');
    if (fileUrl() === url && fm.cwd === dir) {
      await loadFiles(dir);
      fm.selected = new Set(files.map((f) => f.name).filter((n) => entryOf(n)));
      renderFiles();
    }
  }

  function download(p) {
    const a = document.createElement('a');
    a.href = `${fileUrl()}/download?path=${encodeURIComponent(p)}`;
    a.download = '';
    document.body.append(a);
    a.click();
    a.remove();
  }

  async function fileAction(act) {
    const chosen = selectedEntries();
    const one = chosen[0];
    const url = fileUrl();
    const dir = fm.cwd;
    if (act === 'up') return fm.parent != null && loadFiles(fm.parent);
    if (act === 'root') return loadFiles(fm.root);
    if (act === 'refresh') return loadFiles(dir, { keepSelection: true });
    if (act === 'upload') return $('df-upload').click();
    if (act === 'edit') return one && !one.dir && openEditor(joinPath(dir, one.name));
    if (act === 'download') return one && download(joinPath(dir, one.name));
    try {
      if (act === 'newfile' || act === 'mkdir') {
        const folder = act === 'mkdir';
        const r = await ask({ title: folder ? 'New folder' : 'New file', input: { label: `In ${dir}`, value: folder ? 'new-folder' : 'new-file.txt' }, buttons: [{ label: 'Create', value: 'ok', kind: 'primary' }] });
        const name = r?.value.trim();
        if (!name) return;
        if (/[/\0]/.test(name) || name === '.' || name === '..') return toast('A name cannot contain "/".', 'error');
        if (folder) await api('POST', `${url}/mkdir`, { path: joinPath(dir, name) });
        else await putFile(url, joinPath(dir, name), new Blob([]), { create: true });
        await loadFiles(dir);
        fm.selected = new Set([name]);
        fm.anchor = name;
        renderFiles();
        if (!folder) openEditor(joinPath(dir, name));
      } else if (act === 'rename') {
        const dot = one.dir ? -1 : one.name.lastIndexOf('.');
        const r = await ask({ title: 'Rename', input: { label: 'New name', value: one.name, select: [0, dot > 0 ? dot : one.name.length] }, buttons: [{ label: 'Rename', value: 'ok', kind: 'primary' }] });
        const name = r?.value.trim();
        if (!name || name === one.name) return;
        if (name.includes('/')) return toast('A name cannot contain "/".', 'error');
        await api('POST', `${url}/rename`, { from: joinPath(dir, one.name), to: joinPath(dir, name) });
        await loadFiles(dir);
        fm.selected = new Set([name]);
        renderFiles();
      } else if (act === 'chmod') {
        const mode = one.mode != null ? (one.mode & 0o7777).toString(8).padStart(3, '0') : '644';
        const r = await ask({
          title: 'Change permissions',
          html: `<p class="muted">${escapeHtml(one.name)} &middot; octal, e.g. 644 for files, 755 for folders and scripts</p>`,
          input: { label: 'Mode', value: mode },
          buttons: [{ label: 'Apply', value: 'ok', kind: 'primary' }],
        });
        if (!r) return;
        await api('POST', `${url}/chmod`, { path: joinPath(dir, one.name), mode: r.value.trim() });
        await loadFiles(dir, { keepSelection: true });
      } else if (act === 'delete') {
        if (!chosen.length) return;
        const what = chosen.length === 1 ? `<b>${escapeHtml(one.name)}</b>${one.dir ? ' and everything in it' : ''}` : `<b>${chosen.length} items</b>`;
        const r = await ask({
          title: fm.volume ? 'Delete from volume' : 'Delete from container',
          html: `<p>Delete ${what} from <b>${escapeHtml(targetName())}</b>? This cannot be undone.</p>`,
          buttons: [{ label: 'Delete', value: 'ok', kind: 'danger' }],
        });
        if (!r) return;
        await api('POST', `${url}/delete`, { paths: chosen.map((e) => joinPath(dir, e.name)) });
        toast(`Deleted ${chosen.length} item${chosen.length > 1 ? 's' : ''}`, 'ok');
        await loadFiles(dir);
      }
    } catch (err) {
      toast(err.message, 'error');
    }
  }

  // ---------- text editor (the shared file editor dialog, see editor/file-editor.js) ----------

  async function openEditor(p) {
    const url = fileUrl();
    let data;
    try {
      data = await api('POST', `${url}/read`, { path: p });
    } catch (err) {
      if (!/too big|binary|not UTF-8/.test(err.message)) return toast(err.message, 'error');
      const r = await ask({ title: 'Cannot edit here', html: `<p>${escapeHtml(err.message)}</p>`, buttons: [{ label: 'Download', value: 'dl', kind: 'primary' }] });
      if (r) download(p);
      return;
    }
    const host = hostId;
    const dir = data.path.slice(0, data.path.lastIndexOf('/')) || '/';
    openFileEditor({
      path: data.path,
      where: targetName(),
      info: `${data.owner ?? ''}${data.mode != null ? ` · ${(data.mode ?? 0).toString(8)}` : ''}`,
      content: data.content,
      save: (text) => putFile(url, data.path, new Blob([text])),
      onSaved: () => host === hostId && url === fileUrl() && dir === fm.cwd && loadFiles(dir, { keepSelection: true }),
    });
  }

  return { init, setServers, setState, show, hide, setTheme, focusSearch };
}

const remoteHint = (socket, group) => `Uses the saved SSH server: ${socket}. The SSH user must be allowed to use ${group}.`;

// The Podman view starts as a copy of the Docker view, its ids prefixed with "podman-" (docker-x becomes podman-x).
const podmanId = (id) => `podman-${id.replace(/^docker-/, '')}`;
{
  const copy = byId('view-docker').firstElementChild.cloneNode(true);
  for (const el of [copy, ...copy.querySelectorAll('[id]')]) if (el.id) el.id = podmanId(el.id);
  copy.querySelector('.docker-logo').className = 'podman-logo';
  copy.querySelector('#podman-host').title = 'Where Podman runs: this machine or a saved SSH server';
  byId('view-podman').append(copy);
}

export const dockerMenu = createEngineMenu({
  key: 'docker',
  name: 'Docker',
  cli: 'docker',
  color: '#2496ed',
  id: (id) => id,
  localDetail: (linux) => (linux ? 'Docker Engine' : 'Docker Desktop'),
  metaLocal: 'dockerLocal',
  localText: (linux) => (linux ? 'Docker Engine on this machine (<code>/var/run/docker.sock</code>, or a rootless Docker\'s socket)' : 'Docker Desktop (or Docker Engine) on this PC'),
  localHint: (linux) => (linux ? 'When your user may not open the socket (not in the <code>docker</code> group), Neximus reaches it through sudo and asks for the password.' : ''),
  localSshHint:
    'Set by <code>DOCKER_HOST</code>. The host may be a <code>~/.ssh/config</code> alias: its HostName, User, IdentityFile and ProxyCommand (e.g. <code>cloudflared access ssh</code>) are used. Log in with a key or ssh-agent.',
  remoteHint: remoteHint('the docker socket is forwarded over SSH, or <code>docker system dial-stdio</code> runs there', 'Docker (the <code>docker</code> group)'),
});

export const podmanMenu = createEngineMenu({
  key: 'podman',
  name: 'Podman',
  cli: 'podman',
  color: '#892ca0',
  id: podmanId,
  localDetail: (linux) => (linux ? 'Podman' : 'Podman machine'),
  localText: (linux) => (linux ? 'Podman on this machine, through its API socket (<code>systemctl --user enable --now podman.socket</code>)' : 'The Podman machine on this PC (Podman Desktop or <code>podman machine start</code>)'),
  localHint: (linux) =>
    linux
      ? 'Your own rootless socket first, then the rootful one (<code>/run/podman/podman.sock</code>), which Neximus reaches through sudo. Set <code>CONTAINER_HOST</code> before starting Neximus to use another socket.'
      : 'Set <code>CONTAINER_HOST</code> before starting Neximus to use another pipe or a <code>tcp://</code> address.',
  remoteHint: remoteHint('Podman\'s API socket (<code>podman.sock</code>) is forwarded over SSH, or reached with socat, python3 or nc there', 'it (rootless: <code>systemctl --user enable --now podman.socket</code>)'),
});
