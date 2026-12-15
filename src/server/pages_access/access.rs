//! The Remote Access page: make a PC without a public IP reachable, and connect to it. PCs (a setup wizard per
//! target PC: one script + a tutorial in a package, downloaded, or sent by a one-time link with its QR code, then a
//! connection check), Cloudflare Tunnel (API token, tunnels with live status, ingress, rotate, delete, a manual
//! config), OpenVPN (a server deployed over SSH with a PKI made here, clients, CRL, status), and the saved VNC / RDP
//! connections: VNC opens in the page (noVNC over /ws/access/vnc, through the connection's route), RDP as a .rdp
//! file for the viewer's own client.
//!
//! The logic is src/access (crate::views::access::core). What the desktop view keeps in its widgets (the generated
//! package, the link, the checks and deploys in progress) is kept here, the long jobs run on threads and the page
//! polls them. Not in the web version: Connect VPN on this machine (it changes the network of the server Neximus runs
//! on, through NetworkManager or a sudo terminal) and FreeRDP windows (the RDP client is the viewer's own).
use crate::os::posix::libc;
use super::{blocking, download, flag, no_store, ok, s, ui_sync, R};
use crate::app;
use crate::remote::server;
use crate::server::{on_ui, ApiError};
use crate::views::access::core::{self, cf, check, ovpn, pki, qr, routes, share, target, vnc, Tools, CF_ACCOUNT, CF_TOKEN, CF_ZONE, CONNS, PCS, TUNNELS, VPNS};
use axum::extract::ws::{Message, WebSocket};
use axum::extract::{Path, Query, WebSocketUpgrade};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

pub fn routes() -> Router {
    Router::new()
        .route("/api/access/state", get(state))
        .route("/api/access/qr.png", get(qr_png))
        .route("/api/access/{collection}/{id}/name", put(rename))
        // PCs
        .route("/api/access/pcs", post(generate))
        .route("/api/access/pcs/{id}", get(pc_get).delete(delete_pc))
        .route("/api/access/pcs/{id}/package", post(regenerate))
        .route("/api/access/pcs/{id}/download", post(pc_download))
        .route("/api/access/pcs/{id}/link", get(link_state).post(link_start).delete(link_stop))
        .route("/api/access/pcs/{id}/check", get(check_state).post(check_start))
        .route("/api/access/pcs/{id}/ssh", post(pc_ssh))
        // Cloudflare
        .route("/api/access/cf/token", post(set_token).delete(remove_token))
        .route("/api/access/cf/refresh", post(cf_refresh))
        .route("/api/access/cf/pick", put(cf_pick))
        .route("/api/access/cf/tunnels", post(new_tunnel))
        .route("/api/access/cf/manual", post(manual_tunnel))
        .route("/api/access/cf/tunnels/{id}", axum::routing::delete(delete_tunnel))
        .route("/api/access/cf/tunnels/{id}/ingress", get(get_ingress).put(put_ingress))
        .route("/api/access/cf/tunnels/{id}/rotate", post(rotate))
        .route("/api/access/cf/tunnels/{id}/install", post(install_command))
        // OpenVPN
        .route("/api/access/vpns", post(save_vpn))
        .route("/api/access/vpns/{id}", axum::routing::delete(delete_vpn))
        .route("/api/access/vpns/{id}/deploy", get(deploy_preview).post(deploy_run))
        .route("/api/access/vpns/{id}/deploy/state", get(deploy_state))
        .route("/api/access/vpns/{id}/push", post(push_clients))
        .route("/api/access/vpns/{id}/export", get(export_script))
        .route("/api/access/vpns/{id}/status", post(vpn_status))
        .route("/api/access/vpns/{id}/clients", post(new_client))
        .route("/api/access/vpns/{id}/clients/{cn}/ovpn", get(client_ovpn))
        .route("/api/access/vpns/{id}/clients/{cn}/revoke", post(revoke))
        .route("/api/access/vpns/{id}/users", post(set_user))
        // VNC / RDP
        .route("/api/access/conns", post(save_conn))
        .route("/api/access/conns/{id}", axum::routing::delete(delete_conn))
        .route("/api/access/conns/{id}/rdp", get(rdp_file))
        .route("/ws/access/vnc", get(vnc_socket))
}

// ---------- the store (app's thread) ----------

fn items(c: &str) -> Vec<Value> {
    app::with(|a| a.store.items(c))
}

fn item(c: &str, id: &str) -> Option<Value> {
    items(c).into_iter().find(|v| s(v, "id") == id)
}

fn put_doc(c: &str, v: &Value) {
    app::with(|a| a.store.put(c, s(v, "id"), v));
}

fn del(c: &str, id: &str) {
    app::with(|a| a.store.delete(c, id));
}

fn setting(k: &str) -> String {
    app::with(|a| a.setting_str(k, ""))
}

fn set_setting(k: &str, v: &str) {
    app::with(|a| a.store.set_setting(k, &json!(v)));
}

fn protect(t: &str) -> String {
    if t.is_empty() {
        return String::new();
    }
    crate::secrets::protect(t).unwrap_or_default()
}

fn unprotect(t: &str) -> String {
    if t.is_empty() {
        return String::new();
    }
    crate::secrets::unprotect(t).unwrap_or_default()
}

fn live_token() -> Option<cf::Live> {
    let t = unprotect(&setting(CF_TOKEN));
    (!t.is_empty()).then_some(cf::Live { token: t })
}

fn vpn_profiles() -> Vec<ovpn::Profile> {
    items(VPNS).iter().map(ovpn::Profile::from_json).collect()
}

fn profile(id: &str) -> Option<ovpn::Profile> {
    vpn_profiles().into_iter().find(|p| p.id == id)
}

fn ssh_servers() -> Vec<Value> {
    crate::remote::servers().into_iter().filter(server::is_ssh).collect()
}

fn ssh_with_password(id: &str) -> Option<(Value, String)> {
    let v = crate::remote::find_server(id)?;
    let pw = if server::has_password(&v) { server::reveal_password(&v).unwrap_or_default() } else { String::new() };
    Some((v, pw))
}

fn ui_err(e: String) -> ApiError {
    ApiError::bad(e)
}

// ---------- what the page shows ----------

#[derive(Default)]
struct CfCache {
    accounts: Vec<cf::Named>,
    zones: Vec<cf::Named>,
    tunnels: Vec<cf::TunnelInfo>,
    error: String,
    busy: bool,
    read_at: Option<Instant>,
}

fn cf_cache() -> &'static Mutex<CfCache> {
    static C: OnceLock<Mutex<CfCache>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(CfCache::default()))
}

fn tools_cache() -> &'static Mutex<Option<Tools>> {
    static T: OnceLock<Mutex<Option<Tools>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(None))
}

fn vpn_status_cache() -> &'static Mutex<HashMap<String, Result<Vec<ovpn::Connected>, String>>> {
    static V: OnceLock<Mutex<HashMap<String, Result<Vec<ovpn::Connected>, String>>>> = OnceLock::new();
    V.get_or_init(|| Mutex::new(HashMap::new()))
}

fn tools_json(t: &Tools) -> Value {
    json!({
        "cloudflared": t.cloudflared, "openvpn": t.openvpn, "nmcli": t.nmcli, "nmOpenvpn": t.nm_openvpn, "openssl": t.openssl,
        "freerdp": t.freerdp.as_ref().map(|f| json!({ "program": f.program, "major": f.major })),
    })
}

/// A PC as the list shows it: its saved fields (no secrets) and what its spec says.
fn pc_view(p: &Value) -> Value {
    let spec = target::spec_of(p);
    let mut v = p.clone();
    if let Value::Object(o) = &mut v {
        o.remove("deskPwEnc");
        o.remove("vpnPassEnc");
    }
    let mut svc = Vec::new();
    if spec.ssh {
        svc.push("SSH".to_string());
    }
    if spec.desktop() != target::Desktop::None {
        svc.push(spec.desktop().key().to_uppercase());
    }
    for wp in &spec.web {
        svc.push(format!("web :{wp}"));
    }
    if !spec.lan_subnet.is_empty() {
        svc.push(format!("LAN {}", spec.lan_subnet));
    }
    let hosts: Vec<String> = spec.cf_rules.iter().map(|r| r.hostname.clone()).collect();
    let host_line = if !hosts.is_empty() {
        hosts.join("  ")
    } else if spec.openvpn && !spec.vpn_ip.is_empty() {
        format!("VPN {}", spec.vpn_ip)
    } else {
        s(p, "host").to_string()
    };
    v["osLabel"] = json!(spec.os().label());
    v["pathLabel"] = json!(target::path_label(&spec));
    v["services"] = json!(svc);
    v["hostLine"] = json!(host_line);
    v["hasDeskPassword"] = json!(!s(p, "deskPwEnc").is_empty());
    v["hasVpnPassword"] = json!(!s(p, "vpnPassEnc").is_empty());
    v["webUrl"] = json!(web_url(p));
    v["connId"] = json!(items(CONNS).into_iter().find(|c| s(c, "pcId") == s(p, "id")).map(|c| s(&c, "id").to_string()));
    v["generated"] = json!(generated().lock().contains_key(s(p, "id")));
    v
}

/// The address of the first web service of a PC.
fn web_url(pc: &Value) -> String {
    let spec = target::spec_of(pc);
    if spec.web.is_empty() {
        return String::new();
    }
    match spec.cf_rules.iter().find(|r| r.kind == cf::Kind::Http) {
        Some(r) => format!("https://{}", r.hostname),
        None => {
            let host = if spec.openvpn && !spec.vpn_ip.is_empty() { spec.vpn_ip.clone() } else { s(pc, "host").to_string() };
            format!("http://{host}:{}", spec.web.first().copied().unwrap_or(80))
        }
    }
}

fn profile_view(p: &ovpn::Profile) -> Value {
    let srv = crate::remote::find_server(&p.server_id).map(|v| server::name(&v));
    let status = vpn_status_cache().lock().get(&p.id).map(|r| match r {
        Ok(l) => json!({ "online": l.iter().map(|o| json!({ "cn": o.cn, "real": o.real, "virt": o.virt, "rx": ovpn::bytes(o.rx), "tx": ovpn::bytes(o.tx), "since": o.since })).collect::<Vec<_>>() }),
        Err(e) => json!({ "error": e }),
    });
    let clients: Vec<Value> = p
        .clients
        .iter()
        .map(|c| json!({ "cn": c.cn, "kind": c.kind, "pcId": c.pc_id, "fixedIp": c.fixed_ip, "lan": c.lan, "revoked": c.revoked, "createdAt": c.created_at, "daysLeft": pki::days_left(&c.cert) }))
        .collect();
    json!({
        "id": p.id, "name": p.name, "serverId": p.server_id, "serverName": srv, "host": p.host, "proto": p.proto, "port": p.port, "subnet": p.subnet, "mode": p.mode,
        "routes": p.routes, "dns": p.dns, "clientToClient": p.client_to_client, "userpass": p.userpass, "keyKind": p.key_kind, "days": p.days,
        "caDaysLeft": pki::days_left(&p.ca_cert), "deployedAt": p.deployed_at, "createdAt": p.created_at, "clients": clients,
        "users": p.users.iter().map(|u| u.name.clone()).collect::<Vec<_>>(), "nextIp": p.next_ip(), "status": status,
    })
}

fn conn_view(c: &Value) -> Value {
    let mut v = c.clone();
    let has_pw = !s(c, "passwordEnc").is_empty();
    if let Value::Object(o) = &mut v {
        o.remove("passwordEnc");
    }
    let route = routes::Route::from_json(&c["route"]);
    v["hasPassword"] = json!(has_pw);
    v["routeLabel"] = json!(route.label());
    v["targetLine"] = json!(match &route {
        routes::Route::Cloudflared { hostname } => hostname.clone(),
        _ => format!("{}:{}", s(c, "host"), core::n(c, "port")),
    });
    v
}

/// Everything the page draws (app's thread).
fn state_now() -> Value {
    let pcs: Vec<Value> = items(PCS).iter().map(pc_view).collect();
    let tunnels_saved: Vec<Value> = items(TUNNELS)
        .into_iter()
        .map(|mut t| {
            if let Value::Object(o) = &mut t {
                o.remove("tokenEnc");
            }
            t
        })
        .collect();
    let vpns: Vec<Value> = vpn_profiles().iter().map(profile_view).collect();
    let conns: Vec<Value> = items(CONNS).iter().map(conn_view).collect();
    let servers: Vec<Value> = ssh_servers().iter().map(|v| json!({ "id": server::id(v), "name": server::name(v), "target": server::target(v), "host": server::s(v, "host") })).collect();
    let c = cf_cache().lock();
    let has_token = !setting(CF_TOKEN).is_empty();
    json!({
        "tools": tools_cache().lock().as_ref().map(tools_json),
        "pcs": pcs,
        "cf": {
            "hasToken": has_token, "accounts": c.accounts, "zones": c.zones, "account": setting(CF_ACCOUNT), "zone": setting(CF_ZONE),
            "tunnels": c.tunnels.iter().map(|t| json!({ "id": t.id, "name": t.name, "status": t.status, "created": t.created, "connections": t.connections, "colos": t.colos, "versions": t.versions })).collect::<Vec<_>>(),
            "saved": tunnels_saved, "error": c.error, "busy": c.busy,
            "permissions": cf::PERMISSIONS.iter().map(|(w, p, f)| json!({ "where": w, "permission": p, "for": f })).collect::<Vec<_>>(),
            "warpNote": cf::WARP_NOTE, "credentialsNote": cf::CREDENTIALS_NOTE,
        },
        "vpns": vpns,
        "conns": conns,
        "servers": servers,
        "rdpInstall": crate::views::access::core::rdp::INSTALL.iter().map(|(d, c)| json!([d, c])).collect::<Vec<_>>(),
        "vncQualities": vnc::Quality::ALL.iter().map(|q| json!({ "key": q.key(), "label": q.label() })).collect::<Vec<_>>(),
    })
}

async fn state(Query(q): Query<HashMap<String, String>>) -> R {
    let refresh = q.contains_key("refresh");
    if refresh || tools_cache().lock().is_none() {
        let t = blocking(core::detect_tools).await?;
        *tools_cache().lock() = Some(t);
    }
    // the Cloudflare account is read once (and on Refresh): its tunnels and their status
    let stale = { cf_cache().lock().read_at.is_none() };
    if refresh || stale {
        let has = on_ui(|| !setting(CF_TOKEN).is_empty()).await?;
        if has {
            load_cf().await?;
        }
    }
    ok(on_ui(state_now).await?)
}

/// Reads the accounts, the zones and the tunnels of the token (the "Reading your Cloudflare account" of the view).
async fn load_cf() -> Result<(), ApiError> {
    let (t, want) = on_ui(|| (live_token(), setting(CF_ACCOUNT))).await?;
    let Some(t) = t else {
        *cf_cache().lock() = CfCache { read_at: Some(Instant::now()), ..Default::default() };
        return Ok(());
    };
    {
        let mut c = cf_cache().lock();
        if c.busy {
            return Ok(());
        }
        c.busy = true;
    }
    let r = blocking(move || -> Result<(Vec<cf::Named>, String, Vec<cf::Named>, Vec<cf::TunnelInfo>, Option<String>), String> {
        let api = cf::Api { t: &t };
        let accounts = api.usable_accounts()?;
        let account = accounts.iter().find(|a| a.0 == want).or(accounts.first()).map(|a| a.0.clone()).ok_or(cf::NO_ACCOUNT)?;
        let (zones, why) = api.zones_or_why(&account);
        let tunnels = api.tunnels(&account)?;
        Ok((accounts, account, zones, tunnels, why))
    })
    .await?;
    // (the cache's lock is not held over an await)
    let picked = {
        let mut c = cf_cache().lock();
        c.busy = false;
        c.read_at = Some(Instant::now());
        match r {
            Err(e) => {
                c.error = format!("Cloudflare: {e}");
                None
            }
            Ok((accounts, account, zones, tunnels, why)) => {
                let first_zone = zones.first().map(|z| z.0.clone());
                // (no domain: the token cannot list them, say why instead of an empty list)
                c.error = why.unwrap_or_default();
                c.accounts = accounts;
                c.zones = zones;
                c.tunnels = tunnels;
                Some((account, first_zone))
            }
        }
    };
    if let Some((account, first_zone)) = picked {
        on_ui(move || {
            set_setting(CF_ACCOUNT, &account);
            if setting(CF_ZONE).is_empty() {
                if let Some(z) = first_zone {
                    set_setting(CF_ZONE, &z);
                }
            }
        })
        .await?;
    }
    Ok(())
}

/// A QR code as a PNG (black on white in both themes: scanners need the contrast).
async fn qr_png(Query(q): Query<HashMap<String, String>>) -> R {
    let text = q.get("text").cloned().unwrap_or_default();
    if text.is_empty() || text.len() > 1000 {
        return Err(ApiError::bad("Nothing to encode."));
    }
    let scale = q.get("scale").and_then(|x| x.parse().ok()).unwrap_or(8usize).clamp(2, 16);
    let png = blocking(move || qr::png(&text, scale)).await?.map_err(ApiError::bad)?;
    download("neximus-link-qr.png", "image/png", png).map(|mut r| {
        // shown in the page, saved by its own button
        r.headers_mut().remove(axum::http::header::CONTENT_DISPOSITION);
        r
    })
}

/// Renames a saved PC, VPN server or connection.
async fn rename(Path((collection, id)): Path<(String, String)>, Json(b): Json<Value>) -> R {
    let c = match collection.as_str() {
        "pcs" => PCS,
        "vpns" => VPNS,
        "conns" => CONNS,
        _ => return Err(ApiError::not_found("Nothing to rename there.")),
    };
    let name = s(&b, "name").trim().to_string();
    if name.is_empty() {
        return Err(ApiError::bad("Give it a name."));
    }
    on_ui(move || -> Result<(), ApiError> {
        let mut v = item(c, &id).ok_or_else(|| ApiError::not_found("Not found."))?;
        v["name"] = json!(name);
        put_doc(c, &v);
        Ok(())
    })
    .await??;
    ok(json!({ "ok": true }))
}

// ---------- PCs: the wizard and its package ----------

/// What the wizard generated, kept in memory only (it holds secrets).
fn generated() -> &'static Mutex<HashMap<String, target::Spec>> {
    static G: OnceLock<Mutex<HashMap<String, target::Spec>>> = OnceLock::new();
    G.get_or_init(|| Mutex::new(HashMap::new()))
}

fn emails_of(t: &str) -> Vec<String> {
    t.split(|x: char| x == ',' || x.is_whitespace()).filter(|e| e.contains('@')).map(String::from).collect()
}

/// The spec typed in the wizard (without the tunnel token and the VPN key yet) and the extra fields of the PC
/// (app's thread). `zones`: the zones of the token (API mode when the zone picked is one of them).
fn wiz_spec(b: &Value, edit: Option<&Value>, zones: &[cf::Named]) -> Result<(target::Spec, Value), String> {
    let name = s(b, "name").trim().to_string();
    let subnet = s(b, "subnet").trim().to_string();
    let mut spec = target::Spec {
        slug: core::slug(&name),
        name,
        os: Some(target::Os::from_key(s(b, "os"))),
        cloudflare: flag(b, "cloudflare"),
        openvpn: flag(b, "openvpn"),
        lan: flag(b, "lan"),
        ssh: flag(b, "ssh"),
        desktop: Some(target::Desktop::from_key(s(b, "desktop"))),
        web: core::port_list(s(b, "web"))?,
        lan_subnet: if subnet.is_empty() { String::new() } else { core::norm_cidr(&subnet).ok_or("The whole LAN must look like 192.168.1.0/24.")? },
        user: s(b, "user").trim().to_string(),
        vnc_password: s(b, "deskPassword").to_string(),
        ..Default::default()
    };
    if spec.vnc_password.is_empty() {
        if let Some(e) = edit {
            spec.vnc_password = unprotect(s(e, "deskPwEnc"));
        }
    }
    let mut extra = json!({ "host": s(b, "host").trim() });
    if spec.cloudflare {
        let zone = zones.iter().find(|z| z.0 == s(b, "zone")).cloned();
        let api = !setting(CF_TOKEN).is_empty() && zone.is_some();
        let domain = match &zone {
            Some(z) if api => z.1.clone(),
            _ => s(b, "domain").trim().trim_matches('.').to_lowercase(),
        };
        if !core::valid_hostname(&domain) || !domain.contains('.') {
            return Err("Type the domain of the hostnames (a zone of your Cloudflare account, such as example.com).".into());
        }
        let naming = if s(b, "naming") == "flat" { cf::Naming::Flat } else { cf::Naming::Nested };
        spec.cf_rules = cf::pc_rules(naming, &spec.slug, &domain, spec.ssh, spec.desktop().kind(), 0, &spec.web);
        spec.cf_tunnel_name = format!("neximus-{}", spec.slug);
        let allow = cf::Allow { emails: emails_of(s(b, "emails")), email_domain: s(b, "emailDomain").trim().to_string(), one_time_pin: flag(b, "otp") };
        extra["domain"] = json!(domain);
        extra["naming"] = json!(if naming == cf::Naming::Flat { "flat" } else { "nested" });
        extra["access"] = allow.to_json();
        extra["cfMode"] = json!(if api { "api" } else { "manual" });
        if let (true, Some(z)) = (api, zone) {
            extra["zoneId"] = json!(z.0);
        }
    }
    if spec.openvpn {
        let vid = s(b, "vpnId").to_string();
        if profile(&vid).is_none() {
            return Err("Make a VPN server in the OpenVPN tab first.".into());
        }
        spec.ovpn_user = s(b, "vpnUser").trim().to_string();
        spec.ovpn_password = s(b, "vpnPassword").to_string();
        if spec.ovpn_password.is_empty() {
            if let Some(e) = edit {
                spec.ovpn_password = unprotect(s(e, "vpnPassEnc"));
            }
        }
        extra["vpnId"] = json!(vid);
        extra["vpnUser"] = json!(spec.ovpn_user);
        extra["vpnPassEnc"] = json!(protect(&spec.ovpn_password));
    }
    Ok((spec, extra))
}

fn issue_client(p: &ovpn::Profile, cn: &str, kind: &str, ip: &str, lan: Vec<String>, pc_id: &str) -> Result<ovpn::Client, String> {
    let ca_key = unprotect(&p.ca_key_enc);
    if ca_key.is_empty() {
        return Err("The CA key of this VPN cannot be decrypted on this machine.".into());
    }
    let issued = pki::issue(&p.ca_cert, &ca_key, cn, pki::Role::Client, pki::KeyKind::from_key(&p.key_kind), p.days.max(1))?;
    Ok(ovpn::Client { cn: cn.into(), kind: kind.into(), pc_id: pc_id.into(), serial: issued.serial, cert: issued.cert, key_enc: protect(&issued.key), fixed_ip: ip.into(), lan, created_at: core::iso_now(), not_after: issued.not_after, ..Default::default() })
}

/// The client of a PC on a VPN server (made the first time): (.ovpn, its address, the VPN network, its CN, a note).
fn vpn_client_for_pc(vpn_id: &str, pc_id: &str, spec: &target::Spec) -> Result<(String, String, String, String, String), String> {
    let mut p = profile(vpn_id).ok_or("That VPN server no longer exists.")?;
    let lan: Vec<String> = if spec.lan_subnet.is_empty() { Vec::new() } else { vec![spec.lan_subnet.clone()] };
    let mut note = String::new();
    let i = match p.clients.iter().position(|c| c.pc_id == pc_id && !c.revoked) {
        Some(i) => {
            if p.clients[i].lan != lan {
                p.clients[i].lan = lan;
                note = "The LAN behind this PC changed: deploy the VPN server again so it routes it.".into();
            }
            i
        }
        None => {
            let mut cn = spec.slug.clone();
            let mut k = 2;
            while p.clients.iter().any(|c| c.cn == cn) {
                cn = format!("{}-{k}", spec.slug);
                k += 1;
            }
            let ip = p.next_ip().ok_or("The VPN network is full.")?;
            let c = issue_client(&p, &cn, "pc", &ip, lan, pc_id)?;
            note = if !c.lan.is_empty() || p.deployed_at.is_empty() { "Deploy the VPN server (again) so it knows this PC's address and LAN." } else { "Push the clients of the VPN server (OpenVPN tab) so it gives this PC its fixed address." }.into();
            p.clients.push(c);
            p.clients.len() - 1
        }
    };
    put_doc(VPNS, &p.to_json());
    let c = &p.clients[i];
    let sec = ovpn::ClientSecrets { key: unprotect(&c.key_enc), tls_crypt: unprotect(&p.tls_crypt_enc) };
    if sec.key.is_empty() || sec.tls_crypt.is_empty() {
        return Err("The keys of this VPN cannot be decrypted on this machine.".into());
    }
    Ok((ovpn::client_ovpn(&p, c, &sec), c.fixed_ip.clone(), core::norm_cidr(&p.subnet).unwrap_or_default(), c.cn.clone(), note))
}

/// The VNC / RDP connection of a PC in the saved list.
fn add_connections(pc: &Value, spec: &target::Spec) {
    let d = spec.desktop();
    let Some(kind) = d.kind() else { return };
    let pc_id = s(pc, "id");
    let existing = items(CONNS).into_iter().find(|c| s(c, "pcId") == pc_id);
    let (route, host) = if let Some(r) = spec.cf_rules.iter().find(|r| r.kind == kind) {
        (routes::Route::Cloudflared { hostname: r.hostname.clone() }, String::new())
    } else if spec.openvpn && !spec.vpn_ip.is_empty() {
        (routes::Route::Vpn, spec.vpn_ip.clone())
    } else {
        (routes::Route::Direct, s(pc, "host").to_string())
    };
    let mut c = json!({
        "id": existing.as_ref().map(|c| s(c, "id").to_string()).unwrap_or_else(core::uuid),
        "name": spec.name, "kind": if kind == cf::Kind::Rdp { "rdp" } else { "vnc" }, "host": host, "port": d.port(), "user": spec.user, "domain": "",
        "passwordEnc": if kind == cf::Kind::Vnc || spec.os() == target::Os::Linux { s(pc, "deskPwEnc").to_string() } else { String::new() },
        "route": route.to_json(), "pcId": pc_id, "sshServerId": s(pc, "serverId"), "quality": "broadband", "createdAt": core::iso_now(),
        "viewOnly": false, "dynamic": true, "clipboard": true, "drive": "", "gfx": "auto",
    });
    if let Some(e) = existing {
        for k in ["quality", "viewOnly", "drive", "gfx", "domain", "lastUsed", "createdAt"] {
            if !e[k].is_null() {
                c[k] = e[k].clone();
            }
        }
    }
    put_doc(CONNS, &c);
}

/// What the result page of the wizard shows (no secret but the script itself, which the user downloads anyway).
fn result_json(pc_id: &str, spec: &target::Spec, notes: &[String]) -> Result<Value, String> {
    let pkg = target::build(spec, "")?;
    let warn = if pkg.secrets.is_empty() { String::new() } else { format!("The package holds {}: anyone who opens it can reach this PC. Send it privately, protect it with a passphrase, and delete it after the setup.", pkg.secrets.join(", ")) };
    Ok(json!({
        "pcId": pc_id, "title": spec.name, "secrets": warn, "tutorial": pkg.tutorial, "script": pkg.script, "scriptName": pkg.script_name,
        "files": pkg.files.iter().map(|f| f.0.clone()).collect::<Vec<_>>(), "notes": notes, "slug": spec.slug,
    }))
}

/// Keeps the PC, its connection and the generated spec (app's thread), and gives the result page.
fn finish_generate(spec: target::Spec, pc: Value, notes: Vec<String>) -> Result<Value, String> {
    let pc_id = s(&pc, "id").to_string();
    let r = result_json(&pc_id, &spec, &notes)?;
    put_doc(PCS, &pc);
    add_connections(&pc, &spec);
    generated().lock().insert(pc_id, spec);
    Ok(r)
}

/// The wizard's Generate: a new PC, or a saved one again (`id`). In API mode the tunnel, its hostnames, the Access
/// login and the WARP routes are made at Cloudflare first (off the app's thread).
async fn generate(Json(b): Json<Value>) -> R {
    let zones = cf_cache().lock().zones.clone();
    let prep = on_ui(move || -> Result<(target::Spec, Value, Value, Option<Value>, Option<cf::Live>, String, Vec<String>), String> {
        let edit_id = s(&b, "id").to_string();
        let edit = (!edit_id.is_empty()).then(|| item(PCS, &edit_id)).flatten();
        let (mut spec, extra) = wiz_spec(&b, edit.as_ref(), &zones)?;
        // checked before anything is made at Cloudflare or in the PKI
        spec.check()?;
        let pc_id = if edit_id.is_empty() { core::uuid() } else { edit_id };
        let mut pc = target::pc_json(&pc_id, &spec, extra.clone());
        pc["deskPwEnc"] = json!(protect(&spec.vnc_password));
        pc["createdAt"] = json!(edit.as_ref().map(|o| s(o, "createdAt").to_string()).filter(|c| !c.is_empty()).unwrap_or_else(core::iso_now));
        for k in ["checked", "checkedAt", "serverId", "tunnelId", "lastUsed"] {
            if let Some(o) = &edit {
                if !o[k].is_null() {
                    pc[k] = o[k].clone();
                }
            }
        }
        let mut notes = Vec::new();
        if spec.openvpn {
            let (text, ip, subnet, cn, note) = vpn_client_for_pc(s(&extra, "vpnId"), &pc_id, &spec)?;
            spec.ovpn = text;
            spec.vpn_ip = ip.clone();
            spec.vpn_subnet = subnet;
            pc["vpnIp"] = json!(ip);
            pc["vpnCn"] = json!(cn);
            if !note.is_empty() {
                notes.push(note);
            }
        }
        let api = s(&extra, "cfMode") == "api";
        let existing_tunnel = edit.as_ref().map(|o| s(o, "tunnelId").to_string()).filter(|t| !t.is_empty()).and_then(|t| item(TUNNELS, &t)).filter(|t| (s(t, "mode") == "api") == api);
        if spec.cloudflare && api {
            let t = live_token().ok_or("Set the API token in the Cloudflare Tunnel tab first.")?;
            return Ok((spec, pc, extra, existing_tunnel, Some(t), setting(CF_ACCOUNT), notes));
        }
        if spec.cloudflare {
            // manual mode: Neximus keeps the plan; the tunnel itself is made on the PC by cloudflare-tunnel.sh
            let rec = json!({ "id": format!("manual-{}", spec.slug), "name": spec.cf_tunnel_name, "mode": "manual", "rules": spec.cf_rules.iter().map(cf::Rule::to_json).collect::<Vec<_>>(), "networks": if spec.lan_subnet.is_empty() { json!([]) } else { json!([spec.lan_subnet]) }, "pcId": pc_id, "createdAt": core::iso_now() });
            put_doc(TUNNELS, &rec);
            pc["tunnelId"] = rec["id"].clone();
        }
        Ok((spec, pc, extra, None, None, String::new(), notes))
    })
    .await?
    .map_err(ui_err)?;
    let (mut spec, mut pc, extra, existing_tunnel, token, account, mut notes) = prep;
    let Some(t) = token else {
        return ok(on_ui(move || finish_generate(spec, pc, notes)).await?.map_err(ui_err)?);
    };
    let zone = s(&extra, "zoneId").to_string();
    let rules = spec.cf_rules.clone();
    let networks: Vec<String> = if spec.lan_subnet.is_empty() { Vec::new() } else { vec![spec.lan_subnet.clone()] };
    let allow = cf::Allow::from_json(&extra["access"]);
    let name = spec.cf_tunnel_name.clone();
    let made = blocking(move || -> Result<(cf::Made, Value), String> {
        let api = cf::Api { t: &t };
        match existing_tunnel {
            // the PC has a tunnel already: same tunnel, new ingress
            Some(rec) => {
                let mut made = api.edit_ingress(&account, &zone, cf::Made::from_json(&rec["made"]), &rules, !networks.is_empty())?;
                made.token = api.token(&account, &made.tunnel_id)?;
                Ok((made, rec))
            }
            None => {
                let plan = cf::Plan { account: account.clone(), zone: zone.clone(), name: name.clone(), rules: rules.clone(), networks: networks.clone(), access: (!allow.is_empty()).then_some(allow) };
                let made = api.provision(&plan, &|_| {})?;
                let rec = json!({ "id": made.tunnel_id, "name": name, "mode": "api", "accountId": account, "zoneId": zone, "networks": networks, "createdAt": core::iso_now() });
                Ok((made, rec))
            }
        }
    })
    .await?
    .map_err(|e| ApiError(StatusCode::BAD_GATEWAY, format!("Cloudflare: {e}")))?;
    let (made, mut rec) = made;
    notes.extend(made.warnings.iter().cloned());
    let v = on_ui(move || {
        rec["made"] = made.to_json();
        rec["tokenEnc"] = json!(protect(&made.token));
        rec["pcId"] = pc["id"].clone();
        rec["rules"] = json!(spec.cf_rules.iter().map(cf::Rule::to_json).collect::<Vec<_>>());
        put_doc(TUNNELS, &rec);
        pc["tunnelId"] = json!(made.tunnel_id);
        spec.cf_token = made.token;
        finish_generate(spec, pc, notes)
    })
    .await?
    .map_err(ui_err)?;
    // the new tunnel shows in the list
    cf_cache().lock().read_at = None;
    ok(v)
}

/// The saved PC with the fields of the wizard (for Edit).
async fn pc_get(Path(id): Path<String>) -> R {
    let v = on_ui(move || item(PCS, &id).map(|p| pc_view(&p))).await?.ok_or_else(|| ApiError::not_found("PC not found."))?;
    ok(v)
}

/// The spec of a saved PC with its secrets read back (token, VPN key, passwords): the package again.
fn regenerate_spec(id: &str) -> Result<(target::Spec, Vec<String>), String> {
    let pc = item(PCS, id).ok_or("PC not found.")?;
    let mut spec = target::spec_of(&pc);
    spec.vnc_password = unprotect(s(&pc, "deskPwEnc"));
    spec.ovpn_user = s(&pc, "vpnUser").to_string();
    spec.ovpn_password = unprotect(s(&pc, "vpnPassEnc"));
    if spec.cloudflare {
        if let Some(t) = item(TUNNELS, s(&pc, "tunnelId")) {
            spec.cf_token = unprotect(s(&t, "tokenEnc"));
            spec.cf_tunnel_name = s(&t, "name").to_string();
        }
    }
    let mut notes = Vec::new();
    if spec.openvpn {
        let (o, ip, net, _, note) = vpn_client_for_pc(s(&pc, "vpnId"), id, &spec)?;
        spec.ovpn = o;
        spec.vpn_ip = ip;
        spec.vpn_subnet = net;
        if !note.is_empty() {
            notes.push(note);
        }
    }
    Ok((spec, notes))
}

async fn regenerate(Path(id): Path<String>) -> R {
    let v = on_ui(move || -> Result<Value, String> {
        let (spec, notes) = regenerate_spec(&id)?;
        let r = result_json(&id, &spec, &notes)?;
        generated().lock().insert(id, spec);
        Ok(r)
    })
    .await?
    .map_err(ui_err)?;
    ok(v)
}

fn spec_for(id: &str) -> Result<target::Spec, String> {
    if let Some(s) = generated().lock().get(id).cloned() {
        return Ok(s);
    }
    regenerate_spec(id).map(|x| x.0)
}

/// The package bytes and the file name (encrypted when a passphrase is given), as the desktop view makes them.
fn package_bytes(spec: &target::Spec, passphrase: &str) -> Result<(Vec<u8>, String), String> {
    let protect_on = !passphrase.is_empty();
    if protect_on && passphrase.chars().count() < 8 {
        return Err("Type a passphrase of 8 characters or more.".into());
    }
    let slug = spec.slug.clone();
    let enc_name = format!("neximus-{slug}.zip.enc");
    let note = if protect_on { format!("This package was protected with a passphrase. Open it with: `{}` (the passphrase is asked).", core::zip::decrypt_command(&enc_name, &format!("neximus-{slug}.zip"))) } else { String::new() };
    let pkg = target::build(spec, &note)?;
    let data = target::zip(&pkg, core::now_ms() / 1000);
    if protect_on {
        Ok((core::zip::encrypt(&data, passphrase)?, enc_name))
    } else {
        Ok((data, format!("neximus-{slug}.zip")))
    }
}

/// The script or the package as a download (POST: the passphrase is in the body, never in a URL).
async fn pc_download(Path(id): Path<String>, Json(b): Json<Value>) -> R {
    let kind = s(&b, "kind").to_string();
    let pass = s(&b, "passphrase").to_string();
    let spec = on_ui(move || spec_for(&id)).await?.map_err(ui_err)?;
    if kind == "script" {
        let pkg = blocking(move || target::build(&spec, "")).await?.map_err(ui_err)?;
        return download(&pkg.script_name, "text/plain; charset=utf-8", pkg.script.into_bytes());
    }
    let (data, name) = blocking(move || package_bytes(&spec, &pass)).await?.map_err(ui_err)?;
    let mut r = download(&name, "application/octet-stream", data)?;
    if name.ends_with(".enc") {
        if let Ok(h) = core::zip::decrypt_command(&name, &name.replace(".enc", "")).parse() {
            r.headers_mut().insert("x-decrypt-command", h);
        }
    }
    Ok(r)
}

// ---------- the one-time link ----------

fn links() -> &'static Mutex<HashMap<String, (Arc<share::Link>, bool)>> {
    static L: OnceLock<Mutex<HashMap<String, (Arc<share::Link>, bool)>>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(HashMap::new()))
}

fn link_json(id: &str) -> Value {
    let Some((l, public)) = links().lock().get(id).cloned() else { return json!({ "active": false }) };
    let url = if public { l.public_url() } else { core::lan_ip().map(|ip| l.url(&ip)) };
    let left = l.expires.saturating_duration_since(Instant::now()).as_secs();
    let downloaded = l.downloaded.load(std::sync::atomic::Ordering::SeqCst);
    let state = if downloaded {
        format!("Downloaded by {} — the link is used up.", l.by.lock().map(|b| b.clone()).unwrap_or_default())
    } else if l.done() || left == 0 {
        "The link has expired.".to_string()
    } else if public && url.is_none() {
        "Starting the Cloudflare quick tunnel…".to_string()
    } else {
        format!("Waiting for the download · expires in {} min", left.div_ceil(60))
    };
    let active = !l.done() && left > 0 && !downloaded;
    if !active {
        links().lock().remove(id);
    }
    json!({ "active": active, "url": url, "state": state, "public": public, "downloaded": downloaded })
}

async fn link_state(Path(id): Path<String>) -> R {
    ok(link_json(&id))
}

/// A one-time download link of the package: on the LAN of this server, or public through a quick tunnel.
async fn link_start(Path(id): Path<String>, Json(b): Json<Value>) -> R {
    let public = flag(&b, "public");
    let ttl = match b["ttl"].as_u64().unwrap_or(3600) {
        x if x <= 600 => 600,
        x if x >= 86400 => 86400,
        _ => 3600,
    };
    let pass = s(&b, "passphrase").to_string();
    let i2 = id.clone();
    let spec = on_ui(move || spec_for(&i2)).await?.map_err(ui_err)?;
    let link = blocking(move || -> Result<Arc<share::Link>, String> {
        if public && core::which("cloudflared").is_none() {
            return Err("cloudflared is not installed on this server: the public link needs it.".into());
        }
        if !public && core::lan_ip().is_none() {
            return Err("This server has no LAN address.".into());
        }
        let (data, name) = package_bytes(&spec, &pass)?;
        let link = share::serve(data, &name, !public, Duration::from_secs(ttl))?;
        if public {
            if let Err(e) = share::quick_tunnel(&link) {
                link.stop();
                return Err(e);
            }
        }
        Ok(link)
    })
    .await?
    .map_err(ui_err)?;
    if let Some((old, _)) = links().lock().insert(id.clone(), (link, public)) {
        old.stop();
    }
    ok(link_json(&id))
}

async fn link_stop(Path(id): Path<String>) -> R {
    if let Some((l, _)) = links().lock().remove(&id) {
        l.stop();
    }
    ok(json!({ "active": false }))
}

// ---------- the connection check ----------

#[derive(Default, Clone)]
struct CheckJob {
    running: bool,
    steps: Vec<check::Step>,
    ok: Option<bool>,
}

fn checks() -> &'static Mutex<HashMap<String, CheckJob>> {
    static C: OnceLock<Mutex<HashMap<String, CheckJob>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

fn check_json(id: &str) -> Value {
    let j = checks().lock().get(id).cloned().unwrap_or_default();
    json!({ "running": j.running, "ok": j.ok, "steps": j.steps.iter().map(|s| json!({ "label": s.label, "ok": s.ok, "detail": s.detail, "hint": s.hint })).collect::<Vec<_>>() })
}

async fn check_state(Path(id): Path<String>) -> R {
    ok(check_json(&id))
}

fn time_short() -> String {
    unsafe {
        let t = (core::now_ms() / 1000) as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        format!("{:02}-{:02} {:02}:{:02}", tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min)
    }
}

/// The PC as a server of the SSH menu (Cloudflare: through `cloudflared access ssh`). Err: why it could not.
fn add_to_ssh(pc: &mut Value) -> Result<(), String> {
    let spec = target::spec_of(pc);
    if !spec.ssh {
        return Err("This PC has no SSH: Edit it and tick SSH.".into());
    }
    let (host, args) = match spec.cf_rules.iter().find(|r| r.kind == cf::Kind::Ssh) {
        Some(r) => (r.hostname.clone(), cf::ssh_proxy_args()),
        None if spec.openvpn && !spec.vpn_ip.is_empty() => (spec.vpn_ip.clone(), String::new()),
        None => (s(pc, "host").to_string(), String::new()),
    };
    if host.is_empty() {
        return Err("Type the LAN address of the PC (Edit), or reach it through Cloudflare / OpenVPN.".into());
    }
    let existing = crate::remote::find_server(s(pc, "serverId"));
    let input = json!({ "name": spec.name, "protocol": "ssh", "host": host, "port": "", "username": spec.user, "args": args, "color": "#22d3ee" });
    let v = server::normalize(&input, existing.as_ref()).map_err(|e| format!("SSH menu: {e}"))?;
    app::with(|a| a.store.put("servers", s(&v, "id"), &v));
    pc["serverId"] = v["id"].clone();
    if let Some(mut c) = items(CONNS).into_iter().find(|c| s(c, "pcId") == s(pc, "id")) {
        c["sshServerId"] = v["id"].clone();
        put_doc(CONNS, &c);
    }
    Ok(())
}

/// Runs the check of a PC (tunnel, VPN, DNS, ports, SSH, VNC, RDP) on a thread; the page polls its steps.
async fn check_start(Path(id): Path<String>) -> R {
    {
        let mut c = checks().lock();
        if c.get(&id).is_some_and(|j| j.running) {
            return Err(ApiError(StatusCode::CONFLICT, "A check is already running.".into()));
        }
        c.insert(id.clone(), CheckJob { running: true, ..Default::default() });
    }
    let i2 = id.clone();
    let plan = on_ui(move || -> Result<check::Plan, String> {
        let pc = item(PCS, &i2).ok_or("PC not found.")?;
        let spec = target::spec_of(&pc);
        let mut plan = check::Plan { name: spec.name.clone(), ..Default::default() };
        if spec.cloudflare {
            plan.via_cloudflare = true;
            plan.services = spec.cf_rules.iter().map(|r| check::Service { kind: r.kind, hostname: r.hostname.clone(), port: r.port() }).collect();
            if let (Some(t), Some(rec)) = (live_token(), item(TUNNELS, s(&pc, "tunnelId"))) {
                if s(&rec, "mode") == "api" {
                    plan.tunnel = Some((Box::new(t), s(&rec, "accountId").to_string(), s(&rec, "id").to_string()));
                }
            }
        } else {
            plan.host = if spec.openvpn && !spec.vpn_ip.is_empty() { spec.vpn_ip.clone() } else { s(&pc, "host").to_string() };
            if spec.ssh {
                plan.services.push(check::Service { kind: cf::Kind::Ssh, hostname: String::new(), port: 22 });
            }
            if let Some(k) = spec.desktop().kind() {
                plan.services.push(check::Service { kind: k, hostname: String::new(), port: spec.desktop().port() });
            }
            for p in &spec.web {
                plan.services.push(check::Service { kind: cf::Kind::Http, hostname: String::new(), port: *p });
            }
        }
        if spec.openvpn {
            if let Some(p) = profile(s(&pc, "vpnId")) {
                if let Some((srv, pw)) = ssh_with_password(&p.server_id) {
                    plan.vpn = Some((srv, pw, s(&pc, "vpnCn").to_string()));
                }
            }
        }
        if spec.ssh && !spec.user.is_empty() {
            plan.ssh_login = Some((spec.user.clone(), String::new(), String::new()));
        }
        Ok(plan)
    })
    .await?;
    let plan = match plan {
        Ok(p) => p,
        Err(e) => {
            checks().lock().remove(&id);
            return Err(ui_err(e));
        }
    };
    let pc_id = id.clone();
    std::thread::spawn(move || {
        let job = pc_id.clone();
        check::run(plan, &move |step: check::Step| {
            if let Some(j) = checks().lock().get_mut(&job) {
                j.steps.push(step);
            }
        });
        let steps = checks().lock().get(&pc_id).map(|j| j.steps.clone()).unwrap_or_default();
        let all_ok = !steps.is_empty() && steps.iter().all(|s| s.ok);
        // a PC that answers is added to the SSH menu and to VNC / RDP
        let id2 = pc_id.clone();
        let _ = ui_sync(move || {
            if let Some(mut pc) = item(PCS, &id2) {
                pc["checked"] = json!(if all_ok { "ok" } else { "bad" });
                pc["checkedAt"] = json!(time_short());
                if all_ok {
                    let _ = add_to_ssh(&mut pc);
                    add_connections(&pc, &target::spec_of(&pc));
                }
                put_doc(PCS, &pc);
            }
        });
        if let Some(j) = checks().lock().get_mut(&pc_id) {
            j.running = false;
            j.ok = Some(all_ok);
        }
    });
    ok(check_json(&id))
}

/// Open SSH: the PC's server in the SSH menu (made when there is none); the page then opens the SSH page.
async fn pc_ssh(Path(id): Path<String>) -> R {
    let v = on_ui(move || -> Result<Value, String> {
        let mut pc = item(PCS, &id).ok_or("PC not found.")?;
        if crate::remote::find_server(s(&pc, "serverId")).is_none() {
            add_to_ssh(&mut pc)?;
            put_doc(PCS, &pc);
        }
        crate::views::sort::touch(PCS, &id);
        let sid = s(&pc, "serverId").to_string();
        Ok(json!({ "serverId": sid, "name": crate::remote::find_server(&sid).map(|v| server::name(&v)) }))
    })
    .await?
    .map_err(ui_err)?;
    ok(v)
}

/// Forgets a PC and its saved VNC / RDP connections; its tunnel, VPN client and SSH server stay. The answer holds
/// what was deleted, so the page can put it back (Undo).
async fn delete_pc(Path(id): Path<String>) -> R {
    let v = on_ui(move || {
        let pc = item(PCS, &id);
        let conns: Vec<Value> = items(CONNS).into_iter().filter(|c| s(c, "pcId") == id).collect();
        for c in &conns {
            del(CONNS, s(c, "id"));
        }
        del(PCS, &id);
        generated().lock().remove(&id);
        if let Some((l, _)) = links().lock().remove(&id) {
            l.stop();
        }
        json!({ "ok": pc.is_some() })
    })
    .await?;
    ok(v)
}

// ---------- Cloudflare Tunnel ----------

async fn set_token(Json(b): Json<Value>) -> R {
    let token = s(&b, "token").trim().to_string();
    if token.is_empty() {
        return Err(ApiError::bad("Paste the token."));
    }
    let tok = token.clone();
    let status = blocking(move || cf::Api { t: &cf::Live { token: tok } }.verify()).await?.map_err(|e| ApiError::bad(format!("The token was refused: {e}")))?;
    if status != "active" {
        return Err(ApiError::bad(format!("The token is {status}.")));
    }
    on_ui(move || set_setting(CF_TOKEN, &protect(&token))).await?;
    *cf_cache().lock() = CfCache::default();
    load_cf().await?;
    ok(on_ui(state_now).await?)
}

async fn remove_token() -> R {
    on_ui(|| set_setting(CF_TOKEN, "")).await?;
    *cf_cache().lock() = CfCache { read_at: Some(Instant::now()), ..Default::default() };
    ok(on_ui(state_now).await?)
}

async fn cf_refresh() -> R {
    load_cf().await?;
    ok(on_ui(state_now).await?)
}

/// The account and the zone picked in the tab.
async fn cf_pick(Json(b): Json<Value>) -> R {
    let (account, zone) = (s(&b, "account").to_string(), s(&b, "zone").to_string());
    let changed = on_ui(move || {
        let changed = !account.is_empty() && account != setting(CF_ACCOUNT);
        if !account.is_empty() {
            set_setting(CF_ACCOUNT, &account);
        }
        if !zone.is_empty() {
            set_setting(CF_ZONE, &zone);
        }
        changed
    })
    .await?;
    if changed {
        load_cf().await?;
    }
    ok(on_ui(state_now).await?)
}

/// "hostname service" lines.
fn parse_rules(t: &str) -> Result<Vec<cf::Rule>, String> {
    let mut out = Vec::new();
    for line in t.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let mut parts = line.split_whitespace();
        let host = parts.next().unwrap_or("").to_lowercase();
        let service = parts.next().ok_or_else(|| format!("\"{line}\": write a hostname, a space, then the service (ssh://localhost:22)."))?.to_string();
        let kind = cf::rules_of_config(&json!({ "config": { "ingress": [{ "hostname": host, "service": service }] } })).first().map(|r| r.kind).unwrap_or(cf::Kind::Http);
        let r = cf::Rule { kind, hostname: host, service };
        r.check()?;
        out.push(r);
    }
    if out.is_empty() {
        return Err("Write at least one hostname and its service.".into());
    }
    Ok(out)
}

fn rules_text(rules: &[cf::Rule]) -> String {
    rules.iter().map(|r| format!("{} {}", r.hostname, r.service)).collect::<Vec<_>>().join("\n")
}

fn install_lines(token: &str) -> String {
    format!(
        "Linux:    sudo cloudflared service install {token}\nWindows:  cloudflared.exe service install {token}   (PowerShell as Administrator)\nmacOS:    sudo cloudflared service install {token}\nDocker:   docker run -d --restart unless-stopped --network host cloudflare/cloudflared:latest tunnel --no-autoupdate run --token {token}\n"
    )
}

fn tunnel_rec(id: &str) -> Value {
    item(TUNNELS, id).unwrap_or_else(|| json!({ "id": id, "accountId": setting(CF_ACCOUNT), "zoneId": setting(CF_ZONE), "made": { "tunnelId": id } }))
}

fn rec_account(rec: &Value) -> String {
    if s(rec, "accountId").is_empty() { setting(CF_ACCOUNT) } else { s(rec, "accountId").to_string() }
}

async fn new_tunnel(Json(b): Json<Value>) -> R {
    let name = s(&b, "name").trim().to_string();
    if name.is_empty() {
        return Err(ApiError::bad("Give the tunnel a name."));
    }
    let rules = parse_rules(s(&b, "rules")).map_err(ui_err)?;
    let networks = core::cidr_list(s(&b, "routes")).map_err(ui_err)?;
    let allow = cf::Allow { emails: emails_of(s(&b, "emails")), email_domain: s(&b, "emailDomain").trim().to_string(), one_time_pin: flag(&b, "otp") };
    let (t, account, zone) = on_ui(|| (live_token(), setting(CF_ACCOUNT), setting(CF_ZONE))).await?;
    let t = t.ok_or_else(|| ApiError::bad("Set the API token first, or use Manual config."))?;
    if zone.is_empty() {
        return Err(ApiError::bad("Pick a zone in the Cloudflare Tunnel tab first."));
    }
    let (n2, r2, w2, a2, z2) = (name.clone(), rules.clone(), networks.clone(), account.clone(), zone.clone());
    let made = blocking(move || {
        let plan = cf::Plan { account: a2, zone: z2, name: n2, rules: r2, networks: w2, access: (!allow.is_empty()).then_some(allow) };
        cf::Api { t: &t }.provision(&plan, &|_| {})
    })
    .await?
    .map_err(|e| ApiError(StatusCode::BAD_GATEWAY, format!("Cloudflare: {e}")))?;
    let token = made.token.clone();
    let warnings = made.warnings.clone();
    on_ui(move || {
        let rec = json!({ "id": made.tunnel_id, "name": name, "mode": "api", "accountId": account, "zoneId": zone, "rules": rules.iter().map(cf::Rule::to_json).collect::<Vec<_>>(), "networks": networks, "made": made.to_json(), "tokenEnc": protect(&made.token), "createdAt": core::iso_now() });
        put_doc(TUNNELS, &rec);
    })
    .await?;
    load_cf().await?;
    no_store(json!({ "install": install_lines(&token), "command": format!("sudo cloudflared service install {token}"), "warnings": warnings }))
}

async fn get_ingress(Path(id): Path<String>) -> R {
    let i2 = id.clone();
    let (t, rec) = on_ui(move || (live_token(), tunnel_rec(&i2))).await?;
    let t = t.ok_or_else(|| ApiError::bad("Set the API token first."))?;
    let account = on_ui({
        let rec = rec.clone();
        move || rec_account(&rec)
    })
    .await?;
    let rules = blocking(move || cf::Api { t: &t }.config(&account, &id)).await?.map_err(|e| ApiError(StatusCode::BAD_GATEWAY, e))?;
    let routes = rec["networks"].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(", ")).unwrap_or_default();
    ok(json!({ "name": s(&rec, "name"), "rules": rules_text(&rules), "routes": routes }))
}

async fn put_ingress(Path(id): Path<String>, Json(b): Json<Value>) -> R {
    let rules = parse_rules(s(&b, "rules")).map_err(ui_err)?;
    let i2 = id.clone();
    let (t, mut rec, account, zone) = on_ui(move || {
        let rec = tunnel_rec(&i2);
        let zone = if s(&rec, "zoneId").is_empty() { setting(CF_ZONE) } else { s(&rec, "zoneId").to_string() };
        (live_token(), rec.clone(), rec_account(&rec), zone)
    })
    .await?;
    let t = t.ok_or_else(|| ApiError::bad("Set the API token first."))?;
    let made = cf::Made::from_json(&rec["made"]);
    let warp = rec["networks"].as_array().is_some_and(|a| !a.is_empty());
    let r2 = rules.clone();
    let made = blocking(move || cf::Api { t: &t }.edit_ingress(&account, &zone, made, &r2, warp)).await?.map_err(|e| ApiError(StatusCode::BAD_GATEWAY, e))?;
    let warnings = made.warnings.clone();
    on_ui(move || {
        rec["made"] = made.to_json();
        rec["rules"] = json!(rules.iter().map(cf::Rule::to_json).collect::<Vec<_>>());
        if !s(&rec, "name").is_empty() {
            put_doc(TUNNELS, &rec);
        }
    })
    .await?;
    load_cf().await?;
    ok(json!({ "warnings": warnings }))
}

async fn rotate(Path(id): Path<String>) -> R {
    let i2 = id.clone();
    let (t, mut rec, account) = on_ui(move || {
        let rec = tunnel_rec(&i2);
        (live_token(), rec.clone(), rec_account(&rec))
    })
    .await?;
    let t = t.ok_or_else(|| ApiError::bad("Set the API token first."))?;
    let token = blocking(move || cf::Api { t: &t }.rotate(&account, &id)).await?.map_err(|e| ApiError(StatusCode::BAD_GATEWAY, e))?;
    let tk = token.clone();
    on_ui(move || {
        if !s(&rec, "name").is_empty() {
            rec["tokenEnc"] = json!(protect(&tk));
            put_doc(TUNNELS, &rec);
        }
    })
    .await?;
    no_store(json!({ "install": install_lines(&token), "command": format!("sudo cloudflared service install {token}") }))
}

async fn install_command(Path(id): Path<String>) -> R {
    let i2 = id.clone();
    let (t, account) = on_ui(move || (live_token(), rec_account(&tunnel_rec(&i2)))).await?;
    let t = t.ok_or_else(|| ApiError::bad("Set the API token first."))?;
    let token = blocking(move || cf::Api { t: &t }.token(&account, &id)).await?.map_err(|e| ApiError(StatusCode::BAD_GATEWAY, e))?;
    no_store(json!({ "install": install_lines(&token), "command": format!("sudo cloudflared service install {token}") }))
}

async fn delete_tunnel(Path(id): Path<String>) -> R {
    let i2 = id.clone();
    let (t, rec, account) = on_ui(move || {
        let rec = tunnel_rec(&i2);
        (live_token(), rec.clone(), rec_account(&rec))
    })
    .await?;
    if s(&rec, "mode") == "manual" {
        on_ui(move || del(TUNNELS, &id)).await?;
        return ok(json!({ "warnings": [] }));
    }
    let t = t.ok_or_else(|| ApiError::bad("Set the API token first."))?;
    let zone = s(&rec, "zoneId").to_string();
    let made = cf::Made::from_json(&rec["made"]);
    let warnings = blocking(move || cf::Api { t: &t }.remove(&account, &zone, &made)).await?.map_err(|e| ApiError(StatusCode::BAD_GATEWAY, e))?;
    on_ui(move || del(TUNNELS, &id)).await?;
    load_cf().await?;
    ok(json!({ "warnings": warnings }))
}

/// Manual config: config.yml and cloudflare-tunnel.sh (cloudflared tunnel login / create / route / run), saved as a
/// hand-made tunnel.
async fn manual_tunnel(Json(b): Json<Value>) -> R {
    let rules = parse_rules(s(&b, "rules")).map_err(ui_err)?;
    let networks = core::cidr_list(s(&b, "routes")).map_err(ui_err)?;
    let name = s(&b, "name").trim();
    let name = if name.is_empty() { "neximus".to_string() } else { core::slug(name) };
    let script = cf::manual_script(&name, &rules, &networks);
    let yml = cf::config_yml("<TUNNEL-ID>", "/home/<you>/.cloudflared/<TUNNEL-ID>.json", &rules, !networks.is_empty());
    let n2 = name.clone();
    on_ui(move || put_doc(TUNNELS, &json!({ "id": format!("manual-{n2}"), "name": n2, "mode": "manual", "rules": rules.iter().map(cf::Rule::to_json).collect::<Vec<_>>(), "networks": networks, "createdAt": core::iso_now() }))).await?;
    ok(json!({ "name": name, "yml": yml, "script": script, "note": cf::CREDENTIALS_NOTE }))
}

// ---------- OpenVPN ----------

/// New VPN server (the CA, the server certificate, the tls-crypt key and the CRL are made here) or an edit.
async fn save_vpn(Json(b): Json<Value>) -> R {
    let r = on_ui(move || -> Result<Option<ovpn::Profile>, String> {
        let servers = ssh_servers();
        let srv = servers.iter().find(|v| server::id(v) == s(&b, "serverId")).ok_or("Save the VPS in the SSH menu first (a server with a public IP, and root or sudo), then pick it.")?;
        let existing = profile(s(&b, "id"));
        let d = existing.clone().unwrap_or_default();
        let mut p = d.clone();
        p.name = s(&b, "name").trim().to_string();
        p.server_id = server::id(srv);
        p.host = if s(&b, "host").trim().is_empty() { server::s(srv, "host").to_string() } else { s(&b, "host").trim().to_string() };
        let tcp = s(&b, "proto") == "tcp";
        p.proto = if tcp { "tcp".into() } else { "udp".into() };
        let typed: u16 = match &b["port"] {
            Value::Number(n) => n.as_u64().unwrap_or(0) as u16,
            Value::String(x) => x.trim().parse().unwrap_or(0),
            _ => 0,
        };
        // switching UDP 1194 ↔ TCP 443 takes the usual port of the other unless another one was typed
        p.port = if typed == 0 || (typed == d.port && d.tcp() != tcp && (typed == 1194 || typed == 443)) { if tcp { 443 } else { 1194 } } else { typed };
        p.subnet = core::norm_cidr(s(&b, "subnet")).unwrap_or_default();
        p.mode = if s(&b, "mode") == "full" { "full".into() } else { "split".into() };
        p.routes = core::cidr_list(s(&b, "routes"))?;
        p.dns = s(&b, "dns").split(|x: char| x == ',' || x.is_whitespace()).filter(|x| x.parse::<std::net::IpAddr>().is_ok()).map(String::from).collect();
        p.key_kind = if s(&b, "keyKind") == "rsa" { "rsa".into() } else { "ec".into() };
        p.client_to_client = flag(&b, "clientToClient");
        p.userpass = flag(&b, "userpass");
        p.days = match &b["days"] {
            Value::Number(n) => n.as_u64().unwrap_or(825) as u32,
            Value::String(x) => x.trim().parse().unwrap_or(825),
            _ => 825,
        }
        .clamp(1, 7300);
        p.check()?;
        if existing.is_some() {
            put_doc(VPNS, &p.to_json());
            return Ok(None);
        }
        p.id = core::uuid();
        p.created_at = core::iso_now();
        Ok(Some(p))
    })
    .await?
    .map_err(ui_err)?;
    let Some(mut p) = r else {
        return ok(json!({ "saved": true, "note": "Saved: deploy again to apply it on the server" }));
    };
    // the certificates: off the app's thread (an RSA key takes a while)
    let p = blocking(move || -> Result<ovpn::Profile, String> {
        let kind = pki::KeyKind::from_key(&p.key_kind);
        let ca = pki::new_ca(&format!("{} CA", p.name), kind, 3650)?;
        let srv = pki::issue(&ca.cert, &ca.key, &p.server_cn, pki::Role::Server, kind, p.days)?;
        p.ca_cert = ca.cert.clone();
        p.ca_key_enc = crate::secrets::protect(&ca.key)?;
        p.server_cert = srv.cert;
        p.server_key_enc = crate::secrets::protect(&srv.key)?;
        p.tls_crypt_enc = crate::secrets::protect(&pki::tls_crypt_key())?;
        p.crl_number = 0;
        ovpn::make_crl(&mut p, &ca.key)?;
        Ok(p)
    })
    .await?
    .map_err(ui_err)?;
    let name = p.name.clone();
    on_ui(move || put_doc(VPNS, &p.to_json())).await?;
    ok(json!({ "saved": true, "note": format!("{name} is ready: Deploy it to the server") }))
}

async fn delete_vpn(Path(id): Path<String>) -> R {
    on_ui(move || del(VPNS, &id)).await?;
    ok(json!({ "ok": true }))
}

fn server_files_of(p: &ovpn::Profile) -> Result<Vec<ovpn::File>, String> {
    let sec = ovpn::ServerSecrets { server_key: unprotect(&p.server_key_enc), tls_crypt: unprotect(&p.tls_crypt_enc) };
    if sec.server_key.is_empty() || sec.tls_crypt.is_empty() {
        return Err("The keys of this VPN cannot be decrypted on this machine.".into());
    }
    Ok(ovpn::server_files(p, &sec))
}

fn elevate_of(srv: &Value) -> ovpn::Elevate {
    let user = server::target_of(srv).map(|t| t.username).unwrap_or_default();
    if user == "root" {
        ovpn::Elevate::Root
    } else if server::has_password(srv) {
        ovpn::Elevate::SudoPassword
    } else {
        ovpn::Elevate::SudoNoPassword
    }
}

/// The dry run of a deploy: every step and every file (private keys not shown), before anything runs.
async fn deploy_preview(Path(id): Path<String>) -> R {
    let v = on_ui(move || -> Result<Value, String> {
        let p = profile(&id).ok_or("VPN server not found.")?;
        let files = server_files_of(&p)?;
        let srv = crate::remote::find_server(&p.server_id).ok_or("The SSH server of this VPN no longer exists.")?;
        let steps = ovpn::steps(&p, &files);
        let how = elevate_of(&srv);
        let mut preview = format!(
            "# Dry run: nothing has run yet. Each step runs as root on {} ({}).\n# Files written to {}: {}\n\n",
            server::target(&srv),
            match how {
                ovpn::Elevate::Root => "logged in as root",
                ovpn::Elevate::SudoPassword => "sudo with the saved password",
                ovpn::Elevate::SudoNoPassword => "sudo -n: the account needs passwordless sudo",
            },
            ovpn::CONF_DIR,
            files.iter().map(|f| f.0.trim_start_matches(ovpn::CONF_DIR).trim_start_matches('/').to_string()).collect::<Vec<_>>().join(", ")
        );
        for (i, st) in steps.iter().enumerate() {
            let shown = if st.title.starts_with("Write") {
                let mut t = String::new();
                for f in &files {
                    if f.0.ends_with(".key") {
                        t.push_str(&format!("# {} ({:o}): a private key, not shown\n", f.0, f.2));
                    } else {
                        t.push_str(&format!("# {} ({:o})\n{}\n", f.0, f.2, f.1.trim_end()));
                    }
                }
                t
            } else {
                st.script.clone()
            };
            preview.push_str(&format!("## {}. {}\n{}\n\n", i + 1, st.title, shown));
        }
        Ok(json!({ "title": format!("Deploy {} to {} — dry run", p.name, server::name(&srv)), "steps": steps.iter().map(|s| s.title.clone()).collect::<Vec<_>>(), "preview": preview }))
    })
    .await?
    .map_err(ui_err)?;
    ok(v)
}

/// Runs root scripts on a server, one by one (uploaded by SFTP to a private temp folder): `on` gets each result.
fn run_root_steps(srv: Value, steps: Vec<(String, String)>, on: impl Fn(usize, Result<String, String>)) -> Result<(), String> {
    let password = if server::has_password(&srv) { server::reveal_password(&srv)? } else { String::new() };
    let login = crate::remote::ssh::Login { password: password.clone(), trust: None, key_only: None };
    let conn = crate::remote::ssh::connect(&srv, &login).map_err(|e| match e {
        crate::remote::ssh::ConnectError::HostKey(_) => format!("{}: confirm its host key once in the SSH menu (Test).", server::name(&srv)),
        e => e.to_string(),
    })?;
    let how = elevate_of(&srv);
    let dir = format!("/tmp/neximus-ovpn-{}", core::token(10));
    let out = conn.exec(&format!("mkdir -m 700 {dir}"), Duration::from_secs(20))?;
    if out.code != 0 {
        return Err(out.stderr);
    }
    let sftp = conn.sftp()?;
    let mut result = Ok(());
    for (i, (_, script)) in steps.iter().enumerate() {
        let path = format!("{dir}/step{i}.sh");
        let written = (|| -> Result<(), String> {
            use std::io::Write;
            let mut f = sftp.open_mode(std::path::Path::new(&path), ssh2::OpenFlags::WRITE | ssh2::OpenFlags::CREATE | ssh2::OpenFlags::TRUNCATE, 0o600, ssh2::OpenType::File).map_err(|e| e.message().to_string())?;
            f.write_all(format!("set -e\n{script}\n").as_bytes()).map_err(|e| e.to_string())
        })();
        if let Err(e) = written {
            on(i, Err(e.clone()));
            result = Err(e);
            break;
        }
        let stdin = (how == ovpn::Elevate::SudoPassword).then(|| format!("{password}\n"));
        match conn.exec_input(&format!("{} 2>&1", ovpn::root_command(how, &path)), stdin.as_deref().map(str::as_bytes), Duration::from_secs(600)) {
            Ok(o) if o.code == 0 => on(i, Ok(o.stdout)),
            Ok(o) => {
                on(i, Err(format!("{}{}(exit {})", o.stdout, o.stderr, o.code)));
                result = Err(format!("Step {} failed.", i + 1));
                break;
            }
            Err(e) => {
                on(i, Err(e.clone()));
                result = Err(e);
                break;
            }
        }
    }
    let _ = conn.exec(&format!("rm -rf {dir}"), Duration::from_secs(20));
    result
}

#[derive(Clone, Default)]
struct Deploy {
    titles: Vec<String>,
    /// "pending", "running", "ok", "bad" per step
    states: Vec<String>,
    log: String,
    running: bool,
    result: Option<Result<(), String>>,
}

fn deploys() -> &'static Mutex<HashMap<String, Deploy>> {
    static D: OnceLock<Mutex<HashMap<String, Deploy>>> = OnceLock::new();
    D.get_or_init(|| Mutex::new(HashMap::new()))
}

fn deploy_json(id: &str) -> Value {
    let d = deploys().lock().get(id).cloned().unwrap_or_default();
    json!({ "titles": d.titles, "states": d.states, "log": d.log, "running": d.running, "ok": d.result.as_ref().map(|r| r.is_ok()), "error": d.result.and_then(|r| r.err()) })
}

async fn deploy_state(Path(id): Path<String>) -> R {
    ok(deploy_json(&id))
}

/// Runs the deploy (a thread); the page polls its steps and log.
async fn deploy_run(Path(id): Path<String>) -> R {
    if deploys().lock().get(&id).is_some_and(|d| d.running) {
        return Err(ApiError(StatusCode::CONFLICT, "This deploy is running.".into()));
    }
    let i2 = id.clone();
    let (srv, steps) = on_ui(move || -> Result<(Value, Vec<ovpn::Step>), String> {
        let p = profile(&i2).ok_or("VPN server not found.")?;
        let files = server_files_of(&p)?;
        let srv = crate::remote::find_server(&p.server_id).ok_or("The SSH server of this VPN no longer exists.")?;
        Ok((srv, ovpn::steps(&p, &files)))
    })
    .await?
    .map_err(ui_err)?;
    let pairs: Vec<(String, String)> = steps.iter().map(|s| (s.title.clone(), s.script.clone())).collect();
    let titles: Vec<String> = pairs.iter().map(|p| p.0.clone()).collect();
    let mut states = vec!["pending".to_string(); titles.len()];
    if !states.is_empty() {
        states[0] = "running".into();
    }
    deploys().lock().insert(id.clone(), Deploy { titles: titles.clone(), states, log: String::new(), running: true, result: None });
    let job = id.clone();
    std::thread::spawn(move || {
        let j2 = job.clone();
        let r = run_root_steps(srv, pairs, move |i, r| {
            let mut all = deploys().lock();
            let Some(d) = all.get_mut(&j2) else { return };
            let (mark, out) = match &r {
                Ok(o) => ("ok", o.clone()),
                Err(o) => ("bad", o.clone()),
            };
            d.states[i] = mark.into();
            if r.is_ok() && i + 1 < d.states.len() {
                d.states[i + 1] = "running".into();
            }
            d.log.push_str(&format!("## {}. {}\n{}\n\n", i + 1, d.titles[i], out.trim_end()));
        });
        if r.is_ok() {
            let id = job.clone();
            let _ = ui_sync(move || {
                if let Some(mut p) = profile(&id) {
                    p.deployed_at = core::iso_now();
                    put_doc(VPNS, &p.to_json());
                }
            });
        }
        if let Some(d) = deploys().lock().get_mut(&job) {
            d.running = false;
            for s in d.states.iter_mut().filter(|s| *s == "running") {
                *s = "pending".into();
            }
            d.result = Some(r);
        }
    });
    ok(deploy_json(&id))
}

/// Writes the CRL, the fixed addresses and the users on the server (no restart).
async fn push(id: String) -> Result<(), ApiError> {
    let (srv, script) = on_ui(move || -> Result<(Value, String), String> {
        let p = profile(&id).ok_or("VPN server not found.")?;
        let srv = crate::remote::find_server(&p.server_id).ok_or("The SSH server of this VPN no longer exists.")?;
        let mut script = ovpn::push_crl_script(&p);
        if p.userpass {
            script.push_str(&ovpn::write_files_script(&[(format!("{}/users.txt", ovpn::CONF_DIR), ovpn::users_file(&p), 0o600)]));
        }
        Ok((srv, script))
    })
    .await?
    .map_err(ui_err)?;
    blocking(move || run_root_steps(srv, vec![("push".into(), script)], |_, _| {})).await?.map_err(|e| ApiError(StatusCode::BAD_GATEWAY, e))
}

async fn push_clients(Path(id): Path<String>) -> R {
    push(id).await?;
    ok(json!({ "ok": true }))
}

/// The server install script (it holds the server key) as a download.
async fn export_script(Path(id): Path<String>) -> R {
    let script = on_ui(move || -> Result<String, String> {
        let p = profile(&id).ok_or("VPN server not found.")?;
        let files = server_files_of(&p)?;
        Ok(ovpn::install_script(&p, &files))
    })
    .await?
    .map_err(ui_err)?;
    download("openvpn-server-install.sh", "text/x-shellscript", script.into_bytes())
}

/// The connected clients (the status file of the server, read over SSH, with sudo when it must).
async fn vpn_status(Path(id): Path<String>) -> R {
    let i2 = id.clone();
    let srv = on_ui(move || profile(&i2).and_then(|p| crate::remote::find_server(&p.server_id))).await?.ok_or_else(|| ApiError::not_found("The SSH server of this VPN no longer exists."))?;
    let r = blocking(move || -> Result<Vec<ovpn::Connected>, String> {
        let password = if server::has_password(&srv) { server::reveal_password(&srv)? } else { String::new() };
        let conn = crate::remote::ssh::connect(&srv, &crate::remote::ssh::Login { password: password.clone(), trust: None, key_only: None }).map_err(|e| e.to_string())?;
        let file = ovpn::STATUS_FILE;
        let out = conn.exec(&format!("cat {file} 2>/dev/null"), Duration::from_secs(15))?;
        if out.code == 0 && !out.stdout.is_empty() {
            return Ok(ovpn::parse_status(&out.stdout));
        }
        let how = elevate_of(&srv);
        let cmd = if how == ovpn::Elevate::SudoPassword { format!("sudo -S -p '' cat {file}") } else { format!("sudo -n cat {file}") };
        let stdin = (how == ovpn::Elevate::SudoPassword).then(|| format!("{password}\n"));
        let o = conn.exec_input(&cmd, stdin.as_deref().map(str::as_bytes), Duration::from_secs(15))?;
        if o.code != 0 {
            return Err(format!("{file} cannot be read (is the server deployed and running?)"));
        }
        Ok(ovpn::parse_status(&o.stdout))
    })
    .await?;
    let n = r.as_ref().map(|l| l.len()).ok();
    vpn_status_cache().lock().insert(id, r);
    match n {
        Some(n) => ok(json!({ "online": n })),
        None => Err(ApiError(StatusCode::BAD_GATEWAY, "The status could not be read: see the card.".into())),
    }
}

async fn new_client(Path(id): Path<String>, Json(b): Json<Value>) -> R {
    let note = on_ui(move || -> Result<String, String> {
        let mut p = profile(&id).ok_or("VPN server not found.")?;
        let cn = s(&b, "cn").trim().to_string();
        if !ovpn::valid_cn(&cn) || p.clients.iter().any(|x| x.cn == cn && !x.revoked) {
            return Err("The name is letters, digits, . _ or -, not used yet by this VPN.".into());
        }
        let ip = s(&b, "ip").trim().to_string();
        if !ip.is_empty() && p.clients.iter().any(|x| !x.revoked && x.fixed_ip == ip) {
            return Err("That address is used by another client.".into());
        }
        let lan = core::cidr_list(s(&b, "lan"))?;
        let kind = if s(&b, "kind") == "pc" { "pc" } else { "device" };
        let cl = issue_client(&p, &cn, kind, &ip, lan, "")?;
        let lan_change = !cl.lan.is_empty();
        p.clients.push(cl);
        put_doc(VPNS, &p.to_json());
        Ok(if lan_change { "Made: deploy the server again so it routes the LAN behind it" } else { "Made: Push clients so the server knows its fixed address" }.into())
    })
    .await?
    .map_err(ui_err)?;
    ok(json!({ "note": note }))
}

fn client_index(p: &ovpn::Profile, cn: &str) -> Option<usize> {
    p.clients.iter().position(|c| c.cn == cn && !c.revoked)
}

/// A client's .ovpn (it holds its private key) as a download.
async fn client_ovpn(Path((id, cn)): Path<(String, String)>) -> R {
    let (text, name) = on_ui(move || -> Result<(String, String), String> {
        let p = profile(&id).ok_or("VPN server not found.")?;
        let i = client_index(&p, &cn).ok_or("No such client.")?;
        let c = &p.clients[i];
        let sec = ovpn::ClientSecrets { key: unprotect(&c.key_enc), tls_crypt: unprotect(&p.tls_crypt_enc) };
        if sec.key.is_empty() || sec.tls_crypt.is_empty() {
            return Err("The keys of this client cannot be decrypted on this machine.".into());
        }
        Ok((ovpn::client_ovpn(&p, c, &sec), format!("{}.ovpn", c.cn)))
    })
    .await?
    .map_err(ui_err)?;
    download(&name, "application/x-openvpn-profile", text.into_bytes())
}

/// Revokes a client (the CRL is made again and pushed); `reissue`: a new certificate with the same name.
async fn revoke(Path((id, cn)): Path<(String, String)>, Json(b): Json<Value>) -> R {
    let reissue = flag(&b, "reissue");
    let i2 = id.clone();
    let deployed = on_ui(move || -> Result<bool, String> {
        let mut p = profile(&i2).ok_or("VPN server not found.")?;
        let i = client_index(&p, &cn).ok_or("No such client.")?;
        let ca_key = unprotect(&p.ca_key_enc);
        if ca_key.is_empty() {
            return Err("The CA key cannot be decrypted on this machine.".into());
        }
        p.clients[i].revoked = true;
        p.clients[i].revoked_at = core::now_ms() / 1000;
        if reissue {
            let old = p.clients[i].clone();
            p.clients.push(issue_client(&p, &old.cn, &old.kind, &old.fixed_ip, old.lan.clone(), &old.pc_id)?);
        }
        ovpn::make_crl(&mut p, &ca_key)?;
        put_doc(VPNS, &p.to_json());
        Ok(!p.deployed_at.is_empty())
    })
    .await?
    .map_err(ui_err)?;
    let pushed = if deployed { push(id).await.map_err(|e| e.1).err() } else { None };
    ok(json!({ "ok": true, "pushError": pushed, "pushed": deployed }))
}

/// Adds a VPN user, changes its password, or removes it (empty password); pushed when the server is deployed.
async fn set_user(Path(id): Path<String>, Json(b): Json<Value>) -> R {
    let i2 = id.clone();
    let deployed = on_ui(move || -> Result<bool, String> {
        let mut p = profile(&i2).ok_or("VPN server not found.")?;
        let name = s(&b, "name").trim().to_string();
        let pass = s(&b, "password").to_string();
        p.users.retain(|u| u.name != name);
        if !pass.is_empty() {
            p.users.push(ovpn::user_entry(&name, &pass)?);
        }
        put_doc(VPNS, &p.to_json());
        Ok(!p.deployed_at.is_empty())
    })
    .await?
    .map_err(ui_err)?;
    let pushed = if deployed { push(id).await.map_err(|e| e.1).err() } else { None };
    ok(json!({ "ok": true, "pushError": pushed, "pushed": deployed }))
}

// ---------- VNC / RDP ----------

const GFX: [&str; 4] = ["auto", "avc444", "rfx", "off"];

async fn save_conn(Json(b): Json<Value>) -> R {
    let v = on_ui(move || -> Result<Value, String> {
        let existing = item(CONNS, s(&b, "id"));
        let mut v = existing.clone().unwrap_or_else(|| json!({ "createdAt": core::iso_now() }));
        let rdp = s(&b, "kind") == "rdp";
        v["id"] = json!(existing.as_ref().map(|e| s(e, "id").to_string()).unwrap_or_else(core::uuid));
        v["kind"] = json!(if rdp { "rdp" } else { "vnc" });
        let host = s(&b, "host").trim().to_string();
        v["host"] = json!(host);
        let port: u16 = match &b["port"] {
            Value::Number(n) => n.as_u64().unwrap_or(0) as u16,
            Value::String(x) => x.trim().parse().unwrap_or(0),
            _ => 0,
        };
        v["port"] = json!(if port == 0 || (existing.is_none() && rdp && port == 5900) { if rdp { 3389 } else { 5900 } } else { port });
        v["user"] = json!(s(&b, "user").trim());
        v["domain"] = json!(s(&b, "domain").trim());
        if !s(&b, "password").is_empty() {
            v["passwordEnc"] = json!(protect(s(&b, "password")));
        }
        let ssh_id = s(&b, "sshServerId").to_string();
        if !ssh_id.is_empty() && crate::remote::find_server(&ssh_id).is_none() {
            return Err("That SSH server no longer exists.".into());
        }
        let route = match s(&b, "route") {
            "vpn" => routes::Route::Vpn,
            "ssh" if ssh_id.is_empty() => return Err("Pick the SSH server of the tunnel.".into()),
            "ssh" => routes::Route::Ssh { server_id: ssh_id.clone() },
            "cloudflared" => {
                let h = s(&b, "hostname").trim().to_lowercase();
                if !core::valid_hostname(&h) || !h.contains('.') {
                    return Err("Type the Cloudflare hostname of the service.".into());
                }
                routes::Route::Cloudflared { hostname: h }
            }
            _ => routes::Route::Direct,
        };
        if matches!(route, routes::Route::Direct | routes::Route::Vpn) && host.is_empty() {
            return Err("Type the host.".into());
        }
        v["route"] = route.to_json();
        v["sshServerId"] = json!(ssh_id);
        let q = s(&b, "quality");
        v["quality"] = json!(vnc::Quality::ALL.iter().find(|x| x.key() == q).map(|x| x.key()).unwrap_or("broadband"));
        v["viewOnly"] = json!(flag(&b, "viewOnly"));
        v["dynamic"] = json!(flag(&b, "dynamic"));
        v["clipboard"] = json!(flag(&b, "clipboard"));
        v["drive"] = json!(s(&b, "drive").trim());
        v["gfx"] = json!(GFX.iter().find(|g| **g == s(&b, "gfx")).copied().unwrap_or("auto"));
        let name = s(&b, "name").trim().to_string();
        v["name"] = json!(if !name.is_empty() {
            name
        } else if !host.is_empty() {
            host
        } else {
            s(&b, "hostname").trim().to_string()
        });
        put_doc(CONNS, &v);
        Ok(conn_view(&v))
    })
    .await?
    .map_err(ui_err)?;
    ok(v)
}

async fn delete_conn(Path(id): Path<String>) -> R {
    on_ui(move || del(CONNS, &id)).await?;
    ok(json!({ "ok": true }))
}

/// An RDP connection as a .rdp file for the viewer's own client (mstsc, Remmina, Microsoft Remote Desktop). Through
/// Cloudflare it points at localhost: the viewer runs `cloudflared access rdp` (the page shows the command).
async fn rdp_file(Path(id): Path<String>) -> R {
    let c = on_ui(move || {
        crate::views::sort::touch(CONNS, &id);
        item(CONNS, &id)
    })
    .await?
    .ok_or_else(|| ApiError::not_found("Connection not found."))?;
    let route = routes::Route::from_json(&c["route"]);
    let (host, port) = match &route {
        routes::Route::Cloudflared { .. } => ("localhost".to_string(), 3389),
        _ => (s(&c, "host").to_string(), core::n(&c, "port").max(1) as u16),
    };
    let mut text = format!("full address:s:{host}:{port}\r\nprompt for credentials:i:1\r\nscreen mode id:i:1\r\ndynamic resolution:i:{}\r\nredirectclipboard:i:{}\r\n", flag(&c, "dynamic") as u8, flag(&c, "clipboard") as u8);
    if !s(&c, "user").is_empty() {
        text.push_str(&format!("username:s:{}\r\n", s(&c, "user")));
    }
    if !s(&c, "domain").is_empty() {
        text.push_str(&format!("domain:s:{}\r\n", s(&c, "domain")));
    }
    let name = format!("{}.rdp", core::file_name(s(&c, "name")));
    download(&name, "application/x-rdp", text.into_bytes())
}

/// A saved VNC connection as a WebSocket of raw RFB bytes (what noVNC speaks): the route is opened here (direct, the
/// VPN address, an SSH tunnel or `cloudflared access tcp`) and closed with the socket.
async fn vnc_socket(ws: WebSocketUpgrade, Query(q): Query<HashMap<String, String>>) -> Response {
    let id = q.get("id").cloned().unwrap_or_default();
    ws.protocols(["binary"]).on_upgrade(move |socket| async move {
        let c = on_ui({
            let id = id.clone();
            move || {
                crate::views::sort::touch(CONNS, &id);
                let c = item(CONNS, &id)?;
                let route = routes::Route::from_json(&c["route"]);
                let server = match &route {
                    routes::Route::Ssh { server_id } => ssh_with_password(server_id),
                    _ => None,
                };
                Some((c, route, server))
            }
        })
        .await
        .ok()
        .flatten();
        let Some((c, route, server)) = c else {
            return close(socket, 4404, "Connection not found").await;
        };
        let host = s(&c, "host").to_string();
        let port = core::n(&c, "port") as u16;
        let opened = tokio::task::spawn_blocking(move || routes::open(&route, cf::Kind::Vnc, &host, port, server)).await;
        match opened {
            Ok(Ok(o)) => bridge(socket, o).await,
            Ok(Err(e)) => close(socket, 4502, &e).await,
            Err(_) => close(socket, 4500, "The route could not be opened.").await,
        }
    })
}

async fn close(mut socket: WebSocket, code: u16, reason: &str) {
    // a close reason is at most 123 bytes
    let mut r: String = reason.chars().take(110).collect();
    while r.len() > 120 {
        r.pop();
    }
    let _ = socket.send(Message::Close(Some(axum::extract::ws::CloseFrame { code, reason: r.into() }))).await;
}

/// Pipes the WebSocket and the TCP connection of the screen until either side goes; the route's guard (a tunnel or
/// a cloudflared process) lives as long as this.
async fn bridge(mut socket: WebSocket, o: routes::Opened) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let guard = o.guard;
    let mut tcp = match tokio::time::timeout(Duration::from_secs(15), tokio::net::TcpStream::connect((o.host.as_str(), o.port))).await {
        Ok(Ok(t)) => t,
        Ok(Err(e)) => return close(socket, 4502, &format!("{}:{}: {e}", o.host, o.port)).await,
        Err(_) => return close(socket, 4504, &format!("{}:{} did not answer.", o.host, o.port)).await,
    };
    let _ = tcp.set_nodelay(true);
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        tokio::select! {
            n = tcp.read(&mut buf) => match n {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if socket.send(Message::Binary(buf[..n].to_vec().into())).await.is_err() {
                        break;
                    }
                }
            },
            msg = socket.recv() => match msg {
                Some(Ok(Message::Binary(b))) => {
                    if tcp.write_all(&b).await.is_err() {
                        break;
                    }
                }
                Some(Ok(Message::Text(t))) => {
                    if tcp.write_all(t.as_bytes()).await.is_err() {
                        break;
                    }
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                _ => {}
            },
        }
    }
    let _ = socket.send(Message::Close(None)).await;
    drop(guard);
}
