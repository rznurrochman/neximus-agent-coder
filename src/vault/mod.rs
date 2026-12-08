//! The Vault menu: saved logins and other secrets (a login with its URL, username and password; a secure note; an
//! SSH key; a payment card; a bank account), with folders, tags, notes and fields of one's own.
//!
//! Kept in the "vault" collection. Every secret value (passwords, notes, hidden fields...) is encrypted for this
//! machine with crate::secrets ("nx1:"), like the other saved passwords: the Vault opens without a master password,
//! and the Sync carries it sealed with the sync passphrase (crate::sync::items turns "nx1:" values into the bundle's
//! sealed form and back), so neither the sync place nor the server can read it.
//!
//! Also here: the password history of an item, a password generator, CSV import/export (the browsers' format),
//! links to the saved SSH servers, SQL and Redis/MongoDB connections (their login follows the item), the
//! `{{vault:name.field}}` references used by the API client, Publish, the .env vault and commands, and (in access)
//! the `nx-vault` command through which an agent asks for a value, with the user's approval.
pub mod access;

use crate::store::Store;
use serde_json::{json, Value};

pub const COLLECTION: &str = "vault";
/// How many old values an item keeps (Riwayat password).
const HISTORY_KEEP: usize = 30;

/// A field of a kind of item.
pub struct FieldDef {
    pub key: &'static str,
    pub label: &'static str,
    /// encrypted, shown as dots until revealed
    pub secret: bool,
    pub multiline: bool,
}

pub struct Kind {
    pub key: &'static str,
    pub label: &'static str,
    pub fields: &'static [FieldDef],
}

const fn f(key: &'static str, label: &'static str, secret: bool, multiline: bool) -> FieldDef {
    FieldDef { key, label, secret, multiline }
}

/// The kinds of items and their fields (every item also has a name, a folder, tags, notes and fields of its own).
pub const KINDS: &[Kind] = &[
    Kind { key: "login", label: "Login", fields: &[f("url", "URL", false, false), f("username", "Username", false, false), f("password", "Password", true, false)] },
    Kind { key: "note", label: "Secure note", fields: &[] },
    Kind {
        key: "ssh",
        label: "SSH key",
        fields: &[f("host", "Host", false, false), f("username", "Username", false, false), f("privateKey", "Private key", true, true), f("publicKey", "Public key", false, true), f("passphrase", "Passphrase", true, false)],
    },
    Kind {
        key: "card",
        label: "Payment card",
        fields: &[f("holder", "Name on card", false, false), f("number", "Card number", true, false), f("expiry", "Expiry (MM/YY)", false, false), f("cvv", "Security code", true, false), f("pin", "PIN", true, false)],
    },
    Kind {
        key: "bank",
        label: "Bank account",
        fields: &[
            f("bank", "Bank", false, false),
            f("holder", "Account holder", false, false),
            f("account", "Account number", false, false),
            f("iban", "IBAN / SWIFT", false, false),
            f("url", "Internet banking URL", false, false),
            f("username", "Username", false, false),
            f("password", "Password", true, false),
            f("pin", "PIN", true, false),
        ],
    },
];

pub fn kind(key: &str) -> &'static Kind {
    KINDS.iter().find(|k| k.key == key).unwrap_or(&KINDS[0])
}

/// The kinds for the pages: [{key, label, fields: [{key, label, secret, multiline}]}].
pub fn kinds_json() -> Value {
    json!(KINDS
        .iter()
        .map(|k| json!({ "key": k.key, "label": k.label, "fields": k.fields.iter().map(|d| json!({ "key": d.key, "label": d.label, "secret": d.secret, "multiline": d.multiline })).collect::<Vec<_>>() }))
        .collect::<Vec<_>>())
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("")
}

fn now() -> String {
    crate::agents::chrono_now()
}

fn new_id() -> String {
    crate::views::settings::local::crypto::hex(&crate::views::settings::local::crypto::random(10))
}

fn seal(plain: &str) -> Result<String, String> {
    if plain.is_empty() {
        Ok(String::new())
    } else {
        crate::secrets::protect(plain)
    }
}

/// A secret value as text; one that cannot be read on this machine says so instead.
fn open(v: &str) -> Result<String, String> {
    if v.is_empty() {
        Ok(String::new())
    } else if v.starts_with("nx1:") {
        crate::secrets::unprotect(v).map_err(|_| "This value cannot be decrypted on this machine (it was saved with another machine's key and has not come through the Sync).".to_string())
    } else {
        Ok(v.to_string())
    }
}

pub fn items(store: &Store) -> Vec<Value> {
    let mut v = store.items(COLLECTION);
    v.sort_by_key(|x| (s(x, "folder").to_lowercase(), s(x, "name").to_lowercase()));
    v
}

pub fn find(store: &Store, id: &str) -> Option<Value> {
    store.items(COLLECTION).into_iter().find(|x| s(x, "id") == id)
}

/// An item for the lists: no secret in it, only whether it has one.
pub fn summary(item: &Value) -> Value {
    let k = kind(s(item, "kind"));
    let values = &item["values"];
    let shown = |key: &str| values[key].as_str().filter(|_| !k.fields.iter().any(|d| d.key == key && d.secret)).unwrap_or("").to_string();
    json!({
        "id": s(item, "id"),
        "kind": k.key,
        "kindLabel": k.label,
        "name": s(item, "name"),
        "folder": s(item, "folder"),
        "tags": item["tags"].as_array().cloned().unwrap_or_default(),
        "url": shown("url"),
        "username": shown("username"),
        "subtitle": match k.key {
            "login" | "ssh" => shown("username"),
            "card" => shown("holder"),
            "bank" => shown("bank"),
            _ => String::new(),
        },
        "hasPassword": !s(values, "password").is_empty(),
        "hasNotes": !s(item, "notes").is_empty(),
        "fieldCount": item["fields"].as_array().map(|a| a.len()).unwrap_or(0),
        "historyCount": item["history"].as_array().map(|a| a.len()).unwrap_or(0),
        "agentsAllowed": item["agentsAllowed"].as_array().cloned().unwrap_or_default(),
        "updatedAt": s(item, "updatedAt"),
        "createdAt": s(item, "createdAt"),
    })
}

pub fn list(store: &Store) -> Vec<Value> {
    items(store).iter().map(summary).collect()
}

/// The folders and tags in use (for the side list and the pickers).
pub fn folders_and_tags(store: &Store) -> (Vec<String>, Vec<String>) {
    let mut folders = std::collections::BTreeSet::new();
    let mut tags = std::collections::BTreeSet::new();
    for i in store.items(COLLECTION) {
        if !s(&i, "folder").is_empty() {
            folders.insert(s(&i, "folder").to_string());
        }
        for t in i["tags"].as_array().into_iter().flatten().filter_map(|t| t.as_str()) {
            tags.insert(t.to_string());
        }
    }
    (folders.into_iter().collect(), tags.into_iter().collect())
}

/// An item with its secrets in plain text (for the edit form, and for reveal / copy).
pub fn reveal(item: &Value) -> Result<Value, String> {
    let k = kind(s(item, "kind"));
    let mut out = summary(item);
    let mut values = serde_json::Map::new();
    for d in k.fields {
        let raw = s(&item["values"], d.key);
        values.insert(d.key.into(), json!(if d.secret { open(raw)? } else { raw.to_string() }));
    }
    out["values"] = Value::Object(values);
    out["notes"] = json!(open(s(item, "notes"))?);
    let mut fields = vec![];
    for fl in item["fields"].as_array().into_iter().flatten() {
        let secret = fl["secret"].as_bool().unwrap_or(false);
        let raw = s(fl, "value");
        fields.push(json!({ "name": s(fl, "name"), "secret": secret, "value": if secret { open(raw)? } else { raw.to_string() } }));
    }
    out["fields"] = json!(fields);
    Ok(out)
}

/// One value of an item: a field of its kind ("password"...), "notes", "name", or a field of its own by name.
pub fn value_of(item: &Value, field: &str) -> Result<String, String> {
    let k = kind(s(item, "kind"));
    if let Some(d) = k.fields.iter().find(|d| d.key.eq_ignore_ascii_case(field)) {
        let raw = s(&item["values"], d.key);
        return if d.secret { open(raw) } else { Ok(raw.to_string()) };
    }
    match field.to_ascii_lowercase().as_str() {
        "notes" => return open(s(item, "notes")),
        "name" => return Ok(s(item, "name").to_string()),
        _ => {}
    }
    if let Some(fl) = item["fields"].as_array().into_iter().flatten().find(|fl| s(fl, "name").eq_ignore_ascii_case(field)) {
        return open(s(fl, "value"));
    }
    let known: Vec<&str> = k.fields.iter().map(|d| d.key).chain(item["fields"].as_array().into_iter().flatten().map(|fl| s(fl, "name"))).collect();
    Err(format!("\"{}\" has no field \"{field}\" (it has: {}, notes).", s(item, "name"), known.join(", ")))
}

/// The item a reference names: its id, or its name (case does not matter; it must be the only one of that name).
pub fn by_name(store: &Store, name: &str) -> Result<Value, String> {
    let all = store.items(COLLECTION);
    if let Some(i) = all.iter().find(|x| s(x, "id") == name) {
        return Ok(i.clone());
    }
    let hits: Vec<&Value> = all.iter().filter(|x| s(x, "name").eq_ignore_ascii_case(name.trim())).collect();
    match hits.len() {
        0 => Err(format!("No Vault item is named \"{name}\".")),
        1 => Ok(hits[0].clone()),
        n => Err(format!("{n} Vault items are named \"{name}\": give them different names, or use the item's id.")),
    }
}

/// Saves an item from the edit form (secrets in plain text): new when it has no id. The old value of a changed
/// secret goes to the item's history, and the logins linked to it (SSH, SQL, Redis/MongoDB) follow. The item
/// as saved (summary).
pub fn save(store: &Store, input: &Value) -> Result<Value, String> {
    let name = s(input, "name").trim().to_string();
    if name.is_empty() {
        return Err("Give the item a name.".into());
    }
    if name.contains(['{', '}']) {
        return Err("A name cannot hold { or }: it is used in {{vault:name}} references.".into());
    }
    let k = kind(s(input, "kind"));
    let id = s(input, "id").to_string();
    let old = if id.is_empty() { None } else { Some(find(store, &id).ok_or("This item no longer exists (deleted meanwhile?).")?) };
    // two items of one name would make {{vault:name}} ambiguous
    if store.items(COLLECTION).iter().any(|x| s(x, "name").eq_ignore_ascii_case(&name) && s(x, "id") != id) {
        return Err(format!("Another item is named \"{name}\" already: names are how references find an item."));
    }
    let mut history: Vec<Value> = old.as_ref().and_then(|o| o["history"].as_array().cloned()).unwrap_or_default();
    let at = now();
    let mut values = serde_json::Map::new();
    for d in k.fields {
        let plain = input["values"][d.key].as_str().unwrap_or("").to_string();
        if d.secret {
            let before = old.as_ref().map(|o| s(&o["values"], d.key).to_string()).unwrap_or_default();
            let before_plain = open(&before).unwrap_or_default();
            if !before.is_empty() && before_plain != plain {
                history.insert(0, json!({ "field": d.key, "label": d.label, "value": before, "until": at }));
            }
            // an unchanged value keeps its sealed text (no new nonce, so the Sync sees no change)
            values.insert(d.key.into(), json!(if before_plain == plain && !before.is_empty() { before } else { seal(&plain)? }));
        } else {
            values.insert(d.key.into(), json!(plain.trim()));
        }
    }
    let mut fields = vec![];
    for fl in input["fields"].as_array().into_iter().flatten() {
        let fname = s(fl, "name").trim().to_string();
        let value = s(fl, "value").to_string();
        if fname.is_empty() && value.is_empty() {
            continue;
        }
        if fname.is_empty() {
            return Err("Every field of your own needs a name.".into());
        }
        let secret = fl["secret"].as_bool().unwrap_or(false);
        let before = old.as_ref().and_then(|o| o["fields"].as_array().and_then(|a| a.iter().find(|x| s(x, "name") == fname).cloned()));
        let kept = before.as_ref().filter(|b| b["secret"].as_bool() == Some(secret) && open(s(b, "value")).ok().as_deref() == Some(value.as_str())).map(|b| s(b, "value").to_string());
        if let Some(b) = before.as_ref().filter(|b| b["secret"].as_bool().unwrap_or(false) && kept.is_none() && !s(b, "value").is_empty()) {
            history.insert(0, json!({ "field": fname, "label": fname, "value": s(b, "value"), "until": at }));
        }
        let stored = match kept {
            Some(k) => k,
            None if secret => seal(&value)?,
            None => value,
        };
        fields.push(json!({ "name": fname, "value": stored, "secret": secret }));
    }
    history.truncate(HISTORY_KEEP);
    let notes_plain = s(input, "notes").to_string();
    let notes_before = old.as_ref().map(|o| s(o, "notes").to_string()).unwrap_or_default();
    let notes = if !notes_before.is_empty() && open(&notes_before).ok().as_deref() == Some(notes_plain.as_str()) { notes_before } else { seal(&notes_plain)? };
    let tags: Vec<String> = {
        let mut t: Vec<String> = input["tags"].as_array().into_iter().flatten().filter_map(|t| t.as_str()).map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect();
        t.sort();
        t.dedup();
        t
    };
    let id = if id.is_empty() { new_id() } else { id };
    let item = json!({
        "id": id,
        "kind": k.key,
        "name": name,
        "folder": s(input, "folder").trim(),
        "tags": tags,
        "values": values,
        "notes": notes,
        "fields": fields,
        "history": history,
        "agentsAllowed": old.as_ref().and_then(|o| o["agentsAllowed"].as_array().cloned()).unwrap_or_default(),
        "createdAt": old.as_ref().map(|o| s(o, "createdAt").to_string()).filter(|c| !c.is_empty()).unwrap_or_else(|| at.clone()),
        "updatedAt": at,
    });
    if old.as_ref() == Some(&item) {
        return Ok(summary(&item));
    }
    store.put(COLLECTION, &id, &item);
    propagate(store, &item)?;
    Ok(summary(&item))
}

/// Deletes an item: the item as it was (for Undo). Linked logins keep the username and password they had.
pub fn delete(store: &Store, id: &str) -> Result<Value, String> {
    let item = find(store, id).ok_or("This item no longer exists.")?;
    for (coll, rec) in linked_records(store, id) {
        let mut r = rec.clone();
        if let Some(m) = r.as_object_mut() {
            m.remove("vaultRef");
        }
        store.put(coll, s(&rec, "id"), &r);
    }
    store.delete(COLLECTION, id);
    Ok(item)
}

/// Undo of a delete: the item as `delete` gave it.
pub fn restore(store: &Store, item: &Value) -> Result<(), String> {
    let id = s(item, "id");
    if id.is_empty() || find(store, id).is_some() {
        return Err("Nothing to restore.".into());
    }
    store.put(COLLECTION, id, item);
    Ok(())
}

/// The old values of an item, newest first: [{index, field, label, value, until}].
pub fn history(item: &Value) -> Result<Vec<Value>, String> {
    let mut out = vec![];
    for (i, h) in item["history"].as_array().into_iter().flatten().enumerate() {
        out.push(json!({ "index": i, "field": s(h, "field"), "label": s(h, "label"), "value": open(s(h, "value"))?, "until": s(h, "until") }));
    }
    Ok(out)
}

/// Puts an old value back (the current one goes to the history in its place).
pub fn restore_history(store: &Store, id: &str, index: usize) -> Result<Value, String> {
    let item = find(store, id).ok_or("This item no longer exists.")?;
    let h = item["history"].as_array().and_then(|a| a.get(index)).cloned().ok_or("That old value is gone.")?;
    let mut form = reveal(&item)?;
    let field = s(&h, "field").to_string();
    let old = open(s(&h, "value"))?;
    if kind(s(&item, "kind")).fields.iter().any(|d| d.key == field) {
        form["values"][&field] = json!(old);
    } else if let Some(fl) = form["fields"].as_array_mut().and_then(|a| a.iter_mut().find(|x| s(x, "name") == field)) {
        fl["value"] = json!(old);
    } else {
        form["fields"].as_array_mut().map(|a| a.push(json!({ "name": field, "value": old, "secret": true })));
    }
    form["tags"] = item["tags"].clone();
    let saved = save(store, &form)?;
    // the restored value came from the history: it leaves it (save put the replaced one in front)
    if let Some(mut now) = find(store, id) {
        if let Some(a) = now["history"].as_array_mut() {
            if index + 1 < a.len() {
                a.remove(index + 1);
            }
        }
        store.put(COLLECTION, id, &now);
    }
    Ok(saved)
}

/// The agents an item gives its values to without asking ("Allow always"), changed from the item's page.
pub fn set_agents_allowed(store: &Store, id: &str, agents: &[String]) -> Result<(), String> {
    let mut item = find(store, id).ok_or("This item no longer exists.")?;
    item["agentsAllowed"] = json!(agents);
    store.put(COLLECTION, id, &item);
    Ok(())
}

// ---------- the password generator ----------

pub struct GenOptions {
    pub length: usize,
    pub upper: bool,
    pub lower: bool,
    pub digits: bool,
    pub symbols: bool,
    /// leave out characters that look alike (0 O o 1 l I |)
    pub no_lookalikes: bool,
    /// words instead of characters: how many (0 = characters)
    pub words: usize,
    pub separator: String,
}

impl GenOptions {
    pub fn from_json(v: &Value) -> GenOptions {
        let b = |k: &str, d: bool| v[k].as_bool().unwrap_or(d);
        GenOptions {
            length: v["length"].as_u64().unwrap_or(20).clamp(4, 128) as usize,
            upper: b("upper", true),
            lower: b("lower", true),
            digits: b("digits", true),
            symbols: b("symbols", true),
            no_lookalikes: b("noLookalikes", false),
            words: v["words"].as_u64().unwrap_or(0).min(12) as usize,
            separator: v["separator"].as_str().unwrap_or("-").chars().take(3).collect(),
        }
    }
}

/// A uniform random number below `n` (rejection sampling on the system's random bytes).
fn below(n: usize) -> usize {
    let n = n as u32;
    let zone = u32::MAX - (u32::MAX % n);
    loop {
        let b = crate::views::settings::local::crypto::random(4);
        let x = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        if x < zone {
            return (x % n) as usize;
        }
    }
}

const WORDS: &str = "able acid aged also area army away baby back ball band bank base bath bear beat bell belt best bird blow blue boat body bone book boot born boss both bowl bulk burn bush busy cake calm came camp card care cart case cash cast cell chat chip city clay club coal coat code cold come cook cool cope copy core corn cost crew crop dark data date dawn deal dear deep deer desk dial dice diet dish dock door dose down draw drop drum dual duck dust duty each earn east easy edge else even ever exit face fact fair fall farm fast fear feed feel file fill film find fine fire firm fish flag flat flow folk food foot fork form fort four free frog fuel full fund gain game gate gear gift girl give glad goal gold golf good gray grow gulf hair half hall hand hang hard harm hawk head heat help herb hero hill hint hold hole home hook hope horn host hour huge hunt idea inch iron item jazz join joke jump jury keen keep kind king kite knee knot lake lamp land lane last late lawn lead leaf lean left lens lift like lime line link lion list live load loan lock long loop lord loud love luck lung made mail main make mall many mark mask mass mate meal meat menu mild milk mill mind mine mint miss mode mood moon more moss most move much nail name navy near neat neck need nest news next nice node noon nose note oath open oven pace pack page pair palm park part pass path peak pear pick pile pine pink pipe plan play plot plug poem pole pond pool port post pour pull pump pure push race rain rank rare rate read real rice rich ride ring rise risk road rock roof room root rope rose ruby rule safe sail salt sand save seal seat seed self send ship shoe shop shot sign silk sing site size skin slow snow soap sock soft soil song soon sort soup spin spot star stay stem step stop such suit sure swim tail take tale talk tall tank tape task team tent term test text tide tile time tiny tone tool town tree trip true tube tune turn twin type unit user vast verb view vote wage wait walk wall warm wash wave weak wear week well west wide wild wind wine wing wire wise wish wolf wood wool word work yard year yoga zero zone";

/// A new password (or passphrase) as the options say.
pub fn generate(o: &GenOptions) -> String {
    if o.words > 0 {
        let words: Vec<&str> = WORDS.split(' ').collect();
        let mut out: Vec<String> = (0..o.words.max(3)).map(|_| words[below(words.len())].to_string()).collect();
        // a digit and a capital in a passphrase too, for the sites that insist
        if o.digits {
            let i = below(out.len());
            out[i].push(char::from(b'0' + below(10) as u8));
        }
        if o.upper {
            let i = below(out.len());
            let w = &mut out[i];
            *w = w[..1].to_uppercase() + &w[1..];
        }
        return out.join(&o.separator);
    }
    let strip = |set: &str| -> Vec<char> { set.chars().filter(|c| !o.no_lookalikes || !"0Oo1lI|".contains(*c)).collect() };
    let mut sets: Vec<Vec<char>> = vec![];
    if o.lower {
        sets.push(strip("abcdefghijklmnopqrstuvwxyz"));
    }
    if o.upper {
        sets.push(strip("ABCDEFGHIJKLMNOPQRSTUVWXYZ"));
    }
    if o.digits {
        sets.push(strip("0123456789"));
    }
    if o.symbols {
        sets.push(strip("!@#$%^&*()-_=+[]{};:,.?/"));
    }
    if sets.is_empty() {
        sets.push(strip("abcdefghijklmnopqrstuvwxyz"));
    }
    let all: Vec<char> = sets.concat();
    // one of each chosen set, the rest from all of them, then shuffled
    let mut out: Vec<char> = sets.iter().map(|set| set[below(set.len())]).collect();
    while out.len() < o.length {
        out.push(all[below(all.len())]);
    }
    out.truncate(o.length.max(sets.len()));
    for i in (1..out.len()).rev() {
        out.swap(i, below(i + 1));
    }
    out.into_iter().collect()
}

/// About how many bits of randomness `generate` puts in a password made with these options (the strength the
/// generator shows; the extra capital and digit of a passphrase are not counted).
pub fn strength_bits(o: &GenOptions) -> f64 {
    if o.words > 0 {
        return o.words.max(3) as f64 * (WORDS.split(' ').count() as f64).log2();
    }
    let size = |set: &str| set.chars().filter(|c| !o.no_lookalikes || !"0Oo1lI|".contains(*c)).count();
    let mut pool = 0;
    for (on, set) in [(o.lower, "abcdefghijklmnopqrstuvwxyz"), (o.upper, "ABCDEFGHIJKLMNOPQRSTUVWXYZ"), (o.digits, "0123456789"), (o.symbols, "!@#$%^&*()-_=+[]{};:,.?/")] {
        if on {
            pool += size(set);
        }
    }
    if pool == 0 {
        pool = size("abcdefghijklmnopqrstuvwxyz");
    }
    o.length as f64 * (pool as f64).log2()
}

// ---------- CSV: the browsers' password export (Chrome, Edge, Firefox) ----------

/// Imports logins from a browser's CSV (columns name/title, url, username/login, password, note/notes). Items whose
/// name exists get a number. The count of items made.
pub fn import_csv(store: &Store, text: &str, folder: &str) -> Result<usize, String> {
    let rows = crate::views::api::apicore::runner::parse_csv(text);
    if rows.is_empty() {
        return Err("No line in this CSV (the first line names the columns: name, url, username, password, note).".into());
    }
    let col = |row: &[(String, String)], names: &[&str]| -> String {
        row.iter().find(|(k, _)| names.iter().any(|n| k.eq_ignore_ascii_case(n))).map(|(_, v)| v.clone()).unwrap_or_default()
    };
    if !rows[0].iter().any(|(k, _)| k.eq_ignore_ascii_case("password")) {
        return Err("This CSV has no password column: export the passwords of the browser (Chrome: Settings > Passwords > Export).".into());
    }
    let mut taken: std::collections::HashSet<String> = store.items(COLLECTION).iter().map(|x| s(x, "name").to_lowercase()).collect();
    let mut n = 0;
    for row in &rows {
        let url = col(row, &["url", "origin", "website", "login_uri"]);
        let username = col(row, &["username", "login", "user", "login_username", "email"]);
        let password = col(row, &["password", "login_password"]);
        let note = col(row, &["note", "notes", "comment"]);
        let mut name = col(row, &["name", "title"]);
        if name.trim().is_empty() {
            name = host_of(&url).unwrap_or_else(|| if username.is_empty() { "Login".into() } else { username.clone() });
        }
        if url.is_empty() && username.is_empty() && password.is_empty() {
            continue;
        }
        let base = name.replace(['{', '}'], "").trim().to_string();
        let mut name = base.clone();
        let mut i = 2;
        while taken.contains(&name.to_lowercase()) {
            name = format!("{base} ({i})");
            i += 1;
        }
        taken.insert(name.to_lowercase());
        save(store, &json!({ "kind": "login", "name": name, "folder": folder, "values": { "url": url, "username": username, "password": password }, "notes": note }))?;
        n += 1;
    }
    Ok(n)
}

fn host_of(url: &str) -> Option<String> {
    let rest = url.split("://").nth(1).unwrap_or(url);
    let host = rest.split(['/', '?', '#']).next()?.split('@').last()?.split(':').next()?.trim_start_matches("www.");
    (!host.is_empty()).then(|| host.to_string())
}

fn csv_cell(v: &str) -> String {
    if v.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", v.replace('"', "\"\""))
    } else {
        v.to_string()
    }
}

/// The logins (and the url/username/password of the other kinds that have them) as a browser CSV, in plain text.
pub fn export_csv(store: &Store) -> Result<String, String> {
    let mut out = String::from("name,url,username,password,note\n");
    for item in items(store) {
        let v = reveal(&item)?;
        let get = |k: &str| v["values"][k].as_str().unwrap_or("").to_string();
        if get("password").is_empty() && get("username").is_empty() && get("url").is_empty() {
            continue;
        }
        let row = [s(&v, "name").to_string(), get("url"), get("username"), get("password"), v["notes"].as_str().unwrap_or("").to_string()];
        out.push_str(&row.iter().map(|c| csv_cell(c)).collect::<Vec<_>>().join(","));
        out.push('\n');
    }
    Ok(out)
}

// ---------- logins of other menus that follow an item ----------

/// The collections whose records can take their login from the Vault: (collection, username field, label).
pub const LINKABLE: &[(&str, &str, &str)] = &[("servers", "username", "SSH server"), ("databases", "user", "SQL connection"), ("nosqlConnections", "user", "Redis / MongoDB connection")];

/// The records that take their login from an item: (collection, record).
pub fn linked_records(store: &Store, item_id: &str) -> Vec<(&'static str, Value)> {
    let mut out = vec![];
    for (coll, _, _) in LINKABLE {
        for r in store.items(coll) {
            if s(&r, "vaultRef") == item_id {
                out.push((*coll, r));
            }
        }
    }
    out
}

/// [{collection, label, id, name}] of the records linked to an item (shown on its page).
pub fn linked_json(store: &Store, item_id: &str) -> Vec<Value> {
    linked_records(store, item_id)
        .into_iter()
        .map(|(coll, r)| {
            let label = LINKABLE.iter().find(|l| l.0 == coll).map(|l| l.2).unwrap_or("");
            json!({ "collection": coll, "label": label, "id": s(&r, "id"), "name": r["name"].as_str().or(r["host"].as_str()).unwrap_or("") })
        })
        .collect()
}

/// Copies the item's username and password into a record (the field names of its collection).
fn apply_login(coll: &str, rec: &mut Value, item: &Value) -> Result<(), String> {
    let user_field = LINKABLE.iter().find(|l| l.0 == coll).map(|l| l.1).unwrap_or("username");
    let user = value_of(item, "username").unwrap_or_default();
    let password = value_of(item, "password").unwrap_or_default();
    if !user.is_empty() {
        rec[user_field] = json!(user);
    }
    rec["passwordEnc"] = json!(seal(&password)?);
    if coll != "servers" {
        rec["savePassword"] = json!(!password.is_empty());
    }
    Ok(())
}

/// After an item is saved: every record linked to it gets its new username and password.
fn propagate(store: &Store, item: &Value) -> Result<(), String> {
    for (coll, mut rec) in linked_records(store, s(item, "id")) {
        apply_login(coll, &mut rec, item)?;
        store.put(coll, &rec["id"].as_str().unwrap_or("").to_string(), &rec);
    }
    Ok(())
}

/// Links a record (an SSH server, a SQL or Redis/MongoDB connection) to an item, or unlinks it (None): when linked
/// its username and password come from the item now and whenever the item changes. The record as saved.
pub fn link(store: &Store, coll: &str, record_id: &str, item_id: Option<&str>) -> Result<Value, String> {
    if !LINKABLE.iter().any(|l| l.0 == coll) {
        return Err(format!("{coll} cannot take a login from the Vault."));
    }
    let mut rec = store.items(coll).into_iter().find(|r| s(r, "id") == record_id).ok_or("That connection no longer exists.")?;
    match item_id {
        Some(id) => {
            let item = find(store, id).ok_or("That Vault item no longer exists.")?;
            apply_login(coll, &mut rec, &item)?;
            rec["vaultRef"] = json!(id);
        }
        None => {
            if let Some(m) = rec.as_object_mut() {
                m.remove("vaultRef");
            }
        }
    }
    store.put(coll, record_id, &rec);
    Ok(rec)
}

/// When a record of a linkable collection is saved by its menu with a vaultRef (the edit form's "From the Vault"),
/// its login is taken from the item. Called by the menus before they save; a record without vaultRef is left alone.
pub fn fill_linked(store: &Store, coll: &str, rec: &mut Value) -> Result<(), String> {
    let id = s(rec, "vaultRef").to_string();
    if id.is_empty() {
        return Ok(());
    }
    let item = find(store, &id).ok_or("The Vault item of this login no longer exists: choose another one, or type the login.")?;
    apply_login(coll, rec, &item)
}

/// Items that can give a login (with a username or a password), for the pickers: [{id, name, username, kind}].
pub fn login_choices(store: &Store) -> Vec<Value> {
    items(store)
        .iter()
        .filter(|i| !s(&i["values"], "password").is_empty() || !s(&i["values"], "username").is_empty())
        .map(|i| json!({ "id": s(i, "id"), "name": s(i, "name"), "username": s(&i["values"], "username"), "kind": s(i, "kind") }))
        .collect()
}

// ---------- {{vault:name.field}} references ----------

/// Replaces every `{{vault:NAME}}` (the password) and `{{vault:NAME.FIELD}}` in `text` with the item's value. An
/// unknown item or field is an error (a request or a deploy should not go out with a hole in it).
pub fn expand(store: &Store, text: &str) -> Result<String, String> {
    if !text.contains("{{vault:") {
        return Ok(text.to_string());
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{vault:") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 8..];
        let Some(end) = after.find("}}") else {
            out.push_str(&rest[start..]);
            return Ok(out);
        };
        let reference = after[..end].trim();
        // the field is after the last dot, when that names a field; an item name may hold dots ("example.com")
        let (name, field) = split_reference(store, reference);
        let item = by_name(store, &name)?;
        out.push_str(&value_of(&item, &field)?);
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

/// "name.field" or "name" (the password): a dot only splits off a field when the whole is not an item's name.
fn split_reference(store: &Store, r: &str) -> (String, String) {
    if by_name(store, r).is_ok() {
        return (r.to_string(), "password".into());
    }
    match r.rsplit_once('.') {
        Some((n, f)) if !f.is_empty() => (n.to_string(), f.to_string()),
        _ => (r.to_string(), "password".into()),
    }
}

/// The value of one reference without its braces ("vault:NAME" or "vault:NAME.FIELD"), None when `name` is not a
/// Vault reference or it names no value: for the variable lookups of the API client, Tools' HTTP and Publish, which
/// leave an unknown `{{...}}` as it is (so a request does not go out with an empty password).
pub fn lookup_ref(name: &str) -> Option<String> {
    let reference = name.trim().strip_prefix("vault:")?.trim();
    let store = Store::open().ok()?;
    let (item, field) = split_reference(&store, reference);
    value_of(&by_name(&store, &item).ok()?, &field).ok()
}

/// Whether a text holds a Vault reference (the API client and Publish show a lock then).
pub fn has_reference(text: &str) -> bool {
    text.contains("{{vault:")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_store(name: &str, f: impl FnOnce(&Store)) {
        let _data = crate::views::publish::kit::engine::DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("nx-vault-{name}-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&dir);
        crate::os::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("NEXIMUS_DATA", dir.join("state.json"));
        let store = Store::open().unwrap();
        f(&store);
        let _ = crate::os::fs::remove_dir_all(&dir);
    }

    #[test]
    fn items_are_encrypted_and_keep_a_history() {
        with_store("items", |store| {
            let saved = save(store, &json!({"kind": "login", "name": "Mail", "folder": "Work", "tags": ["b", "a", "a"], "values": {"url": "https://mail.example.com", "username": "me", "password": "pw-1"}, "notes": "my note", "fields": [{"name": "PIN", "value": "1234", "secret": true}, {"name": "Plan", "value": "pro", "secret": false}]})).unwrap();
            let id = saved["id"].as_str().unwrap().to_string();
            let raw = find(store, &id).unwrap();
            // nothing secret in clear in the store; the list shows no secret
            assert!(raw["values"]["password"].as_str().unwrap().starts_with("nx1:"));
            assert!(raw["notes"].as_str().unwrap().starts_with("nx1:") && raw["fields"][0]["value"].as_str().unwrap().starts_with("nx1:"));
            assert_eq!(raw["fields"][1]["value"], "pro");
            assert!(!list(store)[0].to_string().contains("pw-1"));
            assert_eq!(saved["tags"], json!(["a", "b"]));
            // reveal and one value
            let open_item = reveal(&raw).unwrap();
            assert_eq!(open_item["values"]["password"], "pw-1");
            assert_eq!(open_item["notes"], "my note");
            assert_eq!(value_of(&raw, "PIN").unwrap(), "1234");
            assert!(value_of(&raw, "nope").unwrap_err().contains("no field"));
            // saving the same again changes nothing (no new history, same sealed text)
            let mut form = open_item.clone();
            form["id"] = json!(id);
            save(store, &form).unwrap();
            assert_eq!(find(store, &id).unwrap()["values"]["password"], raw["values"]["password"]);
            // a new password: the old one goes to the history, and can come back
            form["values"]["password"] = json!("pw-2");
            save(store, &form).unwrap();
            let h = history(&find(store, &id).unwrap()).unwrap();
            assert_eq!((h.len(), h[0]["value"].as_str().unwrap(), h[0]["field"].as_str().unwrap()), (1, "pw-1", "password"));
            restore_history(store, &id, 0).unwrap();
            let now = find(store, &id).unwrap();
            assert_eq!(value_of(&now, "password").unwrap(), "pw-1");
            let h = history(&now).unwrap();
            assert_eq!((h.len(), h[0]["value"].as_str().unwrap()), (1, "pw-2"));
            // names: needed, unique, no braces
            assert!(save(store, &json!({"kind": "login", "name": " "})).is_err());
            assert!(save(store, &json!({"kind": "login", "name": "mail"})).unwrap_err().contains("Another item"));
            assert!(save(store, &json!({"kind": "login", "name": "a{b"})).is_err());
            // delete and undo
            let gone = delete(store, &id).unwrap();
            assert!(find(store, &id).is_none());
            restore(store, &gone).unwrap();
            assert!(find(store, &id).is_some());
        });
    }

    #[test]
    fn references_and_linked_logins() {
        with_store("refs", |store| {
            save(store, &json!({"kind": "login", "name": "db.example.com", "values": {"username": "app", "password": "s3cret"}, "fields": [{"name": "token", "value": "tk", "secret": true}]})).unwrap();
            save(store, &json!({"kind": "card", "name": "Card", "values": {"holder": "Me", "number": "4111111111111111"}})).unwrap();
            assert_eq!(expand(store, "u={{vault:db.example.com.username}} p={{vault:db.example.com}} t={{vault: db.example.com.token }}").unwrap(), "u=app p=s3cret t=tk");
            assert_eq!(expand(store, "{{vault:Card.number}}").unwrap(), "4111111111111111");
            assert!(expand(store, "{{vault:missing}}").unwrap_err().contains("No Vault item"));
            assert_eq!(expand(store, "no reference").unwrap(), "no reference");
            assert_eq!(expand(store, "{{vault:unclosed").unwrap(), "{{vault:unclosed");
            // a SQL connection linked to the item takes its login, and follows a change
            let id = by_name(store, "db.example.com").unwrap()["id"].as_str().unwrap().to_string();
            store.put("databases", "c1", &json!({"id": "c1", "name": "Prod", "user": "old", "passwordEnc": ""}));
            let rec = link(store, "databases", "c1", Some(&id)).unwrap();
            assert_eq!((rec["user"].as_str().unwrap(), crate::secrets::unprotect(rec["passwordEnc"].as_str().unwrap()).unwrap().as_str()), ("app", "s3cret"));
            let mut form = reveal(&find(store, &id).unwrap()).unwrap();
            form["id"] = json!(id);
            form["values"]["password"] = json!("n3w");
            save(store, &form).unwrap();
            let rec = store.items("databases").into_iter().next().unwrap();
            assert_eq!(crate::secrets::unprotect(rec["passwordEnc"].as_str().unwrap()).unwrap(), "n3w");
            assert_eq!(linked_json(store, &id).len(), 1);
            // deleting the item unlinks it, the login stays
            delete(store, &id).unwrap();
            let rec = store.items("databases").into_iter().next().unwrap();
            assert!(rec.get("vaultRef").is_none() && rec["user"] == "app");
            assert!(link(store, "agents", "x", None).is_err());
        });
    }

    #[test]
    fn generator_and_csv() {
        let o = GenOptions { length: 24, upper: true, lower: true, digits: true, symbols: false, no_lookalikes: true, words: 0, separator: "-".into() };
        for _ in 0..20 {
            let p = generate(&o);
            assert_eq!(p.chars().count(), 24);
            assert!(p.chars().any(|c| c.is_ascii_uppercase()) && p.chars().any(|c| c.is_ascii_lowercase()) && p.chars().any(|c| c.is_ascii_digit()));
            assert!(!p.chars().any(|c| "0Oo1lI|!@#".contains(c)));
        }
        let w = generate(&GenOptions { words: 4, separator: "-".into(), ..o });
        assert_eq!(w.split('-').count(), 4);
        assert!(w.chars().any(|c| c.is_ascii_digit()) && w.chars().any(|c| c.is_ascii_uppercase()));
        // 24 characters of 56 (letters and digits without the look-alikes): about 139 bits; 4 words: over 30
        let bits = strength_bits(&o);
        assert!((bits - 24.0 * 56f64.log2()).abs() < 0.01, "{bits}");
        assert!(strength_bits(&GenOptions { words: 4, separator: "-".into(), ..o }) > 30.0);
        assert_eq!(host_of("https://www.example.com:8443/login?x").as_deref(), Some("example.com"));
        with_store("csv", |store| {
            let csv = "name,url,username,password,note\nGitHub,https://github.com/login,me,\"p,w\"\"1\",n1\n,https://www.example.com/,you,pw2,\nGitHub,https://github.com,other,pw3,\n";
            assert_eq!(import_csv(store, csv, "Imported").unwrap(), 3);
            let names: Vec<String> = list(store).iter().map(|i| i["name"].as_str().unwrap().to_string()).collect();
            assert!(names.contains(&"GitHub".to_string()) && names.contains(&"GitHub (2)".to_string()) && names.contains(&"example.com".to_string()));
            assert_eq!(value_of(&by_name(store, "GitHub").unwrap(), "password").unwrap(), "p,w\"1");
            let out = export_csv(store).unwrap();
            assert!(out.starts_with("name,url,username,password,note\n") && out.contains("\"p,w\"\"1\""));
            // the export reads back the same
            let back = crate::views::api::apicore::runner::parse_csv(&out);
            assert_eq!(back.len(), 3);
            assert!(import_csv(store, "a,b\n1,2\n", "").unwrap_err().contains("no password column"));
        });
    }
}
