//! The Help panel of the SSH menu, beside the terminal (F1 / Ctrl+Shift+H, the ? button): ready commands and scripts
//! for maintaining servers, runbooks, a visual health report, one command on several servers, and an agent CLI that
//! writes a command from plain words. A command goes to the terminal as a paste, WITHOUT Enter, so it can be checked
//! first; parameters are asked in a small form (pre-filled from the server's variables); a dangerous one asks once
//! more; a program the server lacks, or a root the login cannot get, is said before it is sent. The data and its
//! rules are in src/sshhelp/.
use crate::app;
use crate::remote::dialogs;
use crate::rt;
use crate::sshhelp::{self as sh, ai, catalog, health, probe::Probe, Family, Snippet};
use crate::ui::{self, esc, find};
use crate::views::services::linux::{bar, host, widgets};
use raven::*;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// How many command cards show before "Show more".
const PAGE: usize = 30;
const TABS: [(&str, &str, &str, &str); 5] = [
    ("cmd", "\u{f120}", "Commands", "Perintah"),
    ("rb", "\u{f0ae}", "Runbooks", "Runbook"),
    ("health", "\u{f21e}", "Health", "Kesehatan"),
    ("multi", "\u{f233}", "Several servers", "Banyak server"),
    ("ai", "\u{f0eb}", "AI", "AI"),
];

#[derive(Default)]
struct H {
    built: bool,
    root: Rid,
    shown: bool,
    tab: String,
    query: String,
    /// "all", "fav", "recent", "mine" or a category key
    cat: String,
    limit: usize,
    expanded: HashSet<String>,
    /// the server of the active SSH tab, and whether its session is live
    server: Option<String>,
    live: bool,
    probes: HashMap<String, Probe>,
    probing: HashSet<String>,
    probe_err: HashMap<String, String>,
    runbook: Option<String>,
    health: HashMap<String, (health::Report, String)>,
    health_busy: Option<String>,
    health_err: Option<String>,
    multi_sel: HashSet<String>,
    multi_cmd: String,
    multi_root: bool,
    /// server id -> (name, None while it runs | Ok((code, output)) | Err)
    multi_res: Vec<(String, String, Option<Result<(i32, String), String>>)>,
    ai_agents: Vec<String>,
    ai_agent: usize,
    ai_req: String,
    ai_answer: Option<ai::Answer>,
    ai_running: bool,
    ai_stop: Arc<AtomicBool>,
    ai_err: String,
}

thread_local! {
    static S: RefCell<H> = RefCell::new(H { tab: "cmd".into(), cat: "all".into(), limit: PAGE, ..Default::default() });
}

fn st<R>(f: impl FnOnce(&mut H) -> R) -> R {
    S.with(|s| f(&mut s.borrow_mut()))
}

fn w(name: &str) -> Rid {
    find(st(|s| s.root), name)
}

/// The language of the panel: the one of Help ("id" by default).
fn lang() -> String {
    if app::with(|a| a.setting_str("helpLang", "id")) == "en" {
        "en".into()
    } else {
        "id".into()
    }
}

fn tr(en: &str, id: &str) -> String {
    if lang() == "id" {
        id.to_string()
    } else {
        en.to_string()
    }
}

/// Text for an XML attribute, line breaks kept.
fn x(t: &str) -> String {
    esc(t).replace('\n', "&#10;")
}

fn hex(kind: &str) -> &'static str {
    widgets::status_hex(kind)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// "2026-11-17 21:49", local time.
fn now_text() -> String {
    let (y, mo, d, h, mi, _, _) = crate::views::settings::local::time::local_fields(now_ms());
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}")
}

// ---------- data ----------

fn custom() -> Vec<Snippet> {
    let mut v: Vec<Snippet> = app::with(|a| a.store.items(sh::COLLECTION)).into_iter().filter_map(|x| serde_json::from_value(x).ok()).collect();
    v.sort_by(|a, b| crate::views::sort::natural_cmp(a.title.get("en"), b.title.get("en")));
    v
}

fn favorites() -> Vec<String> {
    app::with(|a| a.store.setting(sh::FAVORITES)).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}

fn server_name(id: &str) -> String {
    crate::remote::find_server(id).map(|s| s["name"].as_str().unwrap_or("").to_string()).unwrap_or_default()
}

fn server_vars(id: &str) -> HashMap<String, String> {
    crate::remote::find_server(id).and_then(|s| s.get(sh::VARS).cloned()).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}

fn set_server_vars(id: &str, vars: &HashMap<String, String>) {
    if let Some(mut s) = crate::remote::find_server(id) {
        s[sh::VARS] = json!(vars);
        app::with(|a| a.store.put("servers", id, &s));
    }
}

fn family() -> Family {
    st(|s| s.server.as_ref().and_then(|id| s.probes.get(id)).map(|p| p.family)).unwrap_or_default()
}

fn probe_now() -> Option<Probe> {
    st(|s| s.server.as_ref().and_then(|id| s.probes.get(id).cloned()))
}

/// A command reference of a card: a snippet id, "rb:<runbook>:<step>", "hist:<id>" or "ai".
fn resolve(r: &str) -> Option<Snippet> {
    if let Some(rest) = r.strip_prefix("rb:") {
        let (rid, i) = rest.rsplit_once(':')?;
        let rb = catalog::get().runbooks.iter().find(|b| b.id == rid)?;
        return rb.steps.get(i.parse::<usize>().ok()?).map(|s| s.as_snippet(r.to_string()));
    }
    if let Some(hid) = r.strip_prefix("hist:") {
        let h = app::with(|a| a.store.items(sh::HISTORY)).into_iter().find(|v| v["id"].as_str() == Some(hid))?;
        let cmd = h["cmd"].as_str().unwrap_or("").to_string();
        let title = h["title"].as_str().unwrap_or("").to_string();
        return Some(Snippet { id: r.into(), title: sh::Text { en: title.clone(), id: title }, cmd, ..Default::default() });
    }
    if r == "ai" {
        let a = st(|s| s.ai_answer.clone())?;
        let req = st(|s| s.ai_req.clone());
        return Some(Snippet { id: "ai".into(), title: sh::Text { en: req.clone(), id: req }, cmd: a.command, danger: a.danger, sudo: a.sudo, ..Default::default() });
    }
    catalog::get().snippets.iter().find(|s| s.id == r).cloned().or_else(|| custom().into_iter().find(|s| s.id == r))
}

// ---------- the panel ----------

/// Builds the panel into its host (ui/ssh.xml "ssh.help") once.
pub fn build(host: Rid) {
    if st(|s| s.built) {
        return;
    }
    let xml = r#"<Border Class="panel" Padding="10">
 <VBox Spacing="8">
  <HBox Spacing="4">
    <Label Text="&#xf059;" TextSize="15" Slot.VAlign="Center"/>
    <Label Name="sh.title" Text="Help" TextSize="15" Slot.VAlign="Center"/>
    <Label Name="sh.server" Class="dim" Text="" Clip="true" Slot.Fill="1" Slot.VAlign="Center"/>
    <Button Name="sh.lang-id" Text="ID" Style="Flat" Tooltip="Bahasa Indonesia" OnClicked="sh.lang:id"/>
    <Button Name="sh.lang-en" Text="EN" Style="Flat" Tooltip="English" OnClicked="sh.lang:en"/>
    <Button Name="sh.notes" Text="&#xf249;" Style="Flat" Metric.FontSize="14" OnClicked="sh.notes"/>
    <Button Name="sh.vars" Text="&#xf1de;" Style="Flat" Metric.FontSize="14" OnClicked="sh.vars"/>
    <Button Text="&#xf00d;" Style="Flat" Tooltip="Close (F1)" OnClicked="sshhelp.toggle"/>
  </HBox>
  <HBox Spacing="6">
    <Label Name="sh.distro" Class="muted" Wrap="true" Text="" Slot.Fill="1" Slot.VAlign="Center"/>
    <Button Name="sh.reprobe" Text="&#xf021;" Style="Flat" OnClicked="sh.reprobe"/>
  </HBox>
  <WrapBox Name="sh.tabs" Spacing="4"/>
  <VBox Name="sh.cmdbar" Spacing="6">
    <TextInput Name="sh.search" Placeholder="Search…"/>
    <HBox Spacing="4">
      <ComboBox Name="sh.cat" Slot.Fill="1"/>
      <Button Name="sh.add" Text="&#xf067;" Style="Flat" OnClicked="sh.add"/>
      <Button Name="sh.import" Text="&#xf019;" Style="Flat" OnClicked="sh.import"/>
      <Button Name="sh.export" Text="&#xf093;" Style="Flat" OnClicked="sh.export"/>
    </HBox>
  </VBox>
  <ScrollBox Name="sh.scroll" Slot.Fill="1"><VBox Name="sh.body" Spacing="8" Slot.Padding="0,0,8,0"/></ScrollBox>
 </VBox>
</Border>"#;
    let root = ui::add_xml(host, xml);
    st(|s| {
        s.root = root;
        s.built = true;
    });
    ui::on_text_changed(w("sh.search"), |t| {
        st(|s| {
            s.query = t.trim().to_string();
            s.limit = PAGE;
        });
        render_body();
    });
    dialogs::on_combo(w("sh.cat"), |i| {
        let key = cat_keys().get(i.max(0) as usize).cloned().unwrap_or_else(|| "all".into());
        st(|s| {
            s.cat = key;
            s.limit = PAGE;
        });
        render_body();
    });
    wire();
    render();
}

/// The category keys of the dropdown, in order.
fn cat_keys() -> Vec<String> {
    let mut v: Vec<String> = vec!["all".into(), "fav".into(), "recent".into(), sh::MINE.into()];
    v.extend(catalog::get().categories.iter().map(|c| c.key.clone()));
    v
}

fn cat_label(key: &str) -> String {
    match key {
        "all" => tr("\u{f0c9}  All commands", "\u{f0c9}  Semua perintah"),
        "fav" => tr("\u{f005}  Favourites", "\u{f005}  Favorit"),
        "recent" => tr("\u{f1da}  Recently sent", "\u{f1da}  Riwayat kirim"),
        k if k == sh::MINE => tr("\u{f007}  My snippets", "\u{f007}  Punya saya"),
        k => catalog::get().categories.iter().find(|c| c.key == k).map(|c| format!("{}  {}", c.icon, c.title.get(&lang()))).unwrap_or_else(|| k.to_string()),
    }
}

/// Re-reads the texts of the frame (language) and the body.
pub fn render() {
    if !st(|s| s.built) {
        return;
    }
    let l = lang();
    for code in ["id", "en"] {
        ui::set_attr(w(&format!("sh.lang-{code}")), "Style", if code == l { "Primary" } else { "Flat" });
    }
    ui::set_text(w("sh.title"), &tr("Help", "Bantuan"));
    ui::set_attr(w("sh.notes"), "Tooltip", &tr("Save the terminal output to Notes", "Simpan output terminal ke Notes"));
    ui::set_attr(w("sh.vars"), "Tooltip", &tr("Variables of this server (filled into the commands)", "Variabel server ini (diisikan ke perintah)"));
    ui::set_attr(w("sh.reprobe"), "Tooltip", &tr("Check the server again (distro, programs, sudo)", "Cek server lagi (distro, program, sudo)"));
    ui::set_attr(w("sh.search"), "Placeholder", &tr("Search commands… (disk, nginx, port, penuh)", "Cari perintah… (disk, nginx, port, full)"));
    ui::set_attr(w("sh.add"), "Tooltip", &tr("Add a snippet of your own", "Tambah perintah sendiri"));
    ui::set_attr(w("sh.import"), "Tooltip", &tr("Import snippets (JSON)", "Impor perintah (JSON)"));
    ui::set_attr(w("sh.export"), "Tooltip", &tr("Export my snippets (JSON)", "Ekspor perintah saya (JSON)"));
    let keys = cat_keys();
    let cur = st(|s| s.cat.clone());
    let labels: Vec<String> = keys.iter().map(|k| cat_label(k).replace('|', "/")).collect();
    dialogs::set_combo_items(w("sh.cat"), &labels, keys.iter().position(|k| *k == cur).unwrap_or(0) as i32);
    render_tabs();
    render_head();
    render_body();
}

fn render_tabs() {
    let tabs = w("sh.tabs");
    ui::clear(tabs);
    let cur = st(|s| s.tab.clone());
    let id = lang() == "id";
    for (k, icon, en, idn) in TABS {
        ui::add_xml(tabs, &format!(r#"<Button Text="{icon}  {}" Style="{}" OnClicked="sh.tab:{k}"/>"#, esc(if id { idn } else { en }), if cur == k { "Primary" } else { "Flat" }));
    }
    ui::visible(w("sh.cmdbar"), cur == "cmd");
}

/// The server line: its name, its distro, what the probe found.
fn render_head() {
    let (server, live, probing, err) = st(|s| (s.server.clone(), s.live, s.server.as_ref().is_some_and(|i| s.probing.contains(i)), s.server.as_ref().and_then(|i| s.probe_err.get(i).cloned())));
    let name = server.as_deref().map(server_name).unwrap_or_default();
    ui::set_text(w("sh.server"), &if name.is_empty() { String::new() } else { format!("· {name}") });
    ui::visible(w("sh.notes"), live);
    ui::visible(w("sh.vars"), server.is_some());
    ui::visible(w("sh.reprobe"), server.is_some() && !probing);
    let p = probe_now();
    let text = match (&server, &p) {
        (None, _) => tr("No server open: commands can be copied; connect a server to send them.", "Belum ada server dibuka: perintah bisa disalin; hubungkan server untuk mengirimnya."),
        (Some(_), _) if probing => tr("Checking the server…", "Memeriksa server…"),
        (Some(_), Some(p)) => {
            let who = if p.root { "root".to_string() } else if p.sudo_nopass { format!("{} · sudo", p.user) } else if p.sudo { format!("{} · sudo ({})", p.user, tr("password", "password")) } else { format!("{} · {}", p.user, tr("no sudo", "tanpa sudo")) };
            let fam = if p.family == Family::Unknown { tr("commands for apt and dnf both shown", "perintah apt dan dnf ditampilkan") } else { p.family.manager().to_string() };
            format!("\u{f17c}  {} · {fam} · {who}", if p.pretty.is_empty() { "Linux".into() } else { p.pretty.clone() })
        }
        (Some(_), None) => match err {
            Some(e) => format!("{} {e}", tr("Not detected (both apt and dnf variants are shown):", "Tidak terdeteksi (varian apt dan dnf ditampilkan):")),
            None if !live => tr("Not connected: both apt and dnf variants are shown.", "Belum terhubung: varian apt dan dnf ditampilkan."),
            None => String::new(),
        },
    };
    ui::set_text(w("sh.distro"), &text);
}

fn render_body() {
    if !st(|s| s.built && s.shown) {
        return;
    }
    let body = w("sh.body");
    ui::clear(body);
    match st(|s| s.tab.clone()).as_str() {
        "rb" => render_runbooks(body),
        "health" => render_health(body),
        "multi" => render_multi(body),
        "ai" => render_ai(body),
        _ => render_commands(body),
    }
}

// ---------- commands ----------

fn render_commands(body: Rid) {
    let (cat, query, limit, expanded) = st(|s| (s.cat.clone(), s.query.clone(), s.limit, s.expanded.clone()));
    let l = lang();
    if cat == "recent" {
        return render_history(body, &query);
    }
    let favs = favorites();
    let mut list: Vec<Snippet> = match cat.as_str() {
        "fav" => catalog::get().snippets.iter().cloned().chain(custom()).filter(|s| favs.contains(&s.id)).collect(),
        k if k == sh::MINE => custom(),
        "all" => custom().into_iter().chain(catalog::get().snippets.iter().cloned()).collect(),
        k => custom().into_iter().filter(|s| s.cat == k).chain(catalog::get().snippets.iter().filter(|s| s.cat == k).cloned()).collect(),
    };
    if !query.is_empty() {
        list.retain(|s| sh::matches(&s.haystack(), &query));
    }
    if list.is_empty() {
        let msg = match cat.as_str() {
            "fav" => tr("No favourites yet: click the star of a command.", "Belum ada favorit: klik bintang pada perintah."),
            k if k == sh::MINE && query.is_empty() => tr("No snippets of your own yet. + adds one; they sync to your other machines with Settings › Sync.", "Belum ada perintah sendiri. Tombol + untuk menambah; ikut tersinkron ke mesin lain lewat Settings › Sync."),
            _ => tr("Nothing matches. Try other words, or ask the AI tab to write it.", "Tidak ada yang cocok. Coba kata lain, atau minta tab AI menuliskannya."),
        };
        ui::add_xml(body, &format!(r#"<Label Class="dim" Wrap="true" Text="{}" Slot.Padding="4"/>"#, x(&msg)));
        return;
    }
    let total = list.len();
    let fam = family();
    let p = probe_now();
    for s in list.iter().take(limit) {
        ui::add_xml(body, &card(s, &s.id, &l, fam, p.as_ref(), favs.contains(&s.id), expanded.contains(&s.id), true));
    }
    if total > limit {
        ui::add_xml(body, &format!(r#"<Button Text="{}" Style="Flat" OnClicked="sh.more" Slot.HAlign="Center"/>"#, x(&format!("{} ({})", tr("Show more", "Tampilkan lagi"), total - limit))));
    }
}

/// The card of a command (a snippet, a runbook step, a line of history, the AI's answer).
#[allow(clippy::too_many_arguments)]
fn card(s: &Snippet, r: &str, l: &str, fam: Family, p: Option<&Probe>, fav: bool, open: bool, full: bool) -> String {
    let er = esc(r);
    let mut out = String::from(r#"<Border Class="card" Padding="10"><VBox Spacing="5">"#);
    if full {
        let icon = catalog::get().categories.iter().find(|c| c.key == s.cat).map(|c| c.icon.clone()).unwrap_or_else(|| "\u{f007}".into());
        let mut badges = String::new();
        if s.danger {
            badges.push_str(&format!(r#"<Label Text="{}" Color="{}" Slot.VAlign="Center"/>"#, x(&tr("\u{f071} danger", "\u{f071} bahaya")), hex("bad")));
        }
        if s.sudo {
            badges.push_str(&format!(r#"<Label Text="sudo" Color="{}" Slot.VAlign="Center"/>"#, hex("warn")));
        }
        if s.is_script() {
            badges.push_str(r#"<Label Text="script" Class="muted" Slot.VAlign="Center"/>"#);
        }
        if s.custom {
            badges.push_str(&format!(r#"<Label Text="{}" Class="muted" Slot.VAlign="Center"/>"#, x(&tr("mine", "saya"))));
        }
        out.push_str(&format!(
            r#"<HBox Spacing="6"><Label Text="{}" Class="dim" Slot.VAlign="Center"/><Label Text="{}" Wrap="true" Slot.Fill="1" Slot.VAlign="Center"/>{badges}</HBox>"#,
            esc(&icon),
            x(s.title.get(l))
        ));
        let desc = s.desc.get(l);
        if !desc.is_empty() {
            out.push_str(&format!(r#"<Label Class="dim" Wrap="true" Text="{}"/>"#, x(desc)));
        }
    }
    let vars = variants_of(s, fam);
    for (vi, (label, cmd)) in vars.iter().enumerate() {
        if !label.is_empty() {
            out.push_str(&format!(r#"<Label Class="muted" Text="{}"/>"#, x(label)));
        }
        let lines: Vec<&str> = cmd.lines().collect();
        let shown = if lines.len() > 10 && !open { format!("{}\n… {} {}", lines[..8].join("\n"), lines.len() - 8, tr("more lines", "baris lagi")) } else { cmd.clone() };
        out.push_str(&format!(r#"<Border Class="chip" Padding="8,6"><Label Class="mono" Wrap="true" Text="{}"/></Border>"#, x(&shown)));
        if vars.len() > 1 {
            out.push_str(&format!(
                r#"<WrapBox Spacing="2"><Button Text="&#xf0c5;" Style="Flat" Tooltip="{}" OnClicked="sh.copy:{er}#{vi}"/><Button Text="&#xf1d8;  {}" Style="Flat" Tooltip="{}" OnClicked="sh.send:{er}#{vi}"/></WrapBox>"#,
                x(&tr("Copy this variant", "Salin varian ini")),
                x(&tr("Send", "Kirim")),
                x(&tr("Type it into the terminal (no Enter)", "Ketik ke terminal (tanpa Enter)"))
            ));
        }
    }
    // what the server lacks
    if let Some(p) = p {
        let probs = crate::sshhelp::probe::problems(p, &s.needs, s.sudo);
        if !probs.is_empty() {
            let (prog, root): (Vec<&String>, Vec<&String>) = probs.iter().partition(|x| x.as_str() != "sudo");
            let mut msg = String::new();
            if !prog.is_empty() {
                msg.push_str(&format!("{} {}", tr("\u{f071} Not on this server:", "\u{f071} Tidak ada di server ini:"), prog.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")));
            }
            if !root.is_empty() {
                if !msg.is_empty() {
                    msg.push_str(" · ");
                }
                msg.push_str(&tr("needs root, but this login is not root and has no sudo", "butuh root, tapi login ini bukan root dan tanpa sudo"));
            }
            out.push_str(&format!(r#"<Label Wrap="true" Color="{}" Text="{}"/>"#, hex("warn"), x(&msg)));
        }
    }
    // the actions
    let star = if fav { ("\u{f005}", tr("Remove from favourites", "Hapus dari favorit")) } else { ("\u{f006}", tr("Add to favourites", "Tambah ke favorit")) };
    let single = vars.len() == 1;
    let mut actions = String::new();
    if single {
        actions.push_str(&format!(r#"<Button Text="&#xf1d8;  {}" Style="Primary" Tooltip="{}" OnClicked="sh.send:{er}#0"/>"#, x(&tr("Send", "Kirim")), x(&tr("Type it into the terminal, without Enter: check it, then press Enter", "Ketik ke terminal tanpa Enter: periksa dulu, lalu tekan Enter"))));
        actions.push_str(&format!(r#"<Button Text="&#xf0c5;" Style="Flat" Tooltip="{}" OnClicked="sh.copy:{er}#0"/>"#, x(&tr("Copy", "Salin"))));
    }
    if full && !r.starts_with("hist:") && r != "ai" {
        actions.push_str(&format!(r#"<Button Text="{}" Style="Flat" Tooltip="{}" OnClicked="sh.fav:{er}"/>"#, star.0, x(&star.1)));
    }
    if !s.explain.is_empty() {
        actions.push_str(&format!(r#"<Button Text="&#xf05a;" Style="{}" Tooltip="{}" OnClicked="sh.explain:{er}"/>"#, if open { "Primary" } else { "Flat" }, x(&tr("Explain each part", "Jelaskan tiap bagian"))));
    }
    actions.push_str(&format!(r#"<Button Text="&#xf017;" Style="Flat" Tooltip="{}" OnClicked="sh.cron:{er}#0"/>"#, x(&tr("Schedule with cron (Cron Jobs menu)", "Jadwalkan dengan cron (menu Cron Jobs)"))));
    actions.push_str(&format!(r#"<Button Text="&#xf0e8;" Style="Flat" Tooltip="{}" OnClicked="sh.multi:{er}#0"/>"#, x(&tr("Run on several servers", "Jalankan di banyak server"))));
    if full {
        actions.push_str(&format!(r#"<Button Text="&#xf142;" Style="Flat" Tooltip="{}" OnClicked="sh.menu:{er}"/>"#, x(&tr("More", "Lainnya"))));
    }
    out.push_str(&format!(r#"<WrapBox Spacing="2">{actions}</WrapBox>"#));
    if open && !s.explain.is_empty() {
        let mut ex = String::new();
        for part in &s.explain {
            ex.push_str(&format!(r#"<HBox Spacing="8"><Label Class="mono" Text="{}" Color="{}" Slot.VAlign="Top"/><Label Wrap="true" Class="dim" Text="{}" Slot.Fill="1"/></HBox>"#, x(&part.part), hex("good"), x(part.text(l))));
        }
        out.push_str(&format!(r#"<VBox Spacing="4" Slot.Padding="4,2,0,0">{ex}</VBox>"#));
    }
    out.push_str("</VBox></Border>");
    out
}

fn variants_of(s: &Snippet, fam: Family) -> Vec<(&'static str, String)> {
    sh::variants(&s.cmd, &s.debian, &s.rhel, fam)
}

fn render_history(body: Rid, query: &str) {
    let server = st(|s| s.server.clone());
    let mut list = app::with(|a| a.store.items(sh::HISTORY));
    list.sort_by_key(|v| std::cmp::Reverse(v["at"].as_i64().unwrap_or(0)));
    let mut seen = HashSet::new();
    let shown: Vec<Value> = list
        .into_iter()
        .filter(|v| server.as_deref().is_none_or(|s| v["server"].as_str() == Some(s)))
        .filter(|v| query.is_empty() || sh::matches(&format!("{} {}", v["title"].as_str().unwrap_or(""), v["cmd"].as_str().unwrap_or("")), query))
        .filter(|v| seen.insert(v["cmd"].as_str().unwrap_or("").to_string()))
        .take(40)
        .collect();
    if shown.is_empty() {
        ui::add_xml(body, &format!(r#"<Label Class="dim" Wrap="true" Text="{}" Slot.Padding="4"/>"#, x(&tr("Nothing sent from this panel to this server yet.", "Belum ada perintah yang dikirim dari panel ini ke server ini."))));
        return;
    }
    let l = lang();
    for v in shown {
        let r = format!("hist:{}", v["id"].as_str().unwrap_or(""));
        let Some(s) = resolve(&r) else { continue };
        let when = v["at"].as_i64().map(|t| crate::views::services::linux::cron::relative(t, now_ms())).unwrap_or_default();
        ui::add_xml(body, &format!(r#"<Label Class="muted" Text="{}"/>"#, x(&format!("{} · {when}", s.title.get(&l)))));
        ui::add_xml(body, &card(&s, &r, &l, Family::Unknown, None, false, false, false));
    }
    ui::add_xml(body, &format!(r#"<Button Text="&#xf1f8;  {}" Style="Flat" OnClicked="sh.clear-history" Slot.HAlign="Center"/>"#, x(&tr("Clear the history", "Hapus riwayat"))));
}

// ---------- runbooks ----------

fn rb_key(rid: &str) -> String {
    format!("{}|{rid}", st(|s| s.server.clone()).unwrap_or_else(|| "-".into()))
}

fn rb_done(rid: &str) -> HashSet<usize> {
    { let k = rb_key(rid); app::with(|a| a.store.items(sh::RUNBOOKS)).into_iter().find(|v| v["id"].as_str() == Some(k.as_str())) }.and_then(|v| serde_json::from_value::<Vec<usize>>(v["done"].clone()).ok()).unwrap_or_default().into_iter().collect()
}

fn render_runbooks(body: Rid) {
    let l = lang();
    let open = st(|s| s.runbook.clone());
    let Some(rb) = open.and_then(|id| catalog::get().runbooks.iter().find(|b| b.id == id)) else {
        ui::add_xml(body, &format!(r#"<Label Class="dim" Wrap="true" Text="{}"/>"#, x(&tr("Step-by-step checks for common problems: from the cheapest check to the fix. Tick the steps you have done (kept per server).", "Langkah pemeriksaan untuk masalah umum: dari cek termurah sampai perbaikan. Centang langkah yang sudah dikerjakan (disimpan per server)."))));
        for b in &catalog::get().runbooks {
            let done = rb_done(&b.id).len().min(b.steps.len());
            ui::add_xml(
                body,
                &format!(
                    r#"<Border Class="card" Padding="10"><VBox Spacing="4">
  <HBox Spacing="8"><Label Text="{}" Color="{}" Slot.VAlign="Center"/><Label Text="{}" Wrap="true" Slot.Fill="1" Slot.VAlign="Center"/><Label Class="muted" Text="{done}/{}" Slot.VAlign="Center"/></HBox>
  <Label Class="dim" Wrap="true" Text="{}"/>
  <WrapBox Spacing="4"><Button Text="&#xf04b;  {}" Style="Primary" OnClicked="sh.rb:{}"/></WrapBox>
</VBox></Border>"#,
                    esc(if b.icon.is_empty() { "\u{f0ae}" } else { &b.icon }),
                    hex(if done == 0 { "" } else if done >= b.steps.len() { "good" } else { "warn" }),
                    x(b.title.get(&l)),
                    b.steps.len(),
                    x(b.desc.get(&l)),
                    x(&if done == 0 { tr("Start", "Mulai") } else { tr("Continue", "Lanjutkan") }),
                    esc(&b.id)
                ),
            );
        }
        return;
    };
    let done = rb_done(&rb.id);
    ui::add_xml(
        body,
        &format!(
            r#"<VBox Spacing="4"><HBox Spacing="6"><Button Text="&#xf060;" Style="Flat" Tooltip="{}" OnClicked="sh.rb:"/><Label Text="{}" TextSize="15" Wrap="true" Slot.Fill="1" Slot.VAlign="Center"/><Button Text="&#xf0e2;" Style="Flat" Tooltip="{}" OnClicked="sh.rb-reset:{}"/></HBox><Label Class="dim" Wrap="true" Text="{}"/><Label Class="muted" Text="{}"/></VBox>"#,
            x(&tr("All runbooks", "Semua runbook")),
            x(rb.title.get(&l)),
            x(&tr("Untick every step", "Hapus semua centang")),
            esc(&rb.id),
            x(rb.desc.get(&l)),
            x(&format!("{} {}/{}", tr("Done:", "Selesai:"), done.len().min(rb.steps.len()), rb.steps.len()))
        ),
    );
    let fam = family();
    let p = probe_now();
    for (i, step) in rb.steps.iter().enumerate() {
        let is_done = done.contains(&i);
        let r = format!("rb:{}:{i}", rb.id);
        let mut xml = format!(
            r#"<Border Class="card{}" Padding="10"><VBox Spacing="5">
  <Checkbox Name="sh.step:{}" Text="{}" Checked="{is_done}"/>
  <Label Wrap="true" Class="dim" Text="{}"/>"#,
            if is_done { "" } else { " selected" },
            esc(&r),
            x(&format!("{}. {}", i + 1, step.title.get(&l))),
            x(step.text.get(&l))
        );
        if step.has_command() {
            let s = step.as_snippet(r.clone());
            let inner = card(&s, &r, &l, fam, p.as_ref(), false, false, false);
            xml.push_str(&inner);
        }
        let read = step.read.get(&l);
        if !read.is_empty() {
            xml.push_str(&format!(r#"<HBox Spacing="6"><Label Text="&#xf06e;" Color="{}" Slot.VAlign="Top"/><Label Wrap="true" Text="{}" Slot.Fill="1"/></HBox>"#, hex("good"), x(read)));
        }
        xml.push_str("</VBox></Border>");
        let c = ui::add_xml(body, &xml);
        let rid = rb.id.clone();
        ui::on_check(find(c, &format!("sh.step:{r}")), move |on| {
            let mut d = rb_done(&rid);
            if on {
                d.insert(i);
            } else {
                d.remove(&i);
            }
            let mut v: Vec<usize> = d.into_iter().collect();
            v.sort();
            let key = rb_key(&rid);
            app::with(|a| a.store.put(sh::RUNBOOKS, &key, &json!({ "id": key, "done": v })));
            rt::later(0.0, render_body);
        });
    }
}

// ---------- health ----------

fn render_health(body: Rid) {
    let l = lang();
    let (server, busy, err) = st(|s| (s.server.clone(), s.health_busy.clone(), s.health_err.clone()));
    let Some(id) = server else {
        ui::add_xml(body, &format!(r#"<Label Class="dim" Wrap="true" Text="{}"/>"#, x(&tr("Open a server's tab first: the check runs over its own SSH connection, in the background.", "Buka tab sebuah server dulu: pemeriksaan berjalan lewat koneksi SSH-nya sendiri, di belakang layar."))));
        return;
    };
    let running = busy.as_deref() == Some(id.as_str());
    let report = st(|s| s.health.get(&id).cloned());
    ui::add_xml(
        body,
        &format!(
            r#"<VBox Spacing="6"><Label Class="dim" Wrap="true" Text="{}"/><WrapBox Spacing="4">
  <Button Name="sh.hcheck" Text="&#xf21e;  {}" Style="Primary" Enabled="{}" OnClicked="sh.health"/>
  <Button Text="&#xf120;  {}" Style="Flat" Tooltip="{}" OnClicked="sh.health-term"/>
  <Button Text="&#xf249;  {}" Style="Flat" Enabled="{}" OnClicked="sh.health-note"/>
</WrapBox></VBox>"#,
            x(&tr("CPU, memory, swap, disks, inodes, failed services, pending updates and reboot, read in one go (read-only).", "CPU, memori, swap, disk, inode, service gagal, update tertunda dan reboot, dibaca sekali jalan (hanya baca).")),
            x(&if running { tr("Checking…", "Memeriksa…") } else { tr("Check the server", "Cek server") }),
            !running,
            x(&tr("In the terminal", "Di terminal")),
            x(&tr("Send the health script to the terminal instead", "Kirim script kesehatan ke terminal saja")),
            x(&tr("To Notes", "Ke Notes")),
            report.is_some()
        ),
    );
    if let Some(e) = err {
        ui::add_xml(body, &format!(r#"<Label Class="bad" Wrap="true" Text="{}"/>"#, x(&e)));
    }
    let Some((r, when)) = report else { return };
    let cards = health::cards(&r, &l);
    let overall = health::overall(&cards);
    let verdict = match overall {
        health::Level::Ok => tr("\u{f058}  All good", "\u{f058}  Semua baik"),
        health::Level::Warn => tr("\u{f071}  Needs attention", "\u{f071}  Perlu perhatian"),
        health::Level::Bad => tr("\u{f057}  Problems found", "\u{f057}  Ada masalah"),
        health::Level::Unknown => "?".into(),
    };
    ui::add_xml(body, &format!(r#"<HBox Spacing="8"><Label Text="{}" TextSize="15" Color="{}"/><Label Class="muted" Wrap="true" Text="{}" Slot.Fill="1" Slot.VAlign="Center"/></HBox>"#, x(&verdict), hex(overall.class()), x(&format!("{} · {} · {when}", r.host, r.os))));
    let grid = ui::add_xml(body, r#"<WrapBox Spacing="6"/>"#);
    for c in cards {
        ui::add_xml(
            grid,
            &format!(
                r#"<Border Class="card" Padding="10" Width="158"><VBox Spacing="3">
  <HBox Spacing="6"><Label Text="{}" Color="{}"/><Label Class="dim" Text="{}"/></HBox>
  <Label Text="{}" TextSize="17" Color="{}"/>
  <Label Class="muted" Wrap="true" Text="{}"/>
</VBox></Border>"#,
                c.icon,
                hex(c.level.class()),
                x(c.title.get(&l)),
                x(&c.value),
                hex(c.level.class()),
                x(&c.detail)
            ),
        );
    }
    if !r.top.is_empty() {
        let mut rows = String::new();
        for (cpu, mem, cmd) in &r.top {
            rows.push_str(&format!(r#"<HBox Spacing="8"><Label Class="mono" Text="{}" Slot.Fill="1" Clip="true"/><Label Class="mono dim" Text="{}"/></HBox>"#, x(cmd), x(&format!("CPU {cpu:>5.1}%  RAM {mem:>4.1}%"))));
        }
        ui::add_xml(body, &format!(r#"<Border Class="card" Padding="10"><VBox Spacing="3"><Label Class="dim" Text="{}"/>{rows}</VBox></Border>"#, x(&tr("Top processes (CPU)", "Proses teratas (CPU)"))));
    }
}

/// Connects a server for background work (asking to trust an unknown host key), then runs `then`.
fn with_host(id: &str, then: impl FnOnce() + 'static) {
    if host::status(id).connected {
        return then();
    }
    bar::connect_id(id, None, Box::new(move |ok| if ok { then() }));
}

fn run_health() {
    let Some(id) = st(|s| s.server.clone()) else { return };
    st(|s| {
        s.health_busy = Some(id.clone());
        s.health_err = None;
    });
    render_body();
    let id2 = id.clone();
    with_host(&id.clone(), move || {
        let id3 = id2.clone();
        widgets::task(
            &id2,
            |h| h.sh(health::SCRIPT, false, None, Duration::from_secs(90)).map(|o| o.stdout),
            move |r| {
                st(|s| s.health_busy = None);
                match r {
                    Ok(out) => {
                        let rep = health::parse(&out);
                        st(|s| s.health.insert(id3, (rep, now_text())));
                    }
                    Err(e) => st(|s| s.health_err = Some(e)),
                }
                render_body();
            },
        );
    });
    // a failed connection ends the wait too
    rt::later(1.0, move || {
        if st(|s| s.health_busy.as_deref() == Some(id.as_str())) && !host::status(&id).connected && !host::status(&id).connecting {
            st(|s| {
                s.health_busy = None;
                s.health_err = host::status(&id).error.or_else(|| Some(tr("Could not connect.", "Tidak bisa terhubung.")));
            });
            render_body();
        }
    });
}

// ---------- several servers ----------

fn render_multi(body: Rid) {
    let (sel, cmd, root, results) = st(|s| (s.multi_sel.clone(), s.multi_cmd.clone(), s.multi_root, s.multi_res.clone()));
    let running = results.iter().any(|r| r.2.is_none());
    let servers: Vec<bar::Machine> = bar::machines().into_iter().filter(|m| !m.local).collect();
    ui::add_xml(body, &format!(r#"<Label Class="dim" Wrap="true" Text="{}"/>"#, x(&tr("Runs one command on every server ticked, in parallel, over their own SSH connections; the outputs show side by side. Commands that never end (-f, top) stop after 2 minutes.", "Menjalankan satu perintah di semua server yang dicentang, paralel, lewat koneksi SSH masing-masing; hasilnya tampil berdampingan. Perintah yang tidak pernah selesai (-f, top) berhenti setelah 2 menit."))));
    if servers.is_empty() {
        ui::add_xml(body, &format!(r#"<Label Class="dim" Text="{}"/>"#, x(&tr("No SSH servers saved yet.", "Belum ada server SSH tersimpan."))));
        return;
    }
    let list = ui::add_xml(body, r#"<Border Class="card" Padding="8"><VBox Spacing="4"><WrapBox Name="sh.mlist" Spacing="8"/></VBox></Border>"#);
    let wrap = find(list, "sh.mlist");
    for m in &servers {
        let c = ui::add_xml(wrap, &format!(r#"<HBox Spacing="4"><Label Text="●" Color="{}" Slot.VAlign="Center"/><Checkbox Name="sh.m:{}" Text="{}" Checked="{}"/></HBox>"#, esc(&m.color), esc(&m.id), esc(&m.name), sel.contains(&m.id)));
        let id = m.id.clone();
        ui::on_check(find(c, &format!("sh.m:{}", m.id)), move |on| {
            st(|s| {
                if on {
                    s.multi_sel.insert(id.clone());
                } else {
                    s.multi_sel.remove(&id);
                }
            });
        });
    }
    ui::add_xml(find(list, "sh.mlist"), &format!(r#"<Button Text="{}" Style="Flat" OnClicked="sh.mall"/>"#, x(&tr("All / none", "Semua / tidak ada"))));
    let ed = ui::add_xml(body, &format!(r#"<TextEditor Name="sh.mcmd" Height="96" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12" Text="{}" Placeholder="{}"/>"#, x(&cmd), x(&tr("The command, e.g. df -h /", "Perintahnya, mis. df -h /"))));
    ui::on_editor_changed(ed, move || {
        let t = ui::editor_text(ed);
        st(|s| s.multi_cmd = t);
    });
    let row = ui::add_xml(
        body,
        &format!(
            r#"<WrapBox Spacing="6"><Checkbox Name="sh.mroot" Text="{}" Checked="{root}"/><Button Text="&#xf04b;  {}" Style="Primary" Enabled="{}" OnClicked="sh.mrun"/><Button Text="&#xf0c5;" Style="Flat" Tooltip="{}" Enabled="{}" OnClicked="sh.mcopy"/><Button Text="&#xf249;" Style="Flat" Tooltip="{}" Enabled="{}" OnClicked="sh.mnote"/></WrapBox>"#,
            x(&tr("As root (sudo)", "Sebagai root (sudo)")),
            x(&if running { tr("Running…", "Berjalan…") } else { tr("Run", "Jalankan") }),
            !running,
            x(&tr("Copy every result", "Salin semua hasil")),
            !results.is_empty() && !running,
            x(&tr("Save the results to Notes", "Simpan hasil ke Notes")),
            !results.is_empty() && !running
        ),
    );
    ui::on_check(find(row, "sh.mroot"), |on| st(|s| s.multi_root = on));
    for (_, name, r) in results {
        let (dot, status, out) = match &r {
            None => (hex(""), tr("running…", "berjalan…"), String::new()),
            Some(Ok((0, o))) => (hex("good"), "exit 0".to_string(), o.clone()),
            Some(Ok((c, o))) => (hex("bad"), format!("exit {c}"), o.clone()),
            Some(Err(e)) => (hex("bad"), tr("failed", "gagal"), e.clone()),
        };
        let tail = crate::views::services::linux::tail_lines(&out, 30);
        ui::add_xml(
            body,
            &format!(
                r#"<Border Class="card" Padding="10"><VBox Spacing="4"><HBox Spacing="6"><Label Text="●" Color="{dot}"/><Label Text="{}" Slot.Fill="1"/><Label Class="muted" Text="{}"/></HBox>{}</VBox></Border>"#,
                esc(&name),
                x(&status),
                if tail.trim().is_empty() { String::new() } else { format!(r#"<Label Class="mono" Wrap="true" Text="{}"/>"#, x(&tail)) }
            ),
        );
    }
}

fn run_multi() {
    let (sel, cmd, root) = st(|s| (s.multi_sel.clone(), s.multi_cmd.trim().to_string(), s.multi_root));
    if cmd.is_empty() {
        return crate::views::toast_error(&tr("Write the command first.", "Tulis perintahnya dulu."));
    }
    let servers: Vec<bar::Machine> = bar::machines().into_iter().filter(|m| !m.local && sel.contains(&m.id)).collect();
    if servers.is_empty() {
        return crate::views::toast_error(&tr("Tick at least one server.", "Centang minimal satu server."));
    }
    let names = servers.iter().map(|m| m.name.clone()).collect::<Vec<_>>().join(", ");
    if sh::looks_dangerous(&cmd) && !ui::confirm(app::window(), &tr("Run a dangerous command?", "Jalankan perintah berbahaya?"), &format!("{}\n\n{cmd}\n\n{}: {names}", tr("This command can change or remove things:", "Perintah ini bisa mengubah atau menghapus sesuatu:"), tr("On", "Di"))) {
        return;
    }
    let script = if root { sh::strip_sudo(&cmd) } else { cmd.clone() };
    st(|s| s.multi_res = servers.iter().map(|m| (m.id.clone(), m.name.clone(), None)).collect());
    render_body();
    for m in servers {
        let id = m.id.clone();
        let script = script.clone();
        let finish = move |id: &str, r: Result<(i32, String), String>| {
            let id = id.to_string();
            st(|s| {
                if let Some(x) = s.multi_res.iter_mut().find(|x| x.0 == id) {
                    x.2 = Some(r);
                }
            });
            render_body();
        };
        let run = move |id: String, script: String| {
            let id2 = id.clone();
            widgets::task(
                &id,
                move |h| h.sh(&script, root, None, Duration::from_secs(120)).map(|o| (o.code, format!("{}{}{}", o.stdout, if o.stderr.trim().is_empty() { "" } else { "\n" }, o.stderr))),
                move |r| finish(&id2, r),
            );
        };
        if host::status(&id).connected {
            run(id, script);
            continue;
        }
        // connect in the background, without questions: an unknown host key is reported instead
        let Some(target) = bar::target_of(&id) else { continue };
        let id2 = id.clone();
        crate::remote::background(
            move || host::connect(&id2, target, None).map(|_| ()).map_err(|e| match e {
                host::Error::HostKey(_) => "Unknown host key: click Test on this server's card once to trust it.".to_string(),
                e => e.to_string(),
            }),
            move |r: Result<(), String>| match r {
                Ok(()) => run(id, script),
                Err(e) => {
                    st(|s| {
                        if let Some(x) = s.multi_res.iter_mut().find(|x| x.0 == id) {
                            x.2 = Some(Err(e));
                        }
                    });
                    render_body();
                }
            },
        );
    }
}

fn multi_text() -> String {
    let (cmd, res) = st(|s| (s.multi_cmd.clone(), s.multi_res.clone()));
    let mut out = format!("$ {cmd}\n");
    for (_, name, r) in res {
        let body = match r {
            Some(Ok((c, o))) => format!("(exit {c})\n{}", o.trim_end()),
            Some(Err(e)) => format!("({e})"),
            None => "(running)".into(),
        };
        out.push_str(&format!("\n## {name}\n{body}\n"));
    }
    out
}

// ---------- AI ----------

fn render_ai(body: Rid) {
    let (agents, at, req, answer, running, err) = st(|s| {
        if s.ai_agents.is_empty() {
            s.ai_agents = crate::views::sql::sqlcore::nl::available();
        }
        (s.ai_agents.clone(), s.ai_agent, s.ai_req.clone(), s.ai_answer.clone(), s.ai_running, s.ai_err.clone())
    });
    let l = lang();
    ui::add_xml(body, &format!(r#"<Label Class="dim" Wrap="true" Text="{}"/>"#, x(&tr("Describe what you need; an agent CLI installed here (claude, codex or gemini) writes the command for this server's distro. Nothing runs by itself: check it, then send it.", "Tulis apa yang dibutuhkan; agen CLI di mesin ini (claude, codex atau gemini) menuliskan perintahnya sesuai distro server. Tidak ada yang dijalankan otomatis: periksa dulu, lalu kirim."))));
    if agents.is_empty() {
        ui::add_xml(body, &format!(r#"<Label Class="bad" Wrap="true" Text="{}"/>"#, x(&tr("No agent CLI found on PATH: install claude, codex or gemini (Settings) to use this.", "Tidak ada agen CLI di PATH: pasang claude, codex atau gemini (Settings) untuk memakai ini."))));
        return;
    }
    let row = ui::add_xml(body, &format!(r#"<HBox Spacing="6"><Label Class="dim" Text="{}" Slot.VAlign="Center"/><ComboBox Name="sh.aiagent" Items="{}" Selected="{at}" Slot.Fill="1"/></HBox>"#, x(&tr("Agent", "Agen")), esc(&agents.join("|"))));
    dialogs::on_combo(find(row, "sh.aiagent"), |i| st(|s| s.ai_agent = i.max(0) as usize));
    let ed = ui::add_xml(body, &format!(r#"<TextEditor Name="sh.aireq" Height="80" TextSize="13" Text="{}" Placeholder="{}"/>"#, x(&req), x(&tr("e.g. find log files bigger than 1 GB and show which app writes them", "mis. cari file log lebih dari 1 GB dan tunjukkan aplikasi mana yang menulisnya"))));
    ui::on_editor_changed(ed, move || {
        let t = ui::editor_text(ed);
        st(|s| s.ai_req = t);
    });
    ui::add_xml(
        body,
        &format!(
            r#"<WrapBox Spacing="6"><Button Text="&#xf0eb;  {}" Style="Primary" Enabled="{}" OnClicked="sh.ai"/>{}</WrapBox>"#,
            x(&if running { tr("Writing…", "Menulis…") } else { tr("Write the command", "Tulis perintahnya") }),
            !running,
            if running { format!(r#"<Button Text="&#xf04d;  {}" Style="Flat" OnClicked="sh.ai-stop"/>"#, x(&tr("Stop", "Stop"))) } else { String::new() }
        ),
    );
    if !err.is_empty() {
        ui::add_xml(body, &format!(r#"<Label Class="bad" Wrap="true" Text="{}"/>"#, x(&err)));
    }
    if let Some(a) = answer {
        let s = resolve("ai").unwrap_or_default();
        let mut xml = card(&s, "ai", &l, Family::Unknown, probe_now().as_ref(), false, false, false);
        if !a.explanation.is_empty() {
            xml = format!(r#"<VBox Spacing="6">{xml}<Label Wrap="true" Class="dim" Text="{}"/></VBox>"#, x(&a.explanation));
        }
        if a.danger {
            ui::add_xml(body, &format!(r#"<Label Text="{}" Color="{}"/>"#, x(&tr("\u{f071} This command can change or remove things: read it carefully.", "\u{f071} Perintah ini bisa mengubah atau menghapus sesuatu: baca dengan teliti.")), hex("bad")));
        }
        ui::add_xml(body, &xml);
        ui::add_xml(body, &format!(r#"<Button Text="&#xf0c7;  {}" Style="Flat" OnClicked="sh.ai-save"/>"#, x(&tr("Save to my snippets", "Simpan ke perintah saya"))));
    }
}

fn run_ai() {
    let (agents, at, req, server) = st(|s| (s.ai_agents.clone(), s.ai_agent, s.ai_req.trim().to_string(), s.server.clone()));
    if req.is_empty() {
        st(|s| s.ai_err = tr("Describe what the command should do first.", "Tulis dulu apa yang harus dilakukan perintahnya."));
        return render_body();
    }
    let Some(agent) = agents.get(at).cloned() else { return };
    let prompt = ai::prompt(&req, probe_now().as_ref(), &server.as_deref().map(server_name).unwrap_or_else(|| "?".into()), &lang());
    let stop = Arc::new(AtomicBool::new(false));
    st(|s| {
        s.ai_running = true;
        s.ai_err.clear();
        s.ai_answer = None;
        s.ai_stop = stop.clone();
    });
    render_body();
    crate::remote::background(
        move || {
            let nl = crate::views::sql::sqlcore::nl::command(&agent, &prompt).ok_or_else(|| format!("{agent} is not a known agent."))?;
            crate::views::sql::sqlcore::nl::run(&nl.0, &nl.1, Duration::from_secs(180), stop).and_then(|t| ai::parse(&t))
        },
        |r: Result<ai::Answer, String>| {
            st(|s| {
                s.ai_running = false;
                match r {
                    Ok(a) => s.ai_answer = Some(a),
                    Err(e) => s.ai_err = e,
                }
            });
            render_body();
        },
    );
}

// ---------- sending ----------

/// Asks the parameters of a command (pre-filled from the server's variables); None when cancelled.
fn ask_params(s: &Snippet, cmd: &str, action: &str) -> Option<String> {
    let marks = sh::placeholders(cmd);
    if marks.is_empty() {
        return Some(cmd.to_string());
    }
    let l = lang();
    let server = st(|s| s.server.clone());
    let vars = server.as_deref().map(server_vars).unwrap_or_default();
    let mut fields = String::new();
    for (i, m) in marks.iter().enumerate() {
        let p = s.params.iter().find(|p| &p.name == m);
        let label = p.map(|p| p.label.get(&l).to_string()).unwrap_or_else(|| m.replace('_', " "));
        let value = vars.get(m).cloned().or_else(|| p.map(|p| p.default.clone())).unwrap_or_default();
        fields.push_str(&format!(r#"<VBox Spacing="3"><Label Class="dim" Text="{}"/><TextInput Name="pf.{i}" Text="{}" Placeholder="{}"/></VBox>"#, x(&format!("{label}  ({{{{{m}}}}})")), esc(&value), esc(m)));
    }
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="{}">
 <ScrollBox MaxHeight="{}"><VBox Spacing="8" Slot.Padding="0,0,10,0">
  <Label Text="{}" TextSize="17" Wrap="true"/>
  {fields}
  <Checkbox Name="pf.remember" Text="{}" Visibility="{}"/>
  <Label Class="dim" Text="{}"/>
  <Border Class="chip" Padding="8,6"><Label Name="pf.preview" Class="mono" Wrap="true" Text=""/></Border>
  <WrapBox Spacing="8" Slot.HAlign="Right"><Button Text="{}" OnClicked="rd:"/><Button Text="{}" Style="Primary" OnClicked="rd:ok"/></WrapBox>
 </VBox></ScrollBox>
</Border>"#,
        dialogs::width(520.0),
        dialogs::height(640.0),
        x(s.title.get(&l)),
        x(&tr("Remember these values for this server", "Ingat nilai ini untuk server ini")),
        if server.is_some() { "Visible" } else { "Collapsed" },
        x(&tr("Command", "Perintah")),
        x(&tr("Cancel", "Batal")),
        x(action)
    );
    let content = widget_from_xml(&xml);
    let n = marks.len();
    let marks2 = marks.clone();
    let cmd0 = cmd.to_string();
    let values = move |c: Rid| -> HashMap<String, String> { (0..n).map(|i| (marks2[i].clone(), ui::input_text(find(c, &format!("pf.{i}"))).trim().to_string())).filter(|(_, v)| !v.is_empty()).collect() };
    let preview = {
        let values = values.clone();
        let cmd0 = cmd0.clone();
        move |c: Rid| ui::set_text(find(c, "pf.preview"), &sh::fill(&cmd0, &values(c)))
    };
    for i in 0..n {
        let preview = preview.clone();
        ui::on_text_changed(find(content, &format!("pf.{i}")), move |_| preview(content));
        ui::on_text_committed(find(content, &format!("pf.{i}")), move |_| unsafe { Raction_fire(cstr("rd:ok").as_ptr(), R_INVALID_ID) });
    }
    preview(content);
    unsafe { Rwidget_focus(find(content, "pf.0")) };
    let out: std::rc::Rc<RefCell<Option<String>>> = Default::default();
    let o2 = out.clone();
    dialogs::run_content(content, move |v, c| match v {
        "ok" => {
            let vals = values(c);
            if let Some(m) = marks.iter().find(|m| !vals.contains_key(*m)) {
                return ui::set_text(find(c, "pf.preview"), &format!("{} {{{{{m}}}}}", tr("Fill in", "Isi dulu")));
            }
            if dialogs::checked(find(c, "pf.remember")) {
                if let Some(id) = st(|s| s.server.clone()) {
                    let mut all = server_vars(&id);
                    all.extend(vals.clone());
                    set_server_vars(&id, &all);
                }
            }
            *o2.borrow_mut() = Some(sh::fill(&cmd0, &vals));
            dialogs::close(c, 1);
        }
        _ => dialogs::close(c, 0),
    });
    let r = out.borrow_mut().take();
    r
}

/// The command of a card (variant `vi`), with its parameters filled in; None when cancelled or missing.
fn prepared(r: &str, vi: usize, action: &str) -> Option<(Snippet, String)> {
    let s = resolve(r)?;
    let fam = if r.starts_with("hist:") || r == "ai" { Family::Unknown } else { family() };
    let (_, cmd) = variants_of(&s, fam).into_iter().nth(vi)?;
    let filled = ask_params(&s, &cmd, action)?;
    Some((s, filled))
}

fn parse_ref(arg: &str) -> (String, usize) {
    match arg.rsplit_once('#') {
        Some((r, v)) => (r.to_string(), v.parse().unwrap_or(0)),
        None => (arg.to_string(), 0),
    }
}

fn send(arg: &str) {
    let (r, vi) = parse_ref(arg);
    let Some((s, cmd)) = prepared(&r, vi, &tr("Send", "Kirim")) else { return };
    let l = lang();
    // what the server lacks, then a last look at a dangerous one
    if let Some(p) = probe_now() {
        let probs = crate::sshhelp::probe::problems(&p, &s.needs, s.sudo);
        if !probs.is_empty() && !ui::confirm(app::window(), &tr("Send anyway?", "Tetap kirim?"), &format!("{}\n\n{}", tr("This server seems to lack what the command needs:", "Server ini sepertinya tidak punya yang dibutuhkan perintah ini:"), probs.join(", "))) {
            return;
        }
    }
    if (s.danger || sh::looks_dangerous(&cmd)) && !ui::confirm(app::window(), &tr("A dangerous command", "Perintah berbahaya"), &format!("{}\n\n{cmd}\n\n{}", tr("It can change or remove things on the server.", "Perintah ini bisa mengubah atau menghapus sesuatu di server."), tr("It is typed into the terminal without Enter: you still press Enter yourself.", "Perintah diketik ke terminal tanpa Enter: Anda tetap menekan Enter sendiri."))) {
        return;
    }
    match crate::views::ssh::send_to_active(&cmd) {
        Ok(server) => {
            let entry = sh::history_entry(&server, s.title.get(&l), &cmd, now_ms());
            let hid = entry["id"].as_str().unwrap_or("").to_string();
            app::with(|a| {
                a.store.put(sh::HISTORY, &hid, &entry);
                let mut all = a.store.items(sh::HISTORY);
                if all.len() > sh::HISTORY_MAX {
                    all.sort_by_key(|v| v["at"].as_i64().unwrap_or(0));
                    for old in &all[..all.len() - sh::HISTORY_MAX] {
                        a.store.delete(sh::HISTORY, old["id"].as_str().unwrap_or(""));
                    }
                }
            });
            crate::views::toast(&tr("Typed into the terminal: check it, then press Enter.", "Sudah diketik ke terminal: periksa, lalu tekan Enter."));
        }
        Err(e) => {
            ui::clipboard_set(&cmd);
            crate::views::toast_error(&format!("{e} {}", tr("(The command was copied instead.)", "(Perintah disalin sebagai gantinya.)")));
        }
    }
}

fn copy(arg: &str) {
    let (r, vi) = parse_ref(arg);
    let Some((_, cmd)) = prepared(&r, vi, &tr("Copy", "Salin")) else { return };
    ui::clipboard_set(&cmd);
    crate::views::toast(&tr("Command copied", "Perintah disalin"));
}

fn to_cron(arg: &str) {
    let (r, vi) = parse_ref(arg);
    let Some((s, cmd)) = prepared(&r, vi, &tr("Next", "Lanjut")) else { return };
    let machine = st(|s| s.server.clone()).unwrap_or_else(bar::selected);
    let cmd = if cmd.contains('\n') { format!("sh -c {}", crate::views::services::linux::shq(&cmd)) } else { cmd };
    crate::views::cron::new_job_on(&machine, s.title.get(&lang()), &cmd);
}

fn to_multi(arg: &str) {
    let (r, vi) = parse_ref(arg);
    let Some((_, cmd)) = prepared(&r, vi, &tr("Next", "Lanjut")) else { return };
    st(|s| {
        s.multi_cmd = cmd;
        s.tab = "multi".into();
        if s.multi_sel.is_empty() {
            if let Some(id) = s.server.clone() {
                s.multi_sel.insert(id);
            }
        }
        s.multi_res.clear();
    });
    render();
}

fn toggle_fav(id: &str) {
    let mut f = favorites();
    if let Some(i) = f.iter().position(|x| x == id) {
        f.remove(i);
    } else {
        f.push(id.to_string());
    }
    app::with(|a| a.store.set_setting(sh::FAVORITES, &json!(f)));
    render_body();
}

fn card_menu(r: &str) {
    let Some(s) = resolve(r) else { return };
    let e = esc(r);
    let mut items: Vec<(String, String)> = Vec::new();
    if s.custom {
        items.push((tr("Edit…", "Ubah…"), format!("sh.edit:{e}")));
        items.push((tr("Duplicate", "Duplikat"), format!("sh.dup:{e}")));
        items.push((tr("Delete", "Hapus"), format!("sh.del:{e}")));
    } else {
        items.push((tr("Copy to my snippets (to change it)", "Salin ke perintah saya (untuk diubah)"), format!("sh.dup:{e}")));
    }
    items.push(("-".into(), String::new()));
    items.push((tr("Copy the raw command (with {{marks}})", "Salin perintah mentah (dengan {{tanda}})"), format!("sh.raw:{e}")));
    let refs: Vec<(&str, String)> = items.iter().map(|(a, b)| (a.as_str(), b.clone())).collect();
    let (mx, my) = dialogs::mouse();
    ui::context_menu(app::window(), mx, my, &refs);
}

// ---------- the user's snippets ----------

fn edit_dialog(existing: Option<Snippet>) {
    let l = lang();
    let cats = catalog::get().categories.clone();
    let s = existing.clone().unwrap_or(Snippet { cat: sh::MINE.into(), ..Default::default() });
    let mut keys = vec![sh::MINE.to_string()];
    keys.extend(cats.iter().map(|c| c.key.clone()));
    let labels: Vec<String> = keys.iter().map(|k| cat_label(k).replace('|', "/")).collect();
    let sel = keys.iter().position(|k| *k == s.cat).unwrap_or(0);
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="{}">
 <ScrollBox MaxHeight="{}"><VBox Spacing="8" Slot.Padding="0,0,10,0">
  <Label Text="{}" TextSize="17"/>
  <VBox Spacing="3"><Label Class="dim" Text="{}"/><TextInput Name="se.title" Text="{}" MaxLength="80"/></VBox>
  <VBox Spacing="3"><Label Class="dim" Text="{}"/><ComboBox Name="se.cat" Items="{}" Selected="{sel}"/></VBox>
  <VBox Spacing="3"><Label Class="dim" Text="{}"/><TextInput Name="se.desc" Text="{}"/></VBox>
  <VBox Spacing="3"><Label Class="dim" Wrap="true" Text="{}"/><TextEditor Name="se.cmd" Height="140" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12" Text="{}"/></VBox>
  <VBox Spacing="3"><Label Class="dim" Text="{}"/><TextInput Name="se.needs" Text="{}" Placeholder="docker, jq"/></VBox>
  <WrapBox Spacing="12"><Checkbox Name="se.danger" Text="{}" Checked="{}"/><Checkbox Name="se.sudo" Text="{}" Checked="{}"/></WrapBox>
  <Label Name="se.error" Class="bad" Wrap="true" Text=""/>
  <WrapBox Spacing="8" Slot.HAlign="Right"><Button Text="{}" OnClicked="rd:"/><Button Text="&#xf0c7;  {}" Style="Primary" OnClicked="rd:save"/></WrapBox>
 </VBox></ScrollBox>
</Border>"#,
        dialogs::width(600.0),
        dialogs::height(720.0),
        x(&if existing.is_some() { tr("Edit snippet", "Ubah perintah") } else { tr("New snippet", "Perintah baru") }),
        x(&tr("Title", "Judul")),
        esc(s.title.get(&l)),
        x(&tr("Category", "Kategori")),
        esc(&labels.join("|")),
        x(&tr("Description (optional)", "Keterangan (opsional)")),
        esc(s.desc.get(&l)),
        x(&tr("Command or script. {{name}} marks a value asked before sending (e.g. {{service}}, {{path}}).", "Perintah atau script. {{nama}} menandai nilai yang ditanyakan sebelum dikirim (mis. {{service}}, {{path}}).")),
        x(&s.cmd),
        x(&tr("Programs it needs on the server (comma separated, optional)", "Program yang dibutuhkan di server (pisahkan koma, opsional)")),
        esc(&s.needs.join(", ")),
        x(&tr("Dangerous (asks before sending)", "Berbahaya (ditanya sebelum dikirim)")),
        s.danger,
        x(&tr("Needs root", "Butuh root")),
        s.sudo,
        x(&tr("Cancel", "Batal")),
        x(&tr("Save", "Simpan"))
    );
    let content = widget_from_xml(&xml);
    let base = s.clone();
    dialogs::run_content(content, move |v, c| {
        if v != "save" {
            return dialogs::close(c, 0);
        }
        let f = |n: &str| find(c, n);
        let title = ui::input_text(f("se.title"));
        let desc = ui::input_text(f("se.desc"));
        let mut n = base.clone();
        // the text typed is the text in both languages (unless it was already translated)
        n.title = sh::Text { en: title.clone(), id: title };
        n.desc = sh::Text { en: desc.clone(), id: desc };
        n.cat = keys.get(dialogs::combo_selected(f("se.cat")).max(0) as usize).cloned().unwrap_or_else(|| sh::MINE.into());
        n.cmd = ui::editor_text(f("se.cmd")).trim_end().to_string();
        n.debian.clear();
        n.rhel.clear();
        n.needs = ui::input_text(f("se.needs")).split([',', ' ']).map(String::from).collect();
        n.danger = dialogs::checked(f("se.danger"));
        n.sudo = dialogs::checked(f("se.sudo"));
        match sh::clean_custom(n, &cats) {
            Ok(n) => {
                let v = serde_json::to_value(&n).unwrap_or(Value::Null);
                app::with(|a| a.store.put(sh::COLLECTION, &n.id, &v));
                dialogs::close(c, 1);
                crate::views::motion::toast_ok(&tr("Snippet saved", "Perintah disimpan"));
            }
            Err(e) => ui::set_text(f("se.error"), &e),
        }
    });
    render_body();
}

fn duplicate(r: &str) {
    let Some(mut s) = resolve(r) else { return };
    // the command for this server's family (or the generic one)
    if s.cmd.trim().is_empty() {
        s.cmd = variants_of(&s, family()).into_iter().map(|v| v.1).next().unwrap_or_default();
    }
    s.id.clear();
    s.custom = true;
    if !catalog::get().categories.iter().any(|c| c.key == s.cat) {
        s.cat = sh::MINE.into();
    }
    edit_dialog(Some(s));
}

fn delete(r: &str) {
    let Some(s) = resolve(r).filter(|s| s.custom) else { return };
    let saved = app::with(|a| a.store.items(sh::COLLECTION)).into_iter().find(|v| v["id"].as_str() == Some(s.id.as_str()));
    app::with(|a| a.store.delete(sh::COLLECTION, &s.id));
    render_body();
    let id = s.id.clone();
    crate::views::motion::toast_undo(&tr("Snippet removed", "Perintah dihapus"), move || {
        if let Some(v) = saved {
            app::with(|a| a.store.put(sh::COLLECTION, &id, &v));
        }
        render_body();
    });
}

fn export() {
    let mine = custom();
    if mine.is_empty() {
        return crate::views::toast_error(&tr("No snippets of your own to export yet.", "Belum ada perintah sendiri untuk diekspor."));
    }
    let start = crate::store::home().to_string_lossy().into_owned();
    let Some(path) = dialogs::save_file(&tr("Export my snippets", "Ekspor perintah saya"), &start, "neximus-ssh-snippets.json") else { return };
    match crate::os::fs::write(&path, sh::export(&mine)) {
        Ok(()) => crate::views::motion::toast_ok(&format!("{} {} → {path}", mine.len(), tr("snippet(s) exported", "perintah diekspor"))),
        Err(e) => crate::views::toast_error(&format!("{path}: {e}")),
    }
}

fn import() {
    let start = crate::store::home().to_string_lossy().into_owned();
    let Some(path) = dialogs::open_file(&tr("Import snippets", "Impor perintah"), &start, false) else { return };
    let text = match crate::os::fs::metadata(&path) {
        Ok(m) if m.len() > 4 * 1024 * 1024 => return crate::views::toast_error(&format!("{path}: > 4 MB")),
        _ => match crate::os::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => return crate::views::toast_error(&format!("{path}: {e}")),
        },
    };
    match sh::import(&text, &catalog::get().categories) {
        Ok(list) => {
            // the same title and command already saved: not added twice
            let have: HashSet<(String, String)> = custom().into_iter().map(|s| (s.title.en, s.cmd)).collect();
            let mut added = 0;
            for s in list {
                if have.contains(&(s.title.en.clone(), s.cmd.clone())) {
                    continue;
                }
                let v = serde_json::to_value(&s).unwrap_or(Value::Null);
                app::with(|a| a.store.put(sh::COLLECTION, &s.id, &v));
                added += 1;
            }
            st(|s| s.cat = sh::MINE.into());
            render();
            crate::views::motion::toast_ok(&format!("{added} {}", tr("snippet(s) imported", "perintah diimpor")));
        }
        Err(e) => crate::views::toast_error(&e),
    }
}

// ---------- server variables, notes ----------

fn vars_dialog() {
    let Some(id) = st(|s| s.server.clone()) else { return };
    let vars = server_vars(&id);
    let mut lines: Vec<String> = vars.iter().map(|(k, v)| format!("{k}={v}")).collect();
    lines.sort();
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="{}">
 <VBox Spacing="8">
  <Label Text="{}" TextSize="17" Wrap="true"/>
  <Label Class="dim" Wrap="true" Text="{}"/>
  <TextEditor Name="sv.text" Height="200" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12" Text="{}" Placeholder="service=nginx&#10;container=web&#10;path=/var/www/app&#10;db=shop"/>
  <Label Name="sv.error" Class="bad" Wrap="true" Text=""/>
  <WrapBox Spacing="8" Slot.HAlign="Right"><Button Text="{}" OnClicked="rd:"/><Button Text="&#xf0c7;  {}" Style="Primary" OnClicked="rd:save"/></WrapBox>
 </VBox>
</Border>"#,
        dialogs::width(520.0),
        x(&format!("{} · {}", tr("Variables", "Variabel"), server_name(&id))),
        x(&tr("One name=value per line. They fill the {{name}} of the commands for this server (service, container, path, port, domain, db, user, compose_dir…). Saved with the server, so they sync with it.", "Satu nama=nilai per baris. Nilainya mengisi {{nama}} pada perintah untuk server ini (service, container, path, port, domain, db, user, compose_dir…). Disimpan bersama server, jadi ikut tersinkron.")),
        x(&lines.join("\n")),
        x(&tr("Cancel", "Batal")),
        x(&tr("Save", "Simpan"))
    );
    let content = widget_from_xml(&xml);
    dialogs::run_content(content, move |v, c| {
        if v != "save" {
            return dialogs::close(c, 0);
        }
        let mut out = HashMap::new();
        for (n, line) in ui::editor_text(find(c, "sv.text")).lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                return ui::set_text(find(c, "sv.error"), &format!("{} {}: name=value", tr("Line", "Baris"), n + 1));
            };
            let k = k.trim();
            if k.is_empty() || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return ui::set_text(find(c, "sv.error"), &format!("{} {}: {}", tr("Line", "Baris"), n + 1, tr("a name has only letters, digits and _", "nama hanya huruf, angka dan _")));
            }
            out.insert(k.to_lowercase(), v.trim().to_string());
        }
        set_server_vars(&id, &out);
        dialogs::close(c, 1);
        crate::views::motion::toast_ok(&tr("Variables saved", "Variabel disimpan"));
    });
}

fn note(title: &str, body: &str, extra_tag: &str) {
    let tags = json!(["ssh", extra_tag]);
    match app::with(|a| crate::views::notes::model::create(&a.store, "", title, body, &tags, false)) {
        Ok(_) => crate::views::motion::toast_ok(&tr("Saved in Notes", "Tersimpan di Notes")),
        Err(e) => crate::views::toast_error(&e),
    }
}

fn save_output() {
    let Some(id) = st(|s| s.server.clone()) else { return };
    let name = server_name(&id);
    let Some(text) = crate::views::ssh::terminal_text(&id, 400) else {
        return crate::views::toast_error(&tr("This server has no session: connect it first.", "Server ini belum punya sesi: hubungkan dulu."));
    };
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="{}">
 <VBox Spacing="8">
  <Label Text="{}" TextSize="17"/>
  <VBox Spacing="3"><Label Class="dim" Text="{}"/><TextInput Name="so.title" Text="{}"/></VBox>
  <VBox Spacing="3"><Label Class="dim" Text="{}"/><ComboBox Name="so.lines" Items="50|200|400" Selected="1"/></VBox>
  <VBox Spacing="3"><Label Class="dim" Text="{}"/><TextInput Name="so.what" Placeholder="{}"/></VBox>
  <WrapBox Spacing="8" Slot.HAlign="Right"><Button Text="{}" OnClicked="rd:"/><Button Text="&#xf249;  {}" Style="Primary" OnClicked="rd:save"/></WrapBox>
 </VBox>
</Border>"#,
        dialogs::width(480.0),
        x(&tr("Save the terminal output to Notes", "Simpan output terminal ke Notes")),
        x(&tr("Title", "Judul")),
        esc(&format!("{name} · {}", now_text())),
        x(&tr("Last lines", "Baris terakhir")),
        x(&tr("What was done (optional)", "Apa yang dikerjakan (opsional)")),
        x(&tr("e.g. cleaned /var/log, restarted nginx", "mis. bersihkan /var/log, restart nginx")),
        x(&tr("Cancel", "Batal")),
        x(&tr("Save", "Simpan"))
    );
    let content = widget_from_xml(&xml);
    dialogs::run_content(content, move |v, c| {
        if v != "save" {
            return dialogs::close(c, 0);
        }
        let n = [50usize, 200, 400][dialogs::combo_selected(find(c, "so.lines")).clamp(0, 2) as usize];
        let lines: Vec<&str> = text.lines().collect();
        let tail = lines[lines.len().saturating_sub(n)..].join("\n");
        let what = ui::input_text(find(c, "so.what"));
        let title = ui::input_text(find(c, "so.title"));
        let body = format!("{}**{}** · {}\n\n```\n{}\n```\n", if what.trim().is_empty() { String::new() } else { format!("{}\n\n", what.trim()) }, name, now_text(), tail.replace("```", "ˋˋˋ"));
        dialogs::close(c, 1);
        note(&title, &body, &name);
    });
}

// ---------- wiring ----------

fn wire() {
    rt::on_arg("sh.lang", |l, _| {
        let l = if l == "en" { "en" } else { "id" };
        app::with(|a| a.store.set_setting("helpLang", &json!(l)));
        rt::later(0.0, render);
    });
    rt::on_arg("sh.tab", |t, _| {
        let t = t.to_string();
        st(|s| s.tab = t);
        render_tabs();
        render_body();
    });
    rt::on("sh.more", || {
        st(|s| s.limit += PAGE);
        render_body();
    });
    rt::on_arg("sh.send", |a, _| {
        let a = a.to_string();
        rt::later(0.0, move || send(&a));
    });
    rt::on_arg("sh.copy", |a, _| {
        let a = a.to_string();
        rt::later(0.0, move || copy(&a));
    });
    rt::on_arg("sh.cron", |a, _| {
        let a = a.to_string();
        rt::later(0.0, move || to_cron(&a));
    });
    rt::on_arg("sh.multi", |a, _| {
        let a = a.to_string();
        rt::later(0.0, move || to_multi(&a));
    });
    rt::on_arg("sh.fav", |id, _| toggle_fav(id));
    rt::on_arg("sh.explain", |id, _| {
        let id = id.to_string();
        st(|s| {
            if !s.expanded.remove(&id) {
                s.expanded.insert(id);
            }
        });
        render_body();
    });
    rt::on_arg("sh.menu", |r, _| {
        let r = r.to_string();
        rt::later(0.0, move || card_menu(&r));
    });
    rt::on_arg("sh.edit", |r, _| {
        let r = r.to_string();
        rt::later(0.0, move || edit_dialog(resolve(&r)));
    });
    rt::on_arg("sh.dup", |r, _| {
        let r = r.to_string();
        rt::later(0.0, move || duplicate(&r));
    });
    rt::on_arg("sh.del", |r, _| delete(r));
    rt::on_arg("sh.raw", |r, _| {
        if let Some(s) = resolve(r) {
            ui::clipboard_set(&variants_of(&s, family()).into_iter().map(|v| v.1).collect::<Vec<_>>().join("\n\n"));
            crate::views::toast(&tr("Command copied", "Perintah disalin"));
        }
    });
    rt::on("sh.add", || rt::later(0.0, || edit_dialog(None)).ignore());
    rt::on("sh.import", || rt::later(0.0, import).ignore());
    rt::on("sh.export", || rt::later(0.0, export).ignore());
    rt::on("sh.clear-history", || {
        let server = st(|s| s.server.clone());
        app::with(|a| {
            for v in a.store.items(sh::HISTORY) {
                if server.as_deref().is_none_or(|s| v["server"].as_str() == Some(s)) {
                    a.store.delete(sh::HISTORY, v["id"].as_str().unwrap_or(""));
                }
            }
        });
        render_body();
    });
    rt::on_arg("sh.rb", |id, _| {
        let id = id.to_string();
        st(|s| s.runbook = (!id.is_empty()).then_some(id));
        render_body();
        unsafe { Rscroll_box_set_offset(w("sh.scroll"), 0.0, 0.0) };
    });
    rt::on_arg("sh.rb-reset", |id, _| {
        let key = rb_key(id);
        app::with(|a| a.store.delete(sh::RUNBOOKS, &key));
        render_body();
    });
    rt::on("sh.health", run_health);
    rt::on("sh.health-term", || {
        let script = format!("(\n{}\n)", health::SCRIPT);
        match crate::views::ssh::send_to_active(&script) {
            Ok(_) => crate::views::toast(&tr("Typed into the terminal: press Enter to run it.", "Sudah diketik ke terminal: tekan Enter untuk menjalankan.")),
            Err(e) => crate::views::toast_error(&e),
        }
    });
    rt::on("sh.health-note", || {
        let Some(id) = st(|s| s.server.clone()) else { return };
        let Some((r, when)) = st(|s| s.health.get(&id).cloned()) else { return };
        let name = server_name(&id);
        let md = health::markdown(&r, &name, &when, &lang());
        rt::later(0.0, move || note(&format!("{} {name} · {when}", tr("Health", "Kesehatan")), &md, &name));
    });
    rt::on("sh.mall", || {
        let all: Vec<String> = bar::machines().into_iter().filter(|m| !m.local).map(|m| m.id).collect();
        st(|s| {
            if s.multi_sel.len() >= all.len() {
                s.multi_sel.clear();
            } else {
                s.multi_sel = all.into_iter().collect();
            }
        });
        render_body();
    });
    rt::on("sh.mrun", || rt::later(0.0, run_multi).ignore());
    rt::on("sh.mcopy", || {
        ui::clipboard_set(&multi_text());
        crate::views::toast(&tr("Results copied", "Hasil disalin"));
    });
    rt::on("sh.mnote", || {
        let t = multi_text();
        rt::later(0.0, move || note(&format!("{} · {}", tr("Several servers", "Banyak server"), now_text()), &format!("```\n{}\n```\n", t.replace("```", "ˋˋˋ")), "multi")).ignore();
    });
    rt::on("sh.ai", run_ai);
    rt::on("sh.ai-stop", || st(|s| s.ai_stop.store(true, Ordering::SeqCst)));
    rt::on("sh.ai-save", || {
        let Some(a) = st(|s| s.ai_answer.clone()) else { return };
        let req = st(|s| s.ai_req.trim().chars().take(80).collect::<String>());
        let s = Snippet { title: sh::Text { en: req.clone(), id: req }, desc: sh::Text { en: a.explanation.clone(), id: a.explanation.clone() }, cmd: a.command, danger: a.danger, sudo: a.sudo, cat: sh::MINE.into(), custom: true, ..Default::default() };
        rt::later(0.0, move || edit_dialog(Some(s)));
    });
    rt::on("sh.notes", || rt::later(0.0, save_output).ignore());
    rt::on("sh.vars", || rt::later(0.0, vars_dialog).ignore());
    rt::on("sh.reprobe", || {
        if let Some(id) = st(|s| s.server.clone()) {
            st(|s| {
                s.probes.remove(&id);
                s.probe_err.remove(&id);
            });
            start_probe(&id, true);
        }
    });
}

// ---------- the probe ----------

/// Reads what a server has (once per server, or again when asked), in the background and without questions: an
/// unknown host key or a login that needs typing leaves it "not detected".
fn start_probe(id: &str, force: bool) {
    if st(|s| s.probing.contains(id) || (!force && (s.probes.contains_key(id) || s.probe_err.contains_key(id)))) {
        return;
    }
    let Some(target) = bar::target_of(id) else { return };
    st(|s| s.probing.insert(id.to_string()));
    render_head();
    let mut needs: Vec<String> = catalog::get().snippets.iter().flat_map(|s| s.needs.clone()).chain(catalog::get().runbooks.iter().flat_map(|r| r.steps.iter().flat_map(|s| s.needs.clone()))).chain(custom().into_iter().flat_map(|s| s.needs)).collect();
    needs.sort();
    needs.dedup();
    let script = crate::sshhelp::probe::script(&needs);
    let id2 = id.to_string();
    let id3 = id.to_string();
    crate::remote::background(
        move || -> Result<Probe, String> {
            let h = match host::get(&id2) {
                Some(h) => h,
                None => host::connect(&id2, target, None)
                    .map(|x| x.0)
                    .map_err(|e| match e {
                        host::Error::HostKey(_) => "unknown host key (Test the server once to trust it)".to_string(),
                        e => e.to_string(),
                    })?,
            };
            let o = h.sh(&script, false, None, Duration::from_secs(20)).map_err(|e| e.to_string())?;
            Ok(crate::sshhelp::probe::parse(&o.stdout, &needs))
        },
        move |r| {
            st(|s| {
                s.probing.remove(&id3);
                match r {
                    Ok(p) => {
                        s.probes.insert(id3.clone(), p);
                        s.probe_err.remove(&id3);
                    }
                    Err(e) => {
                        s.probe_err.insert(id3.clone(), e.lines().next().unwrap_or("").chars().take(140).collect());
                    }
                }
            });
            render_head();
            render_body();
        },
    );
}

// ---------- what the SSH menu calls ----------

pub fn shown() -> bool {
    st(|s| s.shown)
}

/// Shows or hides the panel (the ? button, F1, Ctrl+Shift+H).
pub fn toggle() {
    if !st(|s| s.built) {
        return;
    }
    let on = st(|s| {
        s.shown = !s.shown;
        s.shown
    });
    app::with(|a| a.store.set_setting("sshHelpOpen", &json!(on)));
    apply_shown();
    if on {
        render();
        if st(|s| s.tab == "cmd") {
            unsafe { Rwidget_focus(w("sh.search")) };
        }
    }
}

fn apply_shown() {
    let on = st(|s| s.shown);
    let host = find(app::window(), "ssh.help");
    ui::visible(host, on);
    ui::set_attr(find(app::window(), "ssh.helpbtn"), "Style", if on { "Primary" } else { "Flat" });
    crate::views::ssh::help_changed();
}

/// Restores the panel as it was left (open or closed) when the menu is built.
pub fn restore() {
    let on = app::with(|a| a.store.setting("sshHelpOpen")).and_then(|v| v.as_bool()).unwrap_or(false);
    st(|s| s.shown = on);
    apply_shown();
    if on {
        render();
    }
}

/// The server of the active SSH tab (None: no tab), and whether its session is live. Called on every render of the
/// SSH menu; does something only when it changed.
pub fn set_server(id: Option<&str>, live: bool) {
    let id = id.map(String::from);
    let changed = st(|s| {
        let c = s.server != id || s.live != live;
        if s.server != id {
            s.health_err = None;
        }
        s.server = id.clone();
        s.live = live;
        c
    });
    if !changed {
        return;
    }
    if let (Some(id), true) = (&id, live) {
        start_probe(id, false);
    }
    if st(|s| s.built && s.shown) {
        render_head();
        render_body();
    }
}

/// Opens the panel (from the palette) on a snippet: its title is searched.
pub fn pick(id: &str) {
    crate::show_view("ssh");
    if !st(|s| s.shown) {
        toggle();
    }
    if let Some(s) = resolve(id) {
        let q = s.title.get(&lang()).to_string();
        st(|x| {
            x.tab = "cmd".into();
            x.cat = "all".into();
            x.query = q.clone();
            x.expanded.insert(s.id.clone());
        });
        ui::set_input_text(w("sh.search"), &q);
        render();
    }
}

pub fn open_runbook(id: &str) {
    crate::show_view("ssh");
    if !st(|s| s.shown) {
        toggle();
    }
    let id = id.to_string();
    st(|s| {
        s.tab = "rb".into();
        s.runbook = Some(id);
    });
    render();
}

/// The palette's entries: the panel, every command and every runbook.
pub fn palette_entries() -> Vec<(String, String)> {
    let l = lang();
    let mut v = vec![(tr("SSH Help: commands and scripts for servers", "SSH Help: perintah dan script untuk server"), "sshhelp.open".to_string())];
    for r in &catalog::get().runbooks {
        v.push((format!("SSH runbook: {}", r.title.get(&l)), format!("sshhelp.runbook:{}", r.id)));
    }
    for s in catalog::get().snippets.iter().cloned().chain(custom()) {
        v.push((format!("SSH: {}", s.title.get(&l)), format!("sshhelp.pick:{}", s.id)));
    }
    v
}

/// Actions that work from anywhere (palette, keys): bound once at start.
pub fn init_actions() {
    rt::on("sshhelp.toggle", || rt::later(0.0, toggle).ignore());
    rt::on("sshhelp.open", || {
        rt::later(0.0, || {
            crate::show_view("ssh");
            if !shown() {
                toggle();
            }
        });
    });
    rt::on_arg("sshhelp.pick", |id, _| {
        let id = id.to_string();
        rt::later(0.0, move || pick(&id));
    });
    rt::on_arg("sshhelp.runbook", |id, _| {
        let id = id.to_string();
        rt::later(0.0, move || open_runbook(&id));
    });
}

trait Ignore {
    fn ignore(self);
}
impl Ignore for Rid {
    fn ignore(self) {}
}
