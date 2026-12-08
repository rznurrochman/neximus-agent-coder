//! Sorting of the lists of saved things (servers, connections, notes, snippets, jobs…), shared by every menu.
//!
//! A list has a key (`"ssh.servers"`) and the sort orders that make sense for it (`&[Mode]`). The menu draws
//! `dropdown(key, modes)` near its search (a small "Sort: Name A–Z ▾"), registers how to draw the list again with
//! `on_change(key, f)`, and sorts what it draws with `apply(&mut items, mode(key, modes), &keys)` (or
//! `sort_records` for plain JSON records). The choice is saved per list (setting `sort.<key>`) and survives restarts;
//! the default is Name A–Z.
//!
//! Lists that can be dragged into place have a `Manual` order: dragging calls `dragged(key)` (the list switches to
//! Manual), and choosing another order keeps the dragged order saved for later.
//!
//! "Last used" reads the record's own stamp (`lastUsed`, `connectedAt`, `openedAt`…); a record that has none gets
//! `lastUsed` written by `touch(collection, id)` when it is opened, connected or run.
use crate::app;
use crate::rt;
use crate::ui::{self, esc, find};
use raven::*;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::rc::Rc;

/// How a list is sorted.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Mode {
    /// by name, A to Z (natural: "server 2" before "server 10"; case does not matter); the default
    NameAsc,
    NameDesc,
    /// most recently used first; never used last
    LastUsed,
    /// most recently created first (insertion order when the records have no date)
    Newest,
    Oldest,
    /// by live state (running / connected first as the list's status text says), then by name
    Status,
    /// by type or group (protocol, engine, CLI…), then by name
    Kind,
    /// the order the items were dragged into
    Manual,
}

impl Mode {
    /// The word saved in the setting.
    pub fn key(self) -> &'static str {
        match self {
            Mode::NameAsc => "name",
            Mode::NameDesc => "name-desc",
            Mode::LastUsed => "last-used",
            Mode::Newest => "newest",
            Mode::Oldest => "oldest",
            Mode::Status => "status",
            Mode::Kind => "type",
            Mode::Manual => "manual",
        }
    }

    pub fn from_key(s: &str) -> Option<Mode> {
        ALL.iter().copied().find(|m| m.key() == s)
    }

    /// The text of the dropdown.
    pub fn label(self) -> &'static str {
        match self {
            Mode::NameAsc => "Name A–Z",
            Mode::NameDesc => "Name Z–A",
            Mode::LastUsed => "Last used",
            Mode::Newest => "Newest",
            Mode::Oldest => "Oldest",
            Mode::Status => "Status",
            Mode::Kind => "Type",
            Mode::Manual => "Manual",
        }
    }
}

pub const ALL: [Mode; 8] = [Mode::NameAsc, Mode::NameDesc, Mode::LastUsed, Mode::Newest, Mode::Oldest, Mode::Status, Mode::Kind, Mode::Manual];

/// Common sets of orders (for the menus that need nothing else).
#[allow(dead_code)]
pub const NAME: [Mode; 2] = [Mode::NameAsc, Mode::NameDesc];
#[allow(dead_code)]
pub const NAME_DATE: [Mode; 4] = [Mode::NameAsc, Mode::NameDesc, Mode::Newest, Mode::Oldest];
#[allow(dead_code)]
pub const NAME_USED_DATE: [Mode; 5] = [Mode::NameAsc, Mode::NameDesc, Mode::LastUsed, Mode::Newest, Mode::Oldest];

// ---------- comparing ----------

/// Compares two names as people read them: case-insensitive, runs of digits by their value ("server 2" before
/// "server 10"), then the exact text so that the order is total.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => break,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let mut n = String::new();
                while let Some(c) = x.peek().copied().filter(char::is_ascii_digit) {
                    n.push(c);
                    x.next();
                }
                let mut m = String::new();
                while let Some(d) = y.peek().copied().filter(char::is_ascii_digit) {
                    m.push(d);
                    y.next();
                }
                let (nt, mt) = (n.trim_start_matches('0'), m.trim_start_matches('0'));
                let o = nt.len().cmp(&mt.len()).then_with(|| nt.cmp(mt));
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(c), Some(d)) => {
                let (lc, ld) = (c.to_lowercase().collect::<String>(), d.to_lowercase().collect::<String>());
                let o = lc.cmp(&ld);
                if o != Ordering::Equal {
                    return o;
                }
                x.next();
                y.next();
            }
        }
    }
    // the same when read: the exact text decides (upper case first), so that the sort is stable between runs
    a.cmp(b)
}

/// A time from a record's field: milliseconds or seconds since 1970 (a number or a numeric text) or an ISO 8601
/// stamp; in milliseconds.
pub fn time_of(v: &Value) -> Option<f64> {
    let n = match v {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) if s.trim().is_empty() => return None,
        Value::String(s) => match s.trim().parse::<f64>() {
            Ok(n) => n,
            Err(_) => return crate::views::settings::local::time::parse_iso(s).map(|t| t as f64),
        },
        _ => return None,
    };
    if !n.is_finite() || n <= 0.0 {
        return None;
    }
    // seconds (before the year 5138 in seconds is less than 1e11; any date after 1973 in ms is more)
    Some(if n < 1e11 { n * 1000.0 } else { n })
}

/// The first of `fields` of a record that holds a time.
pub fn time_field(rec: &Value, fields: &[&str]) -> Option<f64> {
    fields.iter().find_map(|f| rec.get(*f).and_then(time_of))
}

/// The fields "Last used" reads when the list does not say.
pub const USED_FIELDS: &[&str] = &["lastUsed", "lastUsedAt", "usedAt", "lastConnected", "lastConnectedAt", "connectedAt", "lastOpened", "openedAt", "lastRun", "lastRunAt"];
/// The fields "Newest" / "Oldest" read when the list does not say.
pub const CREATED_FIELDS: &[&str] = &["createdAt", "created", "created_at", "addedAt", "added"];

type Text<'a, T> = Box<dyn Fn(&T) -> String + 'a>;
type Time<'a, T> = Box<dyn Fn(&T) -> Option<f64> + 'a>;

/// What the orders read from an item.
pub struct Keys<'a, T> {
    name: Text<'a, T>,
    used: Option<Time<'a, T>>,
    created: Option<Time<'a, T>>,
    status: Option<Text<'a, T>>,
    kind: Option<Text<'a, T>>,
    /// (setting holding the dragged order as a list of ids, id of an item)
    manual: Option<(String, Text<'a, T>)>,
}

impl<'a, T> Keys<'a, T> {
    pub fn new(name: impl Fn(&T) -> String + 'a) -> Self {
        Keys { name: Box::new(name), used: None, created: None, status: None, kind: None, manual: None }
    }
    pub fn used(mut self, f: impl Fn(&T) -> Option<f64> + 'a) -> Self {
        self.used = Some(Box::new(f));
        self
    }
    pub fn created(mut self, f: impl Fn(&T) -> Option<f64> + 'a) -> Self {
        self.created = Some(Box::new(f));
        self
    }
    /// The state text of an item; items sort by it (natural order), so give it a rank prefix when the order matters
    /// ("0 running", "1 stopped").
    pub fn status(mut self, f: impl Fn(&T) -> String + 'a) -> Self {
        self.status = Some(Box::new(f));
        self
    }
    pub fn kind(mut self, f: impl Fn(&T) -> String + 'a) -> Self {
        self.kind = Some(Box::new(f));
        self
    }
    /// The dragged order is the setting `key` (a JSON array of ids, as src/remote/lively.rs saves it).
    pub fn manual(mut self, key: &str, id: impl Fn(&T) -> String + 'a) -> Self {
        self.manual = Some((key.to_string(), Box::new(id)));
        self
    }
}

impl<'a> Keys<'a, Value> {
    /// Keys of JSON records: the name in `name_field` (then "name", "title", "id"), the usual time fields.
    pub fn json(name_field: &'a str) -> Self {
        Keys::new(move |r: &Value| record_name(r, name_field))
            .used(|r: &Value| time_field(r, USED_FIELDS))
            .created(|r: &Value| time_field(r, CREATED_FIELDS))
    }
}

/// The name of a record: `field`, else "name", "title", "id".
pub fn record_name(r: &Value, field: &str) -> String {
    [field, "name", "title", "id"].iter().find_map(|f| r.get(*f).and_then(|x| x.as_str()).filter(|s| !s.trim().is_empty())).unwrap_or("").trim().to_string()
}

fn by_time(a: Option<f64>, b: Option<f64>) -> Ordering {
    // the most recent first, those without a time last
    match (a, b) {
        (Some(x), Some(y)) => y.partial_cmp(&x).unwrap_or(Ordering::Equal),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

/// Sorts `items` (in the order they were saved) by `mode`. An order the keys cannot give leaves the items as they
/// are (Manual without a saved order, Status without a status…).
pub fn apply<T>(items: &mut Vec<T>, mode: Mode, keys: &Keys<T>) {
    let mut v: Vec<(usize, T)> = std::mem::take(items).into_iter().enumerate().collect();
    let name = |t: &T| (keys.name)(t);
    let by_name = |a: &(usize, T), b: &(usize, T)| natural_cmp(&name(&a.1), &name(&b.1)).then(a.0.cmp(&b.0));
    match mode {
        Mode::NameAsc => v.sort_by(by_name),
        Mode::NameDesc => v.sort_by(|a, b| by_name(b, a)),
        Mode::LastUsed => match &keys.used {
            Some(f) => v.sort_by(|a, b| by_time(f(&a.1), f(&b.1)).then_with(|| by_name(a, b))),
            None => v.sort_by(by_name),
        },
        Mode::Newest | Mode::Oldest => {
            // without a date: the insertion order (the later saved, the newer)
            let key = |x: &(usize, T)| keys.created.as_ref().and_then(|f| f(&x.1));
            v.sort_by(|a, b| by_time(key(a), key(b)).then(b.0.cmp(&a.0)));
            if mode == Mode::Oldest {
                v.reverse();
            }
        }
        Mode::Status | Mode::Kind => {
            let f = if mode == Mode::Status { &keys.status } else { &keys.kind };
            match f {
                Some(f) => v.sort_by(|a, b| natural_cmp(&f(&a.1), &f(&b.1)).then_with(|| by_name(a, b))),
                None => v.sort_by(by_name),
            }
        }
        Mode::Manual => {
            if let Some((key, id)) = &keys.manual {
                let order = saved_order(key);
                if !order.is_empty() {
                    let pos = |x: &T| order.iter().position(|o| *o == id(x)).unwrap_or(usize::MAX);
                    v.sort_by(|a, b| pos(&a.1).cmp(&pos(&b.1)).then(a.0.cmp(&b.0)));
                }
            }
        }
    }
    *items = v.into_iter().map(|(_, t)| t).collect();
}

/// Sorts JSON records by `mode`, the name in `name_field`, the usual time fields, and `status` / `kind` fields when
/// given (`""`: none).
pub fn sort_records(items: &mut Vec<Value>, mode: Mode, name_field: &str, status_field: &str, kind_field: &str) {
    let mut keys = Keys::json(name_field);
    if !status_field.is_empty() {
        keys = keys.status(move |r: &Value| record_name(r, status_field));
    }
    if !kind_field.is_empty() {
        keys = keys.kind(move |r: &Value| r.get(kind_field).map(|k| k.as_str().map(String::from).unwrap_or_else(|| k.to_string())).unwrap_or_default());
    }
    apply(items, mode, &keys);
}

fn saved_order(key: &str) -> Vec<String> {
    app::with(|a| a.store.setting(key)).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}

// ---------- the choice of each list ----------

fn setting_key(list: &str) -> String {
    format!("sort.{list}")
}

/// The order chosen for `list` among `allowed`. When nothing was chosen (or the saved choice is not one of
/// `allowed`) it is the first of `allowed`: put `Mode::NameAsc` first (the default of the app), or the order that
/// must stay the default of that list (the evaluation order of firewall rules).
pub fn mode(list: &str, allowed: &[Mode]) -> Mode {
    let saved = app::with(|a| a.store.setting(&setting_key(list)));
    pick(saved.as_ref().and_then(|v| v.as_str()), allowed)
}

fn pick(saved: Option<&str>, allowed: &[Mode]) -> Mode {
    saved.and_then(Mode::from_key).filter(|m| allowed.contains(m)).unwrap_or_else(|| allowed.first().copied().unwrap_or(Mode::NameAsc))
}

/// Saves the order of `list`, shows it in its dropdown, and draws the list again.
pub fn set_mode(list: &str, m: Mode) {
    app::with(|a| a.store.set_setting(&setting_key(list), &json!(m.key())));
    let info = LISTS.with(|l| l.borrow().get(list).map(|e| (e.modes.clone(), e.redraw.clone())));
    if let Some((modes, _)) = &info {
        if let Some(i) = modes.iter().position(|x| *x == m) {
            let combo = find(app::window(), &combo_name(list));
            if combo != R_INVALID_ID && unsafe { Rwidget_is_valid(combo) } != 0 && unsafe { Rcombo_box_get_selected(combo) } != i as i32 {
                unsafe { Rcombo_box_set_selected(combo, i as i32) };
            }
        }
    }
    if let Some((_, Some(f))) = info {
        f();
    }
}

/// A list was dragged into a new order: it is sorted by hand from now on (the dropdown shows Manual). Does not draw
/// the list again (the drop does).
pub fn dragged(list: &str) {
    app::with(|a| a.store.set_setting(&setting_key(list), &json!(Mode::Manual.key())));
    let modes = LISTS.with(|l| l.borrow().get(list).map(|e| e.modes.clone()));
    if let Some(i) = modes.and_then(|m| m.iter().position(|x| *x == Mode::Manual)) {
        let combo = find(app::window(), &combo_name(list));
        if combo != R_INVALID_ID && unsafe { Rwidget_is_valid(combo) } != 0 {
            unsafe { Rcombo_box_set_selected(combo, i as i32) };
        }
    }
}

struct Entry {
    modes: Vec<Mode>,
    redraw: Option<Rc<dyn Fn()>>,
}

thread_local! {
    static LISTS: RefCell<HashMap<String, Entry>> = RefCell::new(HashMap::new());
    static WIRED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn register(list: &str, modes: &[Mode]) {
    LISTS.with(|l| {
        let mut l = l.borrow_mut();
        let e = l.entry(list.to_string()).or_insert(Entry { modes: Vec::new(), redraw: None });
        e.modes = modes.to_vec();
    });
    if !WIRED.with(|w| w.replace(true)) {
        rt::on_arg("sort.pick", |list, sender| {
            let modes = LISTS.with(|l| l.borrow().get(list).map(|e| e.modes.clone())).unwrap_or_default();
            let i = unsafe { Rcombo_box_get_selected(sender) };
            let Some(m) = usize::try_from(i).ok().and_then(|i| modes.get(i).copied()) else { return };
            if m == mode(list, &modes) {
                return;
            }
            let list = list.to_string();
            // after the dropdown's own event: the redraw may replace the dropdown
            rt::later(0.0, move || set_mode(&list, m));
        });
    }
}

/// The name of the dropdown of `list`.
pub fn combo_name(list: &str) -> String {
    format!("sort.{list}")
}

/// The dropdown of `list` ("Sort" and a compact ComboBox of `allowed`), showing the order chosen now. Put it near
/// the list's search; it is small enough for a phone-size window.
pub fn dropdown(list: &str, allowed: &[Mode]) -> String {
    dropdown_with(list, allowed, &[])
}

/// The same with other words for some orders (e.g. `(Mode::Kind, "Protocol")`, `(Mode::LastUsed, "Last connected")`).
pub fn dropdown_with(list: &str, allowed: &[Mode], labels: &[(Mode, &str)]) -> String {
    register(list, allowed);
    let now = mode(list, allowed);
    let sel = allowed.iter().position(|m| *m == now).unwrap_or(0);
    let items: Vec<&str> = allowed.iter().map(|m| labels.iter().find(|(x, _)| x == m).map(|(_, l)| *l).unwrap_or(m.label())).collect();
    let tip = "Sort this list (remembered for this list)";
    format!(
        r#"<HBox Name="{n}.box" Spacing="4" Slot.VAlign="Center" Tooltip="{tip}"><Label Class="dim" Text="Sort:" Slot.VAlign="Center"/><ComboBox Name="{n}" Items="{items}" Selected="{sel}" MinWidth="104" MaxWidth="150" Tooltip="{tip}" OnChanged="sort.pick:{a}" Slot.VAlign="Center"/></HBox>"#,
        n = esc(&combo_name(list)),
        a = esc(list),
        items = esc(&items.join("|")),
    )
}

/// Draws the list again when its order changes (the closure of the menu that draws it). Call once when the menu is
/// built (again later replaces it).
pub fn on_change(list: &str, redraw: impl Fn() + 'static) {
    LISTS.with(|l| {
        let mut l = l.borrow_mut();
        let e = l.entry(list.to_string()).or_insert(Entry { modes: Vec::new(), redraw: None });
        e.redraw = Some(Rc::new(redraw));
    });
}

/// Adds the dropdown of `list` to `parent` (a container of the menu's XML), wires it, and returns it.
pub fn add_to(parent: Rid, list: &str, allowed: &[Mode], redraw: impl Fn() + 'static) -> Rid {
    add_to_with(parent, list, allowed, &[], redraw)
}

/// The same with other words for some orders (see `dropdown_with`).
pub fn add_to_with(parent: Rid, list: &str, allowed: &[Mode], labels: &[(Mode, &str)], redraw: impl Fn() + 'static) -> Rid {
    on_change(list, redraw);
    if parent == R_INVALID_ID {
        return R_INVALID_ID;
    }
    ui::add_xml(parent, &dropdown_with(list, allowed, labels))
}

// ---------- "Last used" ----------

pub fn now_ms() -> i64 {
    crate::views::settings::local::time::now_ms()
}

/// Stamps `lastUsed` (now, in ms) on the record `id` of `collection`: it was opened, connected or run.
pub fn touch(collection: &str, id: &str) {
    if id.is_empty() {
        return;
    }
    app::with(|a| {
        if let Some(mut doc) = a.store.items(collection).into_iter().find(|d| d.get("id").and_then(|x| x.as_str()) == Some(id)) {
            doc["lastUsed"] = json!(now_ms());
            a.store.put(collection, id, &doc);
        }
    });
}

/// For records that a typed struct writes back without the fields it does not know (so `lastUsed` in the record
/// would be lost): the last use of `id` in list `list` is kept in the setting `sort.used.<list>` ({id: ms}).
pub fn touch_setting(list: &str, id: &str) {
    if id.is_empty() {
        return;
    }
    let key = format!("sort.used.{list}");
    app::with(|a| {
        let mut map = a.store.setting(&key).filter(Value::is_object).unwrap_or_else(|| json!({}));
        map[id] = json!(now_ms());
        a.store.set_setting(&key, &map);
    });
}

/// The last uses saved by `touch_setting` for `list` (id → ms).
pub fn used_map(list: &str) -> HashMap<String, f64> {
    let v = app::with(|a| a.store.setting(&format!("sort.used.{list}")));
    v.and_then(|v| v.as_object().map(|m| m.iter().filter_map(|(k, x)| time_of(x).map(|t| (k.clone(), t))).collect())).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[Value]) -> Vec<String> {
        v.iter().map(|r| r["name"].as_str().unwrap_or("").to_string()).collect()
    }

    #[test]
    fn natural_order() {
        let mut v = vec!["server 10", "Server 2", "server 1", "alpha", "Beta", "server 02x", "a10b", "a9b", "", "Ünï"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, vec!["", "a9b", "a10b", "alpha", "Beta", "server 1", "Server 2", "server 02x", "server 10", "Ünï"]);
        assert_eq!(natural_cmp("abc", "ABC"), Ordering::Greater, "same words: still a total order");
        assert_eq!(natural_cmp("x", "x"), Ordering::Equal);
        assert_eq!(natural_cmp("file007", "file7"), Ordering::Less, "same value: the exact text decides");
        assert_eq!(natural_cmp("v99999999999999999999999", "v100000000000000000000000"), Ordering::Less, "long numbers do not overflow");
    }

    #[test]
    fn times() {
        assert_eq!(time_of(&json!(1_700_000_000)), Some(1_700_000_000_000.0), "seconds");
        assert_eq!(time_of(&json!(1_700_000_000_123i64)), Some(1_700_000_000_123.0), "milliseconds");
        assert_eq!(time_of(&json!("1700000000123")), Some(1_700_000_000_123.0));
        assert_eq!(time_of(&json!("1970-01-02T00:00:00Z")), Some(86_400_000.0));
        assert_eq!(time_of(&json!("")), None);
        assert_eq!(time_of(&json!(null)), None);
        assert_eq!(time_of(&json!(0)), None);
        assert_eq!(time_field(&json!({"a": "x", "openedAt": 5}), USED_FIELDS), Some(5000.0));
    }

    fn recs() -> Vec<Value> {
        vec![
            json!({"id": "1", "name": "server 10", "createdAt": "2024-01-03T00:00:00Z", "lastUsed": 300, "protocol": "sftp", "state": "1 stopped"}),
            json!({"id": "2", "name": "server 2", "createdAt": "2024-01-01T00:00:00Z", "protocol": "ssh", "state": "0 running"}),
            json!({"id": "3", "title": "Alpha", "createdAt": 1_704_200_000_000i64, "connectedAt": 500, "protocol": "ftp", "state": "1 stopped"}),
            json!({"id": "4", "name": "beta", "protocol": "ssh", "state": "0 running"}),
        ]
    }

    #[test]
    fn modes() {
        let mut v = recs();
        sort_records(&mut v, Mode::NameAsc, "name", "state", "protocol");
        assert_eq!(names(&v), vec!["", "beta", "server 2", "server 10"]);
        assert_eq!(v[0]["id"], "3", "a record without `name` sorts by its title");
        sort_records(&mut v, Mode::NameDesc, "name", "", "");
        assert_eq!(v.iter().map(|r| r["id"].as_str().unwrap()).collect::<Vec<_>>(), vec!["1", "2", "4", "3"]);
        let mut v = recs();
        sort_records(&mut v, Mode::LastUsed, "name", "", "");
        assert_eq!(v.iter().map(|r| r["id"].as_str().unwrap()).collect::<Vec<_>>(), vec!["3", "1", "4", "2"], "used first (newest first), then the rest by name");
        let mut v = recs();
        sort_records(&mut v, Mode::Newest, "name", "", "");
        assert_eq!(v.iter().map(|r| r["id"].as_str().unwrap()).collect::<Vec<_>>(), vec!["1", "3", "2", "4"], "dated first, undated last");
        sort_records(&mut v, Mode::Oldest, "name", "", "");
        assert_eq!(v.iter().map(|r| r["id"].as_str().unwrap()).collect::<Vec<_>>(), vec!["4", "2", "3", "1"]);
        let mut v = recs();
        sort_records(&mut v, Mode::Status, "name", "state", "");
        assert_eq!(v.iter().map(|r| r["id"].as_str().unwrap()).collect::<Vec<_>>(), vec!["4", "2", "3", "1"], "running first, by name within");
        let mut v = recs();
        sort_records(&mut v, Mode::Kind, "name", "", "protocol");
        assert_eq!(v.iter().map(|r| r["id"].as_str().unwrap()).collect::<Vec<_>>(), vec!["3", "1", "4", "2"]);
    }

    #[test]
    fn fallbacks() {
        // no dates at all: Newest is the reverse of the saved order, Oldest the saved order
        let mut v: Vec<Value> = (1..=4).map(|i| json!({"id": i.to_string(), "name": format!("n{i}")})).collect();
        sort_records(&mut v, Mode::Newest, "name", "", "");
        assert_eq!(names(&v), vec!["n4", "n3", "n2", "n1"]);
        sort_records(&mut v, Mode::NameAsc, "name", "", "");
        sort_records(&mut v, Mode::Oldest, "name", "", "");
        assert_eq!(names(&v), vec!["n1", "n2", "n3", "n4"], "insertion order is the order of the vector given");
        // nothing used: Last used falls back on the name; no status / kind: by name
        let mut v = vec![json!({"name": "b"}), json!({"name": "A"}), json!({"name": "c"})];
        sort_records(&mut v, Mode::LastUsed, "name", "", "");
        assert_eq!(names(&v), vec!["A", "b", "c"]);
        let mut v = vec![json!({"name": "b"}), json!({"name": "A"})];
        sort_records(&mut v, Mode::Status, "name", "", "");
        assert_eq!(names(&v), vec!["A", "b"]);
        // Manual without a saved order keeps the order given
        let mut v = vec![json!({"name": "b"}), json!({"name": "A"})];
        sort_records(&mut v, Mode::Manual, "name", "", "");
        assert_eq!(names(&v), vec!["b", "A"]);
        // generic items
        let mut v = vec![(3, "x 10"), (1, "x 9"), (2, "X 1")];
        apply(&mut v, Mode::NameAsc, &Keys::new(|t: &(i32, &str)| t.1.to_string()));
        assert_eq!(v.iter().map(|t| t.0).collect::<Vec<_>>(), vec![2, 1, 3]);
        apply(&mut v, Mode::Kind, &Keys::new(|t: &(i32, &str)| t.1.to_string()).kind(|t| (t.0 % 2).to_string()));
        assert_eq!(v.iter().map(|t| t.0).collect::<Vec<_>>(), vec![2, 1, 3]);
    }

    #[test]
    fn choice() {
        assert_eq!(pick(None, &NAME_DATE), Mode::NameAsc);
        assert_eq!(pick(Some("newest"), &NAME_DATE), Mode::Newest);
        assert_eq!(pick(Some("status"), &NAME_DATE), Mode::NameAsc, "an order the list does not offer");
        assert_eq!(pick(Some("bogus"), &[Mode::Manual, Mode::Newest]), Mode::Manual, "nothing valid saved: the first order");
        assert_eq!(pick(None, &[Mode::Manual, Mode::NameAsc]), Mode::Manual, "the first order is the default");
        assert_eq!(pick(None, &[]), Mode::NameAsc);
        for m in ALL {
            assert_eq!(Mode::from_key(m.key()), Some(m));
        }
    }
}
