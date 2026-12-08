//! Backup & restore (replaces the phase-1 BackupTab of tools.rs): native dumps through our drivers or the
//! installed tools, compression, encryption, remote destinations, safe restore with preview and checksum, saved
//! and scheduled backup tasks, and the view of every saved task (backup, compare, transfer).
#[allow(unused_imports)]
use crate::os::NxPath;
use super::kit::{self, Step};
use super::Tab;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::sql as menu;
use crate::views::sql::sqlcore::dump::{self, restore, BackupOpts, Dest, RestoreReq, Source};
use crate::views::sql::sqlcore::manager;
use crate::views::sql::sqlcore::tasks::{self, systemd, Task};
use crate::views::sql::sqlcore::{records, Ctx, Kind};
use crate::views::sort::{self, Mode};
use raven::*;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

fn new_id(prefix: &str) -> String {
    format!("{prefix}-{}", records::uuid())
}

thread_local! {
    static TABS: RefCell<HashMap<String, Rc<BackupTab>>> = RefCell::new(HashMap::new());
    static TASK_TABS: RefCell<HashMap<String, Rc<TasksTab>>> = RefCell::new(HashMap::new());
    /// saved tasks running from the tasks view: their Stop flags
    static RUNNING: RefCell<HashMap<String, Arc<AtomicBool>>> = RefCell::new(HashMap::new());
}

fn tab(id: &str) -> Option<Rc<BackupTab>> {
    TABS.with(|m| m.borrow().get(id).cloned())
}

fn init_actions() {
    thread_local! { static DONE: Cell<bool> = const { Cell::new(false) }; }
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    let on = |name: &str, f: fn(&BackupTab)| {
        rt::on_arg(name, move |id, _| {
            if let Some(t) = tab(id) {
                f(&t);
            }
        });
    };
    on("sqlbk.connect", |t| {
        if menu::connect(&t.conn) {
            t.refresh();
        }
    });
    on("sqlbk.start", |t| t.start_backup());
    on("sqlbk.restore", |t| t.start_restore());
    on("sqlbk.tables", |t| t.choose_tables());
    on("sqlbk.browse", |t| t.browse_folder());
    on("sqlbk.test", |t| t.test_dest());
    on("sqlbk.savetask", |t| t.save_task());
    on("sqlbk.file", |t| t.browse_restore(false));
    on("sqlbk.folder", |t| t.browse_restore(true));
    on("sqlbk.remote", |t| t.pick_remote());
    on("sqlbk.preview", |t| t.preview());
    on("sqlbk.rtables", |t| t.choose_restore_tables());
    on("sqlbk.tasks", |_| open_tasks());
    rt::on_arg("sqlbk.log", |arg, _| {
        let Some((tid, job)) = arg.split_once('|') else { return };
        if let Some(t) = tab(tid) {
            let open = t.logs.borrow().get(job).copied().unwrap_or(false);
            t.logs.borrow_mut().insert(job.to_string(), !open);
            t.render_jobs();
        }
    });
    rt::on_arg("sqlbk.cancel", |job, _| dump::cancel(job));
    rt::on("sqlbk.clear", dump::clear);
    // the tasks view
    let tk = |name: &str, f: fn(&TasksTab, &str)| {
        rt::on_arg(name, move |arg, _| {
            let (tid, task) = arg.split_once('|').unwrap_or((arg, ""));
            if let Some(t) = TASK_TABS.with(|m| m.borrow().get(tid).cloned()) {
                f(&t, task);
            }
        });
    };
    tk("sqltk.refresh", |t, _| t.render());
    tk("sqltk.run", |t, id| t.run(id));
    tk("sqltk.stop", |_, id| {
        if let Some(f) = RUNNING.with(|r| r.borrow().get(id).cloned()) {
            f.store(true, Ordering::SeqCst);
        }
    });
    tk("sqltk.edit", |t, id| t.edit(id));
    tk("sqltk.schedule", |t, id| t.schedule(id));
    tk("sqltk.unschedule", |t, id| t.unschedule(id));
    tk("sqltk.log", |_, id| show_log(id));
    tk("sqltk.delete", |t, id| t.delete(id));
}

// ---------- entry points ----------

/// Opens the backup / restore tab of a connection (db: the database to start with).
pub fn open(conn: &str, db: Option<String>) {
    init_actions();
    let existing = menu::find_tab(|t| t.kind() == "backup" && t.conn_id().as_deref() == Some(conn) && t.as_any().downcast_ref::<BackupTab>().is_some());
    if let Some(t) = existing {
        if let (Some(db), Some(b)) = (db, t.as_any().downcast_ref::<BackupTab>()) {
            b.set_db(&db);
        }
        menu::activate_tab(&t.id());
        return;
    }
    let t = BackupTab::new(conn, db);
    menu::add_tab(t, true);
}

/// Opens the list of saved tasks (backup, compare, transfer) with their schedules.
pub fn open_tasks() {
    init_actions();
    if let Some(t) = menu::find_tab(|t| t.kind() == "tasks") {
        if let Some(tt) = t.as_any().downcast_ref::<TasksTab>() {
            tt.render();
        }
        menu::activate_tab(&t.id());
        return;
    }
    menu::add_tab(TasksTab::new(), true);
}

// ---------- the backup tab ----------

pub struct BackupTab {
    id: String,
    conn: String,
    db: RefCell<Option<String>>,
    root: Rid,
    built: Cell<bool>,
    tools: RefCell<Option<dump::Tools>>,
    dbs: RefCell<Vec<String>>,
    servers: RefCell<Vec<(String, String)>>,
    /// tables chosen for the backup (keys); empty: all
    tables: RefCell<Vec<String>>,
    /// tables of the previewed backup, and those chosen for the restore
    preview_tables: RefCell<Vec<(String, Option<u64>)>>,
    restore_tables: RefCell<Vec<String>>,
    /// the saved task the form edits (Edit in the tasks view)
    editing: RefCell<Option<Task>>,
    logs: RefCell<HashMap<String, bool>>,
    signature: RefCell<String>,
}

const CONTENT: [&str; 3] = ["Structure and rows", "Structure only", "Rows only"];
const CONTENT_KEYS: [&str; 3] = ["both", "schema", "data"];
const LAYOUTS: [&str; 3] = ["One file", "A file per table (folder)", "A file per table (.tar)"];
const LAYOUT_KEYS: [&str; 3] = ["file", "folder", "tar"];
const DESTS: [&str; 3] = ["This machine", "An SSH server (SFTP)", "S3-compatible storage (AWS S3, MinIO)"];
const DEST_KEYS: [&str; 3] = ["local", "sftp", "s3"];
const PG_FORMATS: [&str; 3] = ["Plain SQL (.sql)", "Custom archive (.dump)", "Directory (parallel jobs)"];
const PG_FORMAT_KEYS: [&str; 3] = ["plain", "custom", "directory"];
const TARGETS: [&str; 3] = ["A new database (safe)", "The chosen database: run on top of it", "The chosen database: drop it and create it again"];
const TARGET_KEYS: [&str; 3] = ["new", "existing", "replace"];

fn compressions() -> Vec<(&'static str, &'static str)> {
    let mut v = vec![("none", "No compression"), ("gzip", "gzip (.gz)")];
    if dump::stream::zstd_program().is_some() {
        v.push(("zstd", "zstd (.zst)"));
    }
    v
}

fn idx(keys: &[&str], k: &str) -> usize {
    keys.iter().position(|x| *x == k).unwrap_or(0)
}

impl BackupTab {
    pub fn new(conn: &str, db: Option<String>) -> Rc<BackupTab> {
        init_actions();
        let root = widget_from_xml(r#"<VBox Spacing="0"/>"#);
        let t = Rc::new(BackupTab {
            id: new_id("backup"),
            conn: conn.into(),
            db: RefCell::new(db),
            root,
            built: Cell::new(false),
            tools: RefCell::new(None),
            dbs: RefCell::new(Vec::new()),
            servers: RefCell::new(Vec::new()),
            tables: RefCell::new(Vec::new()),
            preview_tables: RefCell::new(Vec::new()),
            restore_tables: RefCell::new(Vec::new()),
            editing: RefCell::new(None),
            logs: RefCell::new(HashMap::new()),
            signature: RefCell::new(String::new()),
        });
        TABS.with(|m| m.borrow_mut().insert(t.id.clone(), t.clone()));
        t
    }

    pub fn set_db(&self, db: &str) {
        *self.db.borrow_mut() = Some(db.to_string());
        if self.built.get() {
            if let Some(i) = self.dbs.borrow().iter().position(|d| d == db) {
                kit::set_combo(self.root, "sqlbk.db", i as i32);
                self.tables.borrow_mut().clear();
                self.sync();
            }
        }
    }

    fn kind(&self) -> Kind {
        menu::meta(&self.conn).map(|m| m.kind).unwrap_or(Kind::Mysql)
    }

    fn db_name(&self) -> String {
        self.dbs.borrow().get(kit::combo(self.root, "sqlbk.db").max(0) as usize).cloned().unwrap_or_default()
    }

    fn refresh(&self) {
        ui::clear(self.root);
        self.built.set(false);
        if !menu::is_connected(&self.conn) {
            let name = menu::conn(&self.conn).map(|c| c.name).unwrap_or_else(|| "This connection".into());
            ui::add_xml(self.root, &format!(r#"<VBox Spacing="8" Slot.HAlign="Center" Slot.VAlign="Center"><Label Text="{}" TextSize="15" Slot.HAlign="Center"/><Label Class="muted" Text="Not connected." Slot.HAlign="Center"/><Button Text="Connect" Style="Primary" OnClicked="sqlbk.connect:{}" Slot.HAlign="Center"/></VBox>"#, esc(&name), self.id));
            return;
        }
        let Some(m) = menu::meta(&self.conn) else { return };
        let conn = self.conn.clone();
        let has_dbs = m.has_databases;
        let loaded = kit::wait(move || -> Result<(dump::Tools, Vec<String>, Vec<(String, String)>), String> {
            let tools = dump::tools(&conn).map_err(|e| e.message)?;
            let dbs = if has_dbs { manager::databases(&conn).map_err(|e| e.message)?.into_iter().filter(|d| !d.system).map(|d| d.name).collect() } else { Vec::new() };
            let servers = tasks::store_items("servers").into_iter().filter(|s| matches!(s["protocol"].as_str().unwrap_or(""), "" | "ssh")).map(|s| (s["id"].as_str().unwrap_or("").to_string(), s["name"].as_str().unwrap_or("").to_string())).collect();
            Ok((tools, dbs, servers))
        });
        let (tools, dbs, servers) = match loaded {
            Ok(v) => v,
            Err(e) => {
                ui::add_xml(self.root, &format!(r#"<Label Class="bad" Text="{}" Wrap="true" Slot.Padding="16"/>"#, esc(&e)));
                return;
            }
        };
        let kind = m.kind;
        let fam = kind.family();
        let db = self.db.borrow().clone().unwrap_or(m.default_db.clone());
        let db_index = dbs.iter().position(|d| *d == db).unwrap_or(0);
        let id = &self.id;
        let name = menu::conn(&self.conn).map(|c| c.name).unwrap_or_default();
        let tool_capable = matches!(fam, Kind::Mysql | Kind::Postgres);
        let engines: Vec<&str> = if tool_capable { vec!["Built-in engine (no tools needed)", if fam == Kind::Postgres { "pg_dump / pg_restore / psql" } else { "mysqldump / mysql" }] } else { vec!["Built-in engine"] };
        let comp: Vec<&str> = compressions().iter().map(|(_, l)| *l).collect();
        let server_names: Vec<String> = if servers.is_empty() { vec!["(no saved SSH servers)".to_string()] } else { servers.iter().map(|(_, n)| n.clone()).collect() };
        let server_refs: Vec<&str> = server_names.iter().map(|s| s.as_str()).collect();
        let mut where_items = vec!["This machine".to_string()];
        if tools.server.is_some() {
            where_items.push(format!("{} (the SSH server of the tunnel)", tools.server_name.clone().unwrap_or_default()));
        }
        let where_refs: Vec<&str> = where_items.iter().map(|s| s.as_str()).collect();
        let db_refs: Vec<&str> = dbs.iter().map(|d| d.as_str()).collect();
        let w = r#"Width="260""#;
        let xml = format!(
            r#"<ScrollBox Slot.Fill="1"><VBox Spacing="10" Slot.Padding="12">
  <WrapBox Spacing="8"><Label Text="{name}" TextSize="15"/><Label Class="muted" Text="Backup and restore" Slot.VAlign="Center"/><Button Text="Saved tasks…" Style="Flat" OnClicked="sqlbk.tasks:{id}"/></WrapBox>
  <WrapBox Spacing="10">{action}{dbf}</WrapBox>
  <Label Name="sqlbk.editing" Class="dim" Wrap="true" Text="" Visibility="Collapsed"/>
  <VBox Name="sqlbk.bk" Spacing="8">
    <WrapBox Spacing="10">{engine}{content}</WrapBox>
    <WrapBox Spacing="8"><Label Name="sqlbk.tables-label" Text="All tables" Slot.VAlign="Center"/><Button Name="sqlbk.tables-btn" Text="Choose tables…" OnClicked="sqlbk.tables:{id}"/></WrapBox>
    <WrapBox Spacing="10">{compf}{layoutf}{pgf}{jobsf}{wheref}</WrapBox>
    <Label Name="sqlbk.tools" Class="muted" Wrap="true" Text=""/>
    <Checkbox Name="sqlbk.encrypt" Text="Encrypt with a passphrase (AES-256-GCM)"/>
    <WrapBox Name="sqlbk.pass-box" Spacing="10" Visibility="Collapsed">{pass1}{pass2}</WrapBox>
    <Label Text="Destination" TextSize="14"/>
    <WrapBox Spacing="10">{destf}{namef}</WrapBox>
    <VBox Name="sqlbk.local-box" Spacing="3"><Label Name="sqlbk.dir-label" Class="dim" Text="Folder on this machine"/><HBox Spacing="6"><TextInput Name="sqlbk.dir" Slot.Fill="1"/><Button Text="Browse…" OnClicked="sqlbk.browse:{id}"/></HBox></VBox>
    <WrapBox Name="sqlbk.sftp-box" Spacing="10" Visibility="Collapsed">{serverf}{rdirf}</WrapBox>
    <WrapBox Name="sqlbk.s3-box" Spacing="10" Visibility="Collapsed">{s3e}{s3r}{s3b}{s3p}{s3a}{s3s}<Checkbox Name="sqlbk.s3path" Text="Bucket in the path (MinIO and most self-hosted servers)" Slot.VAlign="Bottom"/></WrapBox>
    <Checkbox Name="sqlbk.keep" Text="Keep a copy in the folder above too" Visibility="Collapsed"/>
    <WrapBox Spacing="8"><Button Name="sqlbk.start" Text="Start backup" Style="Primary" OnClicked="sqlbk.start:{id}"/><Button Name="sqlbk.savetask" Text="Save as task…" OnClicked="sqlbk.savetask:{id}"/><Button Text="Test destination" Style="Flat" OnClicked="sqlbk.test:{id}"/></WrapBox>
  </VBox>
  <VBox Name="sqlbk.rs" Spacing="8" Visibility="Collapsed">
    <WrapBox Spacing="10">{srcf}</WrapBox>
    <VBox Spacing="3"><Label Class="dim" Text="Backup file or folder"/><HBox Spacing="6"><TextInput Name="sqlbk.rfile" Slot.Fill="1"/><Button Name="sqlbk.rfile-btn" Text="File…" OnClicked="sqlbk.file:{id}"/><Button Name="sqlbk.rfolder-btn" Text="Folder…" OnClicked="sqlbk.folder:{id}"/><Button Name="sqlbk.rremote-btn" Text="Choose…" OnClicked="sqlbk.remote:{id}" Visibility="Collapsed"/></HBox></VBox>
    <WrapBox Spacing="10">{rpass}<Button Text="Preview" OnClicked="sqlbk.preview:{id}" Slot.VAlign="Bottom"/></WrapBox>
    <Border Name="sqlbk.preview-box" Class="card" Padding="8" Visibility="Collapsed"><VBox Spacing="4"><Label Name="sqlbk.checksum" Text="" Wrap="true"/><Label Name="sqlbk.preview" Class="mono" Text="" Wrap="true" Selectable="true"/></VBox></Border>
    <WrapBox Spacing="10">{targetf}{rnamef}</WrapBox>
    <VBox Name="sqlbk.confirm-box" Spacing="3" Visibility="Collapsed"><Label Name="sqlbk.confirm-label" Class="bad" Text="" Wrap="true"/><TextInput Name="sqlbk.confirm" Width="260"/></VBox>
    <WrapBox Spacing="8"><Label Name="sqlbk.rtables-label" Text="All tables" Slot.VAlign="Center"/><Button Name="sqlbk.rtables-btn" Text="Choose tables…" OnClicked="sqlbk.rtables:{id}" Enabled="false"/><Checkbox Name="sqlbk.rother" Text="With the chosen tables: also views, functions, procedures" Checked="true"/></WrapBox>
    <WrapBox Spacing="10">{rengine}{onerr}</WrapBox>
    <Checkbox Name="sqlbk.tx" Text="In one transaction (all or nothing)" Checked="true"/>
    <Checkbox Name="sqlbk.force" Text="Restore although the checksum does not match"/>
    <WrapBox Spacing="8"><Button Name="sqlbk.rstart" Text="Start restore" Style="Primary" Class="danger" OnClicked="sqlbk.restore:{id}"/></WrapBox>
  </VBox>
  <Label Name="sqlbk.hint" Class="muted" Wrap="true" Text=""/>
  <Label Name="sqlbk.error" Class="bad" Wrap="true" Text="" Selectable="true"/>
  <VBox Name="sqlbk.jobs" Spacing="6"/>
</VBox></ScrollBox>"#,
            name = esc(&name),
            action = kit::field("Action", &kit::combo_xml("sqlbk.action", &["Back up", "Restore"], 0, r#"Width="160""#)),
            dbf = if has_dbs { kit::field("Database", &kit::combo_xml("sqlbk.db", &db_refs, db_index, w)) } else { String::new() },
            engine = kit::field("Engine", &kit::combo_xml("sqlbk.engine", &engines, 0, w)),
            content = kit::field("Content", &kit::combo_xml("sqlbk.content", &CONTENT, 0, r#"Width="200""#)),
            compf = kit::field("Compression", &kit::combo_xml("sqlbk.comp", &comp, 1, r#"Width="180""#)),
            layoutf = format!(r#"<VBox Name="sqlbk.layout-box" Spacing="3"><Label Class="dim" Text="Files"/>{}</VBox>"#, kit::combo_xml("sqlbk.layout", &LAYOUTS, 0, w)),
            pgf = if fam == Kind::Postgres { format!(r#"<VBox Name="sqlbk.pgf-box" Spacing="3" Visibility="Collapsed"><Label Class="dim" Text="pg_dump format"/>{}</VBox>"#, kit::combo_xml("sqlbk.pgformat", &PG_FORMATS, 0, w)) } else { String::new() },
            jobsf = if fam == Kind::Postgres { r#"<VBox Name="sqlbk.jobs-box" Spacing="3" Visibility="Collapsed"><Label Class="dim" Text="Parallel jobs"/><TextInput Name="sqlbk.njobs" Text="2" Width="80"/></VBox>"#.to_string() } else { String::new() },
            wheref = if tool_capable && tools.server.is_some() { format!(r#"<VBox Name="sqlbk.where-box" Spacing="3" Visibility="Collapsed"><Label Class="dim" Text="Run the tools on"/>{}</VBox>"#, kit::combo_xml("sqlbk.where", &where_refs, 0, r#"Width="300""#)) } else { String::new() },
            pass1 = kit::field("Passphrase", r#"<TextInput Name="sqlbk.pass" Password="true" Width="220"/>"#),
            pass2 = kit::field("Again", r#"<TextInput Name="sqlbk.pass2" Password="true" Width="220"/>"#),
            destf = kit::field("Send to", &kit::combo_xml("sqlbk.dest", &DESTS, 0, r#"Width="300""#)),
            namef = kit::field("File names start with", r#"<TextInput Name="sqlbk.name" Placeholder="the database's name" Width="220"/>"#),
            serverf = kit::field("SSH server", &kit::combo_xml("sqlbk.server", &server_refs, 0, w)),
            rdirf = kit::field("Folder on the server", r#"<TextInput Name="sqlbk.rdir" Placeholder="backups (in the home folder) or /var/backups" Width="300"/>"#),
            s3e = kit::field("Endpoint", r#"<TextInput Name="sqlbk.s3endpoint" Placeholder="https://s3.amazonaws.com or http://127.0.0.1:9000" Width="300"/>"#),
            s3r = kit::field("Region", r#"<TextInput Name="sqlbk.s3region" Placeholder="us-east-1" Width="140"/>"#),
            s3b = kit::field("Bucket", r#"<TextInput Name="sqlbk.s3bucket" Width="200"/>"#),
            s3p = kit::field("Folder (prefix)", r#"<TextInput Name="sqlbk.s3prefix" Placeholder="backups/shop" Width="200"/>"#),
            s3a = kit::field("Access key", r#"<TextInput Name="sqlbk.s3key" Width="220"/>"#),
            s3s = kit::field("Secret key", r#"<TextInput Name="sqlbk.s3secret" Password="true" Width="220"/>"#),
            srcf = kit::field("Restore from", &kit::combo_xml("sqlbk.src", &["A file or folder on this machine", "The destination of the backup form (SSH / S3)"], 0, r#"Width="320""#)),
            rpass = kit::field("Passphrase (encrypted backups)", r#"<TextInput Name="sqlbk.rpass" Password="true" Width="220"/>"#),
            targetf = kit::field("Restore into", &kit::combo_xml("sqlbk.target", &TARGETS, 0, r#"Width="340""#)),
            rnamef = r#"<VBox Name="sqlbk.rname-box" Spacing="3"><Label Name="sqlbk.rname-label" Class="dim" Text="New database"/><TextInput Name="sqlbk.rname" Width="300"/></VBox>"#,
            rengine = kit::field("Engine", &kit::combo_xml("sqlbk.rengine", &["Automatic (the tools only for pg_dump archives)", "Built-in engine", "The installed tools"], 0, r#"Width="320""#)),
            onerr = kit::field("When a statement fails", &kit::combo_xml("sqlbk.onerr", &["Stop (and roll back)", "Log it and go on"], 0, r#"Width="220""#)),
        );
        ui::add_xml(self.root, &xml);
        *self.tools.borrow_mut() = Some(tools);
        *self.dbs.borrow_mut() = dbs;
        *self.servers.borrow_mut() = servers;
        self.built.set(true);
        kit::set_text_of(self.root, "sqlbk.dir", &BackupOpts::default().dest.dir);
        let tid = self.id.clone();
        let changed = move |_: i32| {
            if let Some(t) = tab(&tid) {
                t.sync();
            }
        };
        for n in ["sqlbk.action", "sqlbk.engine", "sqlbk.comp", "sqlbk.layout", "sqlbk.pgformat", "sqlbk.where", "sqlbk.dest", "sqlbk.src", "sqlbk.target", "sqlbk.rengine"] {
            let wgt = find(self.root, n);
            if wgt != R_INVALID_ID {
                kit::on_combo(wgt, changed.clone());
            }
        }
        for n in ["sqlbk.encrypt", "sqlbk.keep"] {
            let tid = self.id.clone();
            ui::on_check(find(self.root, n), move |_| {
                if let Some(t) = tab(&tid) {
                    t.sync();
                }
            });
        }
        let dbw = find(self.root, "sqlbk.db");
        if dbw != R_INVALID_ID {
            let tid = self.id.clone();
            kit::on_combo(dbw, move |_| {
                if let Some(t) = tab(&tid) {
                    t.tables.borrow_mut().clear();
                    t.suggest_target();
                    t.sync();
                }
            });
        }
        self.suggest_target();
        if let Some(task) = self.editing.borrow().clone() {
            self.load_opts(&BackupOpts::from_json(&task.config));
        }
        self.sync();
        self.render_jobs();
    }

    fn backup_mode(&self) -> bool {
        kit::combo(self.root, "sqlbk.action") != 1
    }

    fn engine(&self) -> &'static str {
        if kit::combo(self.root, "sqlbk.engine") == 1 { "tool" } else { "native" }
    }

    fn dest_key(&self) -> &'static str {
        DEST_KEYS[kit::combo(self.root, "sqlbk.dest").clamp(0, 2) as usize]
    }

    /// A name for a new database: <db>_restored_<stamp> (SQLite: a file next to the current one).
    fn suggest_target(&self) {
        let stamp = dump::stamp_of(records::now_ms());
        let value = if self.kind().single_db() {
            let file = menu::conn(&self.conn).map(|c| c.file).unwrap_or_default();
            let p = std::path::Path::new(&file);
            let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "restored".into());
            p.parent().map(|d| d.join(format!("{stem}-restored-{stamp}.db")).to_string_lossy().into_owned()).unwrap_or_default()
        } else {
            let db = self.db_name();
            format!("{}_restored_{}", if db.is_empty() { "db".into() } else { db }, stamp.replace('-', "_"))
        };
        kit::set_text_of(self.root, "sqlbk.rname", &value);
    }

    /// Shows what fits the choices.
    fn sync(&self) {
        if !self.built.get() {
            return;
        }
        let r = self.root;
        let kind = self.kind();
        let fam = kind.family();
        let backup = self.backup_mode();
        ui::visible(find(r, "sqlbk.bk"), backup);
        ui::visible(find(r, "sqlbk.rs"), !backup);
        let tool = self.engine() == "tool";
        let pg_format = PG_FORMAT_KEYS[kit::combo(r, "sqlbk.pgformat").clamp(0, 2) as usize];
        let on_server = tool && kit::combo(r, "sqlbk.where") == 1;
        let show = |n: &str, on: bool| {
            let wgt = find(r, n);
            if wgt != R_INVALID_ID {
                ui::visible(wgt, on);
            }
        };
        show("sqlbk.layout-box", !tool);
        show("sqlbk.pgf-box", tool && fam == Kind::Postgres);
        show("sqlbk.jobs-box", tool && pg_format == "directory");
        show("sqlbk.where-box", tool);
        show("sqlbk.pass-box", kit::checked(r, "sqlbk.encrypt"));
        let dest = self.dest_key();
        show("sqlbk.sftp-box", dest == "sftp");
        show("sqlbk.s3-box", dest == "s3");
        show("sqlbk.keep", dest != "local");
        show("sqlbk.local-box", dest == "local" || kit::checked(r, "sqlbk.keep") || on_server);
        ui::set_text(find(r, "sqlbk.dir-label"), &if on_server { format!("Folder on {}", self.tools.borrow().as_ref().and_then(|t| t.server_name.clone()).unwrap_or_default()) } else if dest == "local" { "Folder on this machine".into() } else { "Folder for the local copy".into() });
        let n = self.tables.borrow().len();
        ui::set_text(find(r, "sqlbk.tables-label"), &if n == 0 { "All tables".to_string() } else { format!("{} chosen", kit::plural(n, "table", "tables")) });
        // the tools: which are there
        let t = find(r, "sqlbk.tools");
        let tools = self.tools.borrow().clone().unwrap_or_default();
        if !tool || tools.built_in {
            ui::visible(t, false);
        } else {
            let set = if on_server { tools.server.clone().unwrap_or_default() } else { tools.local.clone() };
            let need: Vec<&str> = if backup { vec!["dump"] } else if fam == Kind::Postgres { vec!["restore", "restoreCustom"] } else { vec!["restore"] };
            let missing: Vec<String> = need.iter().filter(|k| dump::Tools::get(&set, k).is_none()).map(|k| tools.name(k)).collect();
            let text = if missing.is_empty() { format!("Uses {}.", need.iter().filter_map(|k| dump::Tools::get(&set, k)).collect::<Vec<_>>().join(" and ")) } else { format!("Not found: {}. Install the {} client tools, or use the built-in engine.", missing.join(", "), if fam == Kind::Mysql { "MySQL / MariaDB" } else { "PostgreSQL" }) };
            ui::set_attr(t, "Class", if missing.is_empty() { "muted" } else { "bad" });
            ui::set_text(t, &text);
            ui::visible(t, true);
        }
        // restore
        let remote_src = kit::combo(r, "sqlbk.src") == 1;
        show("sqlbk.rfile-btn", !remote_src);
        show("sqlbk.rfolder-btn", !remote_src);
        show("sqlbk.rremote-btn", remote_src);
        let target = TARGET_KEYS[kit::combo(r, "sqlbk.target").clamp(0, 2) as usize];
        show("sqlbk.rname-box", target == "new");
        ui::set_text(find(r, "sqlbk.rname-label"), if kind.single_db() { "New database file" } else { "New database" });
        let confirm = target != "new";
        show("sqlbk.confirm-box", confirm);
        if confirm {
            let what = if kind.single_db() { std::path::Path::new(&menu::conn(&self.conn).map(|c| c.file).unwrap_or_default()).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() } else { self.db_name() };
            ui::set_text(find(r, "sqlbk.confirm-label"), &format!("{} {what}. Type {what} to confirm:", if target == "replace" { "Everything in this database is DROPPED first:" } else { "The backup runs on top of what is in" }));
        }
        let ddl_tx = manager::live(&self.conn).map(|l| l.dialect().ddl_transactional()).unwrap_or(false);
        show("sqlbk.tx", ddl_tx);
        let nr = self.restore_tables.borrow().len();
        ui::set_text(find(r, "sqlbk.rtables-label"), &if nr == 0 { "All tables".to_string() } else { format!("{} chosen", kit::plural(nr, "table", "tables")) });
        ui::set_attr(find(r, "sqlbk.rtables-btn"), "Enabled", if self.preview_tables.borrow().is_empty() { "false" } else { "true" });
        ui::set_attr(find(r, "sqlbk.rstart"), "Class", if target == "new" { "" } else { "danger" });
        let hint = if backup {
            if tool {
                "The tools run with the password in their environment, never on the command line."
            } else if kind == Kind::Mssql {
                "SQL Server: the built-in engine writes a script, in one SNAPSHOT when the database allows it."
            } else {
                "The built-in engine reads everything in one snapshot through Neximus' own connection and writes a plain SQL script; a SHA-256 checksum is written next to it."
            }
        } else {
            "The checksum next to the backup is checked first. A new database is the safe choice: the original stays as it is."
        };
        ui::set_text(find(r, "sqlbk.hint"), hint);
        let editing = self.editing.borrow().clone();
        let e = find(r, "sqlbk.editing");
        ui::visible(e, editing.is_some() && backup);
        if let Some(t) = &editing {
            ui::set_text(e, &format!("Editing the saved task \"{}\": change the options, then Update task.", t.name));
        }
        ui::set_text(find(r, "sqlbk.savetask"), if editing.is_some() { "Update task" } else { "Save as task…" });
    }

    /// The backup options of the form.
    pub fn backup_opts(&self) -> Result<BackupOpts, String> {
        let r = self.root;
        let enc = kit::checked(r, "sqlbk.encrypt");
        let pass = kit::text_of(r, "sqlbk.pass");
        if enc {
            if pass.chars().count() < 8 {
                return Err("The passphrase needs at least 8 characters.".into());
            }
            if pass != kit::text_of(r, "sqlbk.pass2") {
                return Err("The two passphrases differ.".into());
            }
        }
        let comps = compressions();
        let dest = self.dest_key();
        let servers = self.servers.borrow();
        Ok(BackupOpts {
            db: self.db_name(),
            engine: self.engine().into(),
            content: CONTENT_KEYS[kit::combo(r, "sqlbk.content").clamp(0, 2) as usize].into(),
            tables: self.tables.borrow().clone(),
            schemas: Vec::new(),
            compression: comps.get(kit::combo(r, "sqlbk.comp").max(0) as usize).map(|c| c.0).unwrap_or("none").into(),
            layout: LAYOUT_KEYS[kit::combo(r, "sqlbk.layout").clamp(0, 2) as usize].into(),
            pg_format: PG_FORMAT_KEYS[kit::combo(r, "sqlbk.pgformat").clamp(0, 2) as usize].into(),
            jobs: kit::text_of(r, "sqlbk.njobs").trim().parse().unwrap_or(2),
            where_: if kit::combo(r, "sqlbk.where") == 1 { "server".into() } else { "local".into() },
            passphrase: if enc { pass } else { String::new() },
            dest: Dest {
                kind: dest.into(),
                dir: kit::text_of(r, "sqlbk.dir").trim().to_string(),
                server_id: servers.get(kit::combo(r, "sqlbk.server").max(0) as usize).map(|s| s.0.clone()).unwrap_or_default(),
                remote_dir: kit::text_of(r, "sqlbk.rdir").trim().to_string(),
                s3: dump::s3::S3 {
                    endpoint: kit::text_of(r, "sqlbk.s3endpoint").trim().to_string(),
                    region: kit::text_of(r, "sqlbk.s3region").trim().to_string(),
                    bucket: kit::text_of(r, "sqlbk.s3bucket").trim().to_string(),
                    prefix: kit::text_of(r, "sqlbk.s3prefix").trim().to_string(),
                    access_key: kit::text_of(r, "sqlbk.s3key").trim().to_string(),
                    secret: kit::text_of(r, "sqlbk.s3secret"),
                    path_style: kit::checked(r, "sqlbk.s3path"),
                },
                keep_local: kit::checked(r, "sqlbk.keep"),
            },
            name: kit::text_of(r, "sqlbk.name").trim().to_string(),
            batch_rows: 500,
        })
    }

    /// Fills the form from saved options.
    fn load_opts(&self, o: &BackupOpts) {
        let r = self.root;
        if let Some(i) = self.dbs.borrow().iter().position(|d| *d == o.db) {
            kit::set_combo(r, "sqlbk.db", i as i32);
        }
        kit::set_combo(r, "sqlbk.action", 0);
        kit::set_combo(r, "sqlbk.engine", if o.engine == "tool" { 1 } else { 0 });
        kit::set_combo(r, "sqlbk.content", idx(&CONTENT_KEYS, &o.content) as i32);
        kit::set_combo(r, "sqlbk.comp", compressions().iter().position(|c| c.0 == o.compression).unwrap_or(0) as i32);
        kit::set_combo(r, "sqlbk.layout", idx(&LAYOUT_KEYS, &o.layout) as i32);
        kit::set_combo(r, "sqlbk.pgformat", idx(&PG_FORMAT_KEYS, &o.pg_format) as i32);
        kit::set_text_of(r, "sqlbk.njobs", &o.jobs.to_string());
        kit::set_combo(r, "sqlbk.where", if o.where_ == "server" { 1 } else { 0 });
        kit::set_checked(r, "sqlbk.encrypt", !o.passphrase.is_empty());
        kit::set_text_of(r, "sqlbk.pass", &o.passphrase);
        kit::set_text_of(r, "sqlbk.pass2", &o.passphrase);
        kit::set_combo(r, "sqlbk.dest", idx(&DEST_KEYS, &o.dest.kind) as i32);
        kit::set_text_of(r, "sqlbk.dir", &o.dest.dir);
        if let Some(i) = self.servers.borrow().iter().position(|s| s.0 == o.dest.server_id) {
            kit::set_combo(r, "sqlbk.server", i as i32);
        }
        kit::set_text_of(r, "sqlbk.rdir", &o.dest.remote_dir);
        let s = &o.dest.s3;
        for (n, v) in [("sqlbk.s3endpoint", &s.endpoint), ("sqlbk.s3region", &s.region), ("sqlbk.s3bucket", &s.bucket), ("sqlbk.s3prefix", &s.prefix), ("sqlbk.s3key", &s.access_key), ("sqlbk.s3secret", &s.secret)] {
            kit::set_text_of(r, n, v);
        }
        kit::set_checked(r, "sqlbk.s3path", s.path_style);
        kit::set_checked(r, "sqlbk.keep", o.dest.keep_local);
        kit::set_text_of(r, "sqlbk.name", &o.name);
        *self.tables.borrow_mut() = o.tables.clone();
    }

    fn error(&self, text: &str) {
        ui::set_text(find(self.root, "sqlbk.error"), text);
    }

    /// The tables of the database, as backup keys.
    fn table_keys(&self) -> Result<Vec<String>, String> {
        let conn = self.conn.clone();
        let db = self.db_name();
        let has_schemas = menu::meta(&self.conn).map(|m| m.has_schemas).unwrap_or(false);
        kit::wait(move || -> Result<Vec<String>, String> {
            let db = Some(db).filter(|d| !d.is_empty());
            let mut out = Vec::new();
            if has_schemas {
                for s in manager::schemas(&conn, db.as_deref()).map_err(|e| e.message)?.into_iter().filter(|s| !s.system && !s.name.starts_with("pg_")) {
                    let ctx = Ctx { db: db.clone(), schema: Some(s.name.clone()), ..Default::default() };
                    for t in manager::objects(&conn, &ctx).map_err(|e| e.message)?.tables.unwrap_or_default() {
                        out.push(format!("{}.{}", s.name, t.name));
                    }
                }
            } else {
                for t in manager::objects(&conn, &Ctx { db, ..Default::default() }).map_err(|e| e.message)?.tables.unwrap_or_default() {
                    out.push(t.name);
                }
            }
            Ok(out)
        })
    }

    fn choose_tables(&self) {
        let all = match self.table_keys() {
            Ok(t) => t,
            Err(e) => return self.error(&e),
        };
        let chosen = self.tables.borrow().clone();
        if let Some(picked) = pick_tables("Tables to back up", &all.iter().map(|k| (k.clone(), None)).collect::<Vec<_>>(), &chosen) {
            *self.tables.borrow_mut() = if picked.len() == all.len() { Vec::new() } else { picked };
            self.sync();
        }
    }

    fn browse_folder(&self) {
        let start = kit::text_of(self.root, "sqlbk.dir");
        if let Some(d) = crate::views::pick_folder("Backup folder", &start) {
            kit::set_text_of(self.root, "sqlbk.dir", &d);
        }
    }

    fn test_dest(&self) {
        self.error("");
        let opts = match self.backup_opts() {
            Ok(o) => o,
            Err(e) => return self.error(&e),
        };
        match with_host_key(move |_| dump::test_dest(&opts.dest)) {
            Ok(msg) => crate::views::toast(&msg),
            Err(e) => self.error(&e),
        }
    }

    fn start_backup(&self) {
        self.error("");
        let opts = match self.backup_opts() {
            Ok(o) => o,
            Err(e) => return self.error(&e),
        };
        let conn = self.conn.clone();
        match kit::wait(move || dump::start_backup(&conn, &opts)) {
            Ok(_) => {
                crate::views::toast("Backup started");
                self.render_jobs();
            }
            Err(e) => self.error(&e.message),
        }
    }

    /// Saves the form as a backup task (or updates the task being edited).
    fn save_task(&self) {
        self.error("");
        let opts = match self.backup_opts() {
            Ok(o) => o,
            Err(e) => return self.error(&e),
        };
        let editing = self.editing.borrow().clone();
        let base = editing.clone().unwrap_or_else(|| Task { kind: "backup".into(), name: format!("Backup of {}", if opts.db.is_empty() { menu::conn(&self.conn).map(|c| c.name).unwrap_or_default() } else { opts.db.clone() }), ..Default::default() });
        let mut task = Task { conn_id: self.conn.clone(), config: opts.to_json(), ..base };
        if editing.is_none() {
            match task_dialog(&task) {
                Some(t) => task = t,
                None => return,
            }
        }
        if task.config["name"].as_str().unwrap_or("").is_empty() {
            // the task's files carry its own name: retention only ever touches them
            let mut o = BackupOpts::from_json(&task.config);
            o.name = BackupOpts { name: task.name.clone(), ..Default::default() }.prefix("", "");
            task.config = o.to_json();
        }
        let saved = if task.id.is_empty() { tasks::create(&task).map(|id| Task { id, ..task.clone() }) } else { tasks::save(&task).map(|_| task.clone()) };
        match saved {
            Ok(t) => {
                if !t.schedule.is_empty() {
                    let t2 = t.clone();
                    if let Err(e) = kit::wait(move || tasks::schedule(&t2, true)) {
                        self.error(&format!("Saved, but the schedule failed: {}", e.message));
                    }
                }
                *self.editing.borrow_mut() = None;
                crate::views::toast(&format!("Saved the task \"{}\"", t.name));
                refresh_task_tabs();
                self.sync();
            }
            Err(e) => self.error(&e.message),
        }
    }

    fn browse_restore(&self, folder: bool) {
        let picked = if folder { crate::views::pick_folder("Backup folder", &kit::text_of(self.root, "sqlbk.dir")) } else { kit::open_file("Backup to restore") };
        if let Some(p) = picked {
            kit::set_text_of(self.root, "sqlbk.rfile", &p);
            self.preview_tables.borrow_mut().clear();
            self.restore_tables.borrow_mut().clear();
            ui::visible(find(self.root, "sqlbk.preview-box"), false);
            self.sync();
        }
    }

    /// Lists the backups at the remote destination of the form and picks one.
    fn pick_remote(&self) {
        let opts = match self.backup_opts() {
            Ok(o) => o,
            Err(e) => return self.error(&e),
        };
        if opts.dest.kind == "local" {
            return self.error("Choose an SSH server or S3 as the destination in the backup form first.");
        }
        let dest = opts.dest.clone();
        let mut entries = match with_host_key(move |_| dump::list_dest(&dest)) {
            Ok(e) => e,
            Err(e) => return self.error(&e),
        };
        entries.retain(|(n, _, _)| !n.ends_with(".sha256") && !n.ends_with(".part"));
        entries.sort_by(|a, b| b.0.cmp(&a.0));
        if let Some(n) = pick_entry(&format!("Backups at {}", opts.dest.label()), &entries) {
            kit::set_text_of(self.root, "sqlbk.rfile", &n);
        }
    }

    fn source(&self) -> Result<Source, String> {
        let path = kit::text_of(self.root, "sqlbk.rfile").trim().to_string();
        if path.is_empty() {
            return Err("Choose the backup to restore.".into());
        }
        if kit::combo(self.root, "sqlbk.src") == 1 {
            let o = self.backup_opts()?;
            Ok(Source { kind: o.dest.kind.clone(), path, dest: o.dest })
        } else {
            Ok(Source { kind: "local".into(), path, ..Default::default() })
        }
    }

    fn preview(&self) {
        self.error("");
        let src = match self.source() {
            Ok(s) => s,
            Err(e) => return self.error(&e),
        };
        let pass = kit::text_of(self.root, "sqlbk.rpass");
        match with_host_key(move |_| dump::preview(&src, &pass)) {
            Ok((pv, sum, layers)) => self.show_preview(&pv, sum, &layers),
            Err(e) => self.error(&e),
        }
    }

    pub fn show_preview(&self, pv: &restore::Preview, sum: Option<bool>, layers: &str) {
        let r = self.root;
        ui::visible(find(r, "sqlbk.preview-box"), true);
        let (cls, text) = match sum {
            Some(true) => ("good", "Checksum: the SHA-256 matches."),
            Some(false) => ("bad", "Checksum: the SHA-256 does NOT match: the backup was changed or damaged."),
            None => ("muted", "No checksum file next to the backup."),
        };
        let c = find(r, "sqlbk.checksum");
        ui::set_attr(c, "Class", cls);
        ui::set_text(c, &format!("{text} The file is {layers}."));
        let mut body = restore::describe(pv);
        let list: Vec<String> = pv.tables.iter().take(40).map(|(k, n)| format!("  {k}{}", n.map(|n| format!("  ({n} rows)")).unwrap_or_default())).collect();
        if !list.is_empty() {
            body.push_str(&format!("\n{}{}", list.join("\n"), if pv.tables.len() > 40 { format!("\n  … and {} more", pv.tables.len() - 40) } else { String::new() }));
        }
        ui::set_text(find(r, "sqlbk.preview"), &body);
        *self.preview_tables.borrow_mut() = if pv.native { pv.tables.clone() } else { Vec::new() };
        self.restore_tables.borrow_mut().clear();
        self.sync();
    }

    fn choose_restore_tables(&self) {
        let all = self.preview_tables.borrow().clone();
        let chosen = self.restore_tables.borrow().clone();
        if let Some(picked) = pick_tables("Tables to restore", &all, &chosen) {
            *self.restore_tables.borrow_mut() = if picked.len() == all.len() { Vec::new() } else { picked };
            self.sync();
        }
    }

    pub fn restore_req(&self) -> Result<RestoreReq, String> {
        let r = self.root;
        let target = TARGET_KEYS[kit::combo(r, "sqlbk.target").clamp(0, 2) as usize];
        let target_db = if target == "new" { kit::text_of(r, "sqlbk.rname").trim().to_string() } else if self.kind().single_db() { menu::conn(&self.conn).map(|c| c.file).unwrap_or_default() } else { self.db_name() };
        Ok(RestoreReq {
            source: self.source()?,
            engine: ["auto", "native", "tool"][kit::combo(r, "sqlbk.rengine").clamp(0, 2) as usize].into(),
            target: target.into(),
            target_db,
            confirm: kit::text_of(r, "sqlbk.confirm").trim().to_string(),
            tables: self.restore_tables.borrow().clone(),
            other_objects: kit::checked(r, "sqlbk.rother"),
            continue_on_error: kit::combo(r, "sqlbk.onerr") == 1,
            transaction: kit::checked(r, "sqlbk.tx"),
            passphrase: kit::text_of(r, "sqlbk.rpass"),
            ignore_checksum: kit::checked(r, "sqlbk.force"),
            jobs: kit::text_of(r, "sqlbk.njobs").trim().parse().unwrap_or(1),
        })
    }

    fn start_restore(&self) {
        self.error("");
        let req = match self.restore_req() {
            Ok(r) => r,
            Err(e) => return self.error(&e),
        };
        if req.target != "new" && !kit::confirm_action("Restore", &format!("Restore {} into {}?\n\nWhat is there now is {}.", req.source.path, req.target_db, if req.target == "replace" { "dropped first" } else { "overwritten where the backup says so" }), "Restore", true) {
            return;
        }
        let conn = self.conn.clone();
        match kit::wait(move || dump::start_restore(&conn, &req)) {
            Ok(_) => {
                crate::views::toast("Restore started");
                self.render_jobs();
            }
            Err(e) => self.error(&e.message),
        }
    }

    fn render_jobs(&self) {
        let host = find(self.root, "sqlbk.jobs");
        if host == R_INVALID_ID {
            return;
        }
        let jobs: Vec<dump::Job> = dump::list().into_iter().filter(|j| j.conn_id == self.conn).rev().collect();
        let sig = jobs.iter().map(|j| format!("{}:{}:{}:{:?}:{:?}", j.id, j.state, j.log.len(), j.progress.map(|p| (p * 100.0) as i32), self.logs.borrow().get(&j.id))).collect::<Vec<_>>().join(",");
        if *self.signature.borrow() == sig {
            return;
        }
        *self.signature.borrow_mut() = sig;
        ui::clear(host);
        if jobs.is_empty() {
            ui::add_xml(host, r#"<Label Class="muted" Wrap="true" Text="No backups or restores yet in this session. They run in Neximus, so they keep going while you use other menus."/>"#);
            return;
        }
        ui::add_xml(host, r#"<HBox Spacing="8"><Label Text="Jobs" TextSize="14" Slot.VAlign="Center"/><Spacer Slot.Fill="1"/><Button Text="Clear finished" OnClicked="sqlbk.clear"/></HBox>"#);
        for j in jobs {
            let open = self.logs.borrow().get(&j.id).copied().unwrap_or(j.state == "running" || j.state == "error");
            let cls = match j.state.as_str() {
                "running" => "dim",
                "done" => "good",
                "error" => "bad",
                _ => "muted",
            };
            let when = format!("{}{}{}", records::when(j.started_at), j.ended_at.map(|e| format!(" · {}", kit::format_ms((e - j.started_at).max(0) as u64))).unwrap_or_default(), j.size.map(|s| format!(" · {}", kit::bytes(s))).unwrap_or_default());
            let what = format!("{}{}", if j.action == "backup" { "Backup" } else { "Restore" }, if j.db.is_empty() { String::new() } else { format!(" {} {}", if j.action == "backup" { "of" } else { "into" }, j.db) });
            let progress = match (j.state.as_str(), j.progress) {
                ("running", Some(p)) => format!(r#"<ProgressBar Value="{p:.3}" Width="160" Slot.VAlign="Center"/>"#),
                _ => String::new(),
            };
            let place = j.outputs.first().cloned().unwrap_or(j.file.clone());
            let card = ui::add_xml(
                host,
                &format!(
                    r#"<Border Class="card" Padding="8"><VBox Spacing="6"><WrapBox Spacing="8">
  <Label Class="{cls}" Text="{}" Slot.VAlign="Center"/><Label Text="{}" Slot.VAlign="Center"/>{progress}<Label Class="muted" Text="{}" Slot.VAlign="Center"/>
  {}<Button Text="{}" Style="Flat" OnClicked="sqlbk.log:{}|{}"/></WrapBox><Label Class="mono" Text="{}" Wrap="true" Selectable="true"/>{}</VBox></Border>"#,
                    esc(&j.state),
                    esc(&what),
                    esc(&when),
                    if j.state == "running" { format!(r#"<Button Text="Stop" Class="danger" OnClicked="sqlbk.cancel:{}"/>"#, j.id) } else { String::new() },
                    if open { "Hide log" } else { "Log" },
                    self.id,
                    j.id,
                    esc(&place),
                    if open { r#"<TextEditor Name="sqlbk.logtext" ReadOnly="true" Height="200" Wrap="true"/>"# } else { "" }
                ),
            );
            if open {
                let ed = find(card, "sqlbk.logtext");
                let log = if j.log.is_empty() { "..." } else { &j.log };
                unsafe {
                    Rtext_editor_set_text(ed, cstr(log).as_ptr());
                    Rtext_editor_scroll_to_line(ed, log.lines().count() as i32);
                }
            }
        }
    }
}

impl Tab for BackupTab {
    fn id(&self) -> String {
        self.id.clone()
    }
    fn kind(&self) -> &'static str {
        "backup"
    }
    fn conn_id(&self) -> Option<String> {
        Some(self.conn.clone())
    }
    fn title(&self) -> String {
        "Backup".into()
    }
    fn root(&self) -> Rid {
        self.root
    }
    fn show(&self) {
        if !self.built.get() {
            self.refresh();
        }
    }
    fn close(&self) -> bool {
        TABS.with(|m| m.borrow_mut().remove(&self.id));
        true
    }
    fn on_state(&self) {
        if self.built.get() && !menu::is_connected(&self.conn) {
            self.refresh();
            return;
        }
        if self.built.get() {
            self.render_jobs();
        }
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

// ---------- shared dialogs ----------

/// Runs remote work; an unknown SSH host key is asked about once, trusted and saved, then the work runs again.
fn with_host_key<T: Send + 'static>(work: impl Fn(Option<String>) -> crate::views::sql::sqlcore::Res<T> + Send + Sync + 'static) -> Result<T, String> {
    let work = Arc::new(work);
    let w = work.clone();
    match kit::wait(move || w(None)) {
        Ok(v) => Ok(v),
        Err(e) => match e.host_key.clone() {
            Some(hk) => {
                let text = format!("{} {}:{}\n\n{} key fingerprint:\n{}\n\nTrust this host?", if hk.changed { "WARNING: the host key has CHANGED for" } else { "Unknown host" }, hk.host, hk.port, hk.key_type, hk.fingerprint);
                if !kit::confirm_action("SSH host key", &text, "Trust", hk.changed) {
                    return Err(e.message);
                }
                // remembered for the saved server it belongs to, so later (and scheduled) runs know it
                for s in tasks::store_items("servers") {
                    if s["host"].as_str() == Some(hk.host.as_str()) {
                        dump::trust_host_key(s["id"].as_str().unwrap_or(""), &hk.fingerprint);
                    }
                }
                let w = work.clone();
                kit::wait(move || w(Some(hk.fingerprint.clone()))).map_err(|e| e.message)
            }
            None => Err(e.message),
        },
    }
}

/// Picks tables with checkboxes. None when cancelled.
fn pick_tables(title: &str, all: &[(String, Option<u64>)], chosen: &[String]) -> Option<Vec<String>> {
    if all.is_empty() {
        crate::views::toast("There are no tables.");
        return None;
    }
    let boxes: String = all
        .iter()
        .enumerate()
        .map(|(i, (k, rows))| format!(r#"<Checkbox Name="sqlbk.pick.{i}" Text="{}" Checked="{}"/>"#, esc(&format!("{k}{}", rows.map(|r| format!("  ({r} rows)")).unwrap_or_default())), chosen.is_empty() || chosen.contains(k)))
        .collect();
    let body = format!(r#"<Label Class="muted" Text="{}" Wrap="true"/><VBox Spacing="4">{boxes}</VBox>"#, esc(&kit::plural(all.len(), "table", "tables")));
    let result: Rc<RefCell<Option<Vec<String>>>> = Rc::new(RefCell::new(None));
    let (res, keys) = (result.clone(), all.iter().map(|(k, _)| k.clone()).collect::<Vec<_>>());
    let n = keys.len();
    kit::dialog(title, 460, &body, &[("all", "All", ""), ("none", "None", ""), ("ok", "Use these", "primary")], "Cancel", |_| {}, move |v, c| match v {
        "all" | "none" => {
            for i in 0..n {
                kit::set_checked(c, &format!("sqlbk.pick.{i}"), v == "all");
            }
            Step::Stay(None)
        }
        _ => {
            let picked: Vec<String> = (0..n).filter(|i| kit::checked(c, &format!("sqlbk.pick.{i}"))).map(|i| keys[i].clone()).collect();
            if picked.is_empty() {
                return Step::Stay(Some("Choose at least one table.".into()));
            }
            *res.borrow_mut() = Some(picked);
            Step::Close(1)
        }
    });
    let out = result.borrow_mut().take();
    out
}

/// Picks one entry of a destination listing.
fn pick_entry(title: &str, entries: &[(String, u64, bool)]) -> Option<String> {
    if entries.is_empty() {
        crate::views::toast("Nothing there yet.");
        return None;
    }
    let rows: String = entries.iter().take(200).enumerate().map(|(i, (n, size, dir))| format!(r#"<Button Text="{}" Style="Flat" OnClicked="sqld.btn:pick{i}"/>"#, esc(&format!("{}{n}  ·  {}", if *dir { "\u{f07b} " } else { "" }, kit::bytes(*size))))).collect();
    let picked = kit::dialog(title, 460, &format!(r#"<VBox Spacing="2">{rows}</VBox>"#), &[], "Cancel", |_| {}, |v, _| v.strip_prefix("pick").and_then(|i| i.parse::<i32>().ok()).map(|i| Step::Close(100 + i)).unwrap_or(Step::Stay(None)));
    if picked >= 100 { entries.get((picked - 100) as usize).map(|e| e.0.clone()) } else { None }
}

const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const WHEN: [&str; 5] = ["Not scheduled (run it by hand)", "Every hour", "Every day at", "Every week on", "Custom (systemd OnCalendar)"];

/// The editor of a task's name, schedule and retention. None when cancelled.
pub fn task_dialog(task: &Task) -> Option<Task> {
    let (preset, time, day) = systemd::parse_preset(&task.schedule);
    let when = if task.schedule.trim().is_empty() {
        0
    } else {
        match preset.as_str() {
            "hourly" => 1,
            "daily" => 2,
            "weekly" => 3,
            _ => 4,
        }
    };
    let conn = menu::conn(&task.conn_id).map(|c| c.name).unwrap_or_else(|| "?".into());
    let summary = if task.kind == "backup" {
        let o = BackupOpts::from_json(&task.config);
        format!("{} · {} · {}{} · to {}", conn, if o.db.is_empty() { "the database".to_string() } else { o.db.clone() }, if o.engine == "tool" { "tools" } else { "built-in" }, if o.passphrase.is_empty() { "" } else { ", encrypted" }, o.dest.label())
    } else {
        format!("{} task of {conn}", task.kind)
    };
    let body = format!(
        r#"<Label Class="muted" Text="{}" Wrap="true"/>
{}
<WrapBox Spacing="10">{}<VBox Name="sqlte.time-box" Spacing="3"><Label Class="dim" Text="Time (HH:MM)"/><TextInput Name="sqlte.time" Text="{}" Width="90"/></VBox><VBox Name="sqlte.day-box" Spacing="3"><Label Class="dim" Text="Day"/>{}</VBox></WrapBox>
<VBox Name="sqlte.raw-box" Spacing="3"><Label Class="dim" Text="OnCalendar (e.g. Mon..Fri *-*-* 22:00:00)"/><TextInput Name="sqlte.raw" Text="{}" Width="300"/></VBox>
<Label Class="muted" Wrap="true" Text="A systemd --user timer runs it (Persistent: a run missed while the computer was off happens at the next start). The connection must save its password."/>
<Label Text="Keep" TextSize="14"/>
<WrapBox Spacing="10">{}{}</WrapBox>
<Label Class="muted" Wrap="true" Text="Retention deletes only this task's own files (their names start with its name) at the destination. A backup kept by either rule stays; leave both empty to keep everything."/>"#,
        esc(&summary),
        kit::field("Name", &format!(r#"<TextInput Name="sqlte.name" Text="{}" Width="300"/>"#, esc(&task.name))),
        kit::field("When", &kit::combo_xml("sqlte.when", &WHEN, when, r#"Width="260""#)),
        esc(&time),
        kit::combo_xml("sqlte.day", &DAYS, DAYS.iter().position(|d| *d == day).unwrap_or(0), r#"Width="90""#),
        esc(if when == 4 { &task.schedule } else { "" }),
        kit::field("The last N backups", &format!(r#"<TextInput Name="sqlte.last" Text="{}" Placeholder="all" Width="120"/>"#, task.keep_last.map(|n| n.to_string()).unwrap_or_default())),
        kit::field("Backups of the last N days", &format!(r#"<TextInput Name="sqlte.days" Text="{}" Placeholder="all" Width="120"/>"#, task.keep_days.map(|n| n.to_string()).unwrap_or_default())),
    );
    let result: Rc<RefCell<Option<Task>>> = Rc::new(RefCell::new(None));
    let res = result.clone();
    let base = task.clone();
    fn sync(c: Rid) {
        let w = kit::combo(c, "sqlte.when");
        ui::visible(find(c, "sqlte.time-box"), w == 2 || w == 3);
        ui::visible(find(c, "sqlte.day-box"), w == 3);
        ui::visible(find(c, "sqlte.raw-box"), w == 4);
    }
    kit::dialog(
        if task.id.is_empty() { "Save as task" } else { "Task" },
        460,
        &body,
        &[("ok", "Save", "primary")],
        "Cancel",
        |c| {
            sync(c);
            kit::on_combo(find(c, "sqlte.when"), move |_| sync(c));
        },
        move |_, c| {
            let num = |n: &str| -> Result<Option<u32>, String> {
                let t = kit::text_of(c, n);
                let t = t.trim();
                if t.is_empty() {
                    return Ok(None);
                }
                t.parse::<u32>().ok().filter(|v| *v > 0).map(Some).ok_or_else(|| "Keep: type a number above 0 (or nothing).".to_string())
            };
            let (last, days) = match (num("sqlte.last"), num("sqlte.days")) {
                (Ok(a), Ok(b)) => (a, b),
                (Err(e), _) | (_, Err(e)) => return Step::Stay(Some(e)),
            };
            let time = kit::text_of(c, "sqlte.time");
            let day = DAYS[kit::combo(c, "sqlte.day").clamp(0, 6) as usize];
            let schedule = match kit::combo(c, "sqlte.when") {
                1 => systemd::preset("hourly", "", ""),
                2 => systemd::preset("daily", time.trim(), ""),
                3 => systemd::preset("weekly", time.trim(), day),
                4 => kit::text_of(c, "sqlte.raw").trim().to_string(),
                _ => String::new(),
            };
            if !schedule.is_empty() {
                if let Err(e) = systemd::check_calendar(&schedule) {
                    return Step::Stay(Some(e));
                }
            }
            let name = kit::text_of(c, "sqlte.name").trim().to_string();
            if name.is_empty() {
                return Step::Stay(Some("Give the task a name.".into()));
            }
            *res.borrow_mut() = Some(Task { name, schedule, keep_last: last, keep_days: days, ..base.clone() });
            Step::Close(1)
        },
    );
    let out = result.borrow_mut().take();
    out
}

fn show_log(id: &str) {
    let p = tasks::log_file(id);
    let text = crate::os::fs::read(&p).map(|b| {
        let from = b.len().saturating_sub(200_000);
        String::from_utf8_lossy(&b[from..]).into_owned()
    });
    match text {
        Ok(t) if !t.trim().is_empty() => kit::show_text(&format!("Log · {}", p.display()), &t),
        _ => crate::views::toast("This task has not run yet."),
    }
}

// ---------- the tasks view ----------

pub struct TasksTab {
    id: String,
    root: Rid,
    sig: RefCell<String>,
}

fn refresh_task_tabs() {
    let tabs: Vec<Rc<TasksTab>> = TASK_TABS.with(|m| m.borrow().values().cloned().collect());
    for t in tabs {
        t.render();
    }
}

fn schedule_text(s: &str) -> String {
    if s.trim().is_empty() {
        return "not scheduled".into();
    }
    match systemd::parse_preset(s) {
        (k, _, _) if k == "hourly" => "every hour".into(),
        (k, t, _) if k == "daily" => format!("every day at {t}"),
        (k, t, d) if k == "weekly" => format!("every {d} at {t}"),
        _ => format!("OnCalendar {s}"),
    }
}

/// The sort dropdown of the saved tasks (src/views/sort.rs).
const TASK_SORT: &str = "sql.tasks";
const TASK_MODES: [Mode; 7] = [Mode::NameAsc, Mode::NameDesc, Mode::LastUsed, Mode::Newest, Mode::Oldest, Mode::Status, Mode::Kind];

impl TasksTab {
    pub fn new() -> Rc<TasksTab> {
        init_actions();
        let root = widget_from_xml(r#"<VBox Spacing="0"/>"#);
        let id = new_id("tasks");
        ui::add_xml(
            root,
            &format!(
                r#"<ScrollBox Slot.Fill="1"><VBox Spacing="10" Slot.Padding="12">
  <WrapBox Spacing="8"><Label Text="Saved tasks" TextSize="15"/><Label Class="muted" Text="backups, compares and transfers that run again, by hand or on a schedule" Wrap="true" Slot.VAlign="Center"/><Button Text="Refresh" Style="Flat" OnClicked="sqltk.refresh:{id}"/>{sort}</WrapBox>
  <Label Name="sqltk.error" Class="bad" Text="" Wrap="true" Selectable="true"/>
  <VBox Name="sqltk.list" Spacing="8"/>
</VBox></ScrollBox>"#,
                sort = sort::dropdown_with(TASK_SORT, &TASK_MODES, &[(Mode::LastUsed, "Last run"), (Mode::Status, "Last result")]),
            ),
        );
        sort::on_change(TASK_SORT, || {
            let tabs: Vec<Rc<TasksTab>> = TASK_TABS.with(|m| m.borrow().values().cloned().collect());
            for t in tabs {
                t.render();
            }
        });
        let t = Rc::new(TasksTab { id: id.clone(), root, sig: RefCell::new(String::new()) });
        TASK_TABS.with(|m| m.borrow_mut().insert(id, t.clone()));
        t.render();
        t
    }

    fn error(&self, e: &str) {
        ui::set_text(find(self.root, "sqltk.error"), e);
    }

    pub fn render(&self) {
        let host = find(self.root, "sqltk.list");
        let running: Vec<String> = RUNNING.with(|r| r.borrow().keys().cloned().collect());
        let mut rows: Vec<(Task, Option<serde_json::Value>, bool)> = tasks::list(None).into_iter().map(|t| {
            let last = tasks::last_run(&t.id);
            let on = tasks::scheduled(&t.id);
            (t, last, on)
        }).collect();
        let mode = sort::mode(TASK_SORT, &TASK_MODES);
        type Row = (Task, Option<serde_json::Value>, bool);
        let keys = sort::Keys::new(|r: &Row| r.0.name.clone())
            .used(|r: &Row| r.1.as_ref().and_then(|l| sort::time_of(&l["at"])))
            .status(|r: &Row| match &r.1 {
                _ if running.contains(&r.0.id) => "0".to_string(),
                Some(l) if l["ok"].as_bool() != Some(true) => "1".to_string(),
                Some(_) => "2".to_string(),
                None => "3".to_string(),
            })
            .kind(|r: &Row| r.0.kind.clone());
        sort::apply(&mut rows, mode, &keys);
        let sig = format!("{}{running:?}{}", mode.key(), rows.iter().map(|(t, l, on)| format!("{}{}{}{}{:?}{on}", t.id, t.name, t.schedule, t.conn_id, l)).collect::<String>());
        if *self.sig.borrow() == sig {
            return;
        }
        *self.sig.borrow_mut() = sig;
        ui::clear(host);
        if rows.is_empty() {
            ui::add_xml(host, r#"<Label Class="muted" Wrap="true" Text="No saved tasks yet. Save one from the backup tab of a connection (Save as task…), or from the compare and transfer screens."/>"#);
            return;
        }
        let id = &self.id;
        for (t, last, on) in rows {
            let conn = menu::conn(&t.conn_id).map(|c| c.name).unwrap_or_else(|| "(connection removed)".into());
            let is_running = running.contains(&t.id);
            let (lcls, ltext) = match &last {
                _ if is_running => ("dim", "running…".to_string()),
                Some(l) if l["ok"].as_bool() == Some(true) => ("good", format!("last run {} · ok · {}", records::when(l["at"].as_i64().unwrap_or(0)), kit::format_ms(l["ms"].as_i64().unwrap_or(0).max(0) as u64))),
                Some(l) => ("bad", format!("last run {} · failed: {}", records::when(l["at"].as_i64().unwrap_or(0)), kit::one_line(l["message"].as_str().unwrap_or(""), 160))),
                None => ("muted", "never run".to_string()),
            };
            let keep = match (t.keep_last, t.keep_days) {
                (None, None) => String::new(),
                (a, b) => format!(" · keeps {}", [a.map(|n| format!("the last {n}")), b.map(|n| format!("{n} days"))].into_iter().flatten().collect::<Vec<_>>().join(" or ")),
            };
            let sched = format!("{}{}", schedule_text(&t.schedule), if !t.schedule.is_empty() && !on { " (timer off)" } else if on { " (timer on)" } else { "" });
            let tid = &t.id;
            let xml = format!(
                r#"<Border Class="card" Padding="10"><VBox Spacing="6">
  <WrapBox Spacing="8"><Label Class="tag" Text="{}" Slot.VAlign="Center"/><Label Text="{}" TextSize="14" Slot.VAlign="Center"/><Label Class="muted" Text="{}" Slot.VAlign="Center"/></WrapBox>
  <Label Class="dim" Text="{}" Wrap="true"/>
  <Label Class="{lcls}" Text="{}" Wrap="true" Selectable="true"/>
  <WrapBox Spacing="6">{}{}{}<Button Text="Log" Style="Flat" OnClicked="sqltk.log:{id}|{tid}"/><Button Text="Delete" Style="Flat" Class="danger" OnClicked="sqltk.delete:{id}|{tid}"/></WrapBox>
</VBox></Border>"#,
                esc(&t.kind),
                esc(&t.name),
                esc(&conn),
                esc(&format!("{sched}{keep}")),
                esc(&ltext),
                if is_running { format!(r#"<Button Text="Stop" Class="danger" OnClicked="sqltk.stop:{id}|{tid}"/>"#) } else { format!(r#"<Button Text="Run now" Style="Primary" OnClicked="sqltk.run:{id}|{tid}"/>"#) },
                if t.kind == "backup" || t.kind == "sync" { format!(r#"<Button Text="Edit" OnClicked="sqltk.edit:{id}|{tid}"/>"#) } else { String::new() },
                if on { format!(r#"<Button Text="Unschedule" OnClicked="sqltk.unschedule:{id}|{tid}"/>"#) } else { format!(r#"<Button Text="Schedule…" OnClicked="sqltk.schedule:{id}|{tid}"/>"#) },
            );
            ui::add_xml(host, &xml);
        }
    }

    fn run(&self, id: &str) {
        self.error("");
        let Some(task) = tasks::get(id) else { return };
        // a connection without a saved password is asked for here, once
        if !menu::is_connected(&task.conn_id) && menu::conn(&task.conn_id).is_some_and(|c| !c.save_password && !c.kind().is_file()) && !menu::connect(&task.conn_id) {
            return;
        }
        let flag = Arc::new(AtomicBool::new(false));
        RUNNING.with(|r| r.borrow_mut().insert(id.to_string(), flag.clone()));
        self.render();
        let tid = self.id.clone();
        let task_id = id.to_string();
        kit::bg(
            move || tasks::run_and_record(&task, &flag, &mut |_| {}).map_err(|e| e.message),
            move |r| {
                RUNNING.with(|m| m.borrow_mut().remove(&task_id));
                match r {
                    Ok(()) => crate::views::toast("Task finished"),
                    Err(e) => crate::views::toast_error(&format!("Task failed: {e}")),
                }
                if let Some(t) = TASK_TABS.with(|m| m.borrow().get(&tid).cloned()) {
                    t.render();
                }
                menu::refresh_state();
            },
        );
    }

    fn edit(&self, id: &str) {
        let Some(task) = tasks::get(id) else { return };
        if task.kind == "sync" {
            // the Sync tab edits it (its connections are connected from there)
            let src = crate::views::sql::sqlcore::sync::SyncCfg::from_json(&task.config).source.conn;
            if !menu::is_connected(&src) && !menu::connect(&src) {
                return;
            }
            return super::sync::open_task(&task);
        }
        if !menu::is_connected(&task.conn_id) && !menu::connect(&task.conn_id) {
            return;
        }
        let o = BackupOpts::from_json(&task.config);
        open(&task.conn_id, Some(o.db.clone()).filter(|d| !d.is_empty()));
        if let Some(t) = menu::find_tab(|t| t.kind() == "backup" && t.conn_id().as_deref() == Some(task.conn_id.as_str())) {
            if let Some(b) = t.as_any().downcast_ref::<BackupTab>() {
                *b.editing.borrow_mut() = Some(task.clone());
                if b.built.get() {
                    b.load_opts(&o);
                    b.sync();
                }
            }
        }
    }

    fn schedule(&self, id: &str) {
        self.error("");
        let Some(task) = tasks::get(id) else { return };
        let Some(mut t) = task_dialog(&task) else { return };
        if t.schedule.is_empty() {
            return self.error("Choose when the task runs.");
        }
        t.config = task.config.clone();
        if let Err(e) = tasks::save(&t) {
            return self.error(&e.message);
        }
        let t2 = t.clone();
        match kit::wait(move || tasks::schedule(&t2, true).map(|_| systemd::check_calendar(&t2.schedule).unwrap_or_default())) {
            Ok(next) => crate::views::toast(&format!("Scheduled{}", if next.is_empty() { String::new() } else { format!(": next run {next}") })),
            Err(e) => self.error(&e.message),
        }
        self.render();
    }

    fn unschedule(&self, id: &str) {
        let Some(task) = tasks::get(id) else { return };
        match kit::wait(move || tasks::schedule(&task, false)) {
            Ok(()) => crate::views::toast("The timer is off"),
            Err(e) => self.error(&e.message),
        }
        self.render();
    }

    fn delete(&self, id: &str) {
        let Some(task) = tasks::get(id) else { return };
        if !kit::confirm_action("Delete task", &format!("Delete the task \"{}\" and its schedule? The backups it made stay.", task.name), "Delete", true) {
            return;
        }
        let id = id.to_string();
        if let Err(e) = kit::wait(move || tasks::delete(&id)) {
            return self.error(&e.message);
        }
        self.render();
    }
}

impl Tab for TasksTab {
    fn id(&self) -> String {
        self.id.clone()
    }
    fn kind(&self) -> &'static str {
        "tasks"
    }
    fn conn_id(&self) -> Option<String> {
        None
    }
    fn title(&self) -> String {
        "Saved tasks".into()
    }
    fn root(&self) -> Rid {
        self.root
    }
    fn show(&self) {
        self.render();
    }
    fn close(&self) -> bool {
        TASK_TABS.with(|m| m.borrow_mut().remove(&self.id));
        true
    }
    fn on_state(&self) {
        self.render();
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

// ---------- self-test ----------

/// Headless self-test (sqlui::selftest): the backup tab with its options, a backup of the throwaway SQLite
/// database into /tmp and its restore preview, the table chooser, the task editor and the tasks view. No timers,
/// no network, nothing saved.
pub fn selftest(conn: &str) {
    open(conn, None);
    let Some(t) = menu::find_tab(|t| t.kind() == "backup" && t.conn_id().as_deref() == Some(conn) && t.as_any().downcast_ref::<BackupTab>().is_some()) else {
        return eprintln!("sql selftest: no backup tab");
    };
    let Some(b) = t.as_any().downcast_ref::<BackupTab>() else { return };
    if !b.built.get() {
        b.refresh();
    }
    // every option once
    for (combo, n) in [("sqlbk.engine", 1), ("sqlbk.layout", 3), ("sqlbk.dest", 3), ("sqlbk.target", 3), ("sqlbk.src", 2), ("sqlbk.action", 2)] {
        for i in 0..n {
            kit::set_combo(b.root, combo, i);
            b.sync();
        }
    }
    kit::set_checked(b.root, "sqlbk.encrypt", true);
    kit::set_checked(b.root, "sqlbk.keep", true);
    b.sync();
    kit::set_checked(b.root, "sqlbk.encrypt", false);
    kit::set_checked(b.root, "sqlbk.keep", false);
    kit::set_combo(b.root, "sqlbk.dest", 0);
    kit::set_combo(b.root, "sqlbk.target", 0);
    kit::set_combo(b.root, "sqlbk.src", 0);
    kit::set_combo(b.root, "sqlbk.action", 0);
    let dir = "/tmp/nx-sql-selftest-backup";
    let _ = crate::os::fs::create_dir_all(dir);
    kit::set_text_of(b.root, "sqlbk.dir", dir);
    b.sync();
    // a real backup of the throwaway database, and its preview
    match b.backup_opts() {
        Ok(opts) => {
            let c = conn.to_string();
            let made = kit::wait(move || {
                let job = dump::register_job(&c, "backup", "", "selftest", None);
                let r = dump::run_backup(&c, &opts, &job);
                dump::finish_job(&job, &r);
                r
            });
            match made {
                Ok(out) => {
                    let path = out.first().cloned().unwrap_or_default();
                    let src = Source { kind: "local".into(), path: path.clone(), ..Default::default() };
                    match kit::wait(move || dump::preview(&src, "")) {
                        Ok((pv, sum, layers)) => {
                            kit::set_combo(b.root, "sqlbk.action", 1);
                            kit::set_text_of(b.root, "sqlbk.rfile", &path);
                            b.show_preview(&pv, sum, &layers);
                            if let Err(e) = b.restore_req() {
                                eprintln!("sql selftest: restore form: {e}");
                            }
                            if sum != Some(true) || !pv.complete {
                                eprintln!("sql selftest: the backup preview is not complete");
                            }
                        }
                        Err(e) => eprintln!("sql selftest: preview failed: {}", e.message),
                    }
                }
                Err(e) => eprintln!("sql selftest: backup failed: {}", e.message),
            }
        }
        Err(e) => eprintln!("sql selftest: backup options: {e}"),
    }
    let _ = crate::os::fs::remove_dir_all(dir);
    b.render_jobs();
    let _ = pick_tables("Tables", &[("customers".into(), Some(2)), ("orders".into(), None)], &[]);
    let _ = pick_entry("Backups", &[("x-20260101-000000.sql.gz".into(), 10, false), ("y".into(), 0, true)]);
    let task = Task { kind: "backup".into(), name: "selftest".into(), conn_id: conn.into(), config: BackupOpts::default().to_json(), schedule: "*-*-* 02:00:00".into(), keep_last: Some(3), ..Default::default() };
    let _ = task_dialog(&task);
    let _ = task_dialog(&Task { schedule: "Mon..Fri *-*-* 22:00".into(), ..task.clone() });
    open_tasks();
    let _ = schedule_text("Sun *-*-* 03:00:00");
}
