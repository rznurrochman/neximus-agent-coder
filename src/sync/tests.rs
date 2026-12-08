//! The merge rules, the sealing, the secrets on the way in and out, the transports (a folder, a local bare Git
//! repository, a server through an in-memory RemoteFs) and whole runs between two machines (two data folders).
#[allow(unused_imports)]
use crate::os::NxPath;
use super::config::{Config, Conflicts, Groups, MissingPaths, State};
use super::engine::{self, Mode};
use super::items;
use super::merge::{decide, plan, resolve, Act, Choice};
use super::transport::{self, Transport};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[test]
fn an_emptied_bundle_deletes_nothing() {
    let m = |v: &[(&str, &str)]| -> BTreeMap<String, String> { v.iter().map(|(k, h)| (k.to_string(), h.to_string())).collect() };
    let (base, local) = (m(&[("c/servers/1", "a"), ("c/servers/2", "b")]), m(&[("c/servers/1", "a"), ("c/servers/2", "b")]));
    // the bundle lost everything (a drive that is not mounted, a wiped folder): this machine's items go back into it
    let empty: BTreeMap<String, Option<String>> = BTreeMap::new();
    assert!(plan(&base, &local, &empty).iter().all(|(_, a)| *a == Act::Push));
    // deleted on another machine: the bundle keeps a tombstone, and only that deletes here
    let mut tomb: BTreeMap<String, Option<String>> = BTreeMap::new();
    tomb.insert("c/servers/1".into(), None);
    tomb.insert("c/servers/2".into(), Some("b".into()));
    let p = plan(&base, &local, &tomb);
    assert_eq!(p, vec![("c/servers/1".to_string(), Act::DeleteLocal), ("c/servers/2".to_string(), Act::Same)]);
}

#[test]
fn three_way_decisions() {
    let (a, b) = (Some("a"), Some("b"));
    assert_eq!(decide(None, None, None), Act::Same);
    assert_eq!(decide(a, a, a), Act::Same);
    assert_eq!(decide(None, a, None), Act::Push); // made here
    assert_eq!(decide(None, None, a), Act::Pull); // made there
    assert_eq!(decide(a, b, a), Act::Push); // changed here
    assert_eq!(decide(a, a, b), Act::Pull); // changed there
    assert_eq!(decide(a, None, a), Act::DeleteRemote); // deleted here
    assert_eq!(decide(a, a, None), Act::DeleteLocal); // deleted there
    assert_eq!(decide(a, b, Some("c")), Act::Conflict); // changed on both
    assert_eq!(decide(None, a, b), Act::Conflict); // made on both, differently
    assert_eq!(decide(None, a, a), Act::Same); // made on both, the same
    assert_eq!(decide(a, None, b), Act::Conflict); // deleted here, changed there
    assert_eq!(decide(a, b, None), Act::Conflict); // changed here, deleted there
    assert_eq!(decide(a, None, None), Act::Same); // deleted on both
}

#[test]
fn choices_settle_conflicts() {
    assert_eq!(resolve(Some("a"), Some("b"), Choice::Local), Act::Push);
    assert_eq!(resolve(None, Some("b"), Choice::Local), Act::DeleteRemote);
    assert_eq!(resolve(Some("a"), Some("b"), Choice::Remote), Act::Pull);
    assert_eq!(resolve(Some("a"), None, Choice::Remote), Act::DeleteLocal);
    assert_eq!(resolve(Some("a"), Some("b"), Choice::Both), Act::Conflict); // the engine keeps both
    assert_eq!(resolve(Some("a"), None, Choice::Both), Act::Push);
    assert_eq!(resolve(None, Some("b"), Choice::Both), Act::Pull);
    let m = |v: &[(&str, &str)]| v.iter().map(|(k, h)| (k.to_string(), h.to_string())).collect::<BTreeMap<_, _>>();
    let base = m(&[("x", "1"), ("y", "1")]);
    let local = m(&[("x", "2"), ("z", "1")]);
    let remote: BTreeMap<String, Option<String>> = [("x".to_string(), Some("1".to_string())), ("y".to_string(), None)].into_iter().collect();
    let p = plan(&base, &local, &remote);
    assert_eq!(p, vec![("x".into(), Act::Push), ("y".into(), Act::Same), ("z".into(), Act::Push)]);
}

#[test]
fn canonical_json_ignores_key_order() {
    let a: Value = serde_json::from_str(r#"{"b":1,"a":{"d":[1,{"y":2,"x":1}],"c":"é"}}"#).unwrap();
    let b: Value = serde_json::from_str(r#"{"a":{"c":"é","d":[1,{"x":1,"y":2}]},"b":1}"#).unwrap();
    assert_eq!(items::canonical(&a), items::canonical(&b));
    assert_eq!(items::hash(&a), items::hash(&b));
    assert_eq!(items::canonical(&a), r#"{"a":{"c":"é","d":[1,{"x":1,"y":2}]},"b":1}"#);
    assert_ne!(items::file_of("c/agents/1"), items::file_of("c/agents/2"));
    assert!(items::file_of("s/x").starts_with("items/") && items::file_of("s/x").ends_with(".nxs"));
}

#[test]
fn sealing_round_trip() {
    let salt = crate::views::settings::local::crypto::random(16);
    let key = crate::views::settings::local::crypto::backup_key("correct horse battery", &salt);
    let sealed = engine::seal_bytes(&key, "{\"k\":\"s/x\",\"v\":1}").unwrap();
    assert!(!String::from_utf8_lossy(&sealed).contains("s/x"));
    assert_eq!(engine::unseal_bytes(&key, &sealed).unwrap(), "{\"k\":\"s/x\",\"v\":1}");
    let other = crate::views::settings::local::crypto::backup_key("wrong passphrase!", &salt);
    assert!(engine::unseal_bytes(&other, &sealed).unwrap_err().contains("passphrase"));
}

#[test]
fn groups_of_keys() {
    use super::config::Group;
    assert_eq!(items::group_of("s/terminalTheme"), Some(Group::Core));
    assert_eq!(items::group_of("s/github"), Some(Group::Conn));
    assert_eq!(items::group_of("s/syncConfig"), None);
    assert_eq!(items::group_of("s/nativeLayout"), None);
    assert_eq!(items::group_of("c/agents/1"), Some(Group::Core));
    assert_eq!(items::group_of("c/servers/1"), Some(Group::Conn));
    assert_eq!(items::group_of("c/access_tunnels/1"), Some(Group::Conn));
    assert_eq!(items::group_of("c/notes/1"), Some(Group::Notes));
    assert_eq!(items::group_of("c/accounts/1"), Some(Group::Accounts));
    assert_eq!(items::group_of("c/vms/1"), None);
    assert_eq!(items::group_of("c/taskRuns/1"), None);
    assert_eq!(items::group_of("f/notes/a.md"), Some(Group::Notes));
    assert_eq!(items::group_of("f/plugins/x.sh"), Some(Group::Core));
    assert_eq!(items::group_of("f/account-use.json"), Some(Group::Accounts));
    assert_eq!(items::group_of("f/monitor.db"), None);
    assert_eq!(items::group_of("p/claude/x/.credentials.json"), Some(Group::Accounts));
    assert_eq!(items::group_of("h/runs/abc"), Some(Group::Notes));
}

// ---------- transports ----------

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("nx-sync-{name}-{}-{}", std::process::id(), crate::term::session::now_ms()));
    let _ = crate::os::fs::remove_dir_all(&d);
    crate::os::fs::create_dir_all(&d).unwrap();
    d
}

fn exercise(t: &mut dyn Transport) {
    t.begin().unwrap();
    assert_eq!(t.read("manifest.nxs").unwrap(), None);
    t.write("items/ab.nxs", b"one").unwrap();
    t.write("manifest.nxs", b"m").unwrap();
    assert_eq!(t.read("items/ab.nxs").unwrap().as_deref(), Some(&b"one"[..]));
    t.write("items/ab.nxs", b"two").unwrap();
    assert_eq!(t.read("items/ab.nxs").unwrap().as_deref(), Some(&b"two"[..]));
    t.remove("items/ab.nxs").unwrap();
    t.remove("items/ab.nxs").unwrap();
    assert_eq!(t.read("items/ab.nxs").unwrap(), None);
    assert!(t.write("../escape", b"x").is_err());
    assert!(t.read("/etc/passwd").is_err());
    t.finish("test").unwrap();
}

#[test]
fn folder_transport() {
    let d = temp("folder");
    let mut f = transport::Folder::new(&d).unwrap();
    exercise(&mut f);
    assert!(d.join("manifest.nxs").nx_exists());
    // nothing half-written stays behind
    assert!(crate::os::fs::read_dir(d.join("items")).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().ends_with(".part")));
    let _ = crate::os::fs::remove_dir_all(d);
}

type Files = std::sync::Arc<std::sync::Mutex<BTreeMap<String, Vec<u8>>>>;
type Dirs = std::sync::Arc<std::sync::Mutex<std::collections::BTreeSet<String>>>;

/// An in-memory server (the RemoteFs of SFTP / FTP).
struct MemFs {
    files: Files,
    dirs: Dirs,
}

impl crate::remote::fs::RemoteFs for MemFs {
    fn home(&mut self) -> Result<String, String> {
        Ok("/home/u".into())
    }
    fn list(&mut self, _dir: &str) -> Result<Vec<crate::remote::fs::Entry>, String> {
        Ok(vec![])
    }
    fn stat(&mut self, path: &str) -> Option<(bool, Option<u64>)> {
        if path == "/" || self.dirs.lock().unwrap().contains(path) {
            return Some((true, None));
        }
        self.files.lock().unwrap().get(path).map(|b| (false, Some(b.len() as u64)))
    }
    fn mkdir(&mut self, path: &str) -> Result<(), String> {
        let parent = path.rsplit_once('/').map(|p| p.0).unwrap_or("");
        if !parent.is_empty() && !self.dirs.lock().unwrap().contains(parent) {
            return Err("No such file or folder.".into());
        }
        self.dirs.lock().unwrap().insert(path.to_string());
        Ok(())
    }
    fn rename(&mut self, from: &str, to: &str) -> Result<(), String> {
        let mut f = self.files.lock().unwrap();
        if f.contains_key(to) {
            return Err("The server refused (failure).".into()); // like many SFTP servers
        }
        let b = f.remove(from).ok_or("No such file or folder.")?;
        f.insert(to.to_string(), b);
        Ok(())
    }
    fn chmod(&mut self, _path: &str, _mode: u32) -> Result<(), String> {
        Ok(())
    }
    fn remove_file(&mut self, path: &str) -> Result<(), String> {
        self.files.lock().unwrap().remove(path).map(|_| ()).ok_or_else(|| "No such file or folder.".into())
    }
    fn remove_dir(&mut self, path: &str) -> Result<(), String> {
        self.dirs.lock().unwrap().remove(path);
        Ok(())
    }
    fn download(&mut self, _r: &str, _l: &Path, _p: crate::remote::fs::Progress) -> Result<(), String> {
        Err("unused".into())
    }
    fn upload(&mut self, _l: &Path, _r: &str, _p: crate::remote::fs::Progress) -> Result<(), String> {
        Err("unused".into())
    }
    fn read(&mut self, path: &str, _limit: u64) -> Result<Vec<u8>, String> {
        self.files.lock().unwrap().get(path).cloned().ok_or_else(|| "No such file or folder.".into())
    }
    fn write(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
        let parent = path.rsplit_once('/').map(|p| p.0).unwrap_or("");
        if !self.dirs.lock().unwrap().contains(parent) {
            return Err("No such file or folder.".into());
        }
        self.files.lock().unwrap().insert(path.to_string(), data.to_vec());
        Ok(())
    }
}

#[test]
fn server_transport_over_remote_fs() {
    let files: Files = Default::default();
    let dirs: Dirs = std::sync::Arc::new(std::sync::Mutex::new(["/home".to_string(), "/home/u".to_string()].into_iter().collect()));
    let fs = MemFs { files: files.clone(), dirs: dirs.clone() };
    let mut s = transport::Server::new(Box::new(fs), "sync/neximus", None).unwrap();
    assert_eq!(s.dir, "/home/u/sync/neximus");
    exercise(&mut s);
    assert!(dirs.lock().unwrap().contains("/home/u/sync/neximus/items"));
    assert_eq!(files.lock().unwrap().get("/home/u/sync/neximus/manifest.nxs").map(|b| b.as_slice()), Some(&b"m"[..]));
    assert!(files.lock().unwrap().keys().all(|k| !k.ends_with(".part")));
    let fs = MemFs { files, dirs };
    let s = transport::Server::new(Box::new(fs), "/srv/x/", None).unwrap();
    assert_eq!(s.dir, "/srv/x");
}

fn have_git() -> bool {
    crate::os::process::Command::new("git").arg("--version").output().is_ok_and(|o| o.status.success())
}

#[test]
fn git_transport_with_a_bare_repository() {
    if !have_git() {
        return;
    }
    let d = temp("git");
    let bare = d.join("remote.git");
    crate::os::fs::create_dir_all(&bare).unwrap();
    transport::git(&bare, &["init", "-q", "--bare"], std::time::Duration::from_secs(20)).unwrap();
    let url = bare.to_string_lossy().to_string();
    let mut a = transport::Git::new(&url, "main", d.join("a")).unwrap();
    exercise(&mut a);
    // a second machine sees what the first pushed
    let mut b = transport::Git::new(&url, "main", d.join("b")).unwrap();
    b.begin().unwrap();
    assert_eq!(b.read("manifest.nxs").unwrap().as_deref(), Some(&b"m"[..]));
    // both change the manifest: the one that pushes second must start again
    a.begin().unwrap();
    a.write("manifest.nxs", b"from a").unwrap();
    b.write("manifest.nxs", b"from b").unwrap();
    a.finish("a").unwrap();
    assert_eq!(b.finish("b").unwrap_err(), transport::RETRY);
    b.begin().unwrap();
    assert_eq!(b.read("manifest.nxs").unwrap().as_deref(), Some(&b"from a"[..]));
    let _ = crate::os::fs::remove_dir_all(d);
}

// ---------- two machines ----------

struct Machine {
    data: PathBuf,
    key: PathBuf,
}

impl Machine {
    fn new(root: &Path, name: &str) -> Machine {
        let data = root.join(name);
        crate::os::fs::create_dir_all(&data).unwrap();
        Machine { data: data.clone(), key: root.join(format!("{name}.key")) }
    }
    /// Makes this machine the one the process works as.
    fn on(&self) {
        std::env::set_var("NEXIMUS_DATA", self.data.join("state.json"));
        std::env::set_var("NEXIMUS_KEY_FILE", &self.key);
        std::env::remove_var("NEXIMUS_ACCOUNTS_DIR");
    }
    fn db(&self) -> crate::os::db::Db {
        self.on();
        items::open_db().unwrap()
    }
    fn setup(&self, name: &str, place: &Path, groups: Groups) {
        self.on();
        let mut c = Config::load();
        c.transport = "folder".into();
        c.folder = place.to_string_lossy().into();
        c.machine_name = name.into();
        c.groups = groups;
        c.set_passphrase("the same passphrase").unwrap();
        c.save().unwrap();
    }
    fn put(&self, c: &str, id: &str, v: Value) {
        let db = self.db();
        db.execute("INSERT INTO items (collection, id, data) VALUES (?1, ?2, ?3) ON CONFLICT (collection, id) DO UPDATE SET data = excluded.data", rusqlite::params![c, id, v.to_string()]).unwrap();
    }
    fn get(&self, c: &str, id: &str) -> Option<Value> {
        let db = self.db();
        db.query_row("SELECT data FROM items WHERE collection = ?1 AND id = ?2", &[&c, &id], |r| r.get::<String>(0)).ok().map(|t| serde_json::from_str(&t).unwrap())
    }
    fn set(&self, k: &str, v: Value) {
        let db = self.db();
        db.execute("INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value", rusqlite::params![k, v.to_string()]).unwrap();
    }
    fn sync(&self, mode: Mode) -> engine::Outcome {
        self.sync_with(mode, &BTreeMap::new())
    }
    fn sync_with(&self, mode: Mode, choices: &BTreeMap<String, Choice>) -> engine::Outcome {
        self.on();
        match engine::run(mode, choices, None) {
            Ok(o) => o,
            Err(e) => panic!("sync failed: {e}"),
        }
    }
}

#[test]
fn two_machines_through_a_folder() {
    let _lock = crate::views::publish::kit::engine::DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = temp("machines");
    let place = root.join("Sync");
    let a = Machine::new(&root, "a");
    let b = Machine::new(&root, "b");
    a.setup("Laptop", &place, Groups::default());
    b.setup("Desktop", &place, Groups::default());

    // machine A: an agent, a server with a password, a setting, a note file, a machine-only setting, a flow run
    let project = root.join("projects/web");
    crate::os::fs::create_dir_all(&project).unwrap();
    a.put("agents", "ag1", json!({ "id": "ag1", "name": "Web", "folder": project.to_string_lossy(), "type": "claude" }));
    a.on();
    let enc = crate::secrets::protect("s3cret-pw").unwrap();
    a.put("servers", "sv1", json!({ "id": "sv1", "name": "VPS-alpha-7731", "host": "10.0.0.1", "passwordEnc": enc }));
    a.set("terminalTheme", json!("dracula"));
    a.set("nativeLayout", json!({ "w": 1440 }));
    a.set("syncWhatever", json!(1));
    crate::os::fs::create_dir_all(a.data.join("notes")).unwrap();
    crate::os::fs::write(a.data.join("notes/todo.md"), "# hello").unwrap();
    {
        let db = a.db();
        db.execute_batch("CREATE TABLE IF NOT EXISTS runs (id TEXT PRIMARY KEY, flow_id TEXT NOT NULL, started_at INTEGER NOT NULL, state TEXT NOT NULL DEFAULT '', data TEXT NOT NULL) WITHOUT ROWID;").unwrap();
        db.execute("INSERT INTO runs VALUES ('r1', 'f1', 5, 'ok', '{\"x\":1}')", &[]).unwrap();
    }
    let o = a.sync(Mode::Sync);
    assert!(o.created, "{}", o.summary());
    assert!(o.pushed >= 5, "{}", o.summary());
    assert!(o.conflicts.is_empty());
    assert!(place.join("neximus-sync.json").nx_exists() && place.join("manifest.nxs").nx_exists());
    // nothing in clear in the bundle
    for e in walkdir::WalkDir::new(&place).into_iter().flatten().filter(|e| e.file_type().is_file()) {
        let text = String::from_utf8_lossy(&crate::os::fs::read(e.path()).unwrap()).to_string();
        assert!(!text.contains("s3cret") && !text.contains("dracula") && !text.contains("VPS-alpha-7731") && !text.contains("# hello"), "{} is readable", e.path().display());
    }
    // a second run changes nothing
    let o = a.sync(Mode::Sync);
    assert_eq!((o.pushed, o.pulled), (0, 0), "{}", o.summary());

    // machine B (another key): a pull brings everything; the password opens with B's key
    let o = b.sync(Mode::Pull);
    assert!(o.pulled >= 4 && o.applied.history_rows == 1, "{}", o.summary());
    assert!(o.backup.as_deref().is_some_and(|p| Path::new(p).nx_exists()));
    let sv = b.get("servers", "sv1").unwrap();
    b.on();
    let pw = sv["passwordEnc"].as_str().unwrap();
    assert!(pw.starts_with("nx1:") && pw != enc);
    assert_eq!(crate::secrets::unprotect(pw).unwrap(), "s3cret-pw");
    assert_eq!(crate::os::fs::read_to_string(b.data.join("notes/todo.md")).unwrap(), "# hello");
    let db = b.db();
    let s = items::settings_map(&db);
    assert_eq!(s.get("terminalTheme"), Some(&json!("dracula")));
    assert!(s.get("nativeLayout").is_none() && s.get("syncWhatever").is_none());
    let runs: i64 = db.query_row("SELECT count(*) FROM runs", &[], |r| r.get(0)).unwrap();
    assert_eq!(runs, 1);
    drop(db);
    assert_eq!(b.get("agents", "ag1").unwrap()["folder"], json!(project.to_string_lossy()));
    // pull only did not push B's own items; a sync now is quiet apart from B's history
    let o = b.sync(Mode::Sync);
    assert_eq!(o.pulled, 0, "{}", o.summary());
    assert!(o.conflicts.is_empty(), "{:?}", o.conflicts);

    // B changes the theme, A changes the server: both arrive, no conflict
    b.set("terminalTheme", json!("nord"));
    let mut sv = a.get("servers", "sv1").unwrap();
    sv["host"] = json!("10.0.0.2");
    a.put("servers", "sv1", sv);
    let o = b.sync(Mode::Sync);
    assert_eq!(o.pushed, 1, "{}", o.summary());
    let o = a.sync(Mode::Sync);
    assert_eq!((o.pulled, o.pushed), (1, 1), "{}", o.summary());
    let o = b.sync(Mode::Sync);
    assert_eq!(o.pulled, 1, "{}", o.summary());
    assert_eq!(b.get("servers", "sv1").unwrap()["host"], json!("10.0.0.2"));
    a.on();
    assert_eq!(items::settings_map(&a.db()).get("terminalTheme"), Some(&json!("nord")));

    // both change the agent: a conflict on the second machine, settled with "keep both"
    let mut ag = a.get("agents", "ag1").unwrap();
    ag["name"] = json!("Web (A)");
    a.put("agents", "ag1", ag);
    let mut ag = b.get("agents", "ag1").unwrap();
    ag["name"] = json!("Web (B)");
    b.put("agents", "ag1", ag);
    a.sync(Mode::Sync);
    let o = b.sync(Mode::Sync);
    assert_eq!(o.conflicts.len(), 1, "{}", o.summary());
    let c = &o.conflicts[0];
    assert_eq!(c.key, "c/agents/ag1");
    assert!(c.both && c.by == "Laptop" && c.remote.contains("Web (A)") && c.local.contains("Web (B)") && !c.local.contains("folder"), "{c:?}");
    b.on();
    assert_eq!(Conflicts::load().items.len(), 1);
    let choices: BTreeMap<String, Choice> = [("c/agents/ag1".to_string(), Choice::Both)].into_iter().collect();
    let o = b.sync_with(Mode::Sync, &choices);
    assert!(o.conflicts.is_empty(), "{}", o.summary());
    b.on();
    assert!(Conflicts::load().items.is_empty());
    let db = b.db();
    let names: Vec<String> = db
        .prepare("SELECT data FROM items WHERE collection = 'agents'")
        .unwrap()
        .query_map(&[], |r| r.get::<String>(0))
        .unwrap()
        .flatten()
        .map(|t| serde_json::from_str::<Value>(&t).unwrap()["name"].as_str().unwrap().to_string())
        .collect();
    drop(db);
    assert!(names.contains(&"Web (B)".to_string()) && names.contains(&"Web (A) (from Laptop)".to_string()), "{names:?}");
    // A gets B's version and the copy
    let o = a.sync(Mode::Sync);
    assert_eq!(o.pulled, 2, "{}", o.summary());
    assert_eq!(a.get("agents", "ag1").unwrap()["name"], json!("Web (B)"));

    // a deletion travels
    {
        let db = a.db();
        db.execute("DELETE FROM items WHERE collection = 'servers' AND id = 'sv1'", &[]).unwrap();
    }
    let o = a.sync(Mode::Sync);
    assert_eq!(o.deleted_there, 1, "{}", o.summary());
    let o = b.sync(Mode::Sync);
    assert_eq!(o.deleted_here, 1, "{}", o.summary());
    assert!(b.get("servers", "sv1").is_none());

    // a conflict settled with "take the other's"
    a.set("promptStyle", json!("ohmyposh"));
    b.set("promptStyle", json!("profile"));
    a.sync(Mode::Sync);
    let o = b.sync(Mode::Sync);
    assert_eq!(o.conflicts.len(), 1);
    let choices: BTreeMap<String, Choice> = [("s/promptStyle".to_string(), Choice::Remote)].into_iter().collect();
    b.sync_with(Mode::Sync, &choices);
    b.on();
    assert_eq!(items::settings_map(&b.db()).get("promptStyle"), Some(&json!("ohmyposh")));
    let o = a.sync(Mode::Sync);
    assert!(o.conflicts.is_empty() && o.pulled == 0, "{}", o.summary());

    // the history of both machines adds up
    {
        let db = b.db();
        db.execute("INSERT INTO runs VALUES ('r2', 'f1', 9, 'ok', '{}')", &[]).unwrap();
    }
    b.sync(Mode::Sync);
    let o = a.sync(Mode::Sync);
    assert!(o.applied.history_rows >= 1, "{}", o.summary());
    let n: i64 = a.db().query_row("SELECT count(*) FROM runs", &[], |r| r.get(0)).unwrap();
    assert_eq!(n, 2);

    // a project folder that is somewhere else on B: mapped, the agent works there, the bundle keeps A's path
    let ag2 = root.join("only-on-a/api");
    a.put("agents", "ag2", json!({ "id": "ag2", "name": "API", "folder": ag2.to_string_lossy(), "type": "codex" }));
    a.sync(Mode::Sync);
    let o = b.sync(Mode::Sync);
    assert_eq!(o.missing_paths.len(), 1);
    b.on();
    assert_eq!(MissingPaths::load().items[0].agent_id, "ag2");
    let here = root.join("b-projects/api");
    crate::os::fs::create_dir_all(&here).unwrap();
    b.on();
    let mut cfg = Config::load();
    cfg.path_map.insert(ag2.to_string_lossy().into(), here.to_string_lossy().into());
    cfg.save().unwrap();
    let mut v = b.get("agents", "ag2").unwrap();
    v["folder"] = json!(here.to_string_lossy());
    b.put("agents", "ag2", v);
    let o = b.sync(Mode::Sync);
    assert_eq!((o.pushed, o.conflicts.len()), (0, 0), "the mapped folder is no change: {}", o.summary());
    let o = a.sync(Mode::Sync);
    assert_eq!(o.pulled, 0);
    assert_eq!(a.get("agents", "ag2").unwrap()["folder"], json!(ag2.to_string_lossy()));

    // a group switched off on B: A's new server does not come in
    b.on();
    let mut cfg = Config::load();
    cfg.groups.conn = false;
    cfg.save().unwrap();
    a.put("servers", "sv2", json!({ "id": "sv2", "name": "Other" }));
    a.sync(Mode::Sync);
    b.sync(Mode::Sync);
    assert!(b.get("servers", "sv2").is_none());

    // the wrong passphrase is refused
    b.on();
    let mut cfg = Config::load();
    cfg.set_passphrase("another passphrase").unwrap();
    cfg.save().unwrap();
    b.on();
    let e = engine::run(Mode::Sync, &BTreeMap::new(), None).unwrap_err();
    assert!(e.to_string().contains("Wrong passphrase"), "{e}");
    b.on();
    assert!(!State::load().last_ok);

    std::env::remove_var("NEXIMUS_DATA");
    std::env::remove_var("NEXIMUS_KEY_FILE");
    let _ = crate::os::fs::remove_dir_all(root);
}

#[test]
fn iso_times_parse() {
    assert_eq!(super::ui::parse_iso("1970-01-01T00:00:01.500Z"), Some(1500));
    let ms = crate::term::session::now_ms();
    assert_eq!(super::ui::parse_iso(&crate::agents::iso(ms)), Some(ms));
    assert_eq!(super::ui::parse_iso("bad"), None);
}
