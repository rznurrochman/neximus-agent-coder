//! The SSH Keys menu: this user's ~/.ssh (NEXIMUS_SSH_DIR in tests) in four tabs, My keys (key pairs),
//! authorized_keys (who may log in here), known_hosts (servers this machine trusts) and config (Host aliases). A key
//! can be installed on a saved server (like ssh-copy-id) and tested there. Private keys are only shown after a warning.
//! Ported from legacy/public/js/keys.js; the file work is in src/remote/keys.rs.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::ssh::remote;
use crate::app;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::bulk::{self, Action, List};
use crate::views::sort::{self, Mode};
use raven::*;
use remote::dialogs::{self, Input};
use remote::keys::{self, KeyInfo};
use remote::lively::{self, CardHooks};
use remote::server;
use serde_json::{json, Value};
use std::cell::RefCell;

const TABS: &[&str] = &["keys", "authorized", "known", "config"];

#[derive(Default)]
struct St {
    built: bool,
    tab: usize,
    keys: Vec<KeyInfo>,
    authorized: Option<keys::AuthFile>,
    known: Option<keys::KnownFile>,
    config: Option<keys::ConfigFile>,
    known_query: String,
    known_seq: u64,
    raw: bool,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
    /// what the extra buttons (rd:NAME) of the open form dialog do
    static FIELD_ACTION: RefCell<Option<Box<dyn Fn(&str, Rid)>>> = const { RefCell::new(None) };
    /// callbacks of the fields of the next form dialog, set up before it shows
    static SETUP: RefCell<Option<Box<dyn FnOnce(Rid)>>> = const { RefCell::new(None) };
}

fn st<R>(f: impl FnOnce(&mut St) -> R) -> R {
    ST.with(|s| f(&mut s.borrow_mut()))
}

fn w(name: &str) -> Rid {
    find(app::window(), name)
}

fn toast(t: &str) {
    crate::views::toast(t);
}

fn toast_error(t: &str) {
    crate::views::toast_error(t);
}

/// The colour of a key type (as legacy).
fn type_color(label: &str) -> &'static str {
    match label {
        "ED25519" => "#6ea2ff",
        "RSA" => "#fbbf24",
        "ECDSA" => "#34d399",
        "DSA" => "#f87171",
        "Security key" => "#c084fc",
        _ => "#94a3b8",
    }
}

fn ssh_servers() -> Vec<Value> {
    remote::servers().into_iter().filter(server::is_ssh).collect()
}

// ---------- loading ----------

fn load_tab(t: &str) {
    let r: Result<(), String> = (|| {
        match t {
            "keys" => {
                let list = keys::list(&remote::servers())?;
                st(|s| s.keys = list);
            }
            "authorized" => {
                let a = keys::authorized()?;
                st(|s| s.authorized = Some(a));
            }
            "known" => {
                let q = st(|s| s.known_query.clone());
                let k = keys::known_hosts(&q)?;
                st(|s| s.known = Some(k));
            }
            _ => {
                let c = keys::config()?;
                st(|s| s.config = Some(c));
            }
        }
        Ok(())
    })();
    if let Err(e) = r {
        toast_error(&e);
    }
}

fn load_all() {
    for t in TABS {
        load_tab(t);
    }
    render();
}

fn reload(t: &str) {
    load_tab(t);
    if t != "keys" {
        load_tab("keys");
    }
    render();
}

fn current() -> &'static str {
    TABS[st(|s| s.tab).min(3)]
}

// ---------- rendering ----------

fn render() {
    if !st(|s| s.built) {
        return;
    }
    render_counts();
    render_keys();
    render_authorized();
    render_known();
    render_config();
    if app::with(|a| a.view == "keys") {
        ui::set_text(w("view.action"), match current() { "keys" => "+ New key", "authorized" => "+ Add key", "known" => "Forget host...", _ => "+ Add host" });
    }
}

fn render_counts() {
    let tabs = w("keys.tabs");
    let (n_keys, n_auth, n_known, n_cfg) = st(|s| {
        (
            s.keys.len(),
            s.authorized.as_ref().map(|a| a.entries.iter().filter(|e| !e.invalid).count()),
            s.known.as_ref().map(|k| k.entries.len()),
            s.config.as_ref().map(|c| c.blocks.iter().filter(|b| b.kind == "host").count()),
        )
    });
    let title = |base: &str, n: Option<usize>| match n {
        Some(n) if n > 0 => format!("{base}  {n}"),
        _ => base.to_string(),
    };
    for (name, t) in [("keys.tab-keys", title("My keys", Some(n_keys))), ("keys.tab-authorized", title("authorized_keys", n_auth)), ("keys.tab-known", title("known_hosts", n_known)), ("keys.tab-config", title("config", n_cfg))] {
        unsafe { Rtab_view_set_tab_title(tabs, w(name), cstr(&t).as_ptr()) };
    }
    ui::set_text(w("keys.dir"), &server::ssh_dir().to_string_lossy());
}

fn remove_button(what: &str, index: usize, label: &str) -> String {
    format!(r#"<Button Text="{label}" Style="Flat" Class="danger" Tooltip="Undo puts it back" OnClicked="keys.remove:{what}|{index}"/>"#)
}

fn empty(title: &str, text: &str, button: Option<(&str, &str)>) -> String {
    let b = button.map(|(l, a)| format!(r#"<Button Text="{}" Style="Primary" OnClicked="{a}" Slot.HAlign="Center"/>"#, esc(l))).unwrap_or_default();
    format!(r#"<VBox Spacing="6" Slot.Padding="20"><Label Text="{}" TextSize="15" Slot.HAlign="Center"/><Label Class="dim" Wrap="true" TextAlign="Center" Text="{}" Slot.HAlign="Center"/>{b}</VBox>"#, esc(title), esc(text))
}

/// The sort dropdowns (src/views/sort.rs) of the key pairs and of the known hosts. "Newest" of the keys is the date
/// of the file; known_hosts gets its new hosts at its end, so its "Newest" is the last lines of the file.
const SORT_KEYS: &str = "keys.list";
const SORT_KEYS_MODES: [Mode; 5] = [Mode::NameAsc, Mode::NameDesc, Mode::Newest, Mode::Oldest, Mode::Kind];
const SORT_KNOWN: &str = "keys.known";
const SORT_KNOWN_MODES: [Mode; 6] = [Mode::NameAsc, Mode::NameDesc, Mode::Newest, Mode::Oldest, Mode::Kind, Mode::Manual];

fn render_keys() {
    let body = w("keys.body-keys");
    ui::clear(body);
    let mut list = st(|s| s.keys.clone());
    if list.is_empty() {
        bulk::update(BULK, Vec::new(), Vec::new());
        ui::add_xml(body, &empty("No SSH keys yet", "A key lets you log in to servers without a password. Make one, then install it on a server.", Some(("+ New key", "keys.new"))));
        return;
    }
    let keys = sort::Keys::new(|k: &KeyInfo| k.name.clone()).created(|k: &KeyInfo| sort::time_of(&json!(k.modified))).kind(|k: &KeyInfo| k.label.to_string());
    sort::apply(&mut list, sort::mode(SORT_KEYS, &SORT_KEYS_MODES), &keys);
    // the bulk bar (left) and the sort dropdown (right)
    let names: Vec<String> = list.iter().map(|k| k.name.clone()).collect();
    bulk::update(BULK, names.iter().map(|n| (n.clone(), n.clone())).collect(), names);
    let top = ui::add_xml(body, &format!(r#"<WrapBox Spacing="8"><VBox Name="keys.bulk"/>{}</WrapBox>"#, if list.len() > 1 { sort::dropdown(SORT_KEYS, &SORT_KEYS_MODES) } else { String::new() }));
    bulk::draw_bar(BULK, find(top, "keys.bulk"));
    for k in &list {
        let n = esc(&k.name);
        let tag = format!("{}{}", k.label, k.bits.map(|b| format!(" · {b}")).unwrap_or_default());
        let lock = match (k.encrypted, k.has_private) {
            (Some(true), _) => r#"<Label Class="dim" Text="&#xf023; passphrase" Tooltip="Protected by a passphrase" Slot.VAlign="Center"/>"#.to_string(),
            (Some(false), true) => r#"<Label Class="muted" Text="no passphrase" Slot.VAlign="Center"/>"#.to_string(),
            _ => String::new(),
        };
        let uses: String = k
            .used_by
            .iter()
            .map(|u| format!(r#"<Label Class="dim" Text="&#xf233; {}" Tooltip="Saved server that logs in with this key"/>"#, esc(u)))
            .chain(k.in_config.iter().map(|u| format!(r#"<Label Class="dim" Text="&#xf013; {}" Tooltip="~/.ssh/config Host"/>"#, esc(u))))
            .collect();
        let mut warns = String::new();
        if !k.has_private {
            warns.push_str(r#"<Label Class="bad" Text="Only the public key is here" Slot.VAlign="Center"/>"#);
        }
        if k.has_private && !k.has_public {
            warns.push_str(&format!(r#"<HBox Spacing="6"><Label Class="bad" Text="No .pub file" Slot.VAlign="Center"/><Button Text="Make .pub" Style="Flat" OnClicked="keys.make-pub:{n}"/></HBox>"#));
        }
        if k.loose_permissions {
            warns.push_str(&format!(
                r#"<HBox Spacing="6"><Label Class="bad" Wrap="true" Text="Others can read it ({}); ssh refuses such keys" Slot.Fill="1" Slot.VAlign="Center"/><Button Text="Fix (600)" Style="Flat" OnClicked="keys.fix:{n}"/></HBox>"#,
                esc(k.mode.as_deref().unwrap_or(""))
            ));
        }
        let card = ui::add_xml(
            body,
            &format!(
                r#"<Border Class="{cls}" Padding="12" Tooltip="Double-click the name or the comment to change it · right-click for more"><VBox Spacing="5">
  <HBox Spacing="8">
    {check}<Label Text="&#xf084;" TextSize="18" Color="{color}" Slot.VAlign="Center"/>
    <VBox Spacing="1" Slot.Fill="1">
      <HBox><Label Name="keys.kname:{n}" Text="{n}" TextSize="15"/></HBox>
      <WrapBox Spacing="8"><Label Text="{tag}" Color="{color}" Slot.VAlign="Center"/>{lock}</WrapBox>
    </VBox>
    <Button Text="&#x22ef;" Style="Flat" Tooltip="More" OnClicked="keys.more:{n}" Slot.VAlign="Top"/>
  </HBox>
  <Label Class="mono" Selectable="true" Text="{fp}" Tooltip="Fingerprint"/>
  <HBox><Label Name="keys.kcomment:{n}" Class="{comment_class}" Text="{comment}"/></HBox>
  {uses_box}
  {warns_box}
  <WrapBox Spacing="4">
    <Button Text="Copy public key" Enabled="{has_pub}" OnClicked="keys.copy-pub:{n}"/>
    <Button Text="Install on server" Style="Primary" Enabled="{can_install}" Tooltip="Add it to a saved server's authorized_keys" OnClicked="keys.install:{n}"/>
    <Button Text="Test login" Enabled="{has_priv}" Tooltip="Log in to a saved server with only this key" OnClicked="keys.test:{n}"/>
  </WrapBox>
</VBox></Border>"#,
                cls = bulk::card_class(BULK, &k.name),
                check = bulk::check_xml(BULK, &k.name),
                color = type_color(k.label),
                tag = esc(&tag),
                fp = esc(k.fingerprint.as_deref().unwrap_or("fingerprint unknown (encrypted, no .pub)")),
                comment_class = if k.comment.is_empty() { "muted" } else { "" },
                comment = esc(if k.comment.is_empty() { "no comment" } else { &k.comment }),
                uses_box = if uses.is_empty() { String::new() } else { format!(r#"<WrapBox Spacing="10">{uses}</WrapBox>"#) },
                warns_box = if warns.is_empty() { String::new() } else { format!(r#"<VBox Spacing="4">{warns}</VBox>"#) },
                has_pub = k.public_key.is_some() || k.has_public,
                can_install = k.public_key.is_some(),
                has_priv = k.has_private,
            ),
        );
        let (n1, n2) = (k.name.clone(), k.name.clone());
        lively::card(
            card,
            CardHooks::new().click(bulk::card_click(BULK, &k.name)).menu(move |x, y| key_menu(&n1, x, y)).double(move |t| {
                if lively::named_ancestor(t, "keys.kcomment:", card).is_some() {
                    comment_inline(&n2);
                } else {
                    rename_inline(&n2);
                }
            }),
        );
    }
}

/// Renames a key pair in place; the saved servers that log in with it follow.
fn rename_inline(name: &str) {
    let old = name.to_string();
    lively::rename_label(w(&format!("keys.kname:{name}")), name, move |new| {
        match keys::rename(&old, &new) {
            Ok(()) => {
                let file = server::ssh_dir().join(&new).to_string_lossy().into_owned();
                let mut moved = 0;
                for mut srv in remote::servers() {
                    if keys::is_key_file(server::s(&srv, "identityFile"), &old) {
                        srv["identityFile"] = json!(file);
                        let id = server::id(&srv);
                        app::with(|a| a.store.put("servers", &id, &srv));
                        moved += 1;
                    }
                }
                let in_config = st(|s| s.keys.iter().find(|k| k.name == old).map(|k| k.in_config.clone())).unwrap_or_default();
                let mut text = format!("{old} is now {new}");
                if moved > 0 {
                    text.push_str(&format!(" ({moved} saved server{} updated)", if moved > 1 { "s" } else { "" }));
                }
                crate::views::motion::toast_ok(&text);
                if !in_config.is_empty() {
                    toast(&format!("~/.ssh/config still names {old} (Host {}): edit it in the config tab.", in_config.join(", ")));
                }
            }
            Err(e) => toast_error(&e),
        }
        reload("keys");
    });
}

/// Edits the comment of a key (in its .pub) in place.
fn comment_inline(name: &str) {
    let Some(k) = st(|s| s.keys.iter().find(|k| k.name == name).cloned()) else { return };
    if !k.has_public {
        return comment_dialog(name);
    }
    let n = name.to_string();
    lively::rename_label(w(&format!("keys.kcomment:{name}")), &k.comment, move |c| {
        match keys::set_comment(&n, &c) {
            Ok(()) => crate::views::motion::toast_ok("Comment saved"),
            Err(e) => toast_error(&e),
        }
        reload("keys");
    });
}

fn render_authorized() {
    let body = w("keys.body-authorized");
    ui::clear(body);
    let Some((file, entries)) = st(|s| s.authorized.as_ref().map(|a| (a.file.clone(), a.entries.clone()))) else {
        ui::add_xml(body, &crate::views::motion::skeleton_xml(3));
        return;
    };
    let me = keys::default_comment();
    ui::add_xml(body, &format!(r#"<VBox Spacing="2"><Label Wrap="true" Text="Keys that may log in to {} over SSH."/><Label Class="mono" Text="{}"/></VBox>"#, esc(&me), esc(&file)));
    if entries.is_empty() {
        ui::add_xml(body, &empty("Nobody can log in here with a key", "Add a public key to let its owner log in to this machine.", Some(("+ Add key", "keys.add-auth"))));
        return;
    }
    for e in &entries {
        if e.invalid {
            ui::add_xml(
                body,
                &format!(
                    r#"<Border Class="card" Padding="10"><HBox Spacing="8"><Label Class="bad" Text="not a key" Slot.VAlign="Center"/><Label Class="mono" Text="{}" Slot.Fill="1" Slot.VAlign="Center"/>{}</HBox></Border>"#,
                    esc(&e.raw.chars().take(120).collect::<String>()),
                    remove_button("auth", e.index, "Remove")
                ),
            );
            continue;
        }
        let k = &e.key;
        let label = keys::label(&k.key_type);
        let row = ui::add_xml(
            body,
            &format!(
                r#"<Border Class="card" Padding="10" Opacity="{op}"><VBox Spacing="4">
  <HBox Spacing="8">
    <Checkbox Name="keys.auth-on.{i}" Style="Switch" Checked="{on}" Tooltip="{tip}" Slot.VAlign="Center"/>
    <Label Text="{tag}" Color="{color}" Slot.VAlign="Center"/>
    <Label Text="{comment}" Class="{cc}" Slot.Fill="1" Slot.VAlign="Center"/>
    {remove}
  </HBox>
  <Label Class="mono" Selectable="true" Text="{fp}"/>
  {opts}
</VBox></Border>"#,
                op = if e.enabled { "1" } else { "0.55" },
                i = e.index,
                on = e.enabled,
                tip = if e.enabled { "Switch off (the line is commented out, not deleted)" } else { "Switch on" },
                tag = esc(&format!("{label}{}", k.bits.map(|b| format!(" · {b}")).unwrap_or_default())),
                color = type_color(label),
                comment = esc(if k.comment.is_empty() { "-" } else { &k.comment }),
                cc = if k.comment.is_empty() { "muted" } else { "" },
                remove = remove_button("auth", e.index, "Remove"),
                fp = esc(&k.fingerprint),
                opts = if k.options.is_empty() { String::new() } else { format!(r#"<Label Class="mono" Wrap="true" Text="options: {}"/>"#, esc(&k.options)) },
            ),
        );
        let index = e.index;
        let (raw, enabled, fp) = (e.raw.clone(), e.enabled, k.fingerprint.clone());
        lively::card(
            row,
            CardHooks::new().menu(move |x, y| {
                let items: Vec<(&str, String)> = vec![
                    (if enabled { "Switch off" } else { "Switch on" }, format!("keys.auth-toggle:{index}|{}", !enabled)),
                    ("Copy the key line", format!("keys.copy-text:{}", raw.trim_start_matches(keys::OFF))),
                    ("Copy the fingerprint", format!("keys.copy-text:{fp}")),
                    ("-", String::new()),
                    ("Remove", format!("keys.remove:auth|{index}")),
                ];
                ui::context_menu(app::window(), x, y, &items);
            }),
        );
        ui::on_check(find(row, &format!("keys.auth-on.{index}")), move |on| {
            let version = st(|s| s.authorized.as_ref().map(|a| a.version.clone()));
            match keys::set_authorized_enabled(index, on, version.as_deref()) {
                Ok(()) => toast(if on { "Key switched on" } else { "Key switched off" }),
                Err(e) => toast_error(&e),
            }
            rt::later(0.0, || reload("authorized"));
        });
    }
}

fn render_known() {
    let body = w("keys.body-known");
    ui::clear(body);
    let Some((file, entries)) = st(|s| s.known.as_ref().map(|k| (k.file.clone(), k.entries.clone()))) else {
        ui::add_xml(body, &crate::views::motion::skeleton_xml(3));
        return;
    };
    ui::set_text(w("keys.known-file"), &file);
    if entries.is_empty() {
        ui::add_xml(body, &empty("No trusted servers yet", "ssh adds a server here the first time you connect and accept its host key.", None));
        return;
    }
    let q = st(|s| s.known_query.clone());
    let mut list: Vec<&keys::KnownEntry> = if q.is_empty() { entries.iter().collect() } else { entries.iter().filter(|e| e.matched).collect() };
    // hashed names cannot be read: they go after the named ones
    let keys = sort::Keys::new(|e: &&keys::KnownEntry| if e.hashed { "\u{10FFFF}".to_string() } else { e.hosts.join(" ") }).kind(|e: &&keys::KnownEntry| e.label.to_string());
    sort::apply(&mut list, sort::mode(SORT_KNOWN, &SORT_KNOWN_MODES), &keys);
    if !q.is_empty() && !list.is_empty() {
        ui::add_xml(
            body,
            &format!(
                r#"<WrapBox Spacing="8"><Label Wrap="true" Text="{} entr{} for {}." Slot.VAlign="Center"/><Button Text="Forget {}" Class="danger" Style="Primary" OnClicked="keys.forget"/></WrapBox>"#,
                list.len(),
                if list.len() == 1 { "y" } else { "ies" },
                esc(&q),
                esc(&q)
            ),
        );
    }
    if list.is_empty() {
        ui::add_xml(body, &format!(r#"<Label Class="dim" Text="No entry for {}."/>"#, esc(&q)));
        return;
    }
    for e in list.iter().take(500) {
        let hosts = if e.hashed { format!("hashed{}", if e.matched { format!("  {q}") } else { String::new() }) } else { e.hosts.join("  ") };
        let card = ui::add_xml(
            body,
            &format!(
                r#"<Border Class="card" Padding="10"><VBox Spacing="3">
  <HBox Spacing="8">
    <Label Text="{hosts}" Class="{hc}" Slot.Fill="1" Slot.VAlign="Center" Tooltip="{tip}"/>
    {marker}
    <Label Text="{label}" Color="{color}" Slot.VAlign="Center"/>
    {remove}
  </HBox>
  <Label Class="mono" Selectable="true" Text="{fp}"/>
</VBox></Border>"#,
                hosts = esc(&hosts),
                hc = if e.hashed { "dim" } else { "" },
                tip = if e.hashed { "The host name is stored as a hash; search for it by name" } else { "" },
                marker = if e.marker.is_empty() { String::new() } else { format!(r#"<Label Class="dim" Text="{}" Slot.VAlign="Center"/>"#, esc(&e.marker)) },
                label = e.label,
                color = type_color(e.label),
                remove = remove_button("known", e.index, "Remove"),
                fp = esc(&e.fingerprint),
            ),
        );
        let (index, first, fp, hashed) = (e.index, e.hosts.first().cloned().unwrap_or_else(|| q.clone()), e.fingerprint.clone(), e.hashed);
        let all = e.hosts.join(",");
        lively::card(
            card,
            CardHooks::new().menu(move |x, y| {
                let items: Vec<(&str, String)> = vec![
                    ("Copy the host names", if hashed { String::new() } else { format!("keys.copy-text:{all}") }),
                    ("Copy the fingerprint", format!("keys.copy-text:{fp}")),
                    ("-", String::new()),
                    ("Forget this host (every entry)…", if first.is_empty() { String::new() } else { format!("keys.forget-host:{first}") }),
                    ("Remove this entry", format!("keys.remove:known|{index}")),
                ];
                ui::context_menu(app::window(), x, y, &items);
            }),
        );
    }
    if list.len() > 500 {
        ui::add_xml(body, &format!(r#"<Label Class="muted" Text="... and {} more: search for a host to find it."/>"#, list.len() - 500));
    }
}

fn render_config() {
    let raw = st(|s| s.raw);
    ui::visible(w("keys.cfg-hosts"), !raw);
    ui::visible(w("keys.cfg-text"), raw);
    ui::set_attr(w("keys.cfg-form"), "Style", if raw { "Default" } else { "Primary" });
    ui::set_attr(w("keys.cfg-raw"), "Style", if raw { "Primary" } else { "Default" });
    let body = w("keys.body-config");
    ui::clear(body);
    let Some((file, blocks)) = st(|s| s.config.as_ref().map(|c| (c.file.clone(), c.blocks.clone()))) else {
        ui::add_xml(body, &crate::views::motion::skeleton_xml(3));
        return;
    };
    ui::set_text(w("keys.cfg-file"), &format!("{file} · the previous version is kept as config.neximus.bak"));
    let hosts: Vec<&keys::Block> = blocks.iter().filter(|b| b.kind == "host").collect();
    let others: Vec<&keys::Block> = blocks.iter().filter(|b| b.kind != "host").collect();
    if hosts.is_empty() {
        ui::add_xml(body, &empty("No Host aliases yet", "A Host block gives a server a short name: ssh myserver instead of ssh -p 2222 me@203.0.113.5.", Some(("+ Add host", "keys.cfg-add"))));
    }
    for b in hosts {
        let user = b.field("User");
        let hostname = b.field("HostName");
        let port = b.field("Port");
        let summary = format!(
            "{}{}{}",
            if user.is_empty() { String::new() } else { format!("{user}@") },
            if hostname.is_empty() { b.patterns.first().cloned().unwrap_or_default() } else { hostname },
            if port.is_empty() { String::new() } else { format!(":{port}") }
        );
        let rows: String = ["HostName", "User", "Port", "IdentityFile", "ProxyJump"]
            .iter()
            .filter_map(|k| {
                let v = b.field(k);
                (!v.is_empty()).then(|| (k, v))
            })
            .enumerate()
            .map(|(r, (k, v))| format!(r#"<Label Class="dim" Text="{k}" Slot.Row="{r}" Slot.Column="0"/><Label Class="mono" Text="{}" Slot.Row="{r}" Slot.Column="1"/>"#, esc(&v)))
            .collect();
        let extra = b.other.iter().filter(|l| !l.is_empty() && !l.starts_with('#')).count();
        let card = ui::add_xml(
            body,
            &format!(
                r#"<Border Class="card" Padding="12"><VBox Spacing="6">
  <HBox Spacing="8">
    <Label Text="&#xf120;" TextSize="16" Class="title" Slot.VAlign="Center"/>
    <VBox Spacing="1" Slot.Fill="1"><HBox><Label Name="keys.cpats:{i}" Text="{pats}" TextSize="15" Tooltip="Double-click to rename the Host"/></HBox><Label Class="dim" Text="{summary}"/></VBox>
  </HBox>
  <Grid Columns="auto,1" Spacing="6">{rows}</Grid>
  {extra}
  <WrapBox Spacing="4"><Button Text="Edit" OnClicked="keys.cfg-edit:{i}"/>{remove}</WrapBox>
</VBox></Border>"#,
                pats = esc(&b.patterns.join(" ")),
                summary = esc(&summary),
                extra = if extra > 0 { format!(r#"<Label Class="muted" Text="+ {extra} other option{}"/>"#, if extra == 1 { "" } else { "s" }) } else { String::new() },
                i = b.index,
                remove = remove_button("cfg", b.index, "Delete"),
            ),
        );
        let (i, i2) = (b.index, b.index);
        lively::card(
            card,
            CardHooks::new()
                .menu(move |x, y| {
                    let items: Vec<(&str, String)> = vec![("Edit…", format!("keys.cfg-edit:{i}")), ("Rename", format!("keys.cfg-rename:{i}")), ("-", String::new()), ("Delete", format!("keys.remove:cfg|{i}"))];
                    ui::context_menu(app::window(), x, y, &items);
                })
                .double(move |_| host_rename_inline(i2)),
        );
    }
    if !others.is_empty() {
        ui::add_xml(body, r#"<HBox Spacing="6" Slot.Padding="0,8,0,0"><Label Text="Other blocks" TextSize="14"/><Label Class="muted" Text="(edit them as text)"/></HBox>"#);
        for b in others {
            ui::add_xml(body, &format!(r#"<Border Class="card" Padding="10"><Label Class="mono" Selectable="true" Wrap="true" Text="{}"/></Border>"#, esc(&b.lines.join("\n"))));
        }
    }
}

/// Renames a Host block (its patterns) in place; the rest of the block stays as it is.
fn host_rename_inline(index: usize) {
    let Some(b) = st(|s| s.config.as_ref().and_then(|c| c.blocks.iter().find(|b| b.index == index && b.kind == "host").cloned())) else { return };
    lively::rename_label(w(&format!("keys.cpats:{index}")), &b.patterns.join(" "), move |pats| {
        let fields: Vec<(String, String)> = ["HostName", "User", "Port", "IdentityFile", "ProxyJump"].iter().map(|k| (k.to_string(), b.field(k))).collect();
        let version = st(|s| s.config.as_ref().map(|x| x.version.clone()));
        match keys::save_host(Some(index), &pats, &fields, &b.other.join("\n"), version.as_deref()) {
            Ok(()) => crate::views::motion::toast_ok(&format!("Host {pats} saved")),
            Err(e) => toast_error(&e),
        }
        reload("config");
    });
}

// ---------- dialogs ----------

/// A form dialog: `body` is the XML of its fields, `submit` the label of its button (empty: only Close). `on_submit`
/// gets the content; an Err shows under the fields, Ok(true) closes it, Ok(false) keeps it (work in the background).
fn form(title: &str, body: &str, submit: &str, danger: bool, on_submit: impl Fn(Rid) -> Result<bool, String> + 'static) {
    let button = if submit.is_empty() {
        String::new()
    } else if danger {
        format!(r#"<Button Name="kd.submit" Text="{}" Class="danger" Style="Primary" OnClicked="rd:submit"/>"#, esc(submit))
    } else {
        format!(r#"<Button Name="kd.submit" Text="{}" Style="Primary" OnClicked="rd:submit"/>"#, esc(submit))
    };
    let content = widget_from_xml(&form_xml(title, body, &button, submit.is_empty()));
    if let Some(setup) = SETUP.with(|s| s.borrow_mut().take()) {
        setup(content);
    }
    for n in ["kd.name", "kd.host", "kd.patterns", "kd.comment", "kd.old", "kd.next", "kd.passphrase"] {
        let x = find(content, n);
        if x != R_INVALID_ID {
            unsafe { Rwidget_focus(x) };
            break;
        }
    }
    let actions = FIELD_ACTION.with(|f| f.borrow_mut().take());
    dialogs::run_content(content, move |value, c| match value {
        "" => dialogs::close(c, 0),
        "submit" => {
            ui::set_text(find(c, "kd.error"), "");
            match on_submit(c) {
                Ok(true) => dialogs::close(c, 1),
                Ok(false) => {}
                Err(e) => ui::set_text(find(c, "kd.error"), &e),
            }
        }
        other => {
            if let Some(cb) = &actions {
                cb(other, c);
            }
        }
    });
}

fn form_xml(title: &str, body: &str, button: &str, close_only: bool) -> String {
    format!(
        r#"<Border Class="dialog panel" Padding="18" Width="{w}">
 <ScrollBox MaxHeight="{h}">
  <VBox Spacing="8" Slot.Padding="0,0,10,0">
    <Label Text="{title}" TextSize="17" Wrap="true"/>
    {body}
    <Label Name="kd.error" Class="bad" Wrap="true" Text=""/>
    <WrapBox Spacing="8" Slot.HAlign="Right"><Button Text="{cancel}" OnClicked="rd:"/>{button}</WrapBox>
  </VBox>
 </ScrollBox>
</Border>"#,
        w = dialogs::width(560.0),
        h = dialogs::height(720.0),
        title = esc(title),
        cancel = if close_only { "Close" } else { "Cancel" },
    )
}

fn on_field_action(f: impl Fn(&str, Rid) + 'static) {
    FIELD_ACTION.with(|x| *x.borrow_mut() = Some(Box::new(f)));
}

/// A form dialog with a setup step (callbacks of its fields) before it shows.
fn form_with_setup(title: &str, body: &str, submit: &str, danger: bool, setup: impl FnOnce(Rid) + 'static, on_submit: impl Fn(Rid) -> Result<bool, String> + 'static) {
    SETUP.with(|s| *s.borrow_mut() = Some(Box::new(setup)));
    form(title, body, submit, danger, on_submit);
}

fn field(label: &str, name: &str, value: &str, placeholder: &str, password: bool) -> String {
    format!(r#"<VBox Spacing="3"><Label Class="dim" Wrap="true" Text="{}"/><TextInput Name="{name}" Text="{}" Placeholder="{}" Password="{password}"/></VBox>"#, esc(label), esc(value), esc(placeholder))
}

fn val(c: Rid, name: &str) -> String {
    ui::input_text(find(c, name))
}

fn server_items(selected: Option<&str>) -> (String, i32, Vec<String>) {
    let list = ssh_servers();
    if list.is_empty() {
        return ("No saved SSH servers: add one in the SSH menu".into(), 0, Vec::new());
    }
    let ids: Vec<String> = list.iter().map(server::id).collect();
    let items = list
        .iter()
        .map(|s| format!("{} ({}{})", server::name(s), if server::s(s, "username").is_empty() { String::new() } else { format!("{}@", server::s(s, "username")) }, server::s(s, "host")).replace('|', "/"))
        .collect::<Vec<_>>()
        .join("|");
    let sel = selected.and_then(|id| ids.iter().position(|x| x == id)).unwrap_or(0) as i32;
    (items, sel, ids)
}

fn suggest_name(kind: &str) -> String {
    let names: Vec<String> = st(|s| s.keys.iter().map(|k| k.name.clone()).collect());
    let taken = |n: &str| names.iter().any(|x| x == n) || server::ssh_dir().join(n).nx_exists();
    let base = format!("id_{kind}");
    if !taken(&base) {
        return base;
    }
    (2..).map(|i| format!("{base}_{i}")).find(|n| !taken(n)).unwrap_or(base)
}

const BITS: &[(&str, &[u32])] = &[("ed25519", &[]), ("rsa", &[4096, 3072, 2048]), ("ecdsa", &[521, 384, 256])];

fn new_key_body() -> String {
    let dir = server::ssh_dir().to_string_lossy().into_owned();
    format!(
        r#"<WrapBox Spacing="8">
  <VBox Spacing="3" MinWidth="220"><Label Class="dim" Text="Type"/><ComboBox Name="kd.type" Items="ED25519 (recommended)|RSA|ECDSA" Selected="0"/></VBox>
  <VBox Name="kd.bits-row" Spacing="3" MinWidth="160" Visibility="Collapsed"><Label Class="dim" Text="Size"/><ComboBox Name="kd.bits" Items="4096 bits" Selected="0"/></VBox>
</WrapBox>
{name}
{comment}
<WrapBox Spacing="8">
  <VBox Spacing="3" MinWidth="200"><Label Class="dim" Text="Passphrase (optional)"/><TextInput Name="kd.passphrase" Password="true"/></VBox>
  <VBox Spacing="3" MinWidth="200"><Label Class="dim" Text="Repeat passphrase"/><TextInput Name="kd.passphrase2" Password="true"/></VBox>
</WrapBox>
<Label Class="muted" Wrap="true" Text="A passphrase protects the key if the file is ever copied. Without one, anyone who gets the file can use it."/>"#,
        name = field(&format!("File name (in {dir})"), "kd.name", &suggest_name("ed25519"), "", false),
        comment = field("Comment (shown on servers, e.g. who and which machine)", "kd.comment", &keys::default_comment(), "", false),
    )
}

fn new_key_dialog() {
    form_with_setup(
        "New SSH key",
        &new_key_body(),
        "Create key",
        false,
        |c| {
            dialogs::on_combo(find(c, "kd.type"), move |i| {
                let (kind, bits) = BITS[(i.max(0) as usize).min(2)];
                ui::visible(find(c, "kd.bits-row"), !bits.is_empty());
                dialogs::set_combo_items(find(c, "kd.bits"), &bits.iter().map(|b| format!("{b} bits")).collect::<Vec<_>>(), 0);
                let name = find(c, "kd.name");
                let cur = ui::input_text(name);
                let auto = ["ed25519", "rsa", "ecdsa"].iter().any(|k| cur == format!("id_{k}") || cur.strip_prefix(&format!("id_{k}_")).is_some_and(|n| n.chars().all(|c| c.is_ascii_digit())));
                if auto {
                    ui::set_input_text(name, &suggest_name(kind));
                }
            });
        },
        |c| {
            let (p1, p2) = (val(c, "kd.passphrase"), val(c, "kd.passphrase2"));
            if p1 != p2 {
                return Err("The two passphrases are not the same.".into());
            }
            let i = (dialogs::combo_selected(find(c, "kd.type")).max(0) as usize).min(2);
            let (kind, bits) = BITS[i];
            let b = bits.get(dialogs::combo_selected(find(c, "kd.bits")).max(0) as usize).copied();
            let name = val(c, "kd.name").trim().to_string();
            let comment = val(c, "kd.comment");
            ui::set_input_text(find(c, "kd.passphrase"), "");
            ui::set_input_text(find(c, "kd.passphrase2"), "");
            let busy = crate::views::motion::busy(find(c, "kd.submit"), "Creating…");
            ui::set_text(find(c, "kd.error"), "");
            remote::background(
                move || keys::generate(&name, kind, b, &comment, &p1).map(|_| name),
                move |r| {
                    let open = dialogs::is_open(c);
                    busy.done(r.is_ok());
                    match r {
                        Ok(name) => {
                            crate::views::motion::toast_ok(&format!("Created {name}"));
                            if open {
                                dialogs::close(c, 1);
                            }
                        }
                        Err(e) if open => {
                            ui::set_text(find(c, "kd.error"), &e);
                        }
                        Err(e) => toast_error(&e),
                    }
                    reload("keys");
                },
            );
            Ok(false)
        },
    );
}

/// Install the key on a saved server; asks for a password once when the server has none saved and no key works.
fn install_dialog(name: &str, preset_server: Option<String>) {
    let Some(k) = st(|s| s.keys.iter().find(|k| k.name == name).cloned()) else { return };
    let (items, sel, ids) = server_items(preset_server.as_deref());
    let body = format!(
        r#"<Label Class="muted" Wrap="true" Text="Adds the public key to ~/.ssh/authorized_keys on the server, like ssh-copy-id. It is not added twice."/>
<Label Class="mono" Wrap="true" Selectable="true" Text="{line}"/>
<VBox Spacing="3"><Label Class="dim" Text="Server"/><ComboBox Name="kd.server" Items="{items}" Selected="{sel}"/></VBox>
<VBox Name="kd.pass-row" Spacing="3" Visibility="Collapsed"><Label Class="dim" Text="Password for this login (used once, not saved)"/><TextInput Name="kd.password" Password="true"/></VBox>
<Checkbox Name="kd.use" Checked="true" Text="Also use this key for the server (its Private key file), so SSH, Files and the other menus log in with it"/>"#,
        line = esc(k.public_key.as_deref().unwrap_or("")),
        items = esc(&items),
    );
    let name = name.to_string();
    form(&format!("Install {name} on a server"), &body, "Install", false, move |c| {
        let Some(id) = ids.get(dialogs::combo_selected(find(c, "kd.server")).max(0) as usize).cloned() else { return Err("Pick a saved server first.".into()) };
        let password = val(c, "kd.password");
        let use_it = dialogs::checked(find(c, "kd.use"));
        install(c, name.clone(), id, password, use_it, None);
        Ok(false)
    });
}

fn install(c: Rid, name: String, server_id: String, password: String, use_it: bool, trust: Option<String>) {
    let Some(srv) = remote::find_server(&server_id) else { return };
    let line = match keys::public_key(&name) {
        Ok(l) => l,
        Err(e) => return ui::set_text(find(c, "kd.error"), &e),
    };
    let busy = crate::views::motion::busy(find(c, "kd.submit"), "Installing…");
    ui::set_text(find(c, "kd.error"), "");
    let srv2 = srv.clone();
    let (pw, tr) = (password.clone(), trust.clone());
    remote::background(
        move || -> Result<bool, remote::ssh::ConnectError> {
            use remote::ssh::{ConnectError, Login};
            let mut login = Login::saved(&srv2, tr).map_err(ConnectError::Failed)?;
            if !pw.is_empty() {
                login.password = pw;
            }
            let conn = remote::ssh::connect(&srv2, &login)?;
            if let Some(t) = conn.trusted.clone() {
                let id = server::id(&srv2);
                rt::post(move || remote::ssh::remember_host_key(&id, &t));
            }
            let script = keys::install_script(&line).map_err(ConnectError::Failed)?;
            let out = conn.exec(&script, std::time::Duration::from_secs(20)).map_err(ConnectError::Failed)?;
            if out.code != 0 || !(out.stdout.contains("NEXIMUS-ADDED") || out.stdout.contains("NEXIMUS-ALREADY")) {
                let why = if out.stderr.trim().is_empty() { out.stdout.trim() } else { out.stderr.trim() };
                let last = why.lines().last().map(String::from).unwrap_or_else(|| format!("exit {}", out.code));
                return Err(ConnectError::Failed(format!("The server refused: {last}. (A Unix shell is needed on the server.)")));
            }
            Ok(out.stdout.contains("NEXIMUS-ADDED"))
        },
        move |r| {
            let open = dialogs::is_open(c);
            let sname = server::name(&srv);
            busy.done(r.is_ok());
            if open {
                ui::set_text(find(c, "kd.error"), "");
            }
            match r {
                Ok(added) => {
                    if use_it {
                        let file = st(|s| s.keys.iter().find(|k| k.name == name).map(|k| k.path.clone()));
                        if let (Some(file), Some(mut cur)) = (file, remote::find_server(&server_id)) {
                            cur["identityFile"] = json!(file);
                            app::with(|a| a.store.put("servers", &server_id, &cur));
                        }
                    }
                    if open {
                        ui::set_input_text(find(c, "kd.password"), "");
                        dialogs::close(c, 1);
                    }
                    toast(&if added { format!("{name} is installed on {sname}") } else { format!("{sname} already had {name}") });
                    reload("keys");
                }
                Err(remote::ssh::ConnectError::HostKey(k)) => {
                    if dialogs::confirm_host_key(&k) {
                        if open {
                            install(c, name, server_id, password, use_it, Some(k.fingerprint));
                        }
                    } else if open {
                        ui::set_text(find(c, "kd.error"), "Not installed: the server's host key was not trusted.");
                    }
                }
                Err(remote::ssh::ConnectError::Auth { trusted, .. }) => {
                    if let Some(t) = trusted {
                        remote::ssh::remember_host_key(&server_id, &t);
                    }
                    if open {
                        ui::visible(find(c, "kd.pass-row"), true);
                        unsafe { Rwidget_focus(find(c, "kd.password")) };
                        ui::set_text(find(c, "kd.error"), if password.is_empty() { "The server needs a password for this login. Type it and press Install again." } else { "That password did not work." });
                    }
                }
                Err(e) if open => ui::set_text(find(c, "kd.error"), &e.to_string()),
                Err(e) => toast_error(&e.to_string()),
            }
        },
    );
}

/// Logs in with only this key: no saved password, no ssh-agent, no other key.
fn test_dialog(name: &str) {
    let Some(k) = st(|s| s.keys.iter().find(|k| k.name == name).cloned()) else { return };
    let (items, sel, ids) = server_items(None);
    let body = format!(
        r#"<Label Class="muted" Wrap="true" Text="Logs in with only this key: no saved password, no ssh-agent, no other key."/>
<VBox Spacing="3"><Label Class="dim" Text="Server"/><ComboBox Name="kd.server" Items="{items}" Selected="{sel}"/></VBox>
{pass}
<Label Name="kd.result" Wrap="true" Text=""/>
<Button Name="kd.install" Text="Install on server" Style="Primary" Visibility="Collapsed" OnClicked="rd:install"/>"#,
        items = esc(&items),
        pass = if k.encrypted == Some(true) { field("Passphrase of the key", "kd.passphrase", "", "", true) } else { String::new() },
    );
    let name = name.to_string();
    let ids2 = ids.clone();
    let name2 = name.clone();
    on_field_action(move |action, c| {
        if action == "install" {
            let id = ids2.get(dialogs::combo_selected(find(c, "kd.server")).max(0) as usize).cloned();
            dialogs::close(c, 0);
            let n = name2.clone();
            rt::later(0.0, move || install_dialog(&n, id));
        }
    });
    form(&format!("Test login with {name}"), &body, "Test", false, move |c| {
        let Some(id) = ids.get(dialogs::combo_selected(find(c, "kd.server")).max(0) as usize).cloned() else { return Err("Pick a saved server first.".into()) };
        let pass = if find(c, "kd.passphrase") != R_INVALID_ID { val(c, "kd.passphrase") } else { String::new() };
        if k.encrypted == Some(true) && pass.is_empty() {
            return Err(format!("{} is protected by a passphrase.", k.name));
        }
        run_test(c, k.clone(), id, pass, None);
        Ok(false) // stays open to show the result
    });
}

fn run_test(c: Rid, k: KeyInfo, server_id: String, passphrase: String, trust: Option<String>) {
    let Some(srv) = remote::find_server(&server_id) else { return };
    let result = find(c, "kd.result");
    ui::set_attr(result, "Class", "dim");
    ui::set_text(result, "");
    ui::visible(find(c, "kd.install"), false);
    let busy = crate::views::motion::busy(find(c, "kd.submit"), "Testing…");
    let (srv2, path, pass, tr) = (srv.clone(), k.path.clone(), passphrase.clone(), trust.clone());
    remote::background(
        move || -> Result<String, remote::ssh::ConnectError> {
            let login = remote::ssh::Login { password: String::new(), trust: tr, key_only: Some((std::path::PathBuf::from(path), (!pass.is_empty()).then_some(pass))) };
            let conn = remote::ssh::connect(&srv2, &login)?;
            if let Some(t) = conn.trusted.clone() {
                let id = server::id(&srv2);
                rt::post(move || remote::ssh::remember_host_key(&id, &t));
            }
            Ok(conn.exec("whoami 2>/dev/null || echo \"%USERNAME%\"", std::time::Duration::from_secs(10)).map(|o| o.stdout.trim().to_string()).unwrap_or_default())
        },
        move |r| {
            busy.done(r.is_ok());
            if !dialogs::is_open(c) {
                return;
            }
            let result = find(c, "kd.result");
            let sname = server::name(&srv);
            match r {
                Ok(user) => {
                    ui::set_attr(result, "Class", "good");
                    ui::set_text(result, &format!("It works. {sname} accepted {}{}.", k.name, if user.is_empty() { String::new() } else { format!(", logged in as {user}") }));
                }
                Err(remote::ssh::ConnectError::HostKey(hk)) => {
                    if dialogs::confirm_host_key(&hk) {
                        run_test(c, k, server_id, passphrase, Some(hk.fingerprint));
                    } else {
                        ui::set_attr(result, "Class", "bad");
                        ui::set_text(result, "The server's host key was not trusted.");
                    }
                }
                Err(remote::ssh::ConnectError::Auth { trusted, .. }) => {
                    if let Some(t) = trusted {
                        remote::ssh::remember_host_key(&server_id, &t);
                    }
                    ui::set_attr(result, "Class", "bad");
                    ui::set_text(result, &format!("Not accepted. {sname} does not accept {} (yet). Use \"Install on server\" first.", k.name));
                    let b = find(c, "kd.install");
                    ui::set_text(b, &format!("Install on {sname}"));
                    ui::visible(b, k.public_key.is_some());
                }
                Err(e) => {
                    ui::set_attr(result, "Class", "bad");
                    ui::set_text(result, &e.to_string());
                }
            }
        },
    );
}

/// Two steps: a warning, then the key with Copy and Save.
fn private_dialog(name: &str) {
    let body = format!(
        r#"<Label Class="bad" Wrap="true" Text="Anyone who sees this text can log in wherever {} is installed."/><Label Wrap="true" Text="Only continue to move it to another machine you own. Never paste it into chats, tickets or websites."/>"#,
        esc(name)
    );
    let n = name.to_string();
    let shown = std::rc::Rc::new(RefCell::new(None::<String>));
    let s2 = shown.clone();
    form("Show private key?", &body, "Show private key", true, move |_| {
        *s2.borrow_mut() = Some(keys::private_key(&n)?);
        Ok(true)
    });
    let Some(key) = shown.borrow_mut().take() else { return };
    let title = format!("Private key: {name}");
    let file_name = name.to_string();
    let k2 = key.clone();
    on_field_action(move |action, _| match action {
        "copy" => {
            ui::clipboard_set(&k2);
            toast("Private key copied");
        }
        "save" => {
            let home = crate::store::home().to_string_lossy().into_owned();
            if let Some(p) = dialogs::save_file("Save the private key", &home, &file_name) {
                use crate::os::posix::fs::OpenOptionsExt;
                let r = crate::os::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&p).and_then(|mut f| std::io::Write::write_all(&mut f, k2.as_bytes()));
                match r {
                    Ok(()) => toast(&format!("Saved to {p}")),
                    Err(e) => toast_error(&e.to_string()),
                }
            }
        }
        _ => {}
    });
    let body = r#"<TextEditor Name="kd.private" ReadOnly="true" Height="300" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12"/>
<WrapBox Spacing="8"><Button Text="Copy" OnClicked="rd:copy"/><Button Text="Save..." OnClicked="rd:save"/><Label Class="muted" Text="Closing this window clears it." Slot.VAlign="Center"/></WrapBox>"#;
    form_with_setup(&title, body, "", false, move |c| unsafe { Rtext_editor_set_text(find(c, "kd.private"), cstr(&key).as_ptr()) }, |_| Ok(true));
}

fn comment_dialog(name: &str) {
    let k = st(|s| s.keys.iter().find(|k| k.name == name).cloned());
    let body = field(&format!("Comment (in {name}.pub)"), "kd.comment", k.as_ref().map(|k| k.comment.as_str()).unwrap_or(""), "", false);
    let n = name.to_string();
    form(&format!("Comment of {name}"), &body, "Save", false, move |c| {
        keys::set_comment(&n, &val(c, "kd.comment"))?;
        reload("keys");
        Ok(true)
    });
}

fn passphrase_dialog(name: &str) {
    let k = st(|s| s.keys.iter().find(|k| k.name == name).cloned());
    let encrypted = k.as_ref().and_then(|k| k.encrypted) == Some(true);
    let body = format!(
        r#"{old}
<WrapBox Spacing="8">
  <VBox Spacing="3" MinWidth="200"><Label Class="dim" Text="New passphrase (empty: none)"/><TextInput Name="kd.next" Password="true"/></VBox>
  <VBox Spacing="3" MinWidth="200"><Label Class="dim" Text="Repeat"/><TextInput Name="kd.next2" Password="true"/></VBox>
</WrapBox>
<Label Class="muted" Wrap="true" Text="Servers keep working: only the file on this machine changes."/>"#,
        old = if encrypted { field("Current passphrase", "kd.old", "", "", true) } else { r#"<Label Class="muted" Text="This key has no passphrase yet."/>"#.to_string() },
    );
    let n = name.to_string();
    form(&format!("Passphrase of {name}"), &body, "Change passphrase", false, move |c| {
        let (a, b) = (val(c, "kd.next"), val(c, "kd.next2"));
        if a != b {
            return Err("The two new passphrases are not the same.".into());
        }
        let old = if find(c, "kd.old") != R_INVALID_ID { val(c, "kd.old") } else { String::new() };
        keys::change_passphrase(&n, &old, &a)?;
        for x in ["kd.old", "kd.next", "kd.next2"] {
            if find(c, x) != R_INVALID_ID {
                ui::set_input_text(find(c, x), "");
            }
        }
        toast(&if a.is_empty() { format!("{n} no longer has a passphrase") } else { format!("{n} has a new passphrase") });
        reload("keys");
        Ok(true)
    });
}

fn make_public_dialog(name: &str) {
    let k = st(|s| s.keys.iter().find(|k| k.name == name).cloned());
    if k.as_ref().and_then(|k| k.encrypted) != Some(true) {
        match keys::make_public(name, "") {
            Ok(()) => toast(&format!("{name}.pub written")),
            Err(e) => toast_error(&e),
        }
        return reload("keys");
    }
    let n = name.to_string();
    form(&format!("Make {name}.pub"), &field("Passphrase of the key", "kd.passphrase", "", "", true), "Write .pub", false, move |c| {
        keys::make_public(&n, &val(c, "kd.passphrase"))?;
        toast(&format!("{n}.pub written"));
        reload("keys");
        Ok(true)
    });
}

fn add_authorized_dialog() {
    let mine: Vec<KeyInfo> = st(|s| s.keys.iter().filter(|k| k.public_key.is_some()).cloned().collect());
    let items = std::iter::once("(paste one below)".to_string()).chain(mine.iter().map(|k| format!("{} · {}", k.name, k.comment).replace('|', "/"))).collect::<Vec<_>>().join("|");
    let body = format!(
        r#"{mine}
<VBox Spacing="3"><Label Class="dim" Text="Public key line"/><TextEditor Name="kd.line" Height="110" Wrap="true" Placeholder="ssh-ed25519 AAAAC3Nza... someone@laptop"/></VBox>
<Label Class="muted" Wrap="true" Text="Only paste public keys (they start with ssh-ed25519, ssh-rsa or ecdsa-...). Options such as from=&quot;10.0.0.*&quot; may go in front."/>"#,
        mine = if mine.is_empty() { String::new() } else { format!(r#"<VBox Spacing="3"><Label Class="dim" Text="One of my keys"/><ComboBox Name="kd.mine" Items="{}" Selected="0"/></VBox>"#, esc(&items)) },
    );
    let lines: Vec<String> = mine.iter().map(|k| k.public_key.clone().unwrap_or_default()).collect();
    form_with_setup(
        "Allow a key to log in here",
        &body,
        "Add key",
        false,
        move |c| {
            let combo = find(c, "kd.mine");
            if combo != R_INVALID_ID {
                dialogs::on_combo(combo, move |i| {
                    if let Some(l) = (i > 0).then(|| lines.get(i as usize - 1)).flatten() {
                        unsafe { Rtext_editor_set_text(find(c, "kd.line"), cstr(l).as_ptr()) };
                    }
                });
            }
        },
        |c| {
            let line = ui::editor_text(find(c, "kd.line"));
            let version = st(|s| s.authorized.as_ref().map(|a| a.version.clone()));
            keys::add_authorized(&line, version.as_deref())?;
            toast("Key added to authorized_keys");
            reload("authorized");
            Ok(true)
        },
    );
}

fn forget_dialog(host: &str) {
    let body = format!(
        r#"<Label Class="muted" Wrap="true" Text="Removes every known_hosts entry of the host, hashed ones too (like ssh-keygen -R). Do this after a server was reinstalled; the next connection asks to trust its new key. The old file is kept as known_hosts.old."/>{}"#,
        field("Host", "kd.host", host, "example.com or [example.com]:2222", false)
    );
    form("Forget a host", &body, "Forget", true, move |c| {
        let host = val(c, "kd.host");
        let version = st(|s| s.known.as_ref().map(|k| k.version.clone()));
        let n = keys::forget_host(&host, version.as_deref())?;
        toast(&format!("Forgot {} ({n} entr{})", host.trim(), if n == 1 { "y" } else { "ies" }));
        st(|s| s.known_query.clear());
        ui::set_input_text(w("keys.known-search"), "");
        reload("known");
        Ok(true)
    });
}

fn host_body(b: &keys::Block, key_items: &str) -> String {
    format!(
        r#"{patterns}
<WrapBox Spacing="8">
  <VBox Spacing="3" MinWidth="240"><Label Class="dim" Text="HostName"/><TextInput Name="kd.HostName" Text="{hn}" Placeholder="203.0.113.5 or server.example.com"/></VBox>
  <VBox Spacing="3" Width="110"><Label Class="dim" Text="Port"/><TextInput Name="kd.Port" Text="{port}" Placeholder="22"/></VBox>
</WrapBox>
<WrapBox Spacing="8">
  <VBox Spacing="3" MinWidth="180"><Label Class="dim" Text="User"/><TextInput Name="kd.User" Text="{user}"/></VBox>
  <VBox Spacing="3" MinWidth="180"><Label Class="dim" Text="ProxyJump (optional)"/><TextInput Name="kd.ProxyJump" Text="{pj}" Placeholder="bastion"/></VBox>
</WrapBox>
<VBox Spacing="3"><Label Class="dim" Text="IdentityFile (the key to log in with)"/><TextInput Name="kd.IdentityFile" Text="{idf}" Placeholder="~/.ssh/id_ed25519"/><ComboBox Name="kd.keys" Items="{key_items}" Selected="0"/></VBox>
<VBox Spacing="3"><Label Class="dim" Text="Other options (one per line, e.g. ServerAliveInterval 30)"/><TextEditor Name="kd.other" Height="100" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12"/></VBox>"#,
        patterns = field("Host (the short name; several names separated by spaces)", "kd.patterns", &b.patterns.join(" "), "myserver", false),
        hn = esc(&b.field("HostName")),
        port = esc(&b.field("Port")),
        user = esc(&b.field("User")),
        pj = esc(&b.field("ProxyJump")),
        idf = esc(&b.field("IdentityFile")),
        key_items = esc(key_items),
    )
}

fn host_dialog(index: Option<usize>) {
    let block = index.and_then(|i| st(|s| s.config.as_ref().and_then(|c| c.blocks.iter().find(|b| b.index == i).cloned())));
    let b = block.clone().unwrap_or_default();
    let keys_list: Vec<KeyInfo> = st(|s| s.keys.iter().filter(|k| k.has_private).cloned().collect());
    let key_items = std::iter::once(if keys_list.is_empty() { "No keys in ~/.ssh".to_string() } else { "Pick one of your keys...".to_string() })
        .chain(keys_list.iter().map(|k| format!("{} · {}", k.label, if k.comment.is_empty() { &k.name } else { &k.comment }).replace('|', "/")))
        .collect::<Vec<_>>()
        .join("|");
    let names: Vec<String> = keys_list.iter().map(|k| format!("~/.ssh/{}", k.name)).collect();
    let other = b.other.join("\n");
    let title = match &block {
        Some(b) => format!("Edit Host {}", b.patterns.join(" ")),
        None => "Add a Host".into(),
    };
    form_with_setup(
        &title,
        &host_body(&b, &key_items),
        "Save",
        false,
        move |c| {
            unsafe { Rtext_editor_set_text(find(c, "kd.other"), cstr(&other).as_ptr()) };
            dialogs::on_combo(find(c, "kd.keys"), move |i| {
                if let Some(p) = (i > 0).then(|| names.get(i as usize - 1)).flatten() {
                    ui::set_input_text(find(c, "kd.IdentityFile"), p);
                }
            });
        },
        move |c| {
            let fields: Vec<(String, String)> = ["HostName", "User", "Port", "IdentityFile", "ProxyJump"].iter().map(|k| (k.to_string(), val(c, &format!("kd.{k}")))).collect();
            let version = st(|s| s.config.as_ref().map(|x| x.version.clone()));
            keys::save_host(index, &val(c, "kd.patterns"), &fields, &ui::editor_text(find(c, "kd.other")), version.as_deref())?;
            toast(if index.is_some() { "Host saved" } else { "Host added" });
            reload("config");
            Ok(true)
        },
    );
}

fn import_dialog() {
    let home = crate::store::home().to_string_lossy().into_owned();
    let Some(path) = dialogs::open_file("Import an SSH key (private key or .pub)", &home, true) else { return };
    let base = std::path::Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let base = base.strip_suffix(".pub").unwrap_or(&base).to_string();
    let detail = format!("Copies {path} into {} (a private key gets the permissions 600).", server::ssh_dir().display());
    let Some((_, name)) = dialogs::ask("Import key", &detail, Some(Input { label: "Name in ~/.ssh", value: &base, password: false }), &[("Import", "ok", "Primary")]) else { return };
    match keys::import(std::path::Path::new(&path), name.trim()) {
        Ok(()) => toast(&format!("Imported {}", name.trim())),
        Err(e) => toast_error(&e),
    }
    reload("keys");
}

// ---------- actions ----------

fn more_menu(name: &str) {
    let (x, y) = dialogs::mouse();
    key_menu(name, x, y);
}

/// The menu of a key: its buttons, and the rest.
fn key_menu(name: &str, x: f32, y: f32) {
    let Some(k) = st(|s| s.keys.iter().find(|k| k.name == name).cloned()) else { return };
    let n = name.to_string();
    let has_servers = !ssh_servers().is_empty();
    let mut items: Vec<(&str, String)> = vec![
        ("Copy public key", if k.public_key.is_some() || k.has_public { format!("keys.copy-pub:{n}") } else { String::new() }),
        ("Install on server…", if k.public_key.is_some() && has_servers { format!("keys.install:{n}") } else { String::new() }),
        ("Test login…", if k.has_private && has_servers { format!("keys.test:{n}") } else { String::new() }),
        ("-", String::new()),
        ("Rename", format!("keys.rename:{n}")),
        ("Edit comment", format!("keys.comment-inline:{n}")),
    ];
    if k.has_private {
        items.push((if k.encrypted == Some(true) { "Change passphrase" } else { "Add a passphrase" }, format!("keys.passphrase:{n}")));
        if !k.has_public {
            items.push(("Make .pub", format!("keys.make-pub:{n}")));
        }
        items.push(("Fix permissions (600)", format!("keys.fix:{n}")));
    }
    items.push(("-", String::new()));
    if k.has_private {
        items.push(("Show private key...", format!("keys.private:{n}")));
    }
    items.push(("Delete (to the trash)", format!("keys.delete:{n}")));
    ui::context_menu(app::window(), x, y, &items);
}

// ---------- bulk: Delete the selected key pairs (to the trash) ----------

const BULK: &str = "keys.mine";

thread_local! {
    static TRASHED: std::sync::Arc<std::sync::Mutex<Vec<(String, keys::Saved)>>> = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
}

fn key_of(name: &str) -> Option<KeyInfo> {
    st(|s| s.keys.iter().find(|k| k.name == name).cloned())
}

fn register_bulk() {
    let delete = Action::new("delete", "Delete")
        .danger()
        .verb("Moving to the trash")
        .subtitle("The key files go to the trash (Undo in the toast writes them back).")
        .applies(|n, _| if key_of(n).is_some() { Ok(()) } else { Err("gone".into()) })
        .warn(|n, _| {
            let k = key_of(n)?;
            let mut w = Vec::new();
            if !k.used_by.is_empty() {
                w.push(format!("used by saved server{} {}: {} can no longer log in with it", if k.used_by.len() > 1 { "s" } else { "" }, k.used_by.join(", "), if k.used_by.len() > 1 { "they" } else { "it" }));
            }
            if !k.in_config.is_empty() {
                w.push(format!("named in ~/.ssh/config: {}", k.in_config.join(", ")));
            }
            (!w.is_empty()).then(|| w.join("; "))
        })
        .detail(|n, _| key_of(n).map(|k| format!("{}{}", k.label, if k.has_private { "" } else { " (public only)" })))
        .notes(|ids, _| {
            let used: Vec<String> = ids.iter().filter_map(|n| key_of(n)).flat_map(|k| k.used_by).collect();
            if used.is_empty() {
                Vec::new()
            } else {
                vec![format!("{} saved server{} log{} in with these keys.", used.len(), if used.len() == 1 { "" } else { "s" }, if used.len() == 1 { "s" } else { "" })]
            }
        })
        .run(|_| {
            let trashed = TRASHED.with(|t| t.clone());
            Ok(Box::new(move |n: &str, _: &bulk::Opts| {
                let saved = keys::snapshot(n);
                keys::remove(n)?;
                if let (Ok(saved), Ok(mut t)) = (saved, trashed.lock()) {
                    t.push((n.to_string(), saved));
                }
                Ok("moved to the trash".into())
            }) as bulk::Worker)
        });
    bulk::register(
        BULK,
        List::new("key", "keys").action(delete).redraw(render_keys).done(|_| {
            let saved: Vec<(String, keys::Saved)> = TRASHED.with(|t| t.lock().map(|mut v| std::mem::take(&mut *v)).unwrap_or_default());
            if !saved.is_empty() {
                let n = saved.len();
                crate::views::motion::toast_undo(&format!("{n} key{} moved to the trash", if n == 1 { "" } else { "s" }), move || {
                    let failed: Vec<String> = saved.iter().filter_map(|(name, s)| keys::restore(s).err().map(|e| format!("{name}: {e}"))).collect();
                    if failed.is_empty() {
                        crate::views::motion::toast_ok("Keys restored");
                    } else {
                        toast_error(&failed.join("; "));
                    }
                    reload("keys");
                });
            }
            reload("keys");
        }),
    );
}

/// Removes a line (or a Host block) at once; Undo writes the file back as it was (when nobody changed it since).
fn remove(what: &str, index: usize) {
    let file = match what {
        "auth" => keys::authorized_file(),
        "known" => keys::known_file(),
        _ => keys::config_file(),
    };
    let before = keys::file_text(&file);
    let r = match what {
        "auth" => {
            let v = st(|s| s.authorized.as_ref().map(|a| a.version.clone()));
            keys::remove_authorized(index, v.as_deref()).map(|_| "Removed from authorized_keys")
        }
        "known" => {
            let v = st(|s| s.known.as_ref().map(|a| a.version.clone()));
            keys::remove_known(index, v.as_deref()).map(|_| "Removed from known_hosts")
        }
        _ => {
            let v = st(|s| s.config.as_ref().map(|a| a.version.clone()));
            keys::remove_host(index, v.as_deref()).map(|_| "Host removed")
        }
    };
    let tab = match what {
        "auth" => "authorized",
        "known" => "known",
        _ => "config",
    };
    match (r, before) {
        (Ok(m), Ok(text)) => {
            let after = keys::file_version(&file);
            crate::views::motion::toast_undo(m, move || {
                match keys::put_back(&file, &text, &after) {
                    Ok(()) => crate::views::motion::toast_ok("Put back"),
                    Err(e) => toast_error(&e),
                }
                reload(tab);
            });
        }
        (Ok(m), Err(_)) => toast(m),
        (Err(e), _) => toast_error(&e),
    }
    reload(tab);
}

/// Key files dropped on My keys: each is imported under its own name.
fn import_paths(paths: Vec<String>) {
    let (mut ok, mut errors) = (Vec::new(), Vec::new());
    for p in &paths {
        let base = std::path::Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let name = base.strip_suffix(".pub").unwrap_or(&base).to_string();
        // a pair dropped together: the private key brings its .pub along
        if base.ends_with(".pub") && paths.iter().any(|x| x == p.strip_suffix(".pub").unwrap_or(p)) {
            continue;
        }
        match keys::import(std::path::Path::new(p), &name) {
            Ok(()) => ok.push(name),
            Err(e) => errors.push(e),
        }
    }
    if !ok.is_empty() {
        crate::views::motion::toast_ok(&format!("Imported {}", ok.join(", ")));
    }
    if let Some(e) = errors.first() {
        toast_error(e);
    }
    reload("keys");
}

/// Public keys dropped on authorized_keys (files, or a key line as text): they may log in here.
fn authorize_paths(paths: Vec<String>, text: String) {
    let mut lines: Vec<String> = paths.iter().filter_map(|p| crate::os::fs::read_to_string(p).ok()).flat_map(|t| t.lines().map(String::from).collect::<Vec<_>>()).collect();
    if paths.is_empty() {
        lines.extend(text.lines().map(String::from));
    }
    let lines: Vec<String> = lines.into_iter().map(|l| l.trim().to_string()).filter(|l| !l.is_empty() && !l.starts_with('#')).collect();
    if lines.is_empty() {
        return toast_error("Drop .pub files (public keys) here.");
    }
    let (mut added, mut errors) = (0, Vec::new());
    for l in &lines {
        load_tab("authorized");
        let version = st(|s| s.authorized.as_ref().map(|a| a.version.clone()));
        match keys::add_authorized(l, version.as_deref()) {
            Ok(()) => added += 1,
            Err(e) => errors.push(e),
        }
    }
    if added > 0 {
        crate::views::motion::toast_ok(&format!("{added} key{} added to authorized_keys", if added > 1 { "s" } else { "" }));
    }
    if let Some(e) = errors.first() {
        toast_error(e);
    }
    reload("authorized");
}

fn set_raw(raw: bool) {
    st(|s| s.raw = raw);
    if raw {
        load_tab("config");
        let text = st(|s| s.config.as_ref().map(|c| c.text.clone())).unwrap_or_default();
        unsafe { Rtext_editor_set_text(w("keys.cfg-editor"), cstr(&text).as_ptr()) };
    }
    render_config();
}

fn save_raw() {
    let text = ui::editor_text(w("keys.cfg-editor"));
    let version = st(|s| s.config.as_ref().map(|c| c.version.clone()));
    match keys::save_config_text(&text, version.as_deref()) {
        Ok(()) => {
            toast("~/.ssh/config saved");
            st(|s| s.raw = false);
            reload("config");
        }
        Err(e) => toast_error(&e),
    }
}

fn build(host: Rid) {
    remote::lively::test_actions();
    let dir = crate::ui_dir();
    let root = unsafe { Rwidget_create_from_xml_file(cstr(&dir.join("keys.xml").to_string_lossy()).as_ptr()) };
    unsafe { Rwidget_add_child(host, root) };
    st(|s| s.built = true);
    register_bulk();
    bulk::keys(BULK, w("keys.tab-keys"));
    let tab = app::with(|a| a.setting_str("nativeKeysTab", "keys"));
    let i = TABS.iter().position(|t| *t == tab).unwrap_or(0);
    st(|s| s.tab = i);
    unsafe { Rtab_view_set_active(w("keys.tabs"), i as i32) };
    ui::on_tab_changed(w("keys.tabs"), |i| {
        let i = (i.max(0) as usize).min(3);
        st(|s| s.tab = i);
        app::with(|a| a.store.set_setting("nativeKeysTab", &json!(TABS[i])));
        reload(current());
    });
    crate::views::responsive::tab_picker(w("keys.tabpick"), w("keys.tabs"), &["My keys", "authorized_keys", "known_hosts", "config"], crate::views::responsive::PHONE);
    sort::on_change(SORT_KEYS, render_keys);
    sort::add_to_with(w("keys.known-sortbox"), SORT_KNOWN, &SORT_KNOWN_MODES, &[(Mode::Newest, "Newest added"), (Mode::Oldest, "Oldest added"), (Mode::Manual, "File order")], render_known);
    ui::on_text_changed(w("keys.known-search"), |t| {
        let seq = st(|s| {
            s.known_query = t.trim().to_string();
            s.known_seq += 1;
            s.known_seq
        });
        rt::later(0.25, move || {
            if st(|s| s.known_seq == seq) {
                load_tab("known");
                render_known();
                render_counts();
            }
        });
    });
    rt::on("keys.refresh", load_all);
    rt::on("keys.import", import_dialog);
    rt::on("keys.new", new_key_dialog);
    rt::on("keys.add-auth", add_authorized_dialog);
    rt::on("keys.forget", || {
        let q = st(|s| s.known_query.clone());
        forget_dialog(&q);
    });
    rt::on("keys.cfg-add", || host_dialog(None));
    rt::on("keys.cfg-form", || set_raw(false));
    rt::on("keys.cfg-raw", || set_raw(true));
    rt::on("keys.cfg-save", save_raw);
    rt::on_arg("keys.cfg-edit", |i, _| host_dialog(i.parse().ok()));
    rt::on_arg("keys.remove", |arg, _| {
        if let Some((what, i)) = arg.split_once('|') {
            if let Ok(i) = i.parse() {
                remove(what, i);
            }
        }
    });
    rt::on_arg("keys.more", |n, _| more_menu(n));
    rt::on_arg("keys.copy-pub", |n, _| match keys::public_key(n) {
        Ok(k) => {
            ui::clipboard_set(&k);
            toast(&format!("Public key of {n} copied"));
        }
        Err(e) => toast_error(&e),
    });
    rt::on_arg("keys.install", |n, _| {
        if ssh_servers().is_empty() {
            return toast_error("No saved SSH servers: add one in the SSH menu.");
        }
        install_dialog(n, None)
    });
    rt::on_arg("keys.test", |n, _| {
        if ssh_servers().is_empty() {
            return toast_error("No saved SSH servers: add one in the SSH menu.");
        }
        test_dialog(n)
    });
    rt::on_arg("keys.make-pub", |n, _| make_public_dialog(n));
    rt::on_arg("keys.fix", |n, _| {
        match keys::fix_permissions(n) {
            Ok(()) => toast(&format!("Permissions of {n} fixed")),
            Err(e) => toast_error(&e),
        }
        reload("keys");
    });
    rt::on_arg("keys.comment", |n, _| comment_dialog(n));
    rt::on_arg("keys.passphrase", |n, _| passphrase_dialog(n));
    rt::on_arg("keys.private", |n, _| private_dialog(n));
    // to the Trash at once; Undo writes the files back (the copy in the Trash stays)
    rt::on_arg("keys.delete", |n, _| {
        let saved = keys::snapshot(n);
        match keys::remove(n) {
            Ok(()) => match saved {
                Ok(saved) => crate::views::motion::toast_undo(&format!("{n} moved to the trash"), move || {
                    match keys::restore(&saved) {
                        Ok(()) => crate::views::motion::toast_ok("Key restored"),
                        Err(e) => toast_error(&e),
                    }
                    reload("keys");
                }),
                Err(_) => toast(&format!("{n} moved to the trash")),
            },
            Err(e) => toast_error(&e),
        }
        reload("keys");
    });
    rt::on_arg("keys.rename", |n, _| rename_inline(n));
    rt::on_arg("keys.comment-inline", |n, _| comment_inline(n));
    rt::on_arg("keys.cfg-rename", |i, _| {
        if let Ok(i) = i.parse() {
            host_rename_inline(i);
        }
    });
    rt::on_arg("keys.copy-text", |t, _| {
        ui::clipboard_set(t);
        toast("Copied");
    });
    rt::on_arg("keys.forget-host", |h, _| forget_dialog(h));
    rt::on_arg("keys.auth-toggle", |a, _| {
        let Some((i, on)) = a.split_once('|') else { return };
        let (Ok(i), on) = (i.parse::<usize>(), on == "true") else { return };
        let version = st(|s| s.authorized.as_ref().map(|a| a.version.clone()));
        match keys::set_authorized_enabled(i, on, version.as_deref()) {
            Ok(()) => toast(if on { "Key switched on" } else { "Key switched off" }),
            Err(e) => toast_error(&e),
        }
        reload("authorized");
    });
    // key files dropped from the desktop: imported (My keys) or allowed to log in (authorized_keys)
    lively::on_drop(w("keys.tab-keys"), |d| {
        if !d.kind.is_empty() {
            return false;
        }
        if d.dropped() {
            let paths = d.paths.clone();
            rt::later(0.0, move || import_paths(paths));
        }
        true
    });
    lively::on_drop(w("keys.tab-authorized"), |d| {
        if !d.kind.is_empty() {
            return false;
        }
        if d.dropped() {
            let (paths, text) = (d.paths.clone(), d.text.clone());
            rt::later(0.0, move || authorize_paths(paths, text));
        }
        true
    });
    if std::env::var("NEXIMUS_CHECK_XML").is_ok() {
        check_xml();
    }
}

/// `NEXIMUS_CHECK_XML=1 --test`: builds every dialog of the menu once (not shown), so the XML warnings show.
fn check_xml() {
    let b = keys::Block::default();
    for body in [new_key_body(), host_body(&b, "a|b"), field("x", "kd.x", "", "", true)] {
        let wgt = widget_from_xml(&form_xml("Check", &body, r#"<Button Text="OK" Style="Primary" OnClicked="rd:submit"/>"#, false));
        unsafe { Rwidget_destroy(wgt) };
    }
}

/// Builds the menu into `host` the first time, refreshes it after.
pub fn show(host: Rid) {
    if !st(|s| s.built) {
        build(host);
    }
    load_all();
}

/// The "+ ..." button of the top bar: the action of the tab shown.
pub fn action() {
    match current() {
        "keys" => new_key_dialog(),
        "authorized" => add_authorized_dialog(),
        "known" => {
            let q = st(|s| s.known_query.clone());
            forget_dialog(&q)
        }
        _ => host_dialog(None),
    }
}
