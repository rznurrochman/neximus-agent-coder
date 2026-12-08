import { api, wsUrl } from './api.js';
import { renderMarkdown } from './markdown.js';
import { toast } from './ui.js';
import { createBulk } from './bulk.js';
import { askText, busyButton, confirmBox, copyText, esc, every, fail, fetchDownload, formDialog, infoBox, preHtml, saveBlob, tabsHtml, wireCopy } from './wp6a-common.js';

// Remote Access (new in the native app): reach a PC that has no public IP, and open it. PCs: a wizard per target PC
// writes one setup script with a tutorial (Linux, Windows, macOS, Docker), downloaded or sent by a one-time link
// with its QR code, then a connection check. Cloudflare Tunnel: the API token, the tunnels with their live status,
// ingress, rotate, delete, a manual config. OpenVPN: a server deployed over SSH with a PKI made here, its clients
// (.ovpn), the CRL, users, status. VNC / RDP: saved connections; VNC opens in the page (noVNC over
// /ws/access/vnc), RDP as a .rdp file for this device's own client.
// API: /api/access/... (src/server/pages_access/access.rs).

const TABS = [
  ['pcs', 'PCs'],
  ['cf', 'Cloudflare Tunnel'],
  ['vpn', 'OpenVPN'],
  ['rv', 'VNC / RDP'],
];
const OS_HINT = {
  linux: 'Linux: the script finds the desktop itself (GNOME, KDE Plasma 6, Hyprland / Sway, X11, or none) and uses apt, dnf, pacman or zypper.',
  windows: 'Windows: run as Administrator. Remote Desktop (RDP) needs Windows Pro / Enterprise; on Windows Home pick VNC (TightVNC as a service).',
  macos: 'macOS: Remote Login (SSH) and Screen Sharing (VNC). A few switches in System Settings must be clicked by hand: the tutorial lists them.',
  docker: 'Docker: a docker-compose.yml with cloudflared and / or an OpenVPN client container (network_mode: host), for services that already run on that host.',
};
function deskHint(os, desk) {
  if (desk === 'none') return '';
  if (os === 'docker') return 'Docker forwards to the desktop server that already runs on the host.';
  const k = `${os}/${desk}`;
  return (
    {
      'linux/vnc': 'VNC: x11vnc / TigerVNC on X11, wayvnc on Hyprland / Sway (no VNC password there: it listens on localhost and is reached through SSH or the tunnel), a virtual XFCE desktop when nobody is logged in. VNC uses only the first 8 characters of the password.',
      'linux/rdp': 'RDP: GNOME Remote Desktop (with the password above), KRDP on KDE Plasma 6 (finish in System Settings), xrdp on other X11 desktops.',
      'windows/rdp': 'RDP with Network Level Authentication: you log in with the Windows account (no password needed here).',
      'windows/vnc': 'TightVNC as a service, with the password above (8 characters at most).',
      'macos/rdp': 'macOS has no RDP server: pick VNC (Screen Sharing).',
      'macos/vnc': 'Screen Sharing with a VNC password (the password above).',
    }[k] ?? ''
  );
}

export function accessPage(container) {
  const st = {
    visible: false,
    tab: recall('neximus.access.tab', 'pcs'),
    data: null,
    pcView: 'list', // list | wizard | result
    wiz: null,
    result: null,
    link: null,
    check: null,
    checkPc: null,
    deploy: null, // { id, preview, state }
    vnc: null,
  };
  container.classList.add('wp-page', 'access-page');
  container.innerHTML = `
    <section class="wp-main">
      <div class="files-bar wp-bar">
        <span class="wp-logo" aria-hidden="true"><svg viewBox="0 0 24 24"><rect x="2" y="4" width="13" height="10" rx="1.5"/><path d="M6 18h5M8.5 14v4M17 8h3a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2h-3a2 2 0 0 1-2-2v-1"/></svg></span>
        <b class="wp-title">Remote Access</b>
        <span class="spacer"></span>
        <button class="btn small" data-act="refresh" title="Read the tools, the tunnels and their status again">&#8635;</button>
      </div>
      <nav class="docker-tabs wp-tabs" data-el="tabs"></nav>
      <div class="wp-chips wp-summary" data-el="summary"></div>
      <div class="wp-body" data-el="body"></div>
    </section>`;
  const $ = (n) => container.querySelector(`[data-el="${n}"]`);
  const body = $('body');
  wireCopy(container);

  // ---------- bulk: Delete the selected tunnels, each through DELETE /api/access/cf/tunnels/:id ----------

  const cfRow = (id) => {
    const c = st.data?.cf;
    if (!c) return null;
    const api = c.tunnels.find((t) => t.id === id);
    const rec = c.saved.find((r) => r.id === id);
    if (!api && !rec) return null;
    return { api, rec, mode: api ? (rec ? 'api' : 'foreign') : rec.mode === 'manual' ? 'manual' : 'missing' };
  };
  const cfBulk = createBulk({
    one: 'tunnel',
    many: 'tunnels',
    redraw: () => render(),
    done: async () => {
      await load().catch(() => {});
      render();
    },
    actions: [
      {
        name: 'delete',
        label: 'Delete',
        verb: 'Deleting',
        danger: true,
        subtitle: 'Tunnels made with the API are deleted at Cloudflare with the DNS records, Access apps and WARP routes Neximus made for them; hand-made ones are only forgotten here.',
        applies: (id) => {
          const r = cfRow(id);
          if (!r) return 'gone';
          return (r.mode === 'api' || r.mode === 'foreign') && !st.data.cf.hasToken ? 'no API token: set it first' : true;
        },
        detail: (id) => ({ manual: 'forgotten here (made by hand)', missing: 'forgotten here (Cloudflare does not list it)', foreign: 'deleted at Cloudflare (not made by Neximus)', api: 'deleted at Cloudflare' })[cfRow(id)?.mode] ?? null,
        warn: (id) => {
          const pcs = (st.data?.pcs ?? []).filter((p) => p.tunnelId === id).map((p) => p.name);
          return pcs.length ? `PCs using it lose their access: ${pcs.join(', ')}` : null;
        },
        run: async (id) => {
          const x = await api('DELETE', `/api/access/cf/tunnels/${encodeURIComponent(id)}`);
          return (x.warnings ?? []).join('; ');
        },
      },
    ],
  });
  const cfBar = Object.assign(document.createElement('div'), { className: 'bulk-bar', id: 'cf-bulk' });
  body.before(cfBar);
  cfBulk.attach(body, cfBar);

  async function load(refresh = false) {
    st.data = await api('GET', `/api/access/state${refresh ? '?refresh=1' : ''}`);
  }

  // ---------- rendering ----------

  function render() {
    renderSummary();
    $('tabs').innerHTML = tabsHtml(TABS, st.tab);
    if (!st.data) {
      body.innerHTML = '<div class="wp-skel"></div><div class="wp-skel"></div>';
      return;
    }
    // the bulk bar is the tunnels tab's (other tabs leave its selection)
    if (st.tab !== 'cf') {
      cfBulk.update([], []);
      cfBar.innerHTML = '';
    }
    if (st.tab === 'pcs') renderPcs();
    else if (st.tab === 'cf') renderCf();
    else if (st.tab === 'vpn') renderVpn();
    else renderConns();
  }

  function renderSummary() {
    const d = st.data;
    if (!d) return ($('summary').innerHTML = '');
    const ok = d.pcs.filter((p) => p.checked === 'ok').length;
    const healthy = d.cf.tunnels.filter((t) => t.status === 'healthy').length;
    const online = d.vpns.reduce((n, p) => n + (p.status?.online?.length ?? 0), 0);
    const chips = [
      [`${d.pcs.length} PCs · ${ok} checked`, ''],
      [`${healthy}/${d.cf.tunnels.length} tunnels healthy`, d.cf.tunnels.length && healthy === d.cf.tunnels.length ? 'good' : ''],
      [`${d.vpns.length} VPN servers · ${online} clients online`, ''],
      [`${d.conns.length} connections`, ''],
    ];
    const t = d.tools;
    if (t) {
      for (const [label, on] of [
        ['cloudflared', !!t.cloudflared],
        ['openvpn', !!t.openvpn],
        ['openssl', t.openssl],
      ])
        chips.push([`${on ? '✓' : '✗'} ${label}`, on ? 'good' : 'bad']);
    } else chips.push(['checking the tools…', '']);
    $('summary').innerHTML = chips.map(([text, cls]) => `<span class="wp-chip ${cls}">${esc(text)}</span>`).join('');
  }

  // ---------- PCs ----------

  function renderPcs() {
    if (st.pcView === 'wizard') return renderWizard();
    if (st.pcView === 'result') return renderResult();
    const pcs = st.data.pcs;
    body.innerHTML = `<div class="wp-tools"><button class="btn small primary" data-act="pc-new">+ New PC</button><span class="muted wp-small">A target PC gets one setup script and a tutorial; once it answers, it is added to SSH and to VNC / RDP.</span></div>
      <div class="wp-list">${
        pcs.length
          ? pcs
              .map((p) => {
                const [state, cls] = p.checked === 'ok' ? [`✓ checked ${p.checkedAt}`, 'wp-good'] : p.checked === 'bad' ? [`✗ last check failed ${p.checkedAt}`, 'wp-bad'] : ['not checked yet', 'muted'];
                return `<div class="wp-card"><div class="wp-card-head"><h4>${esc(p.name)}</h4><span class="${cls} wp-small">${esc(state)}</span></div>
                <div class="muted wp-small">${esc([p.osLabel, p.pathLabel, p.services.join(' · ')].filter(Boolean).join('  ·  '))}</div>
                <code class="wp-cmd">${esc(p.hostLine)}</code>
                <div class="wp-actions">
                  <button class="btn small" data-pcssh="${esc(p.id)}"${p.ssh ? '' : ' disabled'}>Open SSH</button>
                  <button class="btn small" data-pcview="${esc(p.id)}"${p.connId ? '' : ' disabled'}>Open ${p.desktop === 'rdp' ? 'RDP' : 'VNC'}</button>
                  ${p.webUrl ? `<a class="btn small" href="${esc(p.webUrl)}" target="_blank" rel="noopener">Open web</a>` : '<button class="btn small" disabled>Open web</button>'}
                  <button class="btn small" data-pccheck="${esc(p.id)}">Check connection</button>
                  <button class="btn small" data-pcpkg="${esc(p.id)}" title="Generate the script and the package again">Package</button>
                  <button class="btn small" data-pcedit="${esc(p.id)}">Edit</button>
                  <button class="btn small" data-rename="pcs:${esc(p.id)}">Rename</button>
                  <button class="btn small danger" data-pcdel="${esc(p.id)}" title="Forget this PC. Its tunnel, VPN client and SSH server stay.">Delete</button>
                </div></div>`;
              })
              .join('')
          : '<div class="wp-card"><h4>No target PC yet</h4><p class="muted">New PC asks for its system, how it is reached (Cloudflare Tunnel, OpenVPN, the LAN) and its services, then writes one setup script with a tutorial. Send it to the PC, run it there, then press Check connection.</p></div>'
      }</div>`;
  }

  function newWizard(pc) {
    const d = st.data;
    const zone = pc?.zoneId || (d.cf.hasToken ? d.cf.zone : '');
    st.wiz = {
      id: pc?.id ?? '',
      name: pc?.name ?? '',
      os: pc?.os ?? 'linux',
      user: pc?.user ?? '',
      host: pc?.host ?? '',
      cloudflare: pc ? !!pc.cloudflare : true,
      openvpn: !!pc?.openvpn,
      lan: !!pc?.lan,
      ssh: pc ? !!pc.ssh : true,
      desktop: pc?.desktop ?? 'vnc',
      deskPassword: '',
      web: (pc?.web ?? []).join(', '),
      subnet: pc?.lanSubnet ?? '',
      zone: pc?.cfMode === 'manual' || !d.cf.hasToken ? '' : zone,
      domain: pc?.domain ?? '',
      naming: pc?.naming ?? 'nested',
      emails: (pc?.access?.emails ?? []).join(', '),
      emailDomain: pc?.access?.emailDomain ?? '',
      otp: !!pc?.access?.oneTimePin,
      vpnId: pc?.vpnId ?? d.vpns[0]?.id ?? '',
      vpnUser: pc?.vpnUser ?? '',
      vpnPassword: '',
      status: pc ? 'Leave the passwords empty to keep the saved ones.' : '',
      busy: false,
    };
    st.pcView = 'wizard';
    render();
  }

  function readWizard() {
    const w = st.wiz;
    for (const el of body.querySelectorAll('[data-w]')) w[el.dataset.w] = el.type === 'checkbox' ? el.checked : el.value;
  }

  function renderWizard() {
    const w = st.wiz;
    const d = st.data;
    const api = !!w.zone && d.cf.hasToken;
    const vpn = d.vpns.find((p) => p.id === w.vpnId);
    const f = (label, key, extra = '') => `<label class="field"><span>${label}</span><input data-w="${key}" value="${esc(w[key])}" ${extra} spellcheck="false" /></label>`;
    const sel = (label, key, opts) => `<label class="field"><span>${label}</span><select data-w="${key}">${opts.map(([v, l]) => `<option value="${esc(v)}"${v === w[key] ? ' selected' : ''}>${esc(l)}</option>`).join('')}</select></label>`;
    const chk = (label, key) => `<label class="check"><input type="checkbox" data-w="${key}"${w[key] ? ' checked' : ''} /><span>${label}</span></label>`;
    body.innerHTML = `<div class="wp-tools"><b>${w.id ? 'Edit PC' : 'New PC'}</b><span class="spacer"></span><button class="btn small" data-act="wiz-cancel">Cancel</button></div>
      <div class="wp-section"><h4>1. The PC</h4><div class="wp-form">
        ${f('Name', 'name', 'placeholder="Office PC"')}
        ${sel('Target OS', 'os', [['linux', 'Linux'], ['windows', 'Windows'], ['macos', 'macOS'], ['docker', 'Docker (any host)']])}
        ${f('Desktop user (SSH login)', 'user', 'placeholder="rina"')}
        ${f('LAN address (IP or name)', 'host', 'placeholder="192.168.1.20"')}
      </div><p class="muted wp-small">${esc(OS_HINT[w.os] ?? '')}</p></div>
      <div class="wp-section"><h4>2. How it is reached</h4>
        <div class="wp-checks">${chk('Cloudflare Tunnel', 'cloudflare')}${chk('OpenVPN client', 'openvpn')}${chk('LAN', 'lan')}</div>
        ${
          w.cloudflare
            ? `<div class="wp-form">
          ${sel('Domain (zone)', 'zone', [...d.cf.zones.map(([id, name]) => [id, name]), ['', 'Manual (no API token): type the domain']])}
          ${api ? '' : f('Domain (manual mode)', 'domain', 'placeholder="example.com"')}
          ${sel('Hostname style', 'naming', [['nested', 'Nested: ssh.office.example.com'], ['flat', 'Flat: office-ssh.example.com']])}
          ${f('Access login: allowed e-mails (optional)', 'emails', 'placeholder="me@example.com, you@example.com"')}
          ${f('or an e-mail domain', 'emailDomain', 'placeholder="example.com"')}
          ${chk('One-time PIN by e-mail', 'otp')}
        </div><p class="muted wp-small">${api ? 'API mode: Neximus creates the tunnel, its hostnames (DNS) and the optional Access login now, and puts the tunnel token in the script.' : 'Manual mode: the package gets cloudflare-tunnel.sh (cloudflared tunnel login / create / route / run) and config.yml; Access logins are then set in the Zero Trust dashboard.'} Nested names (ssh.office.example.com) are not covered by the free Universal SSL certificate (one level only): use Flat names, or an Advanced Certificate / Total TLS.</p>`
            : ''
        }
        ${
          w.openvpn
            ? `<div class="wp-form">
          ${sel('VPN server (OpenVPN tab)', 'vpnId', d.vpns.length ? d.vpns.map((p) => [p.id, `${p.name} (${p.host}:${p.port} ${p.proto})`]) : [['', 'No VPN server yet: make one in the OpenVPN tab']])}
          ${f('VPN username (second factor)', 'vpnUser')}
          <label class="field"><span>VPN password</span><input type="password" data-w="vpnPassword" value="${esc(w.vpnPassword)}" autocomplete="new-password" /></label>
        </div><p class="muted wp-small">${vpn ? `The PC gets a client certificate of ${esc(vpn.name)} with the fixed address ${esc(vpn.nextIp ?? '')}${vpn.userpass ? '; this VPN also asks for a username and password' : ''}.` : 'Make a VPN server in the OpenVPN tab first.'}</p>`
            : ''
        }
      </div>
      <div class="wp-section"><h4>3. Services</h4><div class="wp-form">
        ${chk('SSH', 'ssh')}
        ${sel('Remote desktop', 'desktop', [['none', 'None'], ['vnc', 'VNC (port 5900)'], ['rdp', 'RDP (port 3389)']])}
        <label class="field"><span>Remote desktop password</span><input type="password" data-w="deskPassword" value="${esc(w.deskPassword)}" autocomplete="new-password" /></label>
        ${f('Web ports', 'web', 'placeholder="3000, 8080"')}
        ${f('Whole LAN (optional)', 'subnet', 'placeholder="192.168.1.0/24"')}
      </div><p class="muted wp-small">${esc(deskHint(w.os, w.desktop))}</p></div>
      <div class="wp-tools"><button class="btn primary" data-act="wiz-go"${w.busy ? ' disabled' : ''}>${w.busy ? 'Generating…' : 'Generate'}</button><span class="${/^(Leave|Talking)/.test(w.status) ? 'muted' : 'wp-bad'} wp-small">${esc(w.status)}</span></div>`;
  }

  async function generate() {
    readWizard();
    const w = st.wiz;
    w.busy = true;
    w.status = w.cloudflare && w.zone ? 'Talking to Cloudflare: tunnel, ingress, DNS, Access, routes…' : '';
    renderWizard();
    try {
      const { busy, status, ...wiz } = w;
      st.result = await api('POST', '/api/access/pcs', wiz);
      for (const n of st.result.notes ?? []) toast(n, 'warn');
      st.link = null;
      st.check = null;
      st.pcView = 'result';
      await load();
      render();
    } catch (err) {
      w.busy = false;
      w.status = err.message;
      renderWizard();
    }
  }

  function renderResult() {
    const r = st.result;
    const l = st.link;
    const ck = st.check;
    body.innerHTML = `<div class="wp-tools"><b>${esc(r.title)}: ready</b><span class="spacer"></span><button class="btn small" data-act="res-done">Done</button></div>
      ${r.secrets ? `<div class="wp-error">${esc(r.secrets)}</div>` : ''}
      <div class="wp-section"><h4>Get it to the PC</h4>
        <div class="wp-actions"><button class="btn small" data-act="dl-script">Download script</button><button class="btn small primary" data-act="dl-zip">Download package (.zip)</button>
          <label class="check small"><input type="checkbox" data-el="protect" /><span>Protect with a passphrase</span></label><input type="password" data-el="pass" placeholder="Passphrase (8+ characters)" autocomplete="new-password" /></div>
        <div class="wp-actions"><span class="muted wp-small">One-time link:</span><select data-el="ttl"><option value="600">10 min</option><option value="3600" selected>1 hour</option><option value="86400">24 hours</option></select>
          <button class="btn small" data-link="lan" title="A tiny download server on the LAN of the server Neximus runs on">On the LAN</button>
          <button class="btn small" data-link="public" title="Through a Cloudflare quick tunnel (cloudflared on the server)">Public (Cloudflare quick tunnel)</button>
          ${l?.active ? '<button class="btn small danger" data-act="link-stop">Stop the link</button>' : ''}</div>
        <div class="ac-qr">${l?.url ? `<img alt="QR code of the link" src="/api/access/qr.png?text=${encodeURIComponent(l.url)}" />` : '<div class="ac-qr-empty">Start a link: its QR code shows here</div>'}
          <div><span class="ac-link">${esc(l?.url ?? '')}</span><span class="muted wp-small">${esc(l?.state ?? 'Scan the code with the phone or PC that receives the package. The link works once.')}</span>
          ${l?.url ? `<div class="wp-actions"><button class="btn small" data-copy="${esc(l.url)}" data-copied="Link copied">Copy the link</button><button class="btn small" data-act="qr-save">Save QR as PNG</button></div>` : ''}</div></div>
      </div>
      <div class="wp-section"><h4>Connection check</h4><p class="muted wp-small">Run it after the script ran on the PC. Each step gets ✓ or ✗ with what to do.</p>
        <div class="wp-actions"><button class="btn small primary" data-pccheck="${esc(r.pcId)}"${ck?.running ? ' disabled' : ''}>${ck?.running ? 'Checking…' : 'Check connection'}</button></div>
        ${checkHtml(ck)}</div>
      <div class="wp-section"><h4>Tutorial</h4><div class="wp-md">${renderMarkdown(r.tutorial)}</div></div>
      <div class="wp-section"><h4>Script: ${esc(r.scriptName)}</h4>${preHtml(r.script)}</div>`;
  }

  const checkHtml = (ck) =>
    ck ? `<div>${ck.steps.map((s) => `<div class="ac-check"><span class="${s.ok ? 'wp-good' : 'wp-bad'}">${s.ok ? '✓' : '✗'} ${esc(s.label)} — ${esc(s.detail)}</span>${s.hint ? `<span class="muted">${esc(s.hint)}</span>` : ''}</div>`).join('')}${ck.running ? '<span class="muted">Checking…</span>' : ''}</div>` : '';

  const passphrase = () => (body.querySelector('[data-el=protect]')?.checked ? body.querySelector('[data-el=pass]').value : '');

  async function openResult(pcId, regenerate) {
    try {
      if (regenerate) st.result = await api('POST', `/api/access/pcs/${encodeURIComponent(pcId)}/package`);
      st.link = await api('GET', `/api/access/pcs/${encodeURIComponent(pcId)}/link`);
      const ck = await api('GET', `/api/access/pcs/${encodeURIComponent(pcId)}/check`);
      st.check = ck.steps.length || ck.running ? ck : null;
      st.pcView = 'result';
      render();
    } catch (err) {
      fail(err);
    }
  }

  async function startCheck(pcId) {
    try {
      if (st.pcView !== 'result' || st.result?.pcId !== pcId) {
        const pc = st.data.pcs.find((p) => p.id === pcId);
        st.result = st.result?.pcId === pcId ? st.result : { pcId, title: pc?.name ?? '', secrets: '', tutorial: '_Generate the package (Package) to see the tutorial and the script again._', script: '', scriptName: '' };
        st.pcView = 'result';
      }
      st.check = await api('POST', `/api/access/pcs/${encodeURIComponent(pcId)}/check`);
      st.checkPc = pcId;
      render();
    } catch (err) {
      fail(err);
    }
  }

  async function pollCheck() {
    const id = st.checkPc;
    st.check = await api('GET', `/api/access/pcs/${encodeURIComponent(id)}/check`);
    if (!st.check.running) {
      st.checkPc = null;
      toast(st.check.ok ? '✓ The PC answers: it is in the SSH menu and in VNC / RDP.' : 'Some checks failed: see the hints.', st.check.ok ? 'ok' : 'error');
      await load();
    }
    if (st.tab === 'pcs' && st.pcView === 'result') renderResult();
  }

  // ---------- Cloudflare ----------

  function renderCf() {
    const c = st.data.cf;
    const saved = c.saved;
    const rows = [...c.tunnels.map((t) => ({ api: t, rec: saved.find((r) => r.id === t.id) }))];
    for (const r of saved) if (!c.tunnels.some((t) => t.id === r.id) && (r.mode === 'manual' || c.hasToken)) rows.push({ rec: r });
    const rowId = ({ api: t, rec }) => (t ? t.id : rec.id);
    cfBulk.update(
      rows.map((r) => ({ id: rowId(r), label: r.api ? r.api.name : r.rec.name })),
      rows.map(rowId),
    );
    cfBar.innerHTML = cfBulk.barHtml();
    body.innerHTML = `<div class="wp-section"><h4>API token <span class="muted wp-small">${c.hasToken ? 'saved ✓ (encrypted)' : 'not set'}</span></h4>
        <div class="wp-actions"><button class="btn small" data-act="cf-token">Set token…</button>${c.hasToken ? '<button class="btn small danger" data-act="cf-untoken">Remove</button>' : ''}</div>
        <p class="muted wp-small">Create it at dash.cloudflare.com › My Profile › API Tokens › Create Custom Token, with these permissions:</p>
        <ul class="sh-explain">${c.permissions.map((p) => `<li><b>${esc(p.where)}</b> · ${esc(p.permission)} <span class="muted">— ${esc(p.for)}</span></li>`).join('')}</ul>
        <p class="muted wp-small">Without a token, use Manual config: Neximus writes config.yml and a script with cloudflared tunnel login / create / route / run.</p>
        ${c.hasToken ? `<div class="wp-form"><label class="field"><span>Account</span><select data-cf="account">${c.accounts.map(([id, n]) => `<option value="${esc(id)}"${id === c.account ? ' selected' : ''}>${esc(n)}</option>`).join('')}</select></label><label class="field"><span>Zone</span><select data-cf="zone">${c.zones.map(([id, n]) => `<option value="${esc(id)}"${id === c.zone ? ' selected' : ''}>${esc(n)}</option>`).join('')}</select></label></div>` : ''}
      </div>
      <div class="wp-tools"><button class="btn small primary" data-act="cf-new"${c.hasToken ? '' : ' disabled title="Set the API token first"'}>+ New tunnel</button><button class="btn small" data-act="cf-manual">Manual config…</button><button class="btn small" data-act="cf-refresh">Refresh</button><span class="${c.error ? 'wp-bad' : 'muted'} wp-small">${esc(c.busy ? 'Reading your Cloudflare account…' : c.error)}</span></div>
      <div class="wp-list">${
        rows.length
          ? rows
              .map(({ api: t, rec }) => {
                const rules = (rec?.rules ?? []).map((x) => `<code class="wp-cmd">${esc(`${x.hostname} → ${x.service}`)}</code>`).join('');
                if (!t) {
                  const manual = rec.mode === 'manual';
                  return `<div class="wp-card ${cfBulk.rowClass(rec.id)}" data-bulk-row="${esc(rec.id)}"><div class="wp-card-head">${cfBulk.checkHtml(rec.id)}<h4>${esc(rec.name)}</h4><span class="muted">● ${manual ? 'made by hand' : 'not found at Cloudflare'}</span></div><div class="muted wp-small">${manual ? 'config.yml + cloudflare-tunnel.sh: see its status on the PC with cloudflared tunnel info' : 'deleted outside Neximus, or in another account?'}</div>${rules}<div class="wp-actions"><button class="btn small danger" data-cfdel="${esc(rec.id)}" data-manual="${manual ? 1 : ''}">Delete</button></div></div>`;
                }
                const cls = t.status === 'healthy' ? 'wp-good' : t.status === 'degraded' ? 'wp-warnc' : 'wp-bad';
                const line = `${t.connections} connection(s)${t.colos.length ? ` · ${t.colos.join(', ')}` : ''}${t.versions.length ? ` · cloudflared ${t.versions.join(', ')}` : ''} · created ${(t.created || '').split('T')[0]}`;
                return `<div class="wp-card ${cfBulk.rowClass(t.id)}" data-bulk-row="${esc(t.id)}"><div class="wp-card-head">${cfBulk.checkHtml(t.id)}<h4>${esc(t.name)}</h4><span class="${cls}">● ${esc(t.status || 'inactive')}</span>${rec ? '' : '<span class="muted wp-small">(not made by Neximus)</span>'}</div><div class="muted wp-small">${esc(line)}</div>${rules}
                  <div class="wp-actions"><button class="btn small" data-cfedit="${esc(t.id)}">Edit ingress</button><button class="btn small" data-cfrotate="${esc(t.id)}">Rotate token</button><button class="btn small" data-cfinstall="${esc(t.id)}">Install command</button><button class="btn small" data-copy="${esc(t.id)}" data-copied="Tunnel id copied">Copy id</button><button class="btn small danger" data-cfdel="${esc(t.id)}">Delete</button></div></div>`;
              })
              .join('')
          : `<p class="muted">${c.hasToken ? 'No tunnel in this account yet: New tunnel, or New PC in the PCs tab.' : 'Set an API token to list and manage tunnels, or use Manual config.'}</p>`
      }</div>
      ${c.saved.some((r) => (r.networks ?? []).length) ? `<p class="muted wp-small">${esc(c.warpNote)}</p>` : ''}`;
    // the bar right above the tunnels (the same element each time: its listeners stay)
    body.querySelector('.wp-list')?.before(cfBar);
  }

  const tunnelForm = (name, rules, routes, withAccess) => {
    const zone = st.data.cf.zones.find(([id]) => id === st.data.cf.zone)?.[1] ?? 'example.com';
    return `<label class="field"><span>Name</span><input name="name" value="${esc(name)}" autofocus /></label>
      <label class="field"><span>Hostnames: one per line, the hostname then the service on the target</span><textarea class="wp-code" name="rules" rows="6" spellcheck="false" placeholder="ssh.office.${esc(zone)} ssh://localhost:22&#10;rdp.office.${esc(zone)} rdp://localhost:3389&#10;vnc.office.${esc(zone)} tcp://localhost:5900&#10;app.office.${esc(zone)} http://localhost:3000">${esc(rules)}</textarea></label>
      <p class="muted wp-small">The hostnames are in the zone picked in this tab (${esc(zone)}). A catch-all 404 is added last.</p>
      <label class="field"><span>WARP routes: whole LANs (optional)</span><input name="routes" value="${esc(routes)}" placeholder="192.168.1.0/24" /></label>
      ${withAccess ? '<div class="wp-form"><label class="field"><span>Access login: allowed e-mails (optional)</span><input name="emails" /></label><label class="field"><span>or an e-mail domain</span><input name="emailDomain" /></label><label class="check"><input type="checkbox" name="otp" /><span>One-time PIN by e-mail</span></label></div>' : ''}`;
  };

  const installHtml = (r) =>
    `<p class="wp-bad">The token lets anyone run this tunnel: send it privately.</p>${preHtml(r.install)}<div class="wp-actions"><button class="btn small" data-copy="${esc(r.command)}" data-copied="Copied: sudo cloudflared service install &lt;token&gt;">Copy the Linux command</button></div>${
      r.warnings?.length ? `<div class="wp-warn">${esc(r.warnings.join('; '))}</div>` : ''
    }`;

  // ---------- OpenVPN ----------

  function renderVpn() {
    const d = st.data;
    const t = d.tools;
    const dep = st.deploy;
    body.innerHTML = `<div class="wp-tools"><button class="btn small primary" data-act="vpn-new">+ New VPN server</button><span class="muted wp-small">This server: ${esc(t?.openvpn ? t.openvpn.split(/\s+/).slice(0, 2).join(' ') : 'openvpn missing')} (not needed: the VPN runs on your VPS)</span></div>
      ${
        dep
          ? `<div class="wp-section"><div class="wp-tools"><h4>${esc(dep.title)}</h4><span class="spacer"></span><button class="btn small primary" data-act="deploy-run"${dep.state?.running ? ' disabled' : ''}>${dep.state?.running ? 'Deploying…' : 'Run'}</button><button class="btn small" data-act="deploy-close"${dep.state?.running ? ' disabled' : ''}>Close</button></div>
        <div class="wp-list">${dep.steps
          .map((s, i) => {
            const k = dep.state?.states?.[i] ?? 'pending';
            const [m, c] = { ok: ['✓', 'wp-good'], bad: ['✗', 'wp-bad'], running: ['◐', 'wp-warnc'] }[k] ?? ['○', 'muted'];
            return `<span class="${c} wp-small">${m} ${i + 1}. ${esc(s)}</span>`;
          })
          .join('')}</div>
        ${dep.state?.ok === true ? '<div class="wp-good">✓ Deployed: the VPN server runs</div>' : dep.state?.error ? `<div class="wp-error">✗ ${esc(dep.state.error)}</div>` : ''}
        ${preHtml(dep.state?.log || dep.preview)}</div>`
          : ''
      }
      <div class="wp-list">${
        d.vpns.length
          ? d.vpns
              .map((p) => {
                const online = p.status?.online ?? [];
                const line = `on ${p.serverName ?? '(server deleted)'} · ${p.host}:${p.port} ${p.proto.toUpperCase()} · ${p.subnet} ${p.mode === 'full' ? 'full tunnel' : 'split tunnel'} · ${p.keyKind === 'rsa' ? 'RSA-3072' : 'EC P-256'}${p.clientToClient ? ' · client-to-client' : ''}${p.userpass ? ' · username/password' : ''} · CA valid ${p.caDaysLeft ?? 0} days`;
                const clients = p.clients
                  .map((c) => {
                    const o = online.find((x) => x.cn === c.cn);
                    const state = c.revoked ? ['revoked', 'muted'] : o ? [`● online ${o.virt} · from ${o.real} · ↓${o.tx} ↑${o.rx} · since ${o.since}`, 'wp-good'] : [`${c.fixedIp || 'pool address'}${c.daysLeft !== null ? ` · ${c.daysLeft} days left` : ''}`, 'muted'];
                    const k = `${encodeURIComponent(p.id)}/clients/${encodeURIComponent(c.cn)}`;
                    return `<div class="ac-client"><b>${esc(c.cn)}</b><span class="muted wp-small">${c.kind === 'pc' ? 'PC' : 'my device'}</span><span class="${state[1]} wp-small">${esc(state[0])}</span><span class="spacer"></span>${c.revoked ? '' : `<button class="btn tiny" data-ovpn="${k}">.ovpn</button><button class="btn tiny" data-reissue="${k}" data-cn="${esc(c.cn)}">Re-issue</button><button class="btn tiny danger" data-revoke="${k}" data-cn="${esc(c.cn)}">Revoke</button>`}</div>`;
                  })
                  .join('');
                return `<div class="wp-card"><div class="wp-card-head"><h4>${esc(p.name)}</h4><span class="${p.deployedAt ? 'wp-good' : 'muted'} wp-small">${p.deployedAt ? `deployed ${p.deployedAt.split('T')[0]}` : 'not deployed'}</span></div>
                  <div class="muted wp-small">${esc(line)}</div>
                  <div class="wp-actions"><button class="btn small primary" data-deploy="${esc(p.id)}">Deploy…</button><button class="btn small" data-push="${esc(p.id)}" title="Writes the CRL, the fixed addresses and the users on the server (no restart)">Push clients</button><button class="btn small" data-vexport="${esc(p.id)}">Export install script</button><button class="btn small" data-vstatus="${esc(p.id)}">Status</button><button class="btn small" data-vclient="${esc(p.id)}">+ Client</button><button class="btn small" data-vusers="${esc(p.id)}"${p.userpass ? '' : ' disabled'}>Users</button><button class="btn small" data-vedit="${esc(p.id)}">Edit</button><button class="btn small" data-rename="vpns:${esc(p.id)}">Rename</button><button class="btn small danger" data-vdel="${esc(p.id)}" title="Forget this VPN server and its certificates. The server keeps running there.">Delete</button></div>
                  ${p.status?.error ? `<div class="wp-bad wp-small">Status: ${esc(p.status.error)}</div>` : ''}
                  <div>${clients}</div></div>`;
              })
              .join('')
          : '<div class="wp-card"><h4>No VPN server yet</h4><p class="muted">A VPS with a public IP (saved in the SSH menu) becomes the meeting point: Neximus makes the certificates here, deploys OpenVPN over SSH, and gives each PC and each of your devices a .ovpn file.</p></div>'
      }</div>`;
  }

  async function vpnDialog(p) {
    const servers = st.data.servers;
    if (!servers.length) return toast('Save the VPS in the SSH menu first (a server with a public IP, and root or sudo).', 'error');
    const v = p ?? { name: '', serverId: servers[0].id, host: '', proto: 'udp', port: 1194, subnet: '10.8.0.0/24', mode: 'split', routes: [], dns: ['1.1.1.1', '9.9.9.9'], keyKind: 'ec', days: 825, clientToClient: false, userpass: false };
    const r = await formDialog({
      title: p ? 'Edit VPN server' : 'New VPN server',
      wide: true,
      body: `<div class="wp-form">
        <label class="field"><span>Name</span><input name="name" value="${esc(v.name)}" placeholder="Home VPN" autofocus /></label>
        <label class="field"><span>SSH server (from the SSH menu)</span><select name="serverId">${servers.map((s) => `<option value="${esc(s.id)}"${s.id === v.serverId ? ' selected' : ''}>${esc(`${s.name} (${s.target})`)}</option>`).join('')}</select></label>
        <label class="field"><span>Public address (empty: the server's host)</span><input name="host" value="${esc(v.host)}" /></label>
        <label class="field"><span>Protocol</span><select name="proto"><option value="udp"${v.proto === 'udp' ? ' selected' : ''}>UDP (1194)</option><option value="tcp"${v.proto === 'tcp' ? ' selected' : ''}>TCP (443)</option></select></label>
        <label class="field"><span>Port</span><input name="port" value="${esc(v.port)}" inputmode="numeric" /></label>
        <label class="field"><span>VPN network</span><input name="subnet" value="${esc(v.subnet)}" /></label>
        <label class="field"><span>Traffic</span><select name="mode"><option value="split"${v.mode !== 'full' ? ' selected' : ''}>Split tunnel: only the VPN and the chosen LANs</option><option value="full"${v.mode === 'full' ? ' selected' : ''}>Full tunnel: all traffic and DNS</option></select></label>
        <label class="field"><span>Pushed LAN routes (split)</span><input name="routes" value="${esc((v.routes ?? []).join(', '))}" placeholder="192.168.50.0/24" /></label>
        <label class="field"><span>DNS servers (full)</span><input name="dns" value="${esc((v.dns ?? []).join(', '))}" /></label>
        <label class="field"><span>Key type</span><select name="keyKind"><option value="ec"${v.keyKind !== 'rsa' ? ' selected' : ''}>EC P-256</option><option value="rsa"${v.keyKind === 'rsa' ? ' selected' : ''}>RSA-3072</option></select></label>
        <label class="field"><span>Validity (days)</span><input name="days" value="${esc(v.days)}" inputmode="numeric" /></label>
        <div class="wp-checks"><label class="check"><input type="checkbox" name="clientToClient"${v.clientToClient ? ' checked' : ''} /><span>Client-to-client</span></label><label class="check"><input type="checkbox" name="userpass"${v.userpass ? ' checked' : ''} /><span>Username/password as a second factor</span></label></div>
      </div><p class="muted wp-small">Neximus makes the CA, the server certificate and the tls-crypt key here. The CA key stays encrypted on the server Neximus runs on and never goes to the VPS. The key type and the validity apply to new certificates.</p>`,
      buttons: [{ label: 'Save', value: 'save', kind: 'primary' }],
    });
    if (!r) return;
    try {
      toast(p ? 'Saving…' : 'Making the certificates…');
      const x = await api('POST', '/api/access/vpns', { ...r.values, id: p?.id ?? '' });
      toast(x.note, 'ok');
      await load();
      render();
    } catch (err) {
      fail(err);
    }
  }

  async function pollDeploy() {
    const dep = st.deploy;
    dep.state = await api('GET', `/api/access/vpns/${encodeURIComponent(dep.id)}/deploy/state`);
    if (!dep.state.running) {
      if (dep.state.ok) toast('✓ The VPN server runs', 'ok');
      else if (dep.state.error) toast(dep.state.error, 'error');
      await load();
    }
    if (st.tab === 'vpn') renderVpn();
  }

  // ---------- VNC / RDP ----------

  function renderConns() {
    const d = st.data;
    body.innerHTML = `<div class="wp-tools"><button class="btn small primary" data-act="conn-new">+ New connection</button><span class="muted wp-small">VNC opens here, in the browser (the connection goes through the server Neximus runs on). RDP downloads a .rdp file for the Remote Desktop client of this device.</span></div>
      <div class="wp-list">${
        d.conns.length
          ? d.conns
              .map((c) => {
                const rdp = c.kind === 'rdp';
                return `<div class="wp-card"><div class="wp-card-head"><span class="wp-chip ${rdp ? '' : 'good'}">${rdp ? 'RDP' : 'VNC'}</span><h4>${esc(c.name)}</h4></div><code class="wp-cmd">${esc(c.targetLine)}</code><span class="muted wp-small">${esc(c.routeLabel)}</span>
                <div class="wp-actions"><button class="btn small primary" data-open="${esc(c.id)}">${rdp ? 'Download .rdp' : 'Open'}</button><button class="btn small" data-cedit="${esc(c.id)}">Edit</button><button class="btn small" data-rename="conns:${esc(c.id)}">Rename</button><button class="btn small danger" data-cdel="${esc(c.id)}">Delete</button></div></div>`;
              })
              .join('')
          : '<p class="muted">No saved connection yet: New connection, or a PC of the PCs tab with a remote desktop.</p>'
      }</div>`;
  }

  async function connDialog(c) {
    const d = st.data;
    const v = c ?? { kind: 'vnc', port: 5900, quality: 'broadband', dynamic: true, clipboard: true, gfx: 'auto', route: { type: 'direct' }, name: '', host: '', user: '', domain: '', sshServerId: '', drive: '', viewOnly: false };
    const route = v.route?.type ?? 'direct';
    const r = await formDialog({
      title: c ? 'Edit connection' : 'New connection',
      wide: true,
      body: `<div class="wp-form">
        <label class="field"><span>Name</span><input name="name" value="${esc(v.name)}" autofocus /></label>
        <label class="field"><span>Kind</span><select name="kind"><option value="vnc"${v.kind !== 'rdp' ? ' selected' : ''}>VNC (in the browser)</option><option value="rdp"${v.kind === 'rdp' ? ' selected' : ''}>RDP (.rdp file)</option></select></label>
        <label class="field"><span>Host</span><input name="host" value="${esc(v.host)}" placeholder="192.168.1.20" /></label>
        <label class="field"><span>Port</span><input name="port" value="${esc(v.port)}" inputmode="numeric" /></label>
        <label class="field"><span>User (RDP, macOS VNC)</span><input name="user" value="${esc(v.user)}" /></label>
        <label class="field"><span>Domain (RDP)</span><input name="domain" value="${esc(v.domain)}" /></label>
        <label class="field"><span>${c ? 'Password (empty: keep)' : 'Password'}</span><input type="password" name="password" autocomplete="new-password" /></label>
        <label class="field"><span>Route</span><select name="route">${[['direct', 'Direct / LAN'], ['vpn', 'OpenVPN address'], ['ssh', 'SSH tunnel'], ['cloudflared', 'Cloudflare (cloudflared access)']].map(([k, l]) => `<option value="${k}"${k === route ? ' selected' : ''}>${l}</option>`).join('')}</select></label>
        <label class="field"><span>SSH server (tunnel)</span><select name="sshServerId"><option value="">(no SSH server)</option>${d.servers.map((s) => `<option value="${esc(s.id)}"${s.id === (v.route?.serverId || v.sshServerId) ? ' selected' : ''}>${esc(`${s.name} (${s.target})`)}</option>`).join('')}</select></label>
        <label class="field"><span>Cloudflare hostname</span><input name="hostname" value="${esc(v.route?.hostname ?? '')}" placeholder="vnc.office.example.com" /></label>
        <label class="field"><span>VNC quality</span><select name="quality">${d.vncQualities.map((q) => `<option value="${q.key}"${q.key === v.quality ? ' selected' : ''}>${esc(q.label)}</option>`).join('')}</select></label>
        <div class="wp-checks"><label class="check"><input type="checkbox" name="viewOnly"${v.viewOnly ? ' checked' : ''} /><span>View only</span></label><label class="check"><input type="checkbox" name="dynamic"${v.dynamic ? ' checked' : ''} /><span>Dynamic resolution (RDP)</span></label><label class="check"><input type="checkbox" name="clipboard"${v.clipboard !== false ? ' checked' : ''} /><span>Clipboard (RDP)</span></label></div>
      </div><p class="muted wp-small">Direct / LAN and OpenVPN connect to the host as typed (from the server Neximus runs on). SSH tunnel: the host and port as the SSH server sees them (127.0.0.1 for the server itself). Cloudflare: Neximus starts cloudflared access for the hostname on a free local port, and stops it at the end.</p>`,
      buttons: [{ label: 'Save', value: 'save', kind: 'primary' }],
    });
    if (!r) return;
    try {
      await api('POST', '/api/access/conns', { ...r.values, id: c?.id ?? '', gfx: v.gfx ?? 'auto', drive: v.drive ?? '' });
      await load();
      render();
    } catch (err) {
      fail(err);
    }
  }

  async function openConn(id) {
    const c = st.data.conns.find((x) => x.id === id);
    if (!c) return;
    if (c.kind === 'rdp') {
      try {
        await fetchDownload(`/api/access/conns/${encodeURIComponent(id)}/rdp`);
        if (c.route?.type === 'cloudflared')
          infoBox('RDP through Cloudflare', `<p class="wp-dialog-text">The .rdp file opens localhost:3389. On this device, run first:</p>${preHtml(`cloudflared access rdp --hostname ${c.route.hostname} --url localhost:3389`)}<div class="wp-actions"><button class="btn small" data-copy="cloudflared access rdp --hostname ${esc(c.route.hostname)} --url localhost:3389">Copy</button></div>`);
        else if (c.route?.type === 'ssh') infoBox('RDP through SSH', `<p class="wp-dialog-text">This connection goes through an SSH tunnel of the server Neximus runs on, which this device does not have: open an SSH tunnel to ${esc(c.host || '127.0.0.1')}:${esc(c.port)} yourself and point the client at it.</p>`);
      } catch (err) {
        fail(err);
      }
      return;
    }
    openVnc(c);
  }

  async function openVnc(c) {
    closeVnc();
    const overlay = document.createElement('div');
    overlay.className = 'ac-vnc';
    overlay.innerHTML = `<div class="ac-vnc-bar"><b>${esc(c.name)}</b><span class="muted wp-small" data-v="state">Opening the route (${esc(c.routeLabel)})…</span><span class="spacer"></span>
      <button class="btn small" data-v="cad" title="Send Ctrl+Alt+Del">Ctrl+Alt+Del</button><button class="btn small" data-v="fit">Fit / 1:1</button><button class="btn small" data-v="full">Full screen</button><button class="btn small" data-v="shot">Screenshot</button><button class="btn small danger" data-v="close">Close</button></div>
      <div class="ac-vnc-screen"><div class="ac-vnc-msg" data-v="msg">Connecting…</div></div>`;
    document.body.append(overlay);
    const screen = overlay.querySelector('.ac-vnc-screen');
    const msg = overlay.querySelector('[data-v=msg]');
    const stateEl = overlay.querySelector('[data-v=state]');
    st.vnc = { overlay, rfb: null };
    let RFB;
    try {
      RFB = (await import('/vendor/novnc/core/rfb.js')).default;
    } catch {
      msg.textContent = 'noVNC is not installed with this web version (web/vendor/novnc): the screen cannot be shown in the browser.';
      stateEl.textContent = '';
      return;
    }
    let password = null;
    try {
      const rfb = new RFB(screen, wsUrl(`/ws/access/vnc?id=${encodeURIComponent(c.id)}`), { wsProtocols: ['binary'], credentials: {} });
      st.vnc.rfb = rfb;
      rfb.scaleViewport = true;
      rfb.resizeSession = false;
      rfb.viewOnly = !!c.viewOnly;
      rfb.qualityLevel = { lan: 9, broadband: 6, slow: 2 }[c.quality] ?? 6;
      rfb.compressionLevel = { lan: 1, broadband: 4, slow: 9 }[c.quality] ?? 4;
      rfb.addEventListener('connect', () => {
        msg.remove();
        stateEl.textContent = '● connected';
      });
      rfb.addEventListener('disconnect', (e) => {
        stateEl.textContent = e.detail.clean ? 'closed' : 'connection lost';
        if (msg.isConnected) msg.textContent = 'Could not connect: check the route (the server Neximus runs on must reach the host) and that the VNC server runs.';
      });
      rfb.addEventListener('credentialsrequired', async (e) => {
        const types = e.detail.types ?? ['password'];
        const r = await formDialog({
          title: `Log in to ${c.name}`,
          body: `${types.includes('username') ? '<label class="field"><span>User</span><input name="username" autofocus /></label>' : ''}<label class="field"><span>VNC password</span><input type="password" name="password" ${types.includes('username') ? '' : 'autofocus'} /></label>`,
          buttons: [{ label: 'Log in', value: 'ok', kind: 'primary' }],
        });
        if (!r) return closeVnc();
        password = r.values.password;
        rfb.sendCredentials({ username: r.values.username ?? '', password });
      });
      rfb.addEventListener('securityfailure', (e) => {
        stateEl.textContent = `refused: ${e.detail.reason || 'wrong password?'}`;
      });
    } catch (err) {
      msg.textContent = err.message;
    }
    overlay.addEventListener('click', (e) => {
      const b = e.target.closest('[data-v]');
      const r = st.vnc?.rfb;
      if (!b) return;
      if (b.dataset.v === 'close') closeVnc();
      else if (b.dataset.v === 'cad') r?.sendCtrlAltDel();
      else if (b.dataset.v === 'fit' && r) r.scaleViewport = !r.scaleViewport;
      else if (b.dataset.v === 'full') overlay.requestFullscreen?.();
      else if (b.dataset.v === 'shot' && r) r.toBlob?.((blob) => blob && saveBlob(`${c.name}.png`, blob));
    });
  }

  function closeVnc() {
    if (!st.vnc) return;
    try {
      st.vnc.rfb?.disconnect();
    } catch {
      // already closed
    }
    st.vnc.overlay.remove();
    st.vnc = null;
  }

  // ---------- events ----------

  container.addEventListener('change', async (e) => {
    const t = e.target;
    if (t.dataset.w !== undefined) {
      readWizard();
      if (['os', 'desktop', 'cloudflare', 'openvpn', 'zone', 'vpnId'].includes(t.dataset.w)) renderWizard();
      return;
    }
    if (t.dataset.cf) {
      try {
        st.data = await api('PUT', '/api/access/cf/pick', { [t.dataset.cf]: t.value });
        render();
      } catch (err) {
        fail(err);
      }
    }
  });

  container.addEventListener('click', async (e) => {
    const t = e.target.closest('button');
    if (!t || !container.contains(t)) return;
    const d = t.dataset;
    if (d.copy !== undefined) return;
    try {
      if (d.tab) {
        st.tab = d.tab;
        remember('neximus.access.tab', d.tab);
        return render();
      }
      if (d.rename) {
        const [coll, id] = d.rename.split(':');
        const item = (coll === 'pcs' ? st.data.pcs : coll === 'vpns' ? st.data.vpns : st.data.conns).find((x) => x.id === id);
        const name = await askText('Rename', 'Name', item?.name ?? '');
        if (!name?.trim()) return;
        await api('PUT', `/api/access/${coll}/${encodeURIComponent(id)}/name`, { name });
        await load();
        return render();
      }
      // PCs
      if (d.pcssh) {
        const r = await api('POST', `/api/access/pcs/${encodeURIComponent(d.pcssh)}/ssh`);
        toast(`${r.name ?? 'The PC'} is in the SSH menu: connect it there.`, 'ok');
        document.querySelector('.view-tab[data-view="ssh"]')?.click();
        return;
      }
      if (d.pcview) {
        const pc = st.data.pcs.find((p) => p.id === d.pcview);
        return openConn(pc.connId);
      }
      if (d.pccheck) return startCheck(d.pccheck);
      if (d.pcpkg) {
        st.result = null;
        return busyButton(t, 'Generating…', () => openResult(d.pcpkg, true));
      }
      if (d.pcedit) {
        const pc = await api('GET', `/api/access/pcs/${encodeURIComponent(d.pcedit)}`);
        return newWizard(pc);
      }
      if (d.pcdel) {
        const pc = st.data.pcs.find((p) => p.id === d.pcdel);
        if (!(await confirmBox('Forget the PC', `Forget ${pc.name} and its saved VNC / RDP connection? Its tunnel, VPN client and SSH server stay (they are deleted in their own tab / menu).`, { ok: 'Forget', danger: true }))) return;
        await api('DELETE', `/api/access/pcs/${encodeURIComponent(d.pcdel)}`);
        await load();
        return render();
      }
      if (d.link) {
        const r = st.result;
        st.link = await busyButton(t, 'Starting…', () => api('POST', `/api/access/pcs/${encodeURIComponent(r.pcId)}/link`, { public: d.link === 'public', ttl: Number(body.querySelector('[data-el=ttl]').value), passphrase: passphrase() }));
        return renderResult();
      }
      // Cloudflare
      if (d.cfedit) {
        const cur = await api('GET', `/api/access/cf/tunnels/${encodeURIComponent(d.cfedit)}/ingress`);
        const r = await formDialog({ title: `Ingress of ${cur.name || 'the tunnel'}`, wide: true, body: tunnelForm(cur.name, cur.rules, cur.routes, false), buttons: [{ label: 'Save', value: 'save', kind: 'primary' }] });
        if (!r) return;
        const x = await api('PUT', `/api/access/cf/tunnels/${encodeURIComponent(d.cfedit)}/ingress`, { rules: r.values.rules });
        toast(x.warnings.length ? x.warnings.join('; ') : '✓ Ingress saved: cloudflared picks it up by itself', x.warnings.length ? 'error' : 'ok');
        await load();
        return render();
      }
      if (d.cfrotate) {
        if (!(await confirmBox('Rotate the token', 'Give the tunnel a new secret? The old token stops working: every PC running this tunnel needs the new install command (or a new package).', { ok: 'Rotate', danger: true }))) return;
        const x = await api('POST', `/api/access/cf/tunnels/${encodeURIComponent(d.cfrotate)}/rotate`);
        return infoBox('Run the tunnel on the target', installHtml(x), { wide: true });
      }
      if (d.cfinstall) {
        const x = await api('POST', `/api/access/cf/tunnels/${encodeURIComponent(d.cfinstall)}/install`);
        return infoBox('Run the tunnel on the target', installHtml(x), { wide: true });
      }
      if (d.cfdel) {
        const manual = !!d.manual;
        if (!(await confirmBox('Delete the tunnel', manual ? 'Forget this hand-made tunnel in Neximus? (Delete it on the PC with: cloudflared tunnel delete <name>.)' : 'Delete the tunnel at Cloudflare, with the DNS records, Access apps and WARP routes Neximus made for it? PCs using it lose their access.', { ok: 'Delete', danger: true }))) return;
        const x = await api('DELETE', `/api/access/cf/tunnels/${encodeURIComponent(d.cfdel)}`);
        toast(x.warnings.length ? x.warnings.join('; ') : 'Tunnel deleted', x.warnings.length ? 'error' : 'ok');
        await load();
        return render();
      }
      // OpenVPN
      if (d.deploy) {
        const p = await api('GET', `/api/access/vpns/${encodeURIComponent(d.deploy)}/deploy`);
        const state = await api('GET', `/api/access/vpns/${encodeURIComponent(d.deploy)}/deploy/state`);
        st.deploy = { id: d.deploy, title: p.title, steps: p.steps, preview: p.preview, state: state.titles.length ? state : null };
        return renderVpn();
      }
      if (d.push) {
        await busyButton(t, 'Pushing…', () => api('POST', `/api/access/vpns/${encodeURIComponent(d.push)}/push`));
        return toast('The CRL, the fixed addresses and the users are on the server', 'ok');
      }
      if (d.vexport) {
        if (!(await confirmBox('Export the install script', 'The script holds the server key: run it as root on the VPS, then delete it.', { ok: 'Download' }))) return;
        return fetchDownload(`/api/access/vpns/${encodeURIComponent(d.vexport)}/export`);
      }
      if (d.vstatus) {
        try {
          const x = await busyButton(t, 'Reading…', () => api('POST', `/api/access/vpns/${encodeURIComponent(d.vstatus)}/status`));
          toast(`${x.online} client(s) connected`, 'ok');
        } catch (err) {
          fail(err);
        }
        await load();
        return render();
      }
      if (d.vclient) {
        const p = st.data.vpns.find((x) => x.id === d.vclient);
        const r = await formDialog({
          title: 'New VPN client',
          body: `<div class="wp-form"><label class="field"><span>Name (certificate CN)</span><input name="cn" placeholder="laptop" autofocus /></label><label class="field"><span>For</span><select name="kind"><option value="device">My device</option><option value="pc">This PC</option></select></label><label class="field"><span>Fixed IP</span><input name="ip" value="${esc(p.nextIp ?? '')}" /></label><label class="field"><span>LAN behind this client (iroute)</span><input name="lan" placeholder="192.168.1.0/24" /></label></div><p class="muted wp-small">My device: a .ovpn for one of your own machines. For a target PC, use New PC in the PCs tab: it makes the PC's client by itself.</p>`,
          buttons: [{ label: 'OK', value: 'ok', kind: 'primary' }],
        });
        if (!r) return;
        const x = await api('POST', `/api/access/vpns/${encodeURIComponent(d.vclient)}/clients`, r.values);
        toast(x.note, 'ok');
        await load();
        return render();
      }
      if (d.ovpn) {
        if (!(await confirmBox('Download the .ovpn', 'It holds the private key of this client: keep it on the device it is for.', { ok: 'Download' }))) return;
        return fetchDownload(`/api/access/vpns/${d.ovpn}/ovpn`);
      }
      if (d.reissue || d.revoke) {
        const reissue = !!d.reissue;
        const q = reissue ? `Give ${d.cn} a new certificate? The old .ovpn stops working; send the new one (or generate the PC's package again).` : `Revoke ${d.cn}? It cannot connect any more.`;
        if (!(await confirmBox(reissue ? 'Re-issue' : 'Revoke', q, { ok: reissue ? 'Re-issue' : 'Revoke', danger: true }))) return;
        const x = await api('POST', `/api/access/vpns/${d.reissue || d.revoke}/revoke`, { reissue });
        if (x.pushError) toast(`Saved, but not pushed to the server: ${x.pushError}`, 'error');
        else toast(x.pushed ? 'Done, and pushed to the server' : 'Done (deploy the server to apply it)', 'ok');
        await load();
        return render();
      }
      if (d.vusers) {
        const p = st.data.vpns.find((x) => x.id === d.vusers);
        const r = await formDialog({
          title: 'VPN users',
          body: `<p class="wp-dialog-text">Users: ${esc(p.users.join(', ') || 'none yet')}</p><div class="wp-form"><label class="field"><span>Username</span><input name="name" autofocus /></label><label class="field"><span>Password</span><input type="password" name="password" autocomplete="new-password" /></label></div><p class="muted wp-small">The server keeps a salted SHA-256 of each password (users.txt, readable by root only). Type an existing name to change its password; an empty password removes the user.</p>`,
          buttons: [{ label: 'Save', value: 'save', kind: 'primary' }],
        });
        if (!r) return;
        const x = await api('POST', `/api/access/vpns/${encodeURIComponent(d.vusers)}/users`, r.values);
        if (x.pushError) toast(`Saved, but not pushed: ${x.pushError}`, 'error');
        await load();
        return render();
      }
      if (d.vedit) return vpnDialog(st.data.vpns.find((x) => x.id === d.vedit));
      if (d.vdel) {
        const p = st.data.vpns.find((x) => x.id === d.vdel);
        if (!(await confirmBox('Forget the VPN server', `Forget ${p.name} and its certificates? The server keeps running on the VPS until you stop it there.`, { ok: 'Forget', danger: true }))) return;
        await api('DELETE', `/api/access/vpns/${encodeURIComponent(d.vdel)}`);
        await load();
        return render();
      }
      // connections
      if (d.open) return openConn(d.open);
      if (d.cedit) return connDialog(st.data.conns.find((x) => x.id === d.cedit));
      if (d.cdel) {
        const c = st.data.conns.find((x) => x.id === d.cdel);
        if (!(await confirmBox('Delete the connection', `Delete ${c.name}?`, { ok: 'Delete', danger: true }))) return;
        await api('DELETE', `/api/access/conns/${encodeURIComponent(d.cdel)}`);
        await load();
        return render();
      }
      const act = d.act;
      if (!act) return;
      if (act === 'refresh') {
        await busyButton(t, '…', () => load(true));
        render();
      } else if (act === 'pc-new') newWizard(null);
      else if (act === 'wiz-cancel') {
        st.pcView = 'list';
        render();
      } else if (act === 'wiz-go') generate();
      else if (act === 'res-done') {
        if (st.link?.active) await api('DELETE', `/api/access/pcs/${encodeURIComponent(st.result.pcId)}/link`).catch(() => {});
        st.result = null;
        st.link = null;
        st.check = null;
        st.pcView = 'list';
        render();
      } else if (act === 'dl-script') await fetchDownload(`/api/access/pcs/${encodeURIComponent(st.result.pcId)}/download`, { kind: 'script' });
      else if (act === 'dl-zip') {
        const pass = passphrase();
        if (body.querySelector('[data-el=protect]')?.checked && [...pass].length < 8) return toast('Type a passphrase of 8 characters or more.', 'error');
        const r = await fetchDownload(`/api/access/pcs/${encodeURIComponent(st.result.pcId)}/download`, { kind: 'zip', passphrase: pass });
        const cmd = r.headers.get('x-decrypt-command');
        if (cmd) infoBox('Protected package', `<p class="wp-dialog-text">Open it on the PC with (the passphrase is asked):</p>${preHtml(cmd)}<div class="wp-actions"><button class="btn small" data-copy="${esc(cmd)}">Copy</button></div>`);
      } else if (act === 'link-stop') {
        st.link = await api('DELETE', `/api/access/pcs/${encodeURIComponent(st.result.pcId)}/link`);
        renderResult();
      } else if (act === 'qr-save') {
        const blob = await fetch(`/api/access/qr.png?scale=10&text=${encodeURIComponent(st.link.url)}`).then((r) => r.blob());
        saveBlob('neximus-link-qr.png', blob);
      } else if (act === 'cf-token') {
        const token = await askText('Cloudflare API token', 'Paste the token. It is checked, then saved encrypted.', '', { password: true, hint: 'The permissions it needs are listed in this tab.' });
        if (!token) return;
        st.data = await api('POST', '/api/access/cf/token', { token });
        toast('✓ Token saved', 'ok');
        render();
      } else if (act === 'cf-untoken') {
        if (!(await confirmBox('Remove the token', 'Forget the Cloudflare API token? The tunnels keep running.', { ok: 'Remove', danger: true }))) return;
        st.data = await api('DELETE', '/api/access/cf/token');
        render();
      } else if (act === 'cf-refresh') {
        st.data = await busyButton(t, 'Reading…', () => api('POST', '/api/access/cf/refresh'));
        render();
      } else if (act === 'cf-new') {
        const r = await formDialog({ title: 'New tunnel', wide: true, body: tunnelForm('', '', '', true), buttons: [{ label: 'Create', value: 'save', kind: 'primary' }] });
        if (!r) return;
        toast('Creating the tunnel…');
        const x = await api('POST', '/api/access/cf/tunnels', r.values);
        await load();
        render();
        infoBox(`Run ${r.values.name} on the target`, installHtml(x), { wide: true });
      } else if (act === 'cf-manual') {
        const r = await formDialog({ title: 'Manual tunnel', wide: true, body: tunnelForm('office', '', '', false), buttons: [{ label: 'Make the files', value: 'save', kind: 'primary' }] });
        if (!r) return;
        const x = await api('POST', '/api/access/cf/manual', r.values);
        await load();
        render();
        const res = infoBox(
          'Manual tunnel',
          `<p class="wp-dialog-text">Run cloudflare-tunnel.sh on the target PC (Linux or macOS). It logs in, creates the tunnel, routes the hostnames, writes this config and installs the service.</p><b>config.yml</b>${preHtml(x.yml, 'small')}<b>cloudflare-tunnel.sh</b>${preHtml(x.script, 'small')}<p class="muted wp-small">${esc(x.note)}</p><div class="wp-actions"><button class="btn small" data-savemanual="1">Download the script</button><button class="btn small" data-copy="${esc(x.script)}" data-copied="Script copied">Copy the script</button></div>`,
          { wide: true },
        );
        setTimeout(() => document.querySelector('[data-savemanual]')?.addEventListener('click', (ev) => (ev.preventDefault(), saveBlob('cloudflare-tunnel.sh', new Blob([x.script], { type: 'text/x-shellscript' })))), 0);
        await res;
      } else if (act === 'vpn-new') vpnDialog(null);
      else if (act === 'deploy-run') {
        st.deploy.state = await api('POST', `/api/access/vpns/${encodeURIComponent(st.deploy.id)}/deploy`);
        renderVpn();
      } else if (act === 'deploy-close') {
        st.deploy = null;
        renderVpn();
      } else if (act === 'conn-new') connDialog(null);
    } catch (err) {
      fail(err);
    }
  });

  // the running jobs: the check of a PC, a deploy, the link's state
  every(1500, () => pollCheck(), () => st.visible && !!st.checkPc);
  every(1500, () => pollDeploy(), () => st.visible && st.tab === 'vpn' && !!st.deploy?.state?.running);
  every(3000, async () => {
    st.link = await api('GET', `/api/access/pcs/${encodeURIComponent(st.result.pcId)}/link`);
    if (st.tab === 'pcs' && st.pcView === 'result' && !document.querySelector('dialog[open]')) renderResult();
  }, () => st.visible && st.pcView === 'result' && !!st.link?.active);

  return {
    async show() {
      st.visible = true;
      render();
      try {
        await load();
        render();
      } catch (err) {
        fail(err);
      }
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
