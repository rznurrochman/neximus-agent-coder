import { mountTerminal } from './terminal.js';
import { askLocalSudo, setLocalStatus } from './sudo.js';
import { toast } from './ui.js';
import { apiFull, busyButton, confirmBox, esc, every, fail, formDialog } from './wp6a-common.js';

// Dependencies (the desktop's Help > Dependencies, as a page): what this server has for Neximus, grouped by function,
// with a checkbox on every item, presets, the PHP extension checklist, and "Install the selected": the server makes
// ONE plan (requirements first, sudo asked once), the page shows it for confirmation, then the plan runs in a
// terminal of the server shown here (/ws/deps?id=), and everything is checked again at the end. sudo goes through
// the web's sudo dialog (sudo.js): the server validates it for that terminal before the plan runs. API: /api/deps...
// (src/server/api_system/deps.rs).

export function depsPage(container, { theme = () => 'auto' } = {}) {
  const st = {
    visible: false,
    lang: recall('neximus.deps.lang', (navigator.language || '').toLowerCase().startsWith('id') ? 'id' : 'en') === 'id' ? 'id' : 'en',
    data: null, // GET /api/deps
    checking: false,
    error: '',
    sel: new Set(recallJson('neximus.deps.sel', [])),
    ext: null, // the ticked PHP extensions (null: the defaults)
    query: '',
    onlyMissing: recall('neximus.deps.missing', '0') === '1',
    gopen: recallObj('neximus.deps.groups'), // groups opened / closed by hand (else: open when something is missing)
    term: null, // { id, view }
    wasLive: false,
  };
  const tr = (en, id) => (st.lang === 'id' ? id : en);

  container.classList.add('wp-page', 'deps-page');
  container.innerHTML = `
    <section class="wp-main">
      <div class="files-bar wp-bar">
        <span class="wp-logo" aria-hidden="true"><svg viewBox="0 0 24 24"><path d="m12 3 8 4.5v9L12 21l-8-4.5v-9z"/><path d="m4 7.5 8 4.5 8-4.5M12 12v9"/></svg></span>
        <b class="wp-title" data-el="title"></b>
        <span class="wp-chips" data-el="chips"></span>
        <span class="spacer"></span>
        <button class="btn small" data-act="log" hidden></button>
        <button class="btn small" data-act="check"></button>
        <button class="btn small" data-act="lang" title="English / Bahasa Indonesia"></button>
      </div>
      <div class="wp-body deps-body" data-el="body"></div>
      <div class="deps-foot" data-el="foot"></div>
    </section>`;
  const $ = (n) => container.querySelector(`[data-el="${n}"]`);
  const body = $('body');

  const cat = () => st.data?.catalog;
  const items = () => cat()?.items ?? [];
  const item = (key) => items().find((i) => i.key === key);
  const status = (key) => st.data?.status?.items?.[key] ?? { state: 'unknown' };
  const installed = (key) => ['ok', 'warn'].includes(status(key).state);
  const canInstall = (i) => !!i.here;
  const live = () => ['running', 'stopping'].includes(st.data?.run?.terminal?.state);
  const phpItem = () => items().find((i) => i.options && i.key === 'php') ?? items().find((i) => i.options);
  const extDefaults = (i) => (i?.options?.items ?? []).filter((x) => x.default).map((x) => x.key);
  const extTicked = () => st.ext ?? extDefaults(phpItem());

  // ---------- loading ----------

  async function load() {
    st.error = '';
    try {
      const data = await apiFull('GET', `/api/deps?lang=${st.lang}`);
      take(data);
    } catch (err) {
      st.error = err.message;
    }
    render();
  }

  function take(data) {
    st.data = { ...(st.data ?? {}), ...data };
    if (data.local) setLocalStatus(data.local);
    // keep only keys that exist (an old selection from another version)
    if (cat()) for (const k of [...st.sel]) if (!item(k)) st.sel.delete(k);
    if (data.run !== undefined) followRun(data.run);
  }

  async function checkAgain(button) {
    if (st.checking) return;
    st.checking = true;
    renderBar();
    try {
      await busyButton(button, tr('Checking…', 'Memeriksa…'), async () => take(await apiFull('POST', '/api/deps/check')));
    } catch (err) {
      fail(err);
    }
    st.checking = false;
    render();
  }

  // ---------- the bar, the summary ----------

  function renderBar() {
    $('title').textContent = tr('Dependencies', 'Dependensi');
    const btn = container.querySelector('[data-act=check]');
    btn.textContent = tr('Check again', 'Periksa lagi');
    btn.disabled = st.checking;
    container.querySelector('[data-act=lang]').textContent = st.lang === 'id' ? 'ID' : 'EN';
    const log = container.querySelector('[data-act=log]');
    log.hidden = !st.data?.run || !!st.term;
    log.textContent = tr('Last install', 'Instalasi terakhir');
    const d = cat()?.distro;
    const sum = st.data?.status?.summary;
    let chips = '';
    if (d) chips += `<span class="wp-chip" title="${esc(tr('This server', 'Server ini'))}: ${esc(d.pretty)}">${esc(d.pretty || d.family_label)}${d.manager ? ` · ${esc(d.manager)}` : ''}</span>`;
    if (sum) {
      chips += `<span class="wp-chip good">${sum.ok} ${tr('found', 'ada')}</span>`;
      if (sum.missing) chips += `<span class="wp-chip bad">${sum.missing} ${tr('missing', 'belum ada')}</span>`;
      if (sum.warn) chips += `<span class="wp-chip warn">${sum.warn} ${tr('to finish', 'perlu diselesaikan')}</span>`;
    }
    if (st.checking) chips += `<span class="wp-chip">${tr('checking…', 'memeriksa…')}</span>`;
    $('chips').innerHTML = chips;
  }

  // ---------- the page ----------

  function render() {
    renderBar();
    if (!st.visible) return;
    if (!st.data) {
      body.innerHTML = st.error ? `<div class="wp-error">${esc(st.error)}</div>` : '<div class="wp-skel"></div><div class="wp-skel"></div><div class="wp-skel"></div>';
      renderFoot();
      return;
    }
    const keepScroll = body.scrollTop;
    const termHost = st.term ? container.querySelector('.deps-term') : null;
    let html = '';
    if (st.error) html += `<div class="wp-error">${esc(st.error)}</div>`;
    if (st.data.dryRun) html += `<div class="wp-warn"><b>${tr('Dry run', 'Uji coba')}</b><span>${tr('This server runs with NEXIMUS_DEPS_DRY_RUN: an install prints what it would download and run, and changes nothing.', 'Server ini berjalan dengan NEXIMUS_DEPS_DRY_RUN: instalasi hanya menampilkan apa yang akan diunduh dan dijalankan, tanpa mengubah apa pun.')}</span></div>`;
    if (cat().distro?.family === 'unknown') html += `<div class="wp-warn">${tr('This distro is not one Help knows (Arch, Debian / Ubuntu, Fedora, openSUSE): only the installers that work everywhere can run.', 'Distro ini belum dikenal (Arch, Debian / Ubuntu, Fedora, openSUSE): hanya installer yang berjalan di mana saja yang bisa dipakai.')}</div>`;
    html += '<div class="deps-term-slot"></div>';
    html += presetsHtml();
    html += `<div class="wp-tools deps-filter">
      <input type="search" data-el="q" placeholder="${esc(tr('Search…', 'Cari…'))}" value="${esc(st.query)}" spellcheck="false" autocomplete="off" />
      <label class="check deps-touch"><input type="checkbox" data-act="only-missing"${st.onlyMissing ? ' checked' : ''} /> <span>${tr('Only what is missing', 'Hanya yang belum ada')}</span></label>
    </div>`;
    const q = st.query.trim().toLowerCase();
    const match = (i) => (!q || `${i.label} ${i.key} ${i.uses} ${(i.menuLabels ?? []).join(' ')}`.toLowerCase().includes(q)) && (!st.onlyMissing || !installed(i.key));
    let shown = 0;
    for (const g of cat().groups) {
      const all = items().filter((i) => i.group === g.key);
      if (!all.length) continue;
      const list = all.filter(match);
      if (!list.length) continue;
      shown += list.length;
      const ok = all.filter((i) => installed(i.key)).length;
      const picked = all.filter((i) => st.sel.has(i.key)).length;
      const open = !!q || (g.key in st.gopen ? st.gopen[g.key] : ok < all.length);
      html += `<details class="deps-group" data-group="${esc(g.key)}"${open ? ' open' : ''}>
        <summary><b>${esc(g.label)}</b><span class="wp-chip${ok === all.length ? ' good' : ''}">${ok}/${all.length}</span>${picked ? `<span class="wp-chip active-chip">${picked} ${tr('selected', 'dipilih')}</span>` : ''}</summary>
        <div class="deps-list">${list.map(rowHtml).join('')}</div>
      </details>`;
    }
    if (!shown) html += `<div class="wp-empty"><b>${tr('Nothing to show', 'Tidak ada yang ditampilkan')}</b>${st.onlyMissing ? tr('Everything is installed.', 'Semuanya sudah terpasang.') : tr('No item matches the search.', 'Tidak ada yang cocok dengan pencarian.')}</div>`;
    body.innerHTML = html;
    // the terminal is kept as it is (its socket and scrollback) across renders
    const slot = body.querySelector('.deps-term-slot');
    if (termHost) slot.replaceWith(termHost);
    else if (st.term) {
      slot.replaceWith(termPanel());
    }
    renderTermHead();
    body.scrollTop = keepScroll;
    renderFoot();
  }

  function presetsHtml() {
    const presets = cat().presets ?? [];
    return `<div class="deps-presets" role="group" aria-label="${esc(tr('Presets', 'Preset'))}">
      <span class="deps-presets-label">${tr('Select', 'Pilih')}</span>
      ${presets.map((p) => `<button type="button" class="btn small deps-preset" data-preset="${esc(p.key)}" title="${esc(presetTitle(p))}">${esc(p.label)}</button>`).join('')}
      <button type="button" class="btn small deps-preset" data-act="clear"${st.sel.size ? '' : ' disabled'}>${tr('Clear', 'Kosongkan')}</button>
    </div>`;
  }

  function presetTitle(p) {
    if (p.dynamic) return tr('Every item that is not installed and can be installed here', 'Semua item yang belum terpasang dan bisa dipasang di sini');
    return p.keys.map((k) => item(k)?.label ?? k).join(', ');
  }

  function stateHtml(i) {
    const s = status(i.key);
    if (s.state === 'ok') return `<span class="deps-state ok" title="${esc(s.note || '')}">✓ ${esc(s.version || tr('installed', 'terpasang'))}</span>`;
    if (s.state === 'warn') return `<span class="deps-state warn">◐ ${tr('added: log out and in to apply', 'sudah ditambahkan: logout lalu login agar berlaku')}</span>`;
    if (s.state === 'unknown') return `<span class="deps-state">… ${tr('checking…', 'memeriksa…')}</span>`;
    let why = tr('not installed', 'belum terpasang');
    if (i.check === 'service') why = tr('not running', 'tidak berjalan');
    else if (i.check === 'group') why = tr('not in the group', 'belum masuk grup');
    else if (i.check === 'kvm') why = s.note === 'nokvm' ? tr('/dev/kvm does not exist: enable virtualization in the BIOS / UEFI', '/dev/kvm tidak ada: aktifkan virtualisasi di BIOS / UEFI') : tr('no permission on /dev/kvm', 'tidak punya izin ke /dev/kvm');
    return `<span class="deps-state bad">✗ ${esc(why)}</span>`;
  }

  function rowHtml(i) {
    const s = status(i.key);
    const has = installed(i.key);
    const avail = canInstall(i);
    const checked = st.sel.has(i.key);
    const policy = s.policy ? `<div class="deps-policy">⚠ ${esc(s.policy.text?.[st.lang === 'id' ? 1 : 0] ?? s.policy.want)}</div>` : '';
    const req = (i.requires ?? []).length ? `<span class="deps-meta">${tr('Needs', 'Butuh')}: ${i.requires.map((k) => esc(item(k)?.label ?? k)).join(', ')}</span>` : '';
    const menus = (i.menuLabels ?? []).length ? `<span class="deps-meta">${tr('Used by', 'Dipakai oleh')}: ${i.menuLabels.map(esc).join(', ')}</span>` : '';
    const cmd = avail
      ? `<code class="deps-cmd" title="${esc(i.here.shown)}">${esc(i.here.shown.split('\n').pop())}</code>${i.here.needs_sudo ? `<span class="wp-chip warn deps-sudo">sudo</span>` : ''}`
      : `<span class="deps-meta">${tr('No installer for this distro: install it with the package manager.', 'Tidak ada installer untuk distro ini: pasang dengan package manager.')}</span>`;
    const post = i.post ? `<div class="deps-meta">${tr('After installing', 'Setelah dipasang')}: ${esc(i.post)}</div>` : '';
    const box = `<label class="deps-check" title="${esc(avail ? tr('Select for the install', 'Pilih untuk dipasang') : tr('Cannot be installed here', 'Tidak bisa dipasang di sini'))}"><input type="checkbox" data-sel="${esc(i.key)}"${checked ? ' checked' : ''}${avail ? '' : ' disabled'} aria-label="${esc(i.label)}" /></label>`;
    return `<div class="deps-row${checked ? ' selected' : ''}${has ? ' has' : ''}" data-key="${esc(i.key)}">
      ${box}
      <div class="deps-main">
        <div class="deps-head"><b class="deps-name">${esc(i.label)}</b>${stateHtml(i)}</div>
        <div class="deps-uses">${esc(i.uses)}</div>
        ${i.lts ? `<div class="deps-lts">${esc(i.lts)}</div>` : ''}
        ${policy}
        <div class="deps-line">${req}${menus}</div>
        <div class="deps-line">${cmd}</div>
        ${post}
        ${i.options ? extHtml(i) : ''}
      </div>
    </div>`;
  }

  // the PHP extension checklist: each with what `php -m` says, the ticks go into the plan's options
  function extHtml(i) {
    const phpOn = installed(i.key);
    const found = st.data.phpExt ?? {};
    const ticked = new Set(extTicked());
    const missingTicked = phpOn ? [...ticked].filter((k) => !found[k]) : [];
    return `<details class="deps-ext"${st.extOpen ? ' open' : ''}>
      <summary>${esc(i.options.label)} <span class="wp-chip">${ticked.size}/${i.options.items.length}</span>${phpOn ? ` <span class="wp-chip good">${Object.values(found).filter(Boolean).length} ${tr('loaded', 'aktif')}</span>` : ''}</summary>
      <div class="deps-ext-list">${i.options.items
        .map((x) => {
          const on = found[x.key];
          const mark = !phpOn ? '' : on ? `<span class="deps-ext-st ok">✓</span>` : `<span class="deps-ext-st bad">✗</span>`;
          return `<label class="check deps-touch deps-ext-item"><input type="checkbox" data-ext="${esc(x.key)}"${ticked.has(x.key) ? ' checked' : ''} /> <span>${esc(x.label)}</span>${mark}</label>`;
        })
        .join('')}</div>
      <div class="wp-actions">
        <button type="button" class="btn small" data-act="ext-defaults">${tr('Defaults (Laravel / WordPress)', 'Bawaan (Laravel / WordPress)')}</button>
        ${phpOn ? `<button type="button" class="btn small primary" data-act="ext-add"${missingTicked.length && canInstall(i) ? '' : ' disabled'}>${tr('Add extensions', 'Tambah ekstensi')}${missingTicked.length ? ` (${missingTicked.length})` : ''}</button>` : `<span class="deps-meta">${tr('Installed with PHP.', 'Dipasang bersama PHP.')}</span>`}
      </div>
    </details>`;
  }

  function renderFoot() {
    const n = st.sel.size;
    const busy = live();
    $('foot').innerHTML = st.data
      ? `<span class="deps-foot-text">${n ? `${n} ${tr('selected', 'dipilih')}` : tr('Tick items or pick a preset', 'Centang item atau pilih preset')}</span>
         <span class="spacer"></span>
         ${n ? `<button type="button" class="btn" data-act="clear">${tr('Clear', 'Kosongkan')}</button>` : ''}
         <button type="button" class="btn primary" data-act="install"${n && !busy ? '' : ' disabled'} title="${esc(busy ? tr('An install is running', 'Instalasi sedang berjalan') : '')}">${tr('Install the selected', 'Pasang yang dipilih')} (${n})</button>`
      : '';
  }

  // ---------- selection ----------

  function saveSel() {
    rememberJson('neximus.deps.sel', [...st.sel]);
  }

  function applyPreset(key) {
    const p = (cat().presets ?? []).find((x) => x.key === key);
    if (!p) return;
    const keys = p.dynamic ? items().filter((i) => !installed(i.key)).map((i) => i.key) : p.keys;
    let added = 0;
    for (const k of keys) {
      const i = item(k);
      if (!i || !canInstall(i) || installed(k) || st.sel.has(k)) continue;
      st.sel.add(k);
      added++;
    }
    saveSel();
    render();
    toast(added ? tr(`${p.label}: ${added} item(s) selected`, `${p.label}: ${added} item dipilih`) : tr(`${p.label}: everything is installed or selected already`, `${p.label}: semuanya sudah terpasang atau dipilih`));
  }

  // ---------- the plan and the install ----------

  function options() {
    const o = {};
    const php = phpItem();
    if (php) o[php.key] = extTicked();
    return o;
  }

  async function planAndInstall(keys, opts, title) {
    let plan;
    try {
      plan = await apiFull('POST', '/api/deps/plan', { keys, options: opts });
    } catch (err) {
      return fail(err);
    }
    if (!plan.steps.length) {
      const why = plan.skipped.length
        ? tr('Everything selected is installed already.', 'Semua yang dipilih sudah terpasang.')
        : plan.unavailable.length
          ? tr('The selected items have no installer on this distro.', 'Item yang dipilih tidak punya installer di distro ini.')
          : tr('Nothing to install.', 'Tidak ada yang perlu dipasang.');
      return toast(why);
    }
    if (!(await confirmPlan(plan, title))) return;
    await startInstall(keys, opts);
  }

  async function confirmPlan(plan, title) {
    const label = (k) => esc(item(k)?.label ?? k);
    const steps = plan.steps
      .map((s, n) => {
        const why = s.added_by_requirement ? `<span class="wp-chip">${tr('added: required', 'ditambahkan: dibutuhkan')}${requiredBy(plan, s.key)}</span>` : '';
        return `<li><span class="deps-step-n">${n + 1}</span><b>${esc(s.label)}</b>${why}${s.needs_sudo ? '<span class="wp-chip warn">sudo</span>' : ''}</li>`;
      })
      .join('');
    const list = (keys, text, cls = '') => (keys.length ? `<p class="deps-plan-note ${cls}"><b>${text}:</b> ${keys.map(label).join(', ')}</p>` : '');
    const sudoNote = plan.needs_sudo
      ? plan.root
        ? `<p class="deps-plan-note">${tr('Some steps need root: Neximus runs as root here.', 'Beberapa langkah butuh root: Neximus berjalan sebagai root di sini.')}</p>`
        : `<p class="deps-plan-note warn">${tr('Some steps need root: sudo is asked once (the web sudo dialog), then kept alive while the steps run.', 'Beberapa langkah butuh root: sudo diminta sekali (dialog sudo web), lalu dijaga selama langkah berjalan.')}</p>`
      : `<p class="deps-plan-note">${tr('No step needs root.', 'Tidak ada langkah yang butuh root.')}</p>`;
    const r = await formDialog({
      title: title || tr('Install the selected', 'Pasang yang dipilih'),
      wide: true,
      cancel: tr('Cancel', 'Batal'),
      buttons: [{ label: tr(`Install ${plan.steps.length} step(s)`, `Pasang ${plan.steps.length} langkah`), value: 'go', kind: 'primary' }],
      onOpen: (form) => (form.querySelector('button[value=go]').autofocus = true),
      body: `${plan.dryRun ? `<div class="wp-warn">${tr('Dry run: nothing is downloaded or installed.', 'Uji coba: tidak ada yang diunduh atau dipasang.')}</div>` : ''}
        <p class="muted">${tr('In this order, in one terminal of the server. A failed step skips only the steps that need it; a summary comes at the end, then everything is checked again.', 'Dengan urutan ini, dalam satu terminal di server. Langkah yang gagal hanya melewati langkah yang membutuhkannya; ringkasan muncul di akhir, lalu semuanya diperiksa lagi.')}</p>
        <ol class="deps-steps">${steps}</ol>
        ${list(plan.skipped, tr('Skipped (installed already)', 'Dilewati (sudah terpasang)'))}
        ${list(plan.unavailable, tr('Unavailable on this distro (what needs them is skipped)', 'Tidak tersedia di distro ini (yang membutuhkannya dilewati)'), 'warn')}
        ${list(plan.unknown, tr('Unknown', 'Tidak dikenal'), 'warn')}
        ${sudoNote}
        <details class="deps-script"><summary>${tr('Show script', 'Lihat skrip')}</summary><pre class="wp-pre">${esc(plan.script)}</pre></details>`,
    });
    return r?.button === 'go';
  }

  function requiredBy(plan, key) {
    const by = plan.steps.filter((s) => (s.requires ?? []).includes(key)).map((s) => s.label);
    return by.length ? ` ${tr('by', 'oleh')} ${esc(by.join(', '))}` : '';
  }

  async function startInstall(keys, opts) {
    let sudo = 'web';
    for (let attempt = 0; attempt < 4; attempt++) {
      try {
        const r = await apiFull('POST', '/api/deps/install', { keys, options: opts, sudo });
        st.data.run = r.run;
        openTerminal(r.id);
        render();
        return;
      } catch (err) {
        if (err.status === 403 && err.data?.needsSudo) {
          if (await askLocalSudo(err.data.error)) continue;
          // cancelled: sudo can also ask in the terminal itself
          if (await confirmBox(tr('sudo password', 'Password sudo'), tr('Type the sudo password in the install terminal instead?', 'Ketik password sudo di terminal instalasi saja?'), { ok: tr('Use the terminal', 'Pakai terminal') })) {
            sudo = 'terminal';
            continue;
          }
          return toast(tr('Cancelled: some steps need root.', 'Dibatalkan: beberapa langkah butuh root.'));
        }
        if (err.status === 409 && err.data?.run) {
          st.data.run = err.data.run;
          openTerminal(err.data.run.id);
          render();
        }
        return fail(err);
      }
    }
  }

  // ---------- the terminal of the run ----------

  function termPanel() {
    const el = document.createElement('section');
    el.className = 'deps-term';
    el.innerHTML = `<div class="deps-term-head"><b data-el="term-title"></b><span class="wp-small muted" data-el="term-state"></span><span class="spacer"></span>
      <button type="button" class="btn small danger" data-act="stop">${tr('Stop', 'Hentikan')}</button>
      <button type="button" class="btn small" data-act="term-close">${tr('Close', 'Tutup')}</button></div>
      <div class="deps-term-body"></div>`;
    requestAnimationFrame(() => {
      if (!st.term || st.term.view) return;
      st.term.view = mountTerminal(el.querySelector('.deps-term-body'), st.term.id, { endpoint: '/ws/deps', what: 'install', theme: theme() });
      requestAnimationFrame(() => st.term?.view?.fit());
    });
    return el;
  }

  function openTerminal(id) {
    if (st.term?.id === id) return;
    closeTerminal();
    st.term = { id, view: null };
    st.wasLive = live();
  }

  function closeTerminal() {
    st.term?.view?.dispose();
    st.term = null;
    container.querySelector('.deps-term')?.remove();
  }

  function renderTermHead() {
    const el = container.querySelector('.deps-term');
    if (!el) return;
    const run = st.data?.run;
    const t = run?.terminal ?? {};
    const running = live();
    el.querySelector('[data-el=term-title]').textContent = tr(`Install: ${run?.steps?.length ?? 0} step(s)`, `Instalasi: ${run?.steps?.length ?? 0} langkah`);
    el.querySelector('[data-el=term-state]').textContent = running
      ? tr('running…', 'berjalan…')
      : t.exitCode === 0
        ? tr('finished: all ok', 'selesai: semua ok')
        : t.exitCode != null
          ? tr(`finished with failures (exit ${t.exitCode})`, `selesai dengan kegagalan (exit ${t.exitCode})`)
          : tr('stopped', 'dihentikan');
    el.querySelector('[data-act=stop]').hidden = !running;
  }

  // a run that ends: the statuses are checked again, the selection keeps only what is still missing
  function followRun(run) {
    if (run && !st.term && ['running', 'stopping'].includes(run.terminal?.state)) openTerminal(run.id);
    const nowLive = ['running', 'stopping'].includes(run?.terminal?.state);
    if (st.wasLive && !nowLive && run) {
      st.wasLive = false;
      toast(run.terminal?.exitCode === 0 ? tr('Install finished: checking again', 'Instalasi selesai: memeriksa lagi') : tr('Install ended: checking again', 'Instalasi berakhir: memeriksa lagi'), run.terminal?.exitCode === 0 ? '' : 'error');
      setTimeout(async () => {
        await checkAgain(container.querySelector('[data-act=check]'));
        for (const k of [...st.sel]) if (installed(k)) st.sel.delete(k);
        st.ext = null;
        saveSel();
        render();
      }, 0);
      return;
    }
    st.wasLive = nowLive;
  }

  every(
    1500,
    async () => {
      const r = await apiFull('GET', '/api/deps/run');
      st.data.run = r.run;
      followRun(r.run);
      renderTermHead();
      renderFoot();
    },
    () => st.visible && !!st.data && (live() || st.wasLive),
  );

  // ---------- events ----------

  container.addEventListener('click', async (e) => {
    // a group opened or closed by hand stays so (the toggle event also fires when a render sets it)
    const sum = e.target.closest('.deps-group > summary');
    if (sum && !st.query.trim()) {
      const d = sum.parentElement;
      requestAnimationFrame(() => {
        st.gopen[d.dataset.group] = d.open;
        remember('neximus.deps.groups', JSON.stringify(st.gopen));
      });
      return;
    }
    const b = e.target.closest('button');
    if (!b || !container.contains(b)) return;
    const act = b.dataset.act;
    if (b.dataset.preset) return applyPreset(b.dataset.preset);
    if (act === 'lang') {
      st.lang = st.lang === 'en' ? 'id' : 'en';
      remember('neximus.deps.lang', st.lang);
      renderBar();
      return load();
    }
    if (act === 'check') return checkAgain(b);
    if (act === 'log' && st.data?.run) {
      openTerminal(st.data.run.id);
      return render();
    }
    if (act === 'clear') {
      st.sel.clear();
      saveSel();
      return render();
    }
    if (act === 'install') {
      const keys = items().filter((i) => st.sel.has(i.key)).map((i) => i.key);
      if (keys.length) await planAndInstall(keys, options());
      return;
    }
    if (act === 'ext-defaults') {
      st.ext = null;
      st.extOpen = true;
      return render();
    }
    if (act === 'ext-add') {
      const php = phpItem();
      const found = st.data.phpExt ?? {};
      const add = extTicked().filter((k) => !found[k]);
      if (!php || !add.length) return;
      // PHP is installed: _force makes the plan run its step again, with only the missing extensions
      return planAndInstall([php.key], { [php.key]: add, _force: [php.key] }, tr('Add PHP extensions', 'Tambah ekstensi PHP'));
    }
    if (act === 'stop') {
      try {
        const r = await apiFull('POST', '/api/deps/stop');
        st.data.run = r.run;
        renderTermHead();
      } catch (err) {
        fail(err);
      }
      return;
    }
    if (act === 'term-close') {
      if (live() && !(await confirmBox(tr('Close the terminal', 'Tutup terminal'), tr('The install keeps running on the server; open the page again to see it.', 'Instalasi tetap berjalan di server; buka halaman ini lagi untuk melihatnya.')))) return;
      closeTerminal();
      renderBar();
    }
  });

  container.addEventListener('change', (e) => {
    const el = e.target;
    if (el.dataset.sel) {
      if (el.checked) st.sel.add(el.dataset.sel);
      else st.sel.delete(el.dataset.sel);
      saveSel();
      el.closest('.deps-row')?.classList.toggle('selected', el.checked);
      renderFoot();
      const g = el.closest('.deps-group');
      if (g) updateGroupCount(g);
      const clear = container.querySelector('.deps-presets [data-act=clear]');
      if (clear) clear.disabled = !st.sel.size;
    } else if (el.dataset.ext) {
      const set = new Set(extTicked());
      if (el.checked) set.add(el.dataset.ext);
      else set.delete(el.dataset.ext);
      st.ext = (phpItem()?.options?.items ?? []).map((x) => x.key).filter((k) => set.has(k));
      st.extOpen = true;
      render();
    } else if (el.dataset.act === 'only-missing') {
      st.onlyMissing = el.checked;
      remember('neximus.deps.missing', st.onlyMissing ? '1' : '0');
      render();
    }
  });

  container.addEventListener('input', (e) => {
    if (e.target.dataset.el !== 'q') return;
    st.query = e.target.value;
    const pos = e.target.selectionStart;
    render();
    const q = container.querySelector('[data-el=q]');
    q?.focus();
    q?.setSelectionRange(pos, pos);
  });

  container.addEventListener(
    'toggle',
    (e) => {
      const d = e.target;
      if (d.classList?.contains('deps-ext')) st.extOpen = d.open;
    },
    true,
  );

  function updateGroupCount(g) {
    const key = g.dataset.group;
    const picked = items().filter((i) => i.group === key && st.sel.has(i.key)).length;
    const summary = g.querySelector('summary');
    summary.querySelector('.active-chip')?.remove();
    if (picked) summary.insertAdjacentHTML('beforeend', `<span class="wp-chip active-chip">${picked} ${tr('selected', 'dipilih')}</span>`);
  }

  return {
    async show() {
      st.visible = true;
      if (!st.data) render();
      await load();
    },
    hide() {
      st.visible = false;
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

function recallJson(key, fallback) {
  try {
    const v = JSON.parse(localStorage.getItem(key) ?? 'null');
    return Array.isArray(v) ? v : fallback;
  } catch {
    return fallback;
  }
}

function recallObj(key) {
  try {
    const v = JSON.parse(localStorage.getItem(key) ?? 'null');
    return v && typeof v === 'object' && !Array.isArray(v) ? v : {};
  } catch {
    return {};
  }
}

function rememberJson(key, value) {
  remember(key, JSON.stringify(value));
}
