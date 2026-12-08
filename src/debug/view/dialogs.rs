//! The dialogs of the Debug menu: a list to pick from, a process to pick, a new launch configuration (a form) or
//! one edited as JSON, attaching to a process or a debug server, and asking an agent for help.
use super::super::debugcore::adapters::{self, split_words};
use super::super::debugcore::{jsonc, launch};
use super::{st, w};
use crate::app;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::{close_dialog, run_dialog_widget};
use raven::*;
use serde_json::{json, Map, Value};

fn buttons(ok: &str) -> String {
    format!(r#"<HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Cancel" OnClicked="dialog.cancel"/><Button Text="{}" Style="Primary" OnClicked="dialog.ok"/></HBox>"#, esc(ok))
}

fn dialog_width() -> u32 {
    let wd = crate::views::responsive::width();
    ((wd - 32.0).clamp(300.0, 600.0)) as u32
}

/// Picks one of `items` (a filter box above the list). None when cancelled.
pub fn pick(title: &str, detail: &str, items: &[String]) -> Option<usize> {
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="{}"><VBox Spacing="8">
<Label Text="{}" TextSize="16"/><Label Class="dim" Wrap="true" Text="{}"/>
<TextInput Name="debug.pick.q" Placeholder="Filter…"/>
<ListView Name="debug.pick.list" Height="280"/>
{}</VBox></Border>"#,
        dialog_width(),
        esc(title),
        esc(detail),
        buttons("Choose")
    );
    let content = widget_from_xml(&xml);
    let list = find(content, "debug.pick.list");
    let shown = std::rc::Rc::new(std::cell::RefCell::new(Vec::<usize>::new()));
    let fill = {
        let shown = shown.clone();
        let items = items.to_vec();
        move |q: &str| {
            let q = q.to_lowercase();
            let mut s = shown.borrow_mut();
            s.clear();
            unsafe { Rlist_view_clear_items(list) };
            for (i, it) in items.iter().enumerate() {
                if q.is_empty() || it.to_lowercase().contains(&q) {
                    s.push(i);
                    unsafe { Rlist_view_add_item(list, cstr(it).as_ptr()) };
                }
            }
            if !s.is_empty() {
                unsafe { Rlist_view_set_selected(list, 0) };
            }
        }
    };
    fill("");
    let f2 = fill.clone();
    ui::on_text_changed(find(content, "debug.pick.q"), move |q| f2(&q));
    ui::on_text_committed(find(content, "debug.pick.q"), |_| close_dialog(1));
    crate::views::on_list_activate(list, |_| close_dialog(1));
    unsafe { Rwidget_focus(find(content, "debug.pick.q")) };
    if run_dialog_widget(content) != 1 {
        return None;
    }
    let sel = unsafe { Rlist_view_get_selected(list) };
    let r = shown.borrow().get(sel.max(0) as usize).copied();
    r
}

/// Picks a process of this user (for ${command:pickProcess}).
pub fn pick_process() -> Option<u32> {
    let procs = launch::processes();
    let me = std::process::id();
    let procs: Vec<(u32, String)> = procs.into_iter().filter(|p| p.0 != me).collect();
    let items: Vec<String> = procs.iter().map(|(p, c)| format!("{p}  {}", c.chars().take(160).collect::<String>())).collect();
    pick("Pick a process", "The processes of this user, newest first", &items).map(|i| procs[i].0)
}

// ---------- configurations ----------

fn cfg_menu(sender: Rid) {
    let (picked, n) = (super::picked_config(), st(|s| s.n_launch));
    let mut items: Vec<(&str, String)> = vec![("New configuration…", "debug.cfgm:new".into())];
    match picked {
        Some((i, _)) if i < n => items.push(("Edit this configuration (JSON)…", "debug.cfgm:edit".into())),
        Some(_) => items.push(("Save this suggestion to launch.json", "debug.cfgm:keep".into())),
        None => {}
    }
    items.push(("Reload launch.json", "debug.cfgm:reload".into()));
    items.push(("-", String::new()));
    items.push(("Debuggers on this machine…", "debug.cfgm:detect".into()));
    super::menu_under(sender, &items);
}

/// The form of a new configuration, saved into the project's launch.json.
pub fn new_config() {
    let project = st(|s| s.project.clone());
    if project.is_empty() {
        return super::toast("Choose a project folder first");
    }
    let templates = launch::templates();
    let names: Vec<String> = templates.iter().map(|t| t.0.replace('|', "/")).collect();
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="{}"><VBox Spacing="6">
<Label Text="New launch configuration" TextSize="16"/>
<Label Class="dim" Wrap="true" TextSize="12" Text="Saved into {} (its comments are kept). Variables: ${{workspaceFolder}}, ${{file}}, ${{env:NAME}}, ${{userHome}}."/>
<Label Class="dim" Text="Kind"/><ComboBox Name="debug.nc.tpl" Items="{}" Selected="0"/>
<Label Class="dim" Text="Name"/><TextInput Name="debug.nc.name"/>
<Label Name="debug.nc.plabel" Class="dim" Text="Program"/>
<HBox Spacing="6"><TextInput Name="debug.nc.program" Slot.Fill="1"/><Button Text="&#xf07c;" Style="Flat" Tooltip="Choose the file" OnClicked="debug.nc.browse"/></HBox>
<Label Class="dim" Text="Arguments (as on a command line)"/><TextInput Name="debug.nc.args"/>
<Label Class="dim" Text="Working folder"/><TextInput Name="debug.nc.cwd"/>
<Label Class="dim" Text="Environment (one NAME=value per line)"/><TextEditor Name="debug.nc.env" Height="56"/>
<Checkbox Name="debug.nc.stop" Text="Stop at the entry of the program"/>
{}</VBox></Border>"#,
        dialog_width(),
        esc(&format!("{}/.vscode/launch.json", super::short(&project))),
        esc(&names.join("|")),
        buttons("Save")
    );
    let content = widget_from_xml(&xml);
    let f = move |n: &str| find(content, n);
    let fill = move |i: usize| {
        let Some((_, t)) = launch::templates().into_iter().nth(i) else { return };
        ui::set_input_text(f("debug.nc.name"), t["name"].as_str().unwrap_or(""));
        let (label, prog) = if t.get("module").is_some() {
            ("Module", t["module"].as_str().unwrap_or("").to_string())
        } else if t["request"] == "attach" {
            ("Process id (empty: pick one when starting) / program", t["program"].as_str().unwrap_or("").to_string())
        } else {
            ("Program", t["program"].as_str().unwrap_or("").to_string())
        };
        ui::set_text(f("debug.nc.plabel"), label);
        ui::set_input_text(f("debug.nc.program"), &prog);
        ui::set_input_text(f("debug.nc.args"), "");
        ui::set_input_text(f("debug.nc.cwd"), t["cwd"].as_str().unwrap_or("${workspaceFolder}"));
    };
    fill(0);
    super::on_combo(f("debug.nc.tpl"), move |i| fill(i.max(0) as usize));
    let prog = f("debug.nc.program");
    let proj2 = project.clone();
    rt::on("debug.nc.browse", move || {
        if let Some(p) = super::open_file_dialog("Program", &proj2) {
            let rel = p.strip_prefix(&format!("{proj2}/")).map(|r| format!("${{workspaceFolder}}/{r}")).unwrap_or(p);
            ui::set_input_text(prog, &rel);
        }
    });
    loop {
        if run_dialog_widget(content) != 1 {
            return;
        }
        let ti = super::combo_get(f("debug.nc.tpl")).max(0) as usize;
        let Some((_, mut cfg)) = launch::templates().into_iter().nth(ti) else { return };
        let name = ui::input_text(f("debug.nc.name")).trim().to_string();
        if name.is_empty() {
            super::toast("Give the configuration a name");
            continue;
        }
        let existing = st(|s| s.configs.iter().take(s.n_launch).any(|c| c["name"].as_str() == Some(&name)));
        if existing {
            super::toast("launch.json already has a configuration of that name");
            continue;
        }
        let m = cfg.as_object_mut().unwrap();
        m.insert("name".into(), json!(name));
        let program = ui::input_text(f("debug.nc.program")).trim().to_string();
        if m.contains_key("module") {
            m.insert("module".into(), json!(program));
        } else if m.get("request") == Some(&json!("attach")) {
            if let Ok(pid) = program.parse::<u32>() {
                m.insert("processId".into(), json!(pid));
            } else if !program.is_empty() {
                m.insert("program".into(), json!(program));
            }
        } else {
            m.insert("program".into(), json!(program));
        }
        if m.get("request") != Some(&json!("attach")) {
            m.insert("args".into(), json!(split_words(&ui::input_text(f("debug.nc.args")))));
            let cwd = ui::input_text(f("debug.nc.cwd")).trim().to_string();
            if !cwd.is_empty() {
                m.insert("cwd".into(), json!(cwd));
            }
            let env_text = ui::editor_text(f("debug.nc.env"));
            let env = adapters::parse_env_file(&env_text);
            if !env.is_empty() {
                if m.get("type") == Some(&json!("cppdbg")) {
                    m.insert("environment".into(), json!(env.iter().map(|(k, v)| json!({"name": k, "value": v})).collect::<Vec<_>>()));
                } else {
                    m.insert("env".into(), Value::Object(env.iter().map(|(k, v)| (k.clone(), json!(v))).collect::<Map<_, _>>()));
                }
            }
            let stop = super::checked(f("debug.nc.stop"));
            if m.get("type") == Some(&json!("cppdbg")) {
                m.insert("stopAtEntry".into(), json!(stop));
            } else if stop {
                m.insert("stopOnEntry".into(), json!(true));
            }
        }
        return save_and_pick(&project, None, &cfg);
    }
}

fn save_and_pick(project: &str, index: Option<usize>, cfg: &Value) {
    match launch::save(project, index, cfg) {
        Ok(()) => {
            let name = cfg["name"].as_str().unwrap_or("").to_string();
            st(|s| s.proj.last_config = name.clone());
            super::save_project();
            super::load_configs();
            super::toast(&format!("Saved \"{name}\" in .vscode/launch.json"));
        }
        Err(e) => super::toast_error(&format!("launch.json: {e}")),
    }
}

/// A configuration of launch.json edited as JSON.
fn edit_config() {
    let project = st(|s| s.project.clone());
    let Some((i, cfg)) = super::picked_config() else { return };
    if i >= st(|s| s.n_launch) {
        return;
    }
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="{}"><VBox Spacing="8">
<Label Text="Edit configuration" TextSize="16"/>
<Label Class="dim" Wrap="true" TextSize="12" Text="The JSON of this configuration in .vscode/launch.json (the rest of the file is kept as it is)."/>
<TextEditor Name="debug.ec.text" Language="JSON" LineNumbers="true" Height="320"/>
<Label Name="debug.ec.err" Class="bad" Wrap="true" Text=""/>
{}</VBox></Border>"#,
        dialog_width(),
        buttons("Save")
    );
    let content = widget_from_xml(&xml);
    let ed = find(content, "debug.ec.text");
    unsafe { Rtext_editor_set_text(ed, cstr(&serde_json::to_string_pretty(&cfg).unwrap_or_default()).as_ptr()) };
    loop {
        if run_dialog_widget(content) != 1 {
            return;
        }
        let text = ui::editor_text(ed);
        match jsonc::parse(&text) {
            Ok(v) if v.is_object() && v["name"].is_string() && v["type"].is_string() && v["request"].is_string() => return save_and_pick(&project, Some(i), &v),
            Ok(_) => ui::set_text(find(content, "debug.ec.err"), "A configuration is an object with at least \"name\", \"type\" and \"request\"."),
            Err(e) => ui::set_text(find(content, "debug.ec.err"), &e),
        }
    }
}

fn detect() {
    let project = st(|s| s.project.clone());
    super::toast("Looking for debuggers…");
    std::thread::spawn(move || {
        let found = adapters::detect_all(&project);
        rt::post(move || {
            let mut t = String::new();
            for (k, ok, detail) in found {
                let ad = adapters::adapter(k);
                let a = ad.map(|a| format!("{} — {}", a.label, a.langs)).unwrap_or_default();
                let install = match ad.map(|a| a.dep).filter(|d| !d.is_empty() && !ok) {
                    Some(d) => format!("\n    install: {}", crate::views::help::install_hint(d)),
                    None => String::new(),
                };
                t.push_str(&format!("{} {a}\n    {detail}{install}\n", if ok { "✔" } else { "✘" }));
            }
            ui::alert(app::window(), "Debuggers on this machine", t.trim_end());
        });
    });
}

// ---------- attach ----------

const MODES: &[&str] = &[
    "A local process (gdb)",
    "A local process (lldb)",
    "A Python process (debugpy)",
    "A Go process (delve)",
    "A gdbserver (host:port)",
    "A debugpy server (host:port)",
    "A Node.js inspector (host:port)",
];

/// Attaches to a running process or to a debug server.
pub fn attach() {
    if super::session::has_session() {
        return super::toast("A session is running: stop it first");
    }
    let procs: Vec<(u32, String)> = launch::processes().into_iter().filter(|p| p.0 != std::process::id()).collect();
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="{}"><VBox Spacing="8">
<Label Text="Attach" TextSize="16"/>
<ComboBox Name="debug.at.mode" Items="{}" Selected="0"/>
<VBox Name="debug.at.procbox" Spacing="6">
<TextInput Name="debug.at.q" Placeholder="Filter processes…"/>
<ListView Name="debug.at.list" Height="220"/>
<Label Class="muted" Wrap="true" TextSize="11" Text="A process Neximus did not start can need kernel.yama.ptrace_scope = 0 (or the debugger run as its owner)."/>
</VBox>
<TextInput Name="debug.at.addr" Placeholder="host:port, e.g. 127.0.0.1:5678" Visibility="Collapsed"/>
<TextInput Name="debug.at.program" Placeholder="Program file, for its symbols (optional)"/>
{}</VBox></Border>"#,
        dialog_width(),
        esc(&MODES.join("|")),
        buttons("Attach")
    );
    let content = widget_from_xml(&xml);
    let f = move |n: &str| find(content, n);
    let list = f("debug.at.list");
    let shown = std::rc::Rc::new(std::cell::RefCell::new(Vec::<u32>::new()));
    let fill = {
        let shown = shown.clone();
        let procs = procs.clone();
        move |q: &str| {
            let q = q.to_lowercase();
            let mut s = shown.borrow_mut();
            s.clear();
            unsafe { Rlist_view_clear_items(list) };
            for (pid, cmd) in &procs {
                let t = format!("{pid}  {}", cmd.chars().take(160).collect::<String>());
                if q.is_empty() || t.to_lowercase().contains(&q) {
                    s.push(*pid);
                    unsafe { Rlist_view_add_item(list, cstr(&t).as_ptr()) };
                }
            }
        }
    };
    fill("");
    let f2 = fill.clone();
    ui::on_text_changed(f("debug.at.q"), move |q| f2(&q));
    super::on_combo(f("debug.at.mode"), move |i| {
        let server = i >= 4;
        ui::visible(f("debug.at.procbox"), !server);
        ui::visible(f("debug.at.addr"), server);
        ui::visible(f("debug.at.program"), i == 0 || i == 1 || i == 4);
    });
    loop {
        if run_dialog_widget(content) != 1 {
            return;
        }
        let mode = super::combo_get(f("debug.at.mode")).max(0) as usize;
        let program = ui::input_text(f("debug.at.program")).trim().to_string();
        let cfg = if mode < 4 {
            let sel = unsafe { Rlist_view_get_selected(list) };
            let Some(pid) = shown.borrow().get(sel.max(0) as usize).copied().filter(|_| sel >= 0) else {
                super::toast("Pick a process");
                continue;
            };
            let mut c = match mode {
                0 => json!({"type": "cppdbg", "processId": pid}),
                1 => json!({"type": "lldb", "pid": pid}),
                2 => json!({"type": "debugpy", "processId": pid}),
                _ => json!({"type": "go", "mode": "local", "processId": pid}),
            };
            c["name"] = json!(format!("Attach to {pid}"));
            if !program.is_empty() && mode < 2 {
                c["program"] = json!(program);
            }
            c
        } else {
            let addr = ui::input_text(f("debug.at.addr")).trim().to_string();
            let Some((host, port)) = addr.rsplit_once(':').and_then(|(h, p)| p.parse::<u16>().ok().map(|p| (if h.is_empty() { "127.0.0.1".to_string() } else { h.to_string() }, p))) else {
                super::toast("Write host:port");
                continue;
            };
            match mode {
                4 => {
                    let mut c = json!({"name": format!("gdbserver {addr}"), "type": "gdb", "target": format!("{host}:{port}")});
                    if !program.is_empty() {
                        c["program"] = json!(program);
                    }
                    c
                }
                5 => json!({"name": format!("debugpy {addr}"), "type": "debugpy", "connect": {"host": host, "port": port}}),
                _ => json!({"name": format!("Node {addr}"), "type": "node", "address": host, "port": port}),
            }
        };
        let mut cfg = cfg;
        cfg["request"] = json!("attach");
        super::session::start_config(cfg);
        return;
    }
}

// ---------- ask an agent ----------

/// Sends a prompt to an agent the user picks among the running ones: typed into its CLI as a paste, then Enter.
pub fn ask_agent(prompt: &str) {
    let project = st(|s| s.project.clone());
    let live: Vec<(String, String, String)> = app::with(|a| a.agents.iter().filter(|g| a.manager.is_live(&g.id())).map(|g| (g.id(), g.name(), g.folder())).collect());
    if live.is_empty() {
        ui::alert(app::window(), "No agent is running", "Start an agent in Workspace (its CLI must run): the text is typed into it.");
        return;
    }
    let sel = live.iter().position(|a| a.2.trim_end_matches('/') == project).unwrap_or(0);
    let names: Vec<String> = live.iter().map(|a| format!("{} — {}", a.1, super::short(&a.2)).replace('|', "/")).collect();
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="{}"><VBox Spacing="8">
<Label Text="Ask an agent to help debug" TextSize="16"/>
<Label Class="dim" Text="Agent"/><ComboBox Name="debug.ask.agent" Items="{}" Selected="{sel}"/>
<Label Class="dim" Text="What is sent (you can change it)"/>
<TextEditor Name="debug.ask.text" Wrap="true" Height="300"/>
<Checkbox Name="debug.ask.submit" Text="Submit it (press Enter in the CLI)" Checked="true"/>
{}</VBox></Border>"#,
        dialog_width(),
        esc(&names.join("|")),
        buttons("Send")
    );
    let content = widget_from_xml(&xml);
    let ed = find(content, "debug.ask.text");
    unsafe { Rtext_editor_set_text(ed, cstr(prompt).as_ptr()) };
    if run_dialog_widget(content) != 1 {
        return;
    }
    let i = super::combo_get(find(content, "debug.ask.agent")).max(0) as usize;
    let text = ui::editor_text(ed);
    let submit = super::checked(find(content, "debug.ask.submit"));
    let Some((id, name, _)) = live.get(i).cloned() else { return };
    send_to_agent(&id, &name, &text, submit);
}

/// Types text into an agent's CLI as the Workspace does (a bracketed paste, then Enter).
pub fn send_to_agent(id: &str, name: &str, text: &str, submit: bool) {
    let Some(s) = app::with(|a| a.manager.session(id)).filter(|s| s.is_live()) else {
        return super::toast_error(&format!("{name} is not running any more"));
    };
    s.write(format!("\x1b[200~{}\x1b[201~", text.replace("\x1b[201~", "")).as_bytes());
    if submit {
        let s2 = s.clone();
        rt::later(0.15, move || s2.write(b"\r"));
    }
    super::toast(&format!("Sent to {name}{}", if submit { "" } else { " (press Enter there to submit)" }));
}

pub fn bind() {
    rt::on_arg("debug.cfg.menu", |_, sender| cfg_menu(sender));
    rt::on_arg("debug.cfgm", |what, _| {
        let what = what.to_string();
        super::defer(move || match what.as_str() {
            "new" => new_config(),
            "edit" => edit_config(),
            "keep" => {
                if let Some((_, cfg)) = super::picked_config() {
                    let project = st(|s| s.project.clone());
                    save_and_pick(&project, None, &cfg);
                }
            }
            "reload" => {
                super::hide_hint("debug.hint");
                super::load_configs();
                super::toast("launch.json read again");
            }
            "detect" => detect(),
            _ => {}
        });
    });
    rt::on("debug.attach", attach);
    let _ = w;
}
