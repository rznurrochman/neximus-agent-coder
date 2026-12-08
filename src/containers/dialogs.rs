//! The dialogs of the Docker and Podman menus: Run container, Create volume, Inspect, volume Details, Restore and
//! Clone (legacy/public/index.html #run-dialog, #volume-dialog and the wide files-dialog).
use super::engine::{self, Container, Host, RunInput, VolumeInput};
use super::menu::{self, post, busy, toast, toast_error, with};
use crate::app;
use crate::rt;
use crate::ui::{self, esc, find};
use raven::*;
use serde_json::Value;
use std::cell::RefCell;
use std::ffi::c_void;
use std::os::raw::c_int;
use std::sync::Arc;

type Closed = Option<Box<dyn FnOnce(i32)>>;
unsafe extern "C" fn closed_cb(_c: Rid, result: c_int, d: *mut c_void) {
    let mut b = Box::from_raw(d as *mut Closed);
    if let Some(f) = b.take() {
        f(result);
    }
}

/// Shows `xml` as a dialog of the window (it does not wait). `on_closed` runs when it closes (Escape: 0).
pub fn open_dialog(xml: &str, on_closed: impl FnOnce(i32) + 'static) -> Rid {
    let content = widget_from_xml(xml);
    let data: Box<Closed> = Box::new(Some(Box::new(on_closed)));
    unsafe { Rdialog_open(app::window(), content, Some(closed_cb), Box::into_raw(data) as *mut c_void) };
    content
}

pub fn close(content: Rid, result: i32) {
    if content != R_INVALID_ID {
        unsafe { Rdialog_close(content, result) };
    }
}

/// The dialog open now (one at a time per menu, as legacy shares its dialogs).
struct Open {
    key: &'static str,
    kind: &'static str,
    content: Rid,
    data: Vec<String>,
}

thread_local! {
    static OPEN: RefCell<Option<Open>> = const { RefCell::new(None) };
}

fn open_one(key: &'static str, kind: &'static str, xml: &str, data: Vec<String>) -> Rid {
    if let Some(c) = OPEN.with(|o| o.borrow().as_ref().map(|o| o.content)) {
        close(c, 0);
    }
    let content = open_dialog(xml, move |_| {
        OPEN.with(|o| {
            let mut o = o.borrow_mut();
            if o.as_ref().is_some_and(|x| x.kind == kind) {
                *o = None;
            }
        });
    });
    OPEN.with(|o| *o.borrow_mut() = Some(Open { key, kind, content, data }));
    if std::env::var_os("NEXIMUS_DOCKER_SYNC").is_some() {
        eprintln!("{key}: dialog {kind} open ({} widgets)", unsafe { Rwidget_get_child_count(content) });
    }
    content
}

fn current(kind: &str) -> Option<(&'static str, Rid, Vec<String>)> {
    OPEN.with(|o| o.borrow().as_ref().filter(|x| x.kind == kind).map(|x| (x.key, x.content, x.data.clone())))
}

fn field(content: Rid, key: &str, name: &str) -> Rid {
    find(content, &format!("{key}.{name}"))
}

fn input(content: Rid, key: &str, name: &str) -> String {
    let w = field(content, key, name);
    if unsafe { Rwidget_get_type(w) } == R_WIDGET_TEXT_EDITOR {
        ui::editor_text(w)
    } else {
        ui::input_text(w)
    }
}

fn checked(content: Rid, key: &str, name: &str) -> bool {
    unsafe { Rcheckbox_is_checked(field(content, key, name)) != 0 }
}

fn show_error(content: Rid, key: &str, name: &str, text: &str) {
    let e = field(content, key, name);
    ui::set_text(e, text);
    ui::visible(e, !text.is_empty());
}

fn shell_quote(s: &str) -> String {
    if s.contains(|c: char| c.is_whitespace() || "\"'$`\\".contains(c)) {
        format!("'{}'", s.replace('\'', "'\\''"))
    } else {
        s.to_string()
    }
}

fn close_button(key: &str) -> String {
    format!(r#"<HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Close" Style="Primary" OnClicked="{key}.dlg:close"/></HBox>"#)
}

pub fn build(key: &'static str) {
    rt::on_arg(&format!("{key}.dlg"), |act, _| {
        if act == "close" {
            if let Some(c) = OPEN.with(|o| o.borrow().as_ref().map(|o| o.content)) {
                close(c, 0);
            }
        }
    });
    rt::on_arg(&format!("{key}.run"), move |act, _| match act {
        "ok" => submit_run(key),
        "addvol" => add_run_volume(key),
        _ => {
            if let Some((_, c, _)) = current("run") {
                close(c, 0);
            }
        }
    });
    rt::on_arg(&format!("{key}.vol"), move |act, _| match act {
        "ok" => submit_volume(key),
        _ => {
            if let Some((_, c, _)) = current("volume") {
                close(c, 0);
            }
        }
    });
    rt::on_arg(&format!("{key}.restore"), move |act, _| match act {
        "ok" => submit_restore(key),
        _ => {
            if let Some((_, c, _)) = current("restore") {
                close(c, 0);
            }
        }
    });
    rt::on_arg(&format!("{key}.clone"), move |act, _| match act {
        "ok" => submit_clone(key),
        _ => {
            if let Some((_, c, _)) = current("clone") {
                close(c, 0);
            }
        }
    });
    // links inside a dialog: close it and go there
    rt::on_arg(&format!("{key}.goto-volume"), move |name, _| {
        if let Some(c) = OPEN.with(|o| o.borrow().as_ref().map(|o| o.content)) {
            close(c, 0);
        }
        menu::show_volume(key, name);
    });
    rt::on_arg(&format!("{key}.goto-container"), move |name, _| {
        if let Some(c) = OPEN.with(|o| o.borrow().as_ref().map(|o| o.content)) {
            close(c, 0);
        }
        menu::show_container(key, name);
    });
}

// ---------- run container ----------

pub fn open_run(key: &'static str, image: &str) {
    let Some((engine_name, volumes)) = with(key, |m| (m.engine.name, m.volumes.iter().map(|v| (v.name.clone(), format!("{}{}", menu::volume_label(v), if v.kind != "local" { format!(" ({})", v.kind) } else { String::new() }))).collect::<Vec<_>>())) else { return };
    if !with(key, |m| m.connected()).unwrap_or(false) {
        toast_error(&format!("Not connected to {engine_name}. Click Connect first."));
        return;
    }
    let has_vol = !volumes.is_empty();
    let items = if has_vol { std::iter::once("Pick a volume...".to_string()).chain(volumes.iter().map(|v| v.1.clone())).collect::<Vec<_>>().join("|") } else { "No volumes yet".into() };
    let off = if has_vol { "" } else { r#" Enabled="false""# };
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="16" Width="660">
<ScrollBox><VBox Spacing="7" Slot.Padding="0,0,10,0">
  <Label Text="Run container" TextSize="16"/>
  <WrapBox Spacing="10">
    <VBox Spacing="3" Width="296"><Label Class="dim" Text="Image"/><TextInput Name="{key}.run.image" Placeholder="e.g. nginx:alpine" Text="{image}"/></VBox>
    <VBox Spacing="3" Width="296"><Label Class="dim" Text="Name (optional)"/><TextInput Name="{key}.run.name" Placeholder="{engine_name} picks one"/></VBox>
  </WrapBox>
  <Label Class="dim" Text="Ports (host:container, separated by commas)"/>
  <TextInput Name="{key}.run.ports" Placeholder="e.g. 8080:80, 127.0.0.1:5432:5432"/>
  <Label Class="dim" Text="Environment (one KEY=value per line)"/>
  <TextEditor Name="{key}.run.env" Height="76" Placeholder="POSTGRES_PASSWORD=secret" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="13"/>
  <Label Class="dim" Wrap="true" Text="Volumes (one per line: host path or volume name : container path[:ro])"/>
  <TextEditor Name="{key}.run.volumes" Height="60" Placeholder="pgdata:/var/lib/postgresql/data" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="13"/>
  <WrapBox Spacing="6">
    <ComboBox Name="{key}.run.volpick" Width="220" Items="{items}" Selected="0" Tooltip="An existing volume"{off}/>
    <TextInput Name="{key}.run.volpath" Placeholder="Mount at, e.g. /data" Width="190" Tooltip="Path inside the container"{off}/>
    <Checkbox Name="{key}.run.volro" Text="read-only"{off}/>
    <Button Text="Add volume" OnClicked="{key}.run:addvol"{off}/>
  </WrapBox>
  <Label Class="dim" Text="Command (optional, replaces the image's default command)"/>
  <TextInput Name="{key}.run.command" Placeholder="e.g. sleep infinity"/>
  <WrapBox Spacing="16">
    <VBox Spacing="3"><Label Class="dim" Text="Restart policy"/><ComboBox Name="{key}.run.restart" Items="no|unless-stopped|always|on-failure" Selected="0" Width="190"/></VBox>
    <VBox Spacing="5"><Label Class="dim" Text="Options"/><Checkbox Name="{key}.run.it" Text="Keep a terminal open (-it), for images like ubuntu"/><Checkbox Name="{key}.run.rm" Text="Remove when it stops (--rm)"/></VBox>
  </WrapBox>
  <Label Class="muted" Wrap="true" Text="A missing image is pulled first. The new container starts right away."/>
  <Label Name="{key}.run.preview" Class="mono" Wrap="true" Selectable="true" Text=""/>
  <Label Name="{key}.run.error" Class="bad" Wrap="true" Text="" Visibility="Collapsed"/>
  <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Cancel" OnClicked="{key}.run:cancel"/><Button Name="{key}.run.submit" Text="Run" Style="Primary" OnClicked="{key}.run:ok"/></HBox>
</VBox></ScrollBox>
</Border>"#,
        image = esc(image),
        items = esc(&items),
    );
    let names: Vec<String> = volumes.into_iter().map(|v| v.0).collect();
    let content = open_one(key, "run", &xml, names);
    for n in ["run.image", "run.name", "run.ports", "run.command", "run.volpath"] {
        ui::on_text_changed(field(content, key, n), move |_| sync_run(key));
    }
    ui::on_text_committed(field(content, key, "run.volpath"), move |_| add_run_volume(key));
    for n in ["run.env", "run.volumes"] {
        ui::on_editor_changed(field(content, key, n), move || sync_run(key));
    }
    for n in ["run.it", "run.rm"] {
        ui::on_check(field(content, key, n), move |_| sync_run(key));
    }
    menu::on_combo(field(content, key, "run.restart"), move |_| sync_run(key));
    unsafe { Rwidget_focus(field(content, key, if image.is_empty() { "run.image" } else { "run.name" })) };
    sync_run(key);
}

fn run_input(content: Rid, key: &str) -> RunInput {
    let restart = ["no", "unless-stopped", "always", "on-failure"][unsafe { Rcombo_box_get_selected(field(content, key, "run.restart")) }.clamp(0, 3) as usize];
    RunInput {
        image: input(content, key, "run.image"),
        name: input(content, key, "run.name"),
        ports: input(content, key, "run.ports"),
        env: input(content, key, "run.env"),
        volumes: input(content, key, "run.volumes"),
        command: input(content, key, "run.command"),
        restart: restart.into(),
        interactive: checked(content, key, "run.it"),
        auto_remove: checked(content, key, "run.rm"),
    }
}

fn sync_run(key: &'static str) {
    let Some((_, content, _)) = current("run") else { return };
    let i = run_input(content, key);
    let cli = engine::engine(key).cli;
    let lines = |t: &str| t.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect::<Vec<_>>();
    let mut parts = vec![format!("{cli} run -d")];
    if !i.name.trim().is_empty() {
        parts.push(format!("--name {}", shell_quote(i.name.trim())));
    }
    for p in i.ports.split(|c: char| c.is_whitespace() || c == ',').filter(|p| !p.is_empty()) {
        parts.push(format!("-p {p}"));
    }
    for l in lines(&i.env) {
        parts.push(format!("-e {}", shell_quote(&l)));
    }
    for l in lines(&i.volumes) {
        parts.push(format!("-v {}", shell_quote(&l)));
    }
    if i.restart != "no" {
        parts.push(format!("--restart {}", i.restart));
    }
    if i.interactive {
        parts.push("-it".into());
    }
    if i.auto_remove && i.restart == "no" {
        parts.push("--rm".into());
    }
    parts.push(if i.image.trim().is_empty() { "<image>".into() } else { i.image.trim().to_string() });
    if !i.command.trim().is_empty() {
        parts.push(i.command.trim().to_string());
    }
    ui::set_text(field(content, key, "run.preview"), &format!("Like: {}", parts.join(" ")));
}

/// "Add volume": an existing volume, where it goes and :ro, as one more line of Volumes.
fn add_run_volume(key: &'static str) {
    let Some((_, content, names)) = current("run") else { return };
    let pick = unsafe { Rcombo_box_get_selected(field(content, key, "run.volpick")) };
    let Some(name) = (pick >= 1).then(|| names.get(pick as usize - 1).cloned()).flatten() else {
        return show_error(content, key, "run.error", "Pick a volume first.");
    };
    let dest = input(content, key, "run.volpath").trim().to_string();
    if !dest.starts_with('/') {
        return show_error(content, key, "run.error", "Mount the volume at an absolute path in the container, e.g. /data.");
    }
    let line = format!("{name}:{dest}{}", if checked(content, key, "run.volro") { ":ro" } else { "" });
    let ed = field(content, key, "run.volumes");
    let cur = ui::editor_text(ed).trim_end().to_string();
    let next = if cur.is_empty() { line } else { format!("{cur}\n{line}") };
    unsafe {
        Rtext_editor_set_text(ed, cstr(&next).as_ptr());
        Rcombo_box_set_selected(field(content, key, "run.volpick"), 0);
        Rcheckbox_set_checked(field(content, key, "run.volro"), 0);
    }
    ui::set_input_text(field(content, key, "run.volpath"), "");
    show_error(content, key, "run.error", "");
    sync_run(key);
}

fn submit_run(key: &'static str) {
    let Some((_, content, _)) = current("run") else { return };
    let i = run_input(content, key);
    let Some(host) = with(key, |m| m.host()).flatten() else {
        return show_error(content, key, "run.error", &format!("Not connected to {}.", engine::engine(key).name));
    };
    let submit = field(content, key, "run.submit");
    ui::set_text(submit, "Starting...");
    unsafe { Rwidget_set_enabled(submit, 0) };
    show_error(content, key, "run.error", "");
    let label = if i.name.trim().is_empty() { i.image.trim().to_string() } else { i.name.trim().to_string() };
    std::thread::spawn(move || {
        let r = host.run(&i);
        post(move || {
            let still = current("run").is_some_and(|c| c.1 == content);
            match r {
                Ok((_, warnings)) => {
                    if still {
                        close(content, 1);
                    }
                    toast(&format!("{label} is running"));
                    for w in warnings {
                        toast(&w);
                    }
                    menu::refresh(key);
                }
                Err(e) => {
                    if still {
                        show_error(content, key, "run.error", &e.message);
                        ui::set_text(submit, "Run");
                        unsafe { Rwidget_set_enabled(submit, 1) };
                    } else {
                        toast_error(&e.message);
                    }
                }
            }
        });
    });
}

// ---------- create volume ----------

const VOLUME_KINDS: [&str; 4] = ["local", "bind", "nfs", "cifs"];

pub fn open_volume(key: &'static str) {
    if !with(key, |m| m.connected()).unwrap_or(false) {
        return toast_error(&format!("Not connected to {}. Click Connect first.", engine::engine(key).name));
    }
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="16" Width="620">
<ScrollBox><VBox Spacing="7" Slot.Padding="0,0,10,0">
  <Label Text="Create volume" TextSize="16"/>
  <WrapBox Spacing="10">
    <VBox Spacing="3" Width="270"><Label Class="dim" Text="Name (optional)"/><TextInput Name="{key}.vol.name" Placeholder="e.g. pgdata"/></VBox>
    <VBox Spacing="3" Width="290"><Label Class="dim" Text="Storage"/><ComboBox Name="{key}.vol.kind" Items="Local (the engine's own storage)|Folder on the host (bind)|NFS share|CIFS / SMB share" Selected="0"/></VBox>
  </WrapBox>
  <WrapBox Name="{key}.vol.g-net" Spacing="10" Visibility="Collapsed">
    <VBox Spacing="3" Width="270"><Label Class="dim" Text="Server"/><TextInput Name="{key}.vol.server" Placeholder="IP or host name, e.g. 192.168.1.20"/></VBox>
    <VBox Spacing="3" Width="290"><Label Name="{key}.vol.path-label" Class="dim" Text="Path"/><TextInput Name="{key}.vol.path"/></VBox>
  </WrapBox>
  <VBox Name="{key}.vol.g-bind" Spacing="3" Visibility="Collapsed"><Label Class="dim" Text="Host folder"/><TextInput Name="{key}.vol.hostpath" Placeholder="/srv/data"/></VBox>
  <WrapBox Name="{key}.vol.g-cifs" Spacing="10" Visibility="Collapsed">
    <VBox Spacing="3" Width="180"><Label Class="dim" Text="Username"/><TextInput Name="{key}.vol.username"/></VBox>
    <VBox Spacing="3" Width="180"><Label Class="dim" Text="Password"/><TextInput Name="{key}.vol.password" Password="true"/></VBox>
    <VBox Spacing="3" Width="180"><Label Class="dim" Text="Domain (optional)"/><TextInput Name="{key}.vol.domain"/></VBox>
  </WrapBox>
  <VBox Name="{key}.vol.g-opts" Spacing="3" Visibility="Collapsed"><Label Class="dim" Text="Mount options (comma-separated, optional)"/><TextInput Name="{key}.vol.options"/></VBox>
  <Label Class="dim" Text="Labels (one key=value per line, optional)"/>
  <TextEditor Name="{key}.vol.labels" Height="56" Placeholder="backup=daily" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="13"/>
  <Label Name="{key}.vol.hint" Class="muted" Wrap="true" Text=""/>
  <Label Name="{key}.vol.preview" Class="mono" Wrap="true" Selectable="true" Text=""/>
  <Label Name="{key}.vol.error" Class="bad" Wrap="true" Text="" Visibility="Collapsed"/>
  <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Cancel" OnClicked="{key}.vol:cancel"/><Button Name="{key}.vol.submit" Text="Create" Style="Primary" OnClicked="{key}.vol:ok"/></HBox>
</VBox></ScrollBox>
</Border>"#
    );
    let content = open_one(key, "volume", &xml, Vec::new());
    for n in ["vol.name", "vol.server", "vol.path", "vol.hostpath", "vol.username", "vol.password", "vol.domain", "vol.options"] {
        ui::on_text_changed(field(content, key, n), move |_| sync_volume(key));
    }
    ui::on_editor_changed(field(content, key, "vol.labels"), move || sync_volume(key));
    menu::on_combo(field(content, key, "vol.kind"), move |_| sync_volume(key));
    unsafe { Rwidget_focus(field(content, key, "vol.name")) };
    sync_volume(key);
}

fn volume_input(content: Rid, key: &str) -> VolumeInput {
    let kind = VOLUME_KINDS[unsafe { Rcombo_box_get_selected(field(content, key, "vol.kind")) }.clamp(0, 3) as usize].to_string();
    VolumeInput {
        path: if kind == "bind" { input(content, key, "vol.hostpath") } else { input(content, key, "vol.path") },
        kind,
        name: input(content, key, "vol.name"),
        server: input(content, key, "vol.server"),
        username: input(content, key, "vol.username"),
        password: input(content, key, "vol.password"),
        domain: input(content, key, "vol.domain"),
        options: input(content, key, "vol.options"),
        labels: input(content, key, "vol.labels"),
    }
}

fn sync_volume(key: &'static str) {
    let Some((_, content, _)) = current("volume") else { return };
    let i = volume_input(content, key);
    let engine = engine::engine(key);
    let (host_name, local) = with(key, |m| (m.host_name(&m.host_id), m.host_id == engine::LOCAL)).unwrap_or_default();
    let k = i.kind.as_str();
    ui::visible(field(content, key, "vol.g-net"), k == "nfs" || k == "cifs");
    ui::visible(field(content, key, "vol.g-bind"), k == "bind");
    ui::visible(field(content, key, "vol.g-cifs"), k == "cifs");
    ui::visible(field(content, key, "vol.g-opts"), k != "local");
    let (path_label, path_ph, opts_ph) = match k {
        "nfs" => ("Export path", "/exports/data", "rw,nfsvers=4 (default)"),
        "cifs" => ("Share", "backups (or backups/sub/folder)", "vers=3.0,file_mode=0777,dir_mode=0777 (default)"),
        _ => ("Path", "", ""),
    };
    ui::set_text(field(content, key, "vol.path-label"), path_label);
    ui::set_attr(field(content, key, "vol.path"), "Placeholder", path_ph);
    ui::set_attr(field(content, key, "vol.options"), "Placeholder", opts_ph);
    let hint = match k {
        "bind" => format!("The folder must already exist on the host {} runs on ({}). Deleting the volume leaves the folder and its files.", engine.name, if local { "this machine".to_string() } else { host_name }),
        "nfs" => format!("The host {} runs on mounts the share when a container starts: it needs the NFS client (nfs-common / nfs-utils). Rootless Podman cannot mount NFS.", engine.name),
        "cifs" => format!("Needs cifs-utils on the host {} runs on. The password is kept in the volume's options, so anyone who can use {} there can read it ({} volume inspect). Rootless Podman cannot mount CIFS.", engine.name, engine.name, engine.cli),
        _ => format!("{} keeps the data in its own storage on the host ({}).", engine.name, if engine.key == "docker" { "/var/lib/docker/volumes" } else { "Podman's volume folder" }),
    };
    ui::set_text(field(content, key, "vol.hint"), &hint);
    // the same options the engine gets (the password shown as ***)
    let extra = i.options.trim().to_string();
    let or = |v: &str, d: &str| if v.trim().is_empty() { d.to_string() } else { v.trim().to_string() };
    let (typ, o, device) = match k {
        "bind" => ("none", ["bind".to_string(), extra.clone()].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(","), or(&i.path, "<folder>")),
        "nfs" => ("nfs", format!("addr={},{}", or(&i.server, "<server>"), or(&extra, "rw,nfsvers=4")), format!(":{}", or(&i.path, "<export>"))),
        "cifs" => {
            let mut o = vec![format!("addr={}", or(&i.server, "<server>"))];
            if !i.username.trim().is_empty() {
                o.push(format!("username={}", i.username.trim()));
            }
            if !i.password.is_empty() {
                o.push("password=***".into());
            }
            if !i.domain.trim().is_empty() {
                o.push(format!("domain={}", i.domain.trim()));
            }
            o.push(or(&extra, "vers=3.0,file_mode=0777,dir_mode=0777"));
            ("cifs", o.join(","), format!("//{}/{}", or(&i.server, "<server>"), or(&i.path, "<share>").trim_start_matches(['/', '\\'])))
        }
        _ => ("", String::new(), String::new()),
    };
    let mut parts = vec![format!("{} volume create", engine.cli)];
    if !typ.is_empty() {
        parts.push(format!("--opt type={typ} --opt o={} --opt device={}", shell_quote(&o), shell_quote(&device)));
    }
    for l in i.labels.lines().map(str::trim).filter(|l| !l.is_empty()) {
        parts.push(format!("--label {}", shell_quote(l)));
    }
    if !i.name.trim().is_empty() {
        parts.push(i.name.trim().to_string());
    }
    ui::set_text(field(content, key, "vol.preview"), &format!("Like: {}", parts.join(" ")));
}

fn submit_volume(key: &'static str) {
    let Some((_, content, _)) = current("volume") else { return };
    let i = volume_input(content, key);
    let Some(host) = with(key, |m| m.host()).flatten() else { return };
    let submit = field(content, key, "vol.submit");
    unsafe { Rwidget_set_enabled(submit, 0) };
    show_error(content, key, "vol.error", "");
    std::thread::spawn(move || {
        let r = host.create_volume(&i);
        post(move || {
            let still = current("volume").is_some_and(|c| c.1 == content);
            match r {
                Ok(v) => {
                    if still {
                        close(content, 1);
                    }
                    toast(&format!("Volume {} created", menu::volume_label(&v)));
                    menu::refresh(key);
                    menu::load_usage(key, true);
                    menu::show_volume(key, &v.name);
                }
                Err(e) => {
                    if still {
                        show_error(content, key, "vol.error", &e.message);
                        unsafe { Rwidget_set_enabled(submit, 1) };
                    } else {
                        toast_error(&e.message);
                    }
                }
            }
        });
    });
}

// ---------- inspect ----------

/// The container's mounts (a volume opens in the Volumes tab), its CPU and memory now, then its JSON.
pub fn inspect(key: &'static str, c: &Container) {
    let cid = c.id.clone();
    let name = c.name.clone();
    let running = c.state == "running";
    busy(
        key,
        &c.id,
        move |h: Arc<Host>| {
            let data = h.inspect(&cid)?;
            let stats = if running { h.stats(&cid).ok() } else { None };
            Ok((data, stats))
        },
        move |(data, stats)| show_inspect(key, &name, data, stats),
    );
}

fn stats_text(s: &Value) -> String {
    let f = |p: &str| s.pointer(p).and_then(|x| x.as_f64()).unwrap_or(0.0);
    let cpu_delta = f("/cpu_stats/cpu_usage/total_usage") - f("/precpu_stats/cpu_usage/total_usage");
    let sys_delta = f("/cpu_stats/system_cpu_usage") - f("/precpu_stats/system_cpu_usage");
    let cpus = s.pointer("/cpu_stats/online_cpus").and_then(|x| x.as_f64()).filter(|n| *n > 0.0).unwrap_or_else(|| s.pointer("/cpu_stats/cpu_usage/percpu_usage").and_then(|x| x.as_array()).map(|a| a.len() as f64).unwrap_or(1.0));
    let cpu = if sys_delta > 0.0 && cpu_delta > 0.0 { cpu_delta / sys_delta * cpus * 100.0 } else { 0.0 };
    let cache = s.pointer("/memory_stats/stats/inactive_file").and_then(|x| x.as_f64()).or_else(|| s.pointer("/memory_stats/stats/cache").and_then(|x| x.as_f64())).unwrap_or(0.0);
    let mem = (f("/memory_stats/usage") - cache).max(0.0);
    let limit = f("/memory_stats/limit");
    let (mut rx, mut tx) = (0.0, 0.0);
    if let Some(n) = s.get("networks").and_then(|n| n.as_object()) {
        for v in n.values() {
            rx += v.get("rx_bytes").and_then(|x| x.as_f64()).unwrap_or(0.0);
            tx += v.get("tx_bytes").and_then(|x| x.as_f64()).unwrap_or(0.0);
        }
    }
    let pids = s.pointer("/pids_stats/current").and_then(|x| x.as_u64()).unwrap_or(0);
    format!(
        "CPU {cpu:.1} %  ·  memory {}{}  ·  network ↓ {} ↑ {}  ·  {pids} processes",
        menu::format_bytes(mem as u64),
        if limit > 0.0 { format!(" of {} ({:.1} %)", menu::format_bytes(limit as u64), mem / limit * 100.0) } else { String::new() },
        menu::format_bytes(rx as u64),
        menu::format_bytes(tx as u64)
    )
}

fn show_inspect(key: &'static str, name: &str, data: Value, stats: Option<Value>) {
    let volumes: Vec<engine::Volume> = with(key, |m| m.volumes.clone()).unwrap_or_default();
    let mounts = data.get("Mounts").and_then(|m| m.as_array()).cloned().unwrap_or_default();
    let mut rows = String::new();
    for m in &mounts {
        let s = |k: &str| m.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
        let typ = s("Type");
        let vname = s("Name");
        let vol = volumes.iter().find(|v| v.name == vname);
        let color = if typ == "volume" { menu::kind_color(vol.map(|v| v.kind.as_str()).unwrap_or("local")) } else if typ == "bind" { menu::kind_color("bind") } else { "#94A3B8" };
        let source = if typ == "volume" && !vname.is_empty() {
            format!(
                r#"<Button Text="{}" Style="Flat" Tooltip="Show this volume" OnClicked="{key}.goto-volume:{}"/>{}"#,
                esc(&vol.map(menu::volume_label).unwrap_or_else(|| vname.clone())),
                esc(&vname),
                vol.filter(|v| v.kind != "local").map(|v| format!(r#"<Label Class="muted" Text="({})"/>"#, esc(&v.kind))).unwrap_or_default()
            )
        } else {
            format!(r#"<Label Class="mono" Text="{}"/>"#, esc(&s("Source")))
        };
        let rw = m.get("RW").and_then(|x| x.as_bool()) != Some(false);
        rows.push_str(&format!(
            r#"<Border Class="card" Padding="8"><WrapBox Spacing="10"><Label Text="{typ}" Color="{color}"/>{source}<Label Class="muted" Text="→"/><Label Class="mono" Text="{dest}"/><Label Class="dim" Text="{mode}"/></WrapBox></Border>"#,
            typ = esc(&typ),
            dest = esc(&s("Destination")),
            mode = if rw { "read-write" } else { "read-only" },
        ));
    }
    if rows.is_empty() {
        rows = r#"<Label Class="muted" Text="No volumes or folders mounted."/>"#.into();
    }
    let stats = stats.map(|s| format!(r#"<Label Text="Stats" TextSize="14"/><Label Class="dim" Wrap="true" Text="{}"/>"#, esc(&stats_text(&s)))).unwrap_or_default();
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="16" Width="860" Height="720">
<VBox Spacing="8">
  <Label Text="Inspect {name}" TextSize="16"/>
  <ScrollBox MaxHeight="230"><VBox Spacing="6" Slot.Padding="0,0,10,0"><Label Text="Mounts" TextSize="14"/>{rows}{stats}</VBox></ScrollBox>
  <Label Text="JSON" TextSize="14"/>
  <TextEditor Name="{key}.inspect.json" Language="JSON" ReadOnly="true" LineNumbers="true" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12" Slot.Fill="1"/>
  {close}
</VBox>
</Border>"#,
        name = esc(name),
        close = close_button(key),
    );
    let content = open_one(key, "inspect", &xml, Vec::new());
    let ed = field(content, key, "inspect.json");
    unsafe { Rtext_editor_set_text(ed, cstr(&serde_json::to_string_pretty(&data).unwrap_or_default()).as_ptr()) };
}

// ---------- volumes ----------

pub fn volume_action(key: &'static str, name: &str, act: &str) {
    let Some(v) = with(key, |m| m.find_volume(name).cloned()).flatten() else { return };
    match act {
        "files" => super::files::open_target(key, &format!("v:{}", v.name)),
        "backup" => backup(key, &v),
        "restore" => open_restore(key, &v),
        "clone" => open_clone(key, &v),
        "details" => details(key, &v),
        "delete" => super::bulkops::delete_one(key, 'v', &v.name),
        _ => {}
    }
}

fn running_users(key: &str, name: &str) -> Vec<Container> {
    with(key, |m| {
        let mut out: Vec<Container> = Vec::new();
        for (c, _, _) in m.volume_users().remove(name).unwrap_or_default() {
            if c.state == "running" && !out.iter().any(|x| x.id == c.id) {
                out.push(c);
            }
        }
        out
    })
    .unwrap_or_default()
}

fn users_warning(key: &str, users: &[Container], what: &str) -> String {
    if users.is_empty() {
        return String::new();
    }
    let names = users.iter().map(|c| c.name.clone()).collect::<Vec<_>>().join(", ");
    let many = users.len() > 1;
    format!(
        r##"<Label Color="#D9A21B" Wrap="true" Text="{}"/><Checkbox Name="{key}.stop-users" Text="{}"/>"##,
        esc(&format!("{names} {} running and use{} this volume: what {} during the {what} can leave the data inconsistent (a database most of all).", if many { "are" } else { "is" }, if many { "" } else { "s" }, if many { "they write" } else { "it writes" })),
        esc(&format!("Stop {} first, and start {} again afterwards", if many { "them" } else { "it" }, if many { "them" } else { "it" })),
    )
}

/// Stops `users`, runs `f`, starts them again (in a worker thread). Returns the result and the start errors.
fn with_stopped<T>(host: &Host, users: &[String], f: impl FnOnce() -> super::http::R<T>) -> (super::http::R<T>, Vec<String>) {
    let mut stopped: Vec<String> = Vec::new();
    let mut errors = Vec::new();
    for c in users {
        if let Err(e) = host.container_action(c, "stop") {
            for s in &stopped {
                let _ = host.container_action(s, "start");
            }
            return (Err(e), errors);
        }
        stopped.push(c.clone());
    }
    let r = f();
    for c in &stopped {
        if let Err(e) = host.container_action(c, "start") {
            errors.push(format!("{} did not start again: {}", &c[..c.len().min(12)], e.message));
        }
    }
    (r, errors)
}

fn backup(key: &'static str, v: &engine::Volume) {
    let now = crate::term::session::now_ms();
    let stamp = menu::local_date(now, true).replace(['-', ':'], "").replace(' ', "-");
    let Some(dest) = super::files::save_as("Backup volume", &format!("{}-{stamp}.tar.gz", v.name)) else { return };
    let label = menu::volume_label(v);
    toast(&format!("Backing up {label} to {dest}..."));
    let name = v.name.clone();
    let d2 = dest.clone();
    busy(key, &format!("v:{}", v.name), move |h| h.backup_volume(&name, std::path::Path::new(&d2)), move |n| toast(&format!("Backed up {label} ({})", menu::format_bytes(n))));
}

fn open_restore(key: &'static str, v: &engine::Volume) {
    let Some(file) = super::files::open_file("Restore into the volume", "*.tar;*.gz;*.tgz;*.tar.gz") else { return };
    show_restore(key, v, file);
}

pub fn show_restore(key: &'static str, v: &engine::Volume, file: String) {
    let size = crate::os::fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
    let users = running_users(key, &v.name);
    let fname = std::path::Path::new(&file).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="16" Width="560">
<ScrollBox><VBox Spacing="8" Slot.Padding="0,0,10,0">
  <Label Text="Restore into {label}" TextSize="16"/>
  <Label Wrap="true" Text="{intro}"/>
  <VBox Spacing="6">
    <Checkbox Name="{key}.restore.merge" Style="Radio" Checked="true" Text="Merge: unpack over what is there. Files with the same name are overwritten, the others stay."/>
    <Checkbox Name="{key}.restore.replace" Style="Radio" Text="Replace: delete everything in the volume first, so it holds exactly what the archive has."/>
  </VBox>
  {warn}
  <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Cancel" OnClicked="{key}.restore:cancel"/><Button Text="Restore" Class="danger" Style="Primary" OnClicked="{key}.restore:ok"/></HBox>
</VBox></ScrollBox>
</Border>"#,
        label = esc(&menu::volume_label(v)),
        intro = esc(&format!("Unpack {fname} ({}) into the volume {}.", menu::format_bytes(size), v.name)),
        warn = users_warning(key, &users, "restore"),
    );
    let mut data = vec![v.name.clone(), file];
    data.extend(users.iter().map(|c| c.id.clone()));
    open_one(key, "restore", &xml, data);
}

fn submit_restore(key: &'static str) {
    let Some((_, content, data)) = current("restore") else { return };
    let replace = checked(content, key, "restore.replace");
    let stop = field(content, key, "stop-users") != R_INVALID_ID && checked(content, key, "stop-users");
    close(content, 1);
    let (name, file) = (data[0].clone(), data[1].clone());
    let users: Vec<String> = if stop { data[2..].to_vec() } else { Vec::new() };
    let fname = std::path::Path::new(&file).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let label = with(key, |m| m.find_volume(&name).map(menu::volume_label)).flatten().unwrap_or_else(|| name.clone());
    toast(&format!("Restoring {fname} into {label}..."));
    let n2 = name.clone();
    busy(
        key,
        &format!("v:{name}"),
        move |h| {
            let (r, errors) = with_stopped(&h, &users, || h.restore_volume(&n2, std::path::Path::new(&file), replace));
            r.map(|_| errors)
        },
        move |errors| {
            for e in errors {
                toast_error(&e);
            }
            toast(&format!("Restored {fname} into {label}"));
            menu::load_usage(key, true);
            let open = with(key, |m| (m.fm.volume.as_deref() == Some(name.as_str())).then(|| m.fm.cwd.clone()).flatten()).flatten();
            if let Some(dir) = open {
                super::files::load(key, &dir, false);
            }
        },
    );
}

pub fn open_clone(key: &'static str, v: &engine::Volume) {
    let users = running_users(key, &v.name);
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="16" Width="520">
<ScrollBox><VBox Spacing="8" Slot.Padding="0,0,10,0">
  <Label Text="Clone {label}" TextSize="16"/>
  <Label Class="muted" Wrap="true" Text="{intro}"/>
  <Label Class="dim" Text="Name of the copy"/>
  <TextInput Name="{key}.clone.name" Text="{value}"/>
  {warn}
  <Label Name="{key}.clone.error" Class="bad" Wrap="true" Text="" Visibility="Collapsed"/>
  <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Cancel" OnClicked="{key}.clone:cancel"/><Button Text="Clone" Style="Primary" OnClicked="{key}.clone:ok"/></HBox>
</VBox></ScrollBox>
</Border>"#,
        label = esc(&menu::volume_label(v)),
        intro = esc(&format!("A new local volume gets a copy of everything in {} (owners, permissions and links kept).", v.name)),
        value = esc(&format!("{}-copy", menu::volume_label(v))),
        warn = users_warning(key, &users, "copy"),
    );
    let mut data = vec![v.name.clone()];
    data.extend(users.iter().map(|c| c.id.clone()));
    let content = open_one(key, "clone", &xml, data);
    let input = field(content, key, "clone.name");
    ui::on_text_committed(input, move |_| submit_clone(key));
    unsafe { Rwidget_focus(input) };
}

fn submit_clone(key: &'static str) {
    let Some((_, content, data)) = current("clone") else { return };
    let target = input(content, key, "clone.name").trim().to_string();
    if target.is_empty() {
        return;
    }
    if let Err(e) = engine::check_volume(&target) {
        return show_error(content, key, "clone.error", &e.message);
    }
    let stop = field(content, key, "stop-users") != R_INVALID_ID && checked(content, key, "stop-users");
    close(content, 1);
    let name = data[0].clone();
    let users: Vec<String> = if stop { data[1..].to_vec() } else { Vec::new() };
    let label = with(key, |m| m.find_volume(&name).map(menu::volume_label)).flatten().unwrap_or_else(|| name.clone());
    toast(&format!("Copying {label} to {target}..."));
    let n2 = name.clone();
    busy(
        key,
        &format!("v:{name}"),
        move |h| {
            let (r, errors) = with_stopped(&h, &users, || h.clone_volume(&n2, &target));
            r.map(|v| (v, errors))
        },
        move |(copy, errors)| {
            for e in errors {
                toast_error(&e);
            }
            toast(&format!("Copied {label} to {}", copy.name));
            menu::refresh(key);
            menu::load_usage(key, true);
            menu::show_volume(key, &copy.name);
        },
    );
}

fn details(key: &'static str, v: &engine::Volume) {
    let name = v.name.clone();
    let vol = v.clone();
    busy(key, &format!("v:{}", v.name), move |h| h.inspect_volume(&name), move |data| show_details(key, &vol, data));
}

fn show_details(key: &'static str, v: &engine::Volume, data: Value) {
    let (users, size) = with(key, |m| {
        let users = m.volume_users().remove(&v.name).unwrap_or_default();
        let size = if m.usage.host == m.host_id { m.usage.data.as_ref().and_then(|d| d.volume_sizes.get(&v.name).copied()) } else { None };
        (users, size)
    })
    .unwrap_or_default();
    let s = |k: &str| data.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let lines = |k: &str| data.get(k).and_then(|x| x.as_object()).map(|o| o.iter().map(|(a, b)| format!("{a}={}", b.as_str().map(String::from).unwrap_or_else(|| b.to_string()))).collect::<Vec<_>>().join("\n")).unwrap_or_default();
    let mut rows: Vec<(String, String)> = Vec::new();
    let mut add = |label: &str, value: String| {
        if !value.is_empty() {
            rows.push((label.to_string(), value));
        }
    };
    add("Name", s("Name"));
    let driver = s("Driver");
    add("Driver", format!("{driver}{}", if v.kind != driver { format!(" ({})", v.kind) } else { String::new() }));
    add("Device", v.device.clone());
    add("Mountpoint", s("Mountpoint"));
    add("Scope", s("Scope"));
    add("Created", v.created.map(|t| menu::local_date(t, true)).unwrap_or_default());
    add("Size", size.map(|n| if n >= 0 { menu::format_bytes(n as u64) } else { "not measured".into() }).unwrap_or_default());
    let mut grid = String::new();
    for (i, (label, value)) in rows.iter().enumerate() {
        grid.push_str(&format!(r#"<Label Class="dim" Text="{}" Slot.Row="{i}" Slot.Column="0"/><Label Class="mono" Wrap="true" Selectable="true" Text="{}" Slot.Row="{i}" Slot.Column="1"/>"#, esc(label), esc(value)));
    }
    let used = if users.is_empty() {
        r#"<Label Class="muted" Text="no container"/>"#.to_string()
    } else {
        users
            .iter()
            .map(|(c, dest, rw)| format!(r#"<WrapBox Spacing="6"><Button Text="{}" Style="Flat" OnClicked="{key}.goto-container:{}"/><Label Class="muted" Text="at"/><Label Class="mono" Text="{}"/>{}</WrapBox>"#, esc(&c.name), esc(&c.name), esc(dest), if *rw { "" } else { r#"<Label Class="muted" Text="(read-only)"/>"# }))
            .collect()
    };
    let block = |title: &str, text: String| if text.is_empty() { String::new() } else { format!(r#"<Label Text="{}" TextSize="14"/><Label Class="mono" Wrap="true" Selectable="true" Text="{}"/>"#, esc(title), esc(&text)) };
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="16" Width="760" Height="700">
<VBox Spacing="8">
  <Label Text="Volume {label}" TextSize="16"/>
  <ScrollBox MaxHeight="300"><VBox Spacing="8" Slot.Padding="0,0,10,0">
    <Grid Columns="auto,1" Spacing="8">{grid}</Grid>
    <Label Text="Used by" TextSize="14"/>{used}
    {labels}{options}
  </VBox></ScrollBox>
  <Label Text="JSON" TextSize="14"/>
  <TextEditor Name="{key}.details.json" Language="JSON" ReadOnly="true" LineNumbers="true" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12" Slot.Fill="1"/>
  {close}
</VBox>
</Border>"#,
        label = esc(&menu::volume_label(v)),
        labels = block("Labels", lines("Labels")),
        options = block("Options", lines("Options")),
        close = close_button(key),
    );
    let content = open_one(key, "details", &xml, Vec::new());
    unsafe { Rtext_editor_set_text(field(content, key, "details.json"), cstr(&serde_json::to_string_pretty(&data).unwrap_or_default()).as_ptr()) };
}

