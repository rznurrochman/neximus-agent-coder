import { api } from './api.js';
import { renderMarkdown } from './markdown.js';
import { toast } from './ui.js';
import { confirmBox, copyText, esc, every, fail, fetchDownload, formDialog, pickTextFile, preHtml, saveText, tabsHtml } from './wp6a-common.js';

// SSH Help (the Help panel of the desktop SSH menu, as a page): ready commands and scripts for maintaining servers
// (bilingual catalogue), runbooks, a visual health report, one command on several servers, and an agent CLI that
// writes a command. A command is typed into the server's open SSH terminal WITHOUT Enter (the SSH page shows it),
// so it is checked before it runs; parameters are asked first (pre-filled from the server's variables), a dangerous
// command asks once more, a program the server lacks is said before. API: /api/sshhelp/... (pages_access/sshhelp.rs).

const PAGE = 30;
const TABS = [
  ['cmd', 'Commands', 'Perintah'],
  ['rb', 'Runbooks', 'Runbook'],
  ['health', 'Health', 'Kesehatan'],
  ['multi', 'Several servers', 'Banyak server'],
  ['ai', 'AI', 'AI'],
];

export function sshHelpPage(container) {
  const st = {
    visible: false,
    lang: recall('neximus.sshhelp.lang', 'en') === 'id' ? 'id' : 'en',
    tab: recall('neximus.sshhelp.tab', 'cmd'),
    cat: 'all',
    query: '',
    limit: PAGE,
    catalog: null,
    servers: [],
    server: recall('neximus.sshhelp.server', ''),
    probes: {},
    probing: false,
    probeErr: {},
    history: [],
    runbook: null,
    ticks: [],
    health: {},
    healthBusy: false,
    healthErr: '',
    multiSel: new Set(),
    multiCmd: '',
    multiRoot: false,
    multiJob: null,
    multiRes: null,
    ai: { agents: null, agent: 0, req: '', job: null, answer: null, err: '' },
  };
  const tr = (en, id) => (st.lang === 'id' ? id : en);
  const T = (t) => (t ? (st.lang === 'id' && t.id?.trim() ? t.id : t.en || t.id || '') : '');

  container.classList.add('wp-page', 'sshhelp-page');
  container.innerHTML = `
    <section class="wp-main">
      <div class="files-bar wp-bar">
        <span class="wp-logo" aria-hidden="true"><svg viewBox="0 0 24 24"><rect x="3" y="4" width="18" height="16" rx="2"/><path d="m7 10 3 2-3 2M12 15h3"/></svg></span>
        <b class="wp-title">SSH Help</b>
        <select data-el="server" title="The server: commands go to its SSH terminal"></select>
        <span class="wp-small" data-el="probe"></span>
        <span class="spacer"></span>
        <button class="btn small" data-act="vars" title="Values of {{marks}} for this server">Variables…</button>
        <button class="btn small" data-act="lang" title="English / Bahasa Indonesia"></button>
      </div>
      <nav class="docker-tabs wp-tabs" data-el="tabs"></nav>
      <div class="wp-body" data-el="body"></div>
    </section>`;
  const $ = (n) => container.querySelector(`[data-el="${n}"]`);
  const body = $('body');

  const server = () => st.servers.find((s) => s.id === st.server) ?? null;
  const probe = () => st.probes[st.server] ?? server()?.probe ?? null;
  const family = () => probe()?.family ?? 'unknown';

  // ---------- loading ----------

  async function loadAll() {
    const [cat, srv] = await Promise.all([api('GET', '/api/sshhelp/catalog'), api('GET', '/api/sshhelp/servers')]);
    st.catalog = cat;
    st.servers = srv.servers;
    for (const s of st.servers) if (s.probe && !st.probes[s.id]) st.probes[s.id] = s.probe;
    if (!st.servers.some((s) => s.id === st.server)) st.server = st.servers.find((s) => s.live)?.id ?? st.servers[0]?.id ?? '';
    renderBar();
    if (st.server && !st.probes[st.server]) runProbe(false);
  }

  async function loadServers() {
    const srv = await api('GET', '/api/sshhelp/servers');
    st.servers = srv.servers;
    renderBar();
  }

  async function runProbe(force) {
    const id = st.server;
    if (!id || st.probing) return;
    st.probing = true;
    renderBar();
    try {
      st.probes[id] = await api('POST', `/api/sshhelp/probe/${encodeURIComponent(id)}`, { force });
      delete st.probeErr[id];
    } catch (err) {
      st.probeErr[id] = err.message.split('\n')[0].slice(0, 140);
    }
    st.probing = false;
    renderBar();
    if (st.tab === 'cmd' || st.tab === 'rb') render();
  }

  // ---------- the bar ----------

  function renderBar() {
    $('server').innerHTML = st.servers.length
      ? st.servers.map((s) => `<option value="${esc(s.id)}"${s.id === st.server ? ' selected' : ''}>${s.live ? '● ' : ''}${esc(s.name)} (${esc(s.target)})</option>`).join('')
      : `<option value="">${tr('No SSH server: add one in the SSH menu', 'Belum ada server SSH: tambahkan di menu SSH')}</option>`;
    const p = probe();
    const s = server();
    let info = '';
    if (st.probing) info = `<span class="muted">${tr('probing…', 'memeriksa…')}</span>`;
    else if (st.probeErr[st.server]) info = `<span class="wp-bad" title="${esc(st.probeErr[st.server])}">✗ ${esc(st.probeErr[st.server].slice(0, 60))}</span> <button class="btn tiny" data-act="probe">${tr('Retry', 'Ulangi')}</button>`;
    else if (p) info = `<span class="wp-chip good" title="${esc(p.pretty)}">${esc(p.familyLabel || p.pretty || 'Linux')}</span> <span class="wp-chip">${esc(p.user)}${p.root ? ' · root' : p.sudoNoPass ? ' · sudo' : p.sudo ? ' · sudo (password)' : ' · no sudo'}</span> <button class="btn tiny" data-act="probe" title="${tr('Probe again', 'Periksa lagi')}">&#8635;</button>`;
    if (s && !s.live) info += ` <span class="wp-chip warn" title="${tr('Open its terminal in the SSH menu to send commands to it', 'Buka terminalnya di menu SSH untuk mengirim perintah')}">${tr('terminal not open', 'terminal belum dibuka')}</span>`;
    $('probe').innerHTML = info;
    container.querySelector('[data-act=lang]').textContent = st.lang === 'id' ? 'ID' : 'EN';
    $('tabs').innerHTML = tabsHtml(TABS.map(([k, en, id]) => [k, tr(en, id)]), st.tab);
  }

  // ---------- rendering ----------

  function render() {
    renderBar();
    if (!st.catalog) {
      body.innerHTML = '<div class="wp-skel"></div><div class="wp-skel"></div>';
      return;
    }
    if (st.tab === 'cmd') renderCommands();
    else if (st.tab === 'rb') renderRunbooks();
    else if (st.tab === 'health') renderHealth();
    else if (st.tab === 'multi') renderMulti();
    else renderAi();
  }

  const snippetsAll = () => st.catalog.snippets;

  function renderCommands() {
    const c = st.catalog;
    const fav = new Set(c.favorites);
    const counts = { all: c.snippets.length, fav: c.snippets.filter((s) => fav.has(s.id)).length, mine: c.snippets.filter((s) => s.custom).length };
    for (const cat of c.categories) counts[cat.key] = c.snippets.filter((s) => s.cat === cat.key).length;
    const cats = [
      ['all', tr('All', 'Semua')],
      ['fav', `★ ${tr('Favourites', 'Favorit')}`],
      ['recent', tr('Recently sent', 'Terakhir dikirim')],
      ['mine', tr('My snippets', 'Perintah saya')],
      ...c.categories.map((x) => [x.key, T(x.title)]),
    ];
    let list = [];
    let extra = '';
    if (st.cat === 'recent') {
      list = null;
    } else {
      list = snippetsAll().filter((s) => (st.cat === 'all' ? true : st.cat === 'fav' ? fav.has(s.id) : st.cat === 'mine' ? s.custom : s.cat === st.cat));
      const q = st.query.toLowerCase().split(/\s+/).filter(Boolean);
      if (q.length) list = list.filter((s) => q.every((w) => `${s.title.en} ${s.title.id} ${s.desc.en} ${s.desc.id} ${s.cmd} ${s.debian ?? ''} ${s.rhel ?? ''} ${(s.tags ?? []).join(' ')} ${s.cat}`.toLowerCase().includes(w)));
      if (st.cat === 'mine')
        extra = `<div class="wp-tools"><button class="btn small primary" data-act="new-snippet">+ ${tr('New snippet', 'Perintah baru')}</button><button class="btn small" data-act="import">${tr('Import…', 'Impor…')}</button><button class="btn small" data-act="export">${tr('Export', 'Ekspor')}</button></div>`;
    }
    const keepFocus = document.activeElement?.dataset?.el === 'q';
    body.innerHTML = `<div class="sh-layout">
      <select class="sh-catsel" data-el="catsel">${cats.map(([k, l]) => `<option value="${esc(k)}"${k === st.cat ? ' selected' : ''}>${esc(l)}${counts[k] !== undefined ? ` (${counts[k]})` : ''}</option>`).join('')}</select>
      <nav class="sh-cats">${cats.map(([k, l]) => `<button type="button" data-cat="${esc(k)}" class="${k === st.cat ? 'active' : ''}">${esc(l)}${counts[k] !== undefined ? `<b>${counts[k]}</b>` : ''}</button>`).join('')}</nav>
      <div class="wp-list">
        <div class="wp-tools"><input type="search" data-el="q" placeholder="${tr('Search commands…  ( / )', 'Cari perintah…  ( / )')}" value="${esc(st.query)}" spellcheck="false" /><span class="spacer"></span>${st.cat === 'mine' ? '' : `<button class="btn small" data-act="new-snippet">+ ${tr('My snippet', 'Perintah saya')}</button>`}</div>
        ${extra}
        ${list === null ? historyHtml() : list.length ? list.slice(0, st.limit).map((s) => card(s, fav.has(s.id))).join('') + (list.length > st.limit ? `<button class="btn" data-act="more">${tr('Show more', 'Tampilkan lagi')} (${list.length - st.limit})</button>` : '') : `<div class="wp-empty">${tr('Nothing matches.', 'Tidak ada yang cocok.')}</div>`}
      </div></div>`;
    if (keepFocus) {
      const i = $('q');
      i.focus();
      i.setSelectionRange(i.value.length, i.value.length);
    }
  }

  function variantsOf(s) {
    const v = s.variants?.[family()] ?? s.variants?.unknown ?? [];
    return v;
  }

  function card(s, isFav, ref = s.id) {
    const vars = variantsOf(s);
    // favourites, Several servers and copies are for the cards of the list (not a runbook step, the history, the AI)
    const listed = ref === s.id && snippetsAll().some((x) => x.id === ref);
    const p = probe();
    const missing = p && s.needs?.length ? s.needs.filter((n) => p.asked.includes(n) && !p.has.includes(n)) : [];
    const explain = s.explain?.length ? `<ul class="sh-explain">${s.explain.map((x) => `<li><code>${esc(x.part)}</code> ${esc(st.lang === 'id' && x.id ? x.id : x.en || x.id)}</li>`).join('')}</ul>` : '';
    return `<div class="wp-card sh-card">
      <div class="sh-title"><h4>${esc(T(s.title))}</h4>
        ${s.danger ? `<span class="wp-chip bad">${tr('dangerous', 'berbahaya')}</span>` : ''}${s.sudo ? '<span class="wp-chip">root</span>' : ''}${s.custom ? `<span class="wp-chip">${tr('mine', 'saya')}</span>` : ''}
        ${missing.length ? `<span class="wp-chip warn" title="${tr('This server lacks', 'Server ini tidak punya')}: ${esc(missing.join(', '))}">${tr('missing', 'kurang')}: ${esc(missing.join(', '))}</span>` : ''}
        ${listed ? `<button type="button" class="sh-fav${isFav ? ' on' : ''}" data-fav="${esc(s.id)}" title="${tr('Favourite', 'Favorit')}">${isFav ? '★' : '☆'}</button>` : ''}</div>
      ${T(s.desc) ? `<div class="muted wp-small">${esc(T(s.desc))}</div>` : ''}
      ${vars
        .map(
          (v, i) => `<div class="sh-variant">${v.label ? `<span class="muted wp-small">${esc(v.label)}</span>` : ''}${preHtml(v.cmd)}
          <div class="wp-actions"><button class="btn small primary" data-send="${esc(ref)}#${i}">${tr('Send to terminal', 'Kirim ke terminal')}</button><button class="btn small" data-copycmd="${esc(ref)}#${i}">${tr('Copy', 'Salin')}</button>${
            listed ? `<button class="btn small" data-tomulti="${esc(ref)}#${i}" title="${tr('Run it on several servers', 'Jalankan di banyak server')}">${tr('Several servers', 'Banyak server')}</button>` : ''
          }</div></div>`,
        )
        .join('')}
      ${explain}
      ${s.custom && listed ? `<div class="wp-actions"><button class="btn tiny" data-edit-snippet="${esc(s.id)}">${tr('Edit', 'Ubah')}</button><button class="btn tiny" data-dup-snippet="${esc(s.id)}">${tr('Duplicate', 'Duplikat')}</button><button class="btn tiny danger" data-del-snippet="${esc(s.id)}">${tr('Delete', 'Hapus')}</button></div>` : ''}
      ${!s.custom && listed ? `<div class="wp-actions"><button class="btn tiny" data-dup-snippet="${esc(s.id)}">${tr('Copy to my snippets', 'Salin ke perintah saya')}</button></div>` : ''}
    </div>`;
  }

  function historyHtml() {
    if (!st.history.length) return `<div class="wp-empty">${tr('Nothing sent yet.', 'Belum ada yang dikirim.')}</div>`;
    return st.history
      .map((h, i) => `<div class="wp-card"><div class="wp-card-head"><b>${esc(h.title || h.cmd.split('\n')[0])}</b><span class="muted wp-small">${esc(h.serverName)} · ${esc(new Date(h.at).toLocaleString())}</span></div>${preHtml(h.cmd, 'small')}<div class="wp-actions"><button class="btn small primary" data-hsend="${i}">${tr('Send again', 'Kirim lagi')}</button><button class="btn small" data-hcopy="${i}">${tr('Copy', 'Salin')}</button></div></div>`)
      .join('');
  }

  // a reference of a card: a snippet id, "rb:<runbook>:<step>", "hist:<index>" or "ai"
  function resolve(ref) {
    if (ref.startsWith('rb:')) {
      const [, rid, i] = ref.split(':');
      const rb = st.catalog.runbooks.find((r) => r.id === rid);
      const s = rb?.steps[Number(i)];
      return s ? { ...s, id: ref, title: s.title, desc: s.text } : null;
    }
    if (ref.startsWith('hist:')) {
      const h = st.history[Number(ref.slice(5))];
      return h ? { id: ref, title: { en: h.title, id: h.title }, cmd: h.cmd, variants: { unknown: [{ label: '', cmd: h.cmd, marks: [] }] } } : null;
    }
    if (ref === 'ai') {
      const a = st.ai.answer;
      return a ? { id: 'ai', title: { en: st.ai.req, id: st.ai.req }, cmd: a.command, danger: a.danger, sudo: a.sudo, variants: a.variants } : null;
    }
    return snippetsAll().find((s) => s.id === ref) ?? null;
  }

  // ---------- sending ----------

  async function prepared(refAndIndex, action) {
    const [ref, vi] = splitRef(refAndIndex);
    const s = resolve(ref);
    if (!s) return null;
    const v = ref.startsWith('hist:') ? s.variants.unknown[0] : variantsOf(s)[vi] ?? (s.variants?.unknown ?? [])[vi];
    if (!v) return null;
    const cmd = await askParams(s, v, action);
    return cmd === null ? null : { s, cmd };
  }

  const splitRef = (x) => {
    const i = x.lastIndexOf('#');
    return i < 0 ? [x, 0] : [x.slice(0, i), Number(x.slice(i + 1)) || 0];
  };

  async function askParams(s, v, action) {
    const marks = v.marks ?? [];
    if (!marks.length) return v.cmd;
    let vars = {};
    if (st.server) vars = (await api('GET', `/api/sshhelp/vars/${encodeURIComponent(st.server)}`).catch(() => ({ vars: {} }))).vars ?? {};
    const params = s.params ?? [];
    const r = await formDialog({
      title: T(s.title) || tr('Parameters', 'Parameter'),
      body: `${preHtml(v.cmd, 'small')}${marks
        .map((m, i) => {
          const p = params.find((x) => x.name === m);
          const value = vars[m] ?? p?.default ?? '';
          return `<label class="field"><span>${esc(p ? T(p.label) || m : m.replace(/_/g, ' '))} <code class="muted">{{${esc(m)}}}</code></span><input name="m_${esc(m)}" value="${esc(value)}" spellcheck="false"${i === 0 ? ' autofocus' : ''} /></label>`;
        })
        .join('')}${st.server ? `<label class="check small"><input type="checkbox" name="remember" /><span>${tr('Remember these values for this server', 'Ingat nilai ini untuk server ini')}</span></label>` : ''}`,
      buttons: [{ label: action, value: 'ok', kind: 'primary' }],
    });
    if (!r) return null;
    let cmd = v.cmd;
    const values = {};
    for (const m of marks) {
      values[m] = r.values[`m_${m}`];
      if (values[m] !== '') cmd = cmd.split(`{{${m}}}`).join(values[m]);
    }
    if (r.values.remember && st.server) {
      const next = { ...vars };
      for (const [k, x] of Object.entries(values)) if (x !== '') next[k] = x;
      api('PUT', `/api/sshhelp/vars/${encodeURIComponent(st.server)}`, { vars: next }).catch(fail);
    }
    return cmd;
  }

  async function send(refAndIndex) {
    if (!st.server) return toast(tr('Pick a server first.', 'Pilih server dulu.'), 'error');
    const p = await prepared(refAndIndex, tr('Send', 'Kirim'));
    if (!p) return;
    const { s, cmd } = p;
    try {
      const c = await api('POST', '/api/sshhelp/check', { server: st.server, cmd, needs: s.needs ?? [], sudo: !!s.sudo, danger: !!s.danger });
      if (c.problems.length && !(await confirmBox(tr('Send anyway?', 'Tetap kirim?'), `${tr('This server seems to lack what the command needs:', 'Server ini sepertinya tidak punya yang dibutuhkan perintah ini:')}\n\n${c.problems.join(', ')}`, { ok: tr('Send', 'Kirim') }))) return;
      if (c.dangerous && !(await confirmBox(tr('A dangerous command', 'Perintah berbahaya'), `${tr('It can change or remove things on the server.', 'Perintah ini bisa mengubah atau menghapus sesuatu di server.')}\n\n${cmd}\n\n${tr('It is typed into the terminal without Enter: you still press Enter yourself.', 'Perintah diketik ke terminal tanpa Enter: Anda tetap menekan Enter sendiri.')}`, { ok: tr('Type it', 'Ketik'), danger: true }))) return;
      await api('POST', '/api/sshhelp/send', { server: st.server, cmd, title: T(s.title) });
      toast(tr('Typed into the terminal of the SSH page: check it, then press Enter there.', 'Sudah diketik ke terminal di halaman SSH: periksa, lalu tekan Enter di sana.'), 'ok');
      loadHistory();
    } catch (err) {
      await copyText(cmd, tr('Copied instead', 'Disalin sebagai gantinya'));
      const r = await formDialog({
        title: tr('Not sent', 'Tidak terkirim'),
        body: `<p class="wp-dialog-text">${esc(err.message)}</p><p class="wp-dialog-text">${tr('The command was copied: paste it in a terminal yourself, or open the server in the SSH menu and send it again.', 'Perintah sudah disalin: tempel sendiri di terminal, atau buka server di menu SSH lalu kirim lagi.')}</p>`,
        buttons: [{ label: tr('Open the SSH menu', 'Buka menu SSH'), value: 'ssh', kind: 'primary' }],
        cancel: tr('Close', 'Tutup'),
      });
      if (r?.button === 'ssh') document.querySelector('.view-tab[data-view="ssh"]')?.click();
    }
  }

  async function copy(refAndIndex) {
    const p = await prepared(refAndIndex, tr('Copy', 'Salin'));
    if (p) copyText(p.cmd, tr('Command copied', 'Perintah disalin'));
  }

  async function loadHistory() {
    try {
      st.history = (await api('GET', '/api/sshhelp/history')).history;
      if (st.tab === 'cmd' && st.cat === 'recent') renderCommands();
    } catch {
      // the list stays
    }
  }

  // ---------- the user's snippets ----------

  async function editSnippet(existing) {
    const s = existing ?? { title: { en: '', id: '' }, desc: { en: '', id: '' }, cat: 'mine', cmd: '', debian: '', rhel: '', danger: false, sudo: false, needs: [], tags: [] };
    const cats = [['mine', tr('My snippets', 'Perintah saya')], ...st.catalog.categories.map((c) => [c.key, T(c.title)])];
    const r = await formDialog({
      title: existing?.custom ? tr('Edit snippet', 'Ubah perintah') : tr('New snippet', 'Perintah baru'),
      wide: true,
      body: `<div class="wp-form">
        <label class="field"><span>${tr('Title (English)', 'Judul (Inggris)')}</span><input name="ten" value="${esc(s.title.en)}" autofocus /></label>
        <label class="field"><span>${tr('Title (Indonesian)', 'Judul (Indonesia)')}</span><input name="tid" value="${esc(s.title.id)}" /></label>
        <label class="field"><span>${tr('Description (English)', 'Keterangan (Inggris)')}</span><input name="den" value="${esc(s.desc?.en ?? '')}" /></label>
        <label class="field"><span>${tr('Description (Indonesian)', 'Keterangan (Indonesia)')}</span><input name="did" value="${esc(s.desc?.id ?? '')}" /></label>
        <label class="field"><span>${tr('Category', 'Kategori')}</span><select name="cat">${cats.map(([k, l]) => `<option value="${esc(k)}"${k === s.cat ? ' selected' : ''}>${esc(l)}</option>`).join('')}</select></label>
        <label class="field"><span>${tr('Programs it needs', 'Program yang dibutuhkan')}</span><input name="needs" value="${esc((s.needs ?? []).join(' '))}" placeholder="docker jq" /></label>
        <label class="field wide"><span>${tr('Command (all distros)', 'Perintah (semua distro)')} <small class="muted">{{name}} = ${tr('a parameter', 'parameter')}</small></span><textarea class="wp-code" name="cmd" rows="4" spellcheck="false">${esc(s.cmd)}</textarea></label>
        <label class="field"><span>${tr('Debian / Ubuntu only', 'Khusus Debian / Ubuntu')}</span><textarea class="wp-code" name="debian" rows="2" spellcheck="false">${esc(s.debian ?? '')}</textarea></label>
        <label class="field"><span>${tr('RHEL / Rocky / Alma only', 'Khusus RHEL / Rocky / Alma')}</span><textarea class="wp-code" name="rhel" rows="2" spellcheck="false">${esc(s.rhel ?? '')}</textarea></label>
        <label class="field"><span>${tr('Tags', 'Tag')}</span><input name="tags" value="${esc((s.tags ?? []).join(' '))}" /></label>
        <div class="wp-checks"><label class="check"><input type="checkbox" name="danger"${s.danger ? ' checked' : ''} /><span>${tr('Dangerous (ask before sending)', 'Berbahaya (tanya sebelum kirim)')}</span></label><label class="check"><input type="checkbox" name="sudo"${s.sudo ? ' checked' : ''} /><span>${tr('Needs root', 'Perlu root')}</span></label></div>
      </div>`,
      buttons: [{ label: tr('Save', 'Simpan'), value: 'save', kind: 'primary' }],
    });
    if (!r) return;
    const v = r.values;
    const words = (t) => t.split(/[\s,]+/).filter(Boolean);
    try {
      await api('POST', '/api/sshhelp/snippets', {
        ...(existing?.custom ? { id: existing.id, params: existing.params ?? [] } : {}),
        title: { en: v.ten, id: v.tid },
        desc: { en: v.den, id: v.did },
        cat: v.cat,
        cmd: v.cmd,
        debian: v.debian,
        rhel: v.rhel,
        danger: v.danger,
        sudo: v.sudo,
        needs: words(v.needs),
        tags: words(v.tags),
      });
      toast(tr('Saved', 'Tersimpan'), 'ok');
      st.catalog = await api('GET', '/api/sshhelp/catalog');
      render();
    } catch (err) {
      fail(err);
    }
  }

  // ---------- runbooks ----------

  function renderRunbooks() {
    const c = st.catalog;
    if (!st.runbook) {
      body.innerHTML = `<p class="muted">${tr('Step-by-step guides for common jobs: tick the steps as you go (kept per server).', 'Panduan langkah demi langkah untuk pekerjaan umum: centang langkah yang sudah dikerjakan (disimpan per server).')}</p>
        <div class="wp-grid">${c.runbooks.map((rb) => `<div class="wp-card"><h4>${esc(T(rb.title))}</h4><div class="muted wp-small">${esc(T(rb.desc))}</div><div class="muted wp-small">${rb.steps.length} ${tr('steps', 'langkah')}</div><div class="wp-actions"><button class="btn small primary" data-rb="${esc(rb.id)}">${tr('Open', 'Buka')}</button></div></div>`).join('')}</div>`;
      return;
    }
    const rb = c.runbooks.find((r) => r.id === st.runbook);
    if (!rb) {
      st.runbook = null;
      return renderRunbooks();
    }
    const done = new Set(st.ticks);
    body.innerHTML = `<div class="wp-tools"><button class="btn small" data-rb="">&#8592; ${tr('All runbooks', 'Semua runbook')}</button><b>${esc(T(rb.title))}</b><span class="spacer"></span><span class="muted">${done.size}/${rb.steps.length}</span><button class="btn small" data-act="rb-reset">${tr('Start over', 'Mulai lagi')}</button></div>
      <p class="muted">${esc(T(rb.desc))}</p>
      <div class="wp-list">${rb.steps
        .map((step, i) => {
          const s = { ...step, id: `rb:${rb.id}:${i}`, title: step.title, desc: step.text };
          const vars = variantsOf(s);
          return `<div class="sh-step${done.has(i) ? ' done' : ''}">
            <label class="check"><input type="checkbox" data-tick="${i}"${done.has(i) ? ' checked' : ''} /><b>${i + 1}. ${esc(T(step.title))}</b></label>
            ${T(step.text) ? `<div class="wp-md">${renderMarkdown(T(step.text))}</div>` : ''}
            ${
              step.hasCommand
                ? vars
                    .map(
                      (v, vi) =>
                        `<div class="sh-variant">${v.label ? `<span class="muted wp-small">${esc(v.label)}</span>` : ''}${preHtml(v.cmd)}<div class="wp-actions"><button class="btn small primary" data-send="${esc(s.id)}#${vi}">${tr('Send to terminal', 'Kirim ke terminal')}</button><button class="btn small" data-copycmd="${esc(s.id)}#${vi}">${tr('Copy', 'Salin')}</button></div></div>`,
                    )
                    .join('')
                : ''
            }
            ${T(step.read) ? `<div class="muted wp-small">${esc(T(step.read))}</div>` : ''}
          </div>`;
        })
        .join('')}</div>`;
  }

  async function openRunbook(id) {
    st.runbook = id || null;
    st.ticks = [];
    if (id && st.server) {
      try {
        st.ticks = (await api('GET', `/api/sshhelp/runbooks/${encodeURIComponent(st.server)}/${encodeURIComponent(id)}`)).done ?? [];
      } catch {
        st.ticks = [];
      }
    }
    renderRunbooks();
  }

  // ---------- health ----------

  function renderHealth() {
    const h = st.health[st.server];
    body.innerHTML = `<div class="wp-tools"><button class="btn small primary" data-act="health"${st.healthBusy || !st.server ? ' disabled' : ''}>${st.healthBusy ? tr('Reading…', 'Membaca…') : tr('Check the health', 'Periksa kesehatan')}</button>${h ? `<span class="muted">${esc(h.host)} · ${esc(h.os)} · ${tr('up', 'menyala')} ${esc(h.uptime)} · ${esc(new Date(h.at).toLocaleString())}</span><span class="spacer"></span><button class="btn small" data-act="health-copy">${tr('Copy as Markdown', 'Salin sebagai Markdown')}</button><button class="btn small" data-act="health-save">${tr('Download', 'Unduh')}</button>` : ''}</div>
      ${st.healthErr ? `<div class="wp-error">${esc(st.healthErr)}</div>` : ''}
      ${
        h
          ? `<div class="wp-card"><b class="${h.overall === 'good' ? 'wp-good' : h.overall === 'bad' ? 'wp-bad' : h.overall === 'warn' ? 'wp-warnc' : 'muted'}">${h.overall === 'good' ? tr('✓ Healthy', '✓ Sehat') : h.overall === 'bad' ? tr('✗ Needs attention now', '✗ Perlu ditangani sekarang') : tr('! Worth a look', '! Perlu dilihat')}</b></div>
        <div class="sh-health">${h.cards.map((c) => `<div class="wp-card" data-level="${esc(c.level)}"><span class="muted wp-small">${esc(c.title)}</span><span class="big">${esc(c.value)}</span><span class="muted wp-small">${esc(c.detail)}</span></div>`).join('')}</div>`
          : `<div class="wp-empty">${tr('One read-only command reads the load, memory, disks, failed services, updates and the reboot flag.', 'Satu perintah baca-saja membaca beban, memori, disk, layanan gagal, pembaruan dan tanda reboot.')}</div>`
      }`;
  }

  async function runHealth() {
    const id = st.server;
    st.healthBusy = true;
    st.healthErr = '';
    renderHealth();
    try {
      st.health[id] = await api('POST', `/api/sshhelp/health/${encodeURIComponent(id)}?lang=${st.lang}`);
    } catch (err) {
      st.healthErr = err.message;
    }
    st.healthBusy = false;
    if (st.tab === 'health') renderHealth();
  }

  // ---------- several servers ----------

  function renderMulti() {
    const res = st.multiRes;
    body.innerHTML = `<p class="muted">${tr('One command on several servers at once (in the background, not in a terminal: no questions can be answered). The output of each comes back here.', 'Satu perintah di banyak server sekaligus (di latar, bukan di terminal: tidak bisa menjawab pertanyaan). Hasil tiap server kembali ke sini.')}</p>
      <div class="sh-servers">${st.servers.map((s) => `<label class="check"><input type="checkbox" data-msel="${esc(s.id)}"${st.multiSel.has(s.id) ? ' checked' : ''} /><span>${esc(s.name)}</span></label>`).join('') || `<span class="muted">${tr('No SSH server.', 'Tidak ada server SSH.')}</span>`}</div>
      <textarea class="wp-code" data-el="mcmd" rows="4" placeholder="uptime; df -h /" spellcheck="false">${esc(st.multiCmd)}</textarea>
      <div class="wp-tools"><label class="check small"><input type="checkbox" data-el="mroot"${st.multiRoot ? ' checked' : ''} /><span>${tr('As root (sudo)', 'Sebagai root (sudo)')}</span></label><span class="spacer"></span><button class="btn small primary" data-act="multi"${st.multiJob ? ' disabled' : ''}>${st.multiJob ? tr('Running…', 'Berjalan…') : tr('Run on the ticked servers', 'Jalankan di server yang dicentang')}</button>${res ? `<button class="btn small" data-act="multi-copy">${tr('Copy all', 'Salin semua')}</button>` : ''}</div>
      ${res ? res.rows.map((r) => `<div class="wp-card"><div class="wp-card-head"><b>${esc(r.name)}</b><span class="${r.running ? 'muted' : r.error || r.code ? 'wp-bad' : 'wp-good'}">${r.running ? tr('running…', 'berjalan…') : r.error ? '✗' : `exit ${r.code}`}</span></div>${r.error ? `<div class="wp-bad">${esc(r.error)}</div>` : r.running ? '' : preHtml(r.output || '(no output)', 'small')}</div>`).join('') : ''}`;
  }

  function multiText() {
    const r = st.multiRes;
    return `$ ${r.cmd}\n${r.rows.map((x) => `\n## ${x.name}\n${x.running ? '(running)' : x.error ? `(${x.error})` : `(exit ${x.code})\n${(x.output || '').trimEnd()}`}`).join('\n')}`;
  }

  async function runMulti() {
    st.multiCmd = $('mcmd')?.value ?? st.multiCmd;
    const cmd = st.multiCmd.trim();
    if (!cmd) return toast(tr('Write the command first.', 'Tulis perintahnya dulu.'), 'error');
    if (!st.multiSel.size) return toast(tr('Tick at least one server.', 'Centang minimal satu server.'), 'error');
    try {
      const c = await api('POST', '/api/sshhelp/check', { server: '', cmd, needs: [], sudo: false, danger: false });
      const names = st.servers.filter((s) => st.multiSel.has(s.id)).map((s) => s.name).join(', ');
      if (c.dangerous && !(await confirmBox(tr('Run a dangerous command?', 'Jalankan perintah berbahaya?'), `${tr('This command can change or remove things:', 'Perintah ini bisa mengubah atau menghapus sesuatu:')}\n\n${cmd}\n\n${tr('On', 'Di')}: ${names}`, { ok: tr('Run', 'Jalankan'), danger: true }))) return;
      const r = await api('POST', '/api/sshhelp/multi', { servers: [...st.multiSel], cmd, root: st.multiRoot });
      st.multiJob = r.job;
      st.multiRes = { cmd, rows: [] };
      pollMulti();
    } catch (err) {
      fail(err);
    }
  }

  async function pollMulti() {
    if (!st.multiJob) return;
    try {
      const r = await api('GET', `/api/sshhelp/multi/${st.multiJob}`);
      st.multiRes = r;
      if (r.done) st.multiJob = null;
    } catch (err) {
      st.multiJob = null;
      fail(err);
    }
    if (st.tab === 'multi') renderMulti();
    if (st.multiJob) setTimeout(pollMulti, 1200);
  }

  // ---------- AI ----------

  function renderAi() {
    const a = st.ai;
    if (a.agents === null) {
      body.innerHTML = '<div class="wp-skel"></div>';
      api('GET', '/api/sshhelp/ai')
        .then((r) => {
          a.agents = r.agents;
          if (st.tab === 'ai') renderAi();
        })
        .catch(fail);
      return;
    }
    const answer = a.answer ? resolve('ai') : null;
    body.innerHTML = `<p class="muted">${tr('Describe what you need; an agent CLI installed on the server Neximus runs on (claude, codex or gemini) writes the command for this server\'s distro. Nothing runs by itself: check it, then send it.', 'Tulis apa yang dibutuhkan; agen CLI di server tempat Neximus berjalan (claude, codex atau gemini) menuliskan perintahnya sesuai distro server. Tidak ada yang dijalankan otomatis: periksa dulu, lalu kirim.')}</p>
      ${
        a.agents.length
          ? `<div class="wp-tools"><span class="muted">${tr('Agent', 'Agen')}</span><select data-el="aiagent">${a.agents.map((x, i) => `<option value="${i}"${i === a.agent ? ' selected' : ''}>${esc(x)}</option>`).join('')}</select></div>
        <textarea class="wp-code" data-el="aireq" rows="3" placeholder="${tr('e.g. find log files bigger than 1 GB and show which app writes them', 'mis. cari file log lebih dari 1 GB dan tunjukkan aplikasi mana yang menulisnya')}">${esc(a.req)}</textarea>
        <div class="wp-tools"><button class="btn small primary" data-act="ai"${a.job ? ' disabled' : ''}>${a.job ? tr('Writing…', 'Menulis…') : tr('Write the command', 'Tulis perintahnya')}</button>${a.job ? `<button class="btn small" data-act="ai-stop">${tr('Stop', 'Stop')}</button>` : ''}</div>
        ${a.err ? `<div class="wp-error">${esc(a.err)}</div>` : ''}
        ${answer ? `${a.answer.danger ? `<div class="wp-warn">${tr('This command can change or remove things: read it carefully.', 'Perintah ini bisa mengubah atau menghapus sesuatu: baca dengan teliti.')}</div>` : ''}${card(answer, false, 'ai')}${a.answer.explanation ? `<p class="muted">${esc(a.answer.explanation)}</p>` : ''}<div class="wp-actions"><button class="btn small" data-act="ai-save">${tr('Save to my snippets', 'Simpan ke perintah saya')}</button></div>` : ''}`
          : `<div class="wp-error">${tr('No agent CLI found on the server: install claude, codex or gemini there to use this.', 'Tidak ada agen CLI di server: pasang claude, codex atau gemini di sana untuk memakai ini.')}</div>`
      }`;
  }

  async function runAi() {
    const a = st.ai;
    a.req = $('aireq')?.value ?? a.req;
    if (!a.req.trim()) {
      a.err = tr('Describe what the command should do first.', 'Tulis dulu apa yang harus dilakukan perintahnya.');
      return renderAi();
    }
    a.err = '';
    a.answer = null;
    try {
      const r = await api('POST', '/api/sshhelp/ai', { agent: a.agents[a.agent], request: a.req, server: st.server, lang: st.lang });
      a.job = r.job;
      renderAi();
      pollAi();
    } catch (err) {
      a.err = err.message;
      renderAi();
    }
  }

  async function pollAi() {
    const a = st.ai;
    if (!a.job) return;
    try {
      const r = await api('GET', `/api/sshhelp/ai/${a.job}`);
      if (!r.running) {
        a.job = null;
        if (r.answer) a.answer = r.answer;
        else a.err = r.error ?? '';
      }
    } catch (err) {
      a.job = null;
      a.err = err.message;
    }
    if (st.tab === 'ai') renderAi();
    if (a.job) setTimeout(pollAi, 1500);
  }

  // ---------- events ----------

  container.addEventListener('input', (e) => {
    const d = e.target.dataset;
    if (d.el === 'q') {
      st.query = e.target.value;
      st.limit = PAGE;
      renderCommands();
    } else if (d.el === 'mcmd') st.multiCmd = e.target.value;
    else if (d.el === 'aireq') st.ai.req = e.target.value;
  });

  container.addEventListener('change', async (e) => {
    const t = e.target;
    const d = t.dataset;
    if (d.el === 'server') {
      st.server = t.value;
      remember('neximus.sshhelp.server', st.server);
      if (st.server && !st.probes[st.server]) runProbe(false);
      if (st.tab === 'rb' && st.runbook) return openRunbook(st.runbook);
      return render();
    }
    if (d.el === 'catsel') {
      st.cat = t.value;
      st.limit = PAGE;
      if (st.cat === 'recent') await loadHistory();
      return renderCommands();
    }
    if (d.msel) {
      t.checked ? st.multiSel.add(d.msel) : st.multiSel.delete(d.msel);
      return;
    }
    if (d.el === 'mroot') st.multiRoot = t.checked;
    if (d.el === 'aiagent') st.ai.agent = Number(t.value);
    if (d.tick !== undefined) {
      const i = Number(d.tick);
      const set = new Set(st.ticks);
      t.checked ? set.add(i) : set.delete(i);
      st.ticks = [...set].sort((a, b) => a - b);
      if (st.server) api('PUT', `/api/sshhelp/runbooks/${encodeURIComponent(st.server)}/${encodeURIComponent(st.runbook)}`, { done: st.ticks }).catch(fail);
      renderRunbooks();
    }
  });

  container.addEventListener('click', async (e) => {
    const t = e.target.closest('button');
    if (!t || !container.contains(t)) return;
    const d = t.dataset;
    if (d.tab) {
      st.tab = d.tab;
      remember('neximus.sshhelp.tab', d.tab);
      if (d.tab === 'cmd' && st.cat === 'recent') loadHistory();
      return render();
    }
    if (d.cat !== undefined && t.closest('.sh-cats')) {
      st.cat = d.cat;
      st.limit = PAGE;
      if (d.cat === 'recent') await loadHistory();
      return renderCommands();
    }
    if (d.fav) {
      try {
        st.catalog.favorites = (await api('POST', '/api/sshhelp/favorites', { id: d.fav })).favorites;
        renderCommands();
      } catch (err) {
        fail(err);
      }
      return;
    }
    if (d.send) return send(d.send);
    if (d.copycmd) return copy(d.copycmd);
    if (d.hsend !== undefined) return send(`hist:${d.hsend}#0`);
    if (d.hcopy !== undefined) return copyText(st.history[Number(d.hcopy)]?.cmd ?? '', tr('Command copied', 'Perintah disalin'));
    if (d.tomulti) {
      const p = await prepared(d.tomulti, tr('Next', 'Lanjut'));
      if (!p) return;
      st.multiCmd = p.cmd;
      st.tab = 'multi';
      if (st.server) st.multiSel.add(st.server);
      return render();
    }
    if (d.rb !== undefined) return openRunbook(d.rb);
    if (d.editSnippet) return editSnippet(resolve(d.editSnippet));
    if (d.dupSnippet) {
      const s = resolve(d.dupSnippet);
      return editSnippet({ ...s, id: '', custom: false, title: { en: `${s.title.en} (copy)`, id: s.title.id ? `${s.title.id} (salinan)` : '' }, cat: s.custom ? s.cat : 'mine' });
    }
    if (d.delSnippet) {
      const s = resolve(d.delSnippet);
      if (!(await confirmBox(tr('Delete the snippet', 'Hapus perintah'), T(s.title), { ok: tr('Delete', 'Hapus'), danger: true }))) return;
      try {
        await api('DELETE', `/api/sshhelp/snippets/${encodeURIComponent(s.id)}`);
        st.catalog = await api('GET', '/api/sshhelp/catalog');
        renderCommands();
      } catch (err) {
        fail(err);
      }
      return;
    }
    const act = d.act;
    if (!act) return;
    try {
      if (act === 'lang') {
        st.lang = st.lang === 'en' ? 'id' : 'en';
        remember('neximus.sshhelp.lang', st.lang);
        render();
      } else if (act === 'probe') runProbe(true);
      else if (act === 'more') {
        st.limit += PAGE;
        renderCommands();
      } else if (act === 'new-snippet') editSnippet(null);
      else if (act === 'export') await fetchDownload('/api/sshhelp/export');
      else if (act === 'import') {
        const text = await pickTextFile();
        if (!text) return;
        const r = await api('POST', '/api/sshhelp/import', { text });
        toast(`${r.imported} ${tr('snippet(s) imported', 'perintah diimpor')}`, 'ok');
        st.catalog = await api('GET', '/api/sshhelp/catalog');
        renderCommands();
      } else if (act === 'vars') await varsDialog();
      else if (act === 'rb-reset') {
        st.ticks = [];
        if (st.server) await api('DELETE', `/api/sshhelp/runbooks/${encodeURIComponent(st.server)}/${encodeURIComponent(st.runbook)}`);
        renderRunbooks();
      } else if (act === 'health') runHealth();
      else if (act === 'health-copy') copyText(st.health[st.server].markdown, tr('Report copied', 'Laporan disalin'));
      else if (act === 'health-save') saveText(`health-${server()?.name ?? 'server'}.md`, st.health[st.server].markdown, 'text/markdown');
      else if (act === 'multi') runMulti();
      else if (act === 'multi-copy') copyText(multiText(), tr('Copied', 'Disalin'));
      else if (act === 'ai') runAi();
      else if (act === 'ai-stop') {
        await api('DELETE', `/api/sshhelp/ai/${st.ai.job}`);
        st.ai.job = null;
        renderAi();
      } else if (act === 'ai-save') editSnippet({ title: { en: st.ai.req.slice(0, 80), id: '' }, desc: { en: st.ai.answer.explanation, id: '' }, cat: 'mine', cmd: st.ai.answer.command, danger: st.ai.answer.danger, sudo: st.ai.answer.sudo, needs: [], tags: ['ai'] });
    } catch (err) {
      fail(err);
    }
  });

  async function varsDialog() {
    if (!st.server) return toast(tr('Pick a server first.', 'Pilih server dulu.'), 'error');
    const vars = (await api('GET', `/api/sshhelp/vars/${encodeURIComponent(st.server)}`)).vars ?? {};
    const text = Object.entries(vars)
      .map(([k, v]) => `${k}=${v}`)
      .join('\n');
    const r = await formDialog({
      title: `${tr('Variables of', 'Variabel')} ${server()?.name ?? ''}`,
      body: `<p class="hint">${tr('One per line: name=value. They fill the {{name}} marks of the commands for this server.', 'Satu per baris: nama=nilai. Mengisi tanda {{nama}} pada perintah untuk server ini.')}</p><textarea class="wp-code" name="vars" rows="8" spellcheck="false">${esc(text)}</textarea>`,
      buttons: [{ label: tr('Save', 'Simpan'), value: 'save', kind: 'primary' }],
    });
    if (!r) return;
    const next = {};
    for (const line of r.values.vars.split('\n')) {
      const i = line.indexOf('=');
      if (i > 0) next[line.slice(0, i).trim()] = line.slice(i + 1);
    }
    await api('PUT', `/api/sshhelp/vars/${encodeURIComponent(st.server)}`, { vars: next });
    toast(tr('Saved', 'Tersimpan'), 'ok');
  }

  container.addEventListener('keydown', (e) => {
    if (e.key === '/' && !/INPUT|TEXTAREA|SELECT/.test(e.target.tagName) && st.tab === 'cmd') {
      e.preventDefault();
      $('q')?.focus();
    }
  });

  // whether a server's terminal is open (Send needs it) is read again now and then
  every(5000, () => loadServers(), () => st.visible && !document.querySelector('dialog[open]'));

  return {
    async show() {
      st.visible = true;
      if (!st.catalog) {
        render();
        try {
          await loadAll();
        } catch (err) {
          fail(err);
        }
      } else loadServers().catch(() => {});
      render();
    },
    hide() {
      st.visible = false;
    },
    focusSearch() {
      st.tab = 'cmd';
      render();
      $('q')?.focus();
    },
  };
}

function recall(key, fallback) {
  try {
    return localStorage.getItem(key) ?? fallback;
  } catch {
    return fallback;
  }
}

function remember(key, value) {
  try {
    localStorage.setItem(key, value);
  } catch {
    // not remembered
  }
}
