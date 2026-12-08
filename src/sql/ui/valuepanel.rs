//! The value panel beside a grid: the selected cell in full. JSON is shown pretty-printed and coloured, or as a
//! tree that folds; binary values as a hex dump, as text, and as a picture when they are a PNG / JPEG / GIF / BMP
//! image. The value can be copied or saved to a file, and - when the cell can be edited - loaded from a file,
//! set to NULL or changed in place (staged like a cell edit).
use super::kit;
use super::Grid;
use crate::rt;
use crate::ui::{self, find};
use crate::views::sql::sqlcore::{Cat, Col, Value};
use raven::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

/// A hex dump: offset, 16 bytes, their ASCII.
pub fn hex_dump(bytes: &[u8]) -> String {
    let mut out = Vec::new();
    for (i, chunk) in bytes.chunks(16).enumerate() {
        let hexes: Vec<String> = chunk.iter().map(|b| format!("{b:02x}")).collect();
        let ascii: String = chunk.iter().map(|&b| if (32..127).contains(&b) { b as char } else { '.' }).collect();
        out.push(format!("{:08x}  {:<47}  {ascii}", i * 16, hexes.join(" ")));
    }
    out.join("\n")
}

/// The kind of picture the bytes are (by their first bytes), if any.
pub fn image_kind(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        Some("PNG")
    } else if b.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("JPEG")
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        Some("GIF")
    } else if b.starts_with(b"BM") && b.len() > 26 {
        Some("BMP")
    } else {
        None
    }
}

/// The text of a value as JSON when it is an object or an array.
pub fn as_json(v: &Value) -> Option<serde_json::Value> {
    let t = match v {
        Value::Text(t) => t,
        _ => return None,
    };
    let s = t.trim_start();
    if !(s.starts_with('{') || s.starts_with('[')) {
        return None;
    }
    serde_json::from_str(t).ok()
}

/// One line of the JSON tree: `key: value`, `key {3}`, `key [5]`.
pub fn tree_label(key: &str, v: &serde_json::Value) -> String {
    let k = if key.is_empty() { String::new() } else { format!("{key}: ") };
    match v {
        serde_json::Value::Object(o) => format!("{}{{{}}}", if key.is_empty() { String::new() } else { format!("{key} ") }, o.len()),
        serde_json::Value::Array(a) => format!("{}[{}]", if key.is_empty() { String::new() } else { format!("{key} ") }, a.len()),
        serde_json::Value::String(s) => format!("{k}\"{}\"", kit::one_line(s, 200)),
        other => format!("{k}{other}"),
    }
}

struct PanelState {
    col: Option<Col>,
    value: Value,
    can: bool,
    full: bool,
    texture: Rid,
    mode: usize,
}

pub struct ValuePanel {
    id: String,
    pub root: Rid,
    grid: Rc<Grid>,
    st: RefCell<PanelState>,
    shown: Cell<bool>,
}

thread_local! {
    static PANELS: RefCell<HashMap<String, Rc<ValuePanel>>> = RefCell::new(HashMap::new());
}

fn panel(id: &str) -> Option<Rc<ValuePanel>> {
    PANELS.with(|m| m.borrow().get(id).cloned())
}

fn init_actions() {
    thread_local! { static DONE: Cell<bool> = const { Cell::new(false) }; }
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    let bind = |name: &str, f: fn(&Rc<ValuePanel>, &str)| {
        rt::on_arg(name, move |arg, _| {
            let (id, rest) = arg.split_once('|').unwrap_or((arg, ""));
            if let Some(p) = panel(id) {
                f(&p, rest);
            }
        });
    };
    bind("sqlvp.mode", |p, m| p.set_mode(m.parse().unwrap_or(0)));
    bind("sqlvp.copy", |p, _| p.copy());
    bind("sqlvp.save", |p, _| p.save());
    bind("sqlvp.load", |p, _| p.load());
    bind("sqlvp.null", |p, _| {
        if p.grid.set_current(Value::Null) {
            p.refresh();
        }
    });
    bind("sqlvp.apply", |p, _| p.apply());
    bind("sqlvp.expand", |p, on| p.expand_all(on == "1"));
}

const MODES: [&str; 4] = ["Text", "Tree", "Hex", "Image"];

impl ValuePanel {
    /// Builds the panel into `host` (a VBox); it follows the active cell of `grid` on refresh().
    pub fn new(host: Rid, grid: Rc<Grid>) -> Rc<ValuePanel> {
        init_actions();
        let id = format!("vp-{}", crate::views::sql::sqlcore::records::uuid());
        let modes: String = MODES.iter().enumerate().map(|(i, m)| format!(r#"<Button Name="sqlvp.m{i}" Text="{m}" Style="Flat" OnClicked="sqlvp.mode:{id}|{i}"/>"#)).collect();
        let xml = format!(
            r#"<VBox Spacing="6" Slot.Fill="1" Slot.Padding="6">
  <WrapBox Spacing="6"><Label Name="sqlvp.name" Text="Value" TextSize="14" Slot.VAlign="Center"/><Label Name="sqlvp.info" Class="muted" Text="Select a cell." Wrap="true" Slot.VAlign="Center"/></WrapBox>
  <WrapBox Spacing="2">{modes}</WrapBox>
  <Switcher Name="sqlvp.sw" Index="0" Slot.Fill="1">
    <TextEditor Name="sqlvp.text" Wrap="true" LineNumbers="false" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12"/>
    <VBox Spacing="4"><HBox Spacing="4"><Button Text="Expand all" Style="Flat" OnClicked="sqlvp.expand:{id}|1"/><Button Text="Fold all" Style="Flat" OnClicked="sqlvp.expand:{id}|0"/></HBox><TreeView Name="sqlvp.tree" Slot.Fill="1"/></VBox>
    <TextEditor Name="sqlvp.hex" ReadOnly="true" Wrap="false" LineNumbers="false" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12"/>
    <ScrollBox><VBox Spacing="4"><Image Name="sqlvp.img" Stretch="Fit"/><Label Name="sqlvp.imginfo" Class="muted" Text=""/></VBox></ScrollBox>
  </Switcher>
  <WrapBox Spacing="4">
    <Button Text="Copy" OnClicked="sqlvp.copy:{id}"/>
    <Button Text="Save to file…" OnClicked="sqlvp.save:{id}"/>
    <Button Name="sqlvp.loadbtn" Text="Load from file…" OnClicked="sqlvp.load:{id}"/>
    <Button Name="sqlvp.nullbtn" Text="Set NULL" OnClicked="sqlvp.null:{id}"/>
    <Button Name="sqlvp.applybtn" Text="Apply" Style="Primary" Tooltip="Stage the edited text as the cell's new value" OnClicked="sqlvp.apply:{id}"/>
  </WrapBox>
</VBox>"#
        );
        let root = ui::add_xml(host, &xml);
        let p = Rc::new(ValuePanel { id: id.clone(), root, grid, st: RefCell::new(PanelState { col: None, value: Value::Null, can: false, full: true, texture: R_INVALID_ID, mode: 0 }), shown: Cell::new(true) });
        PANELS.with(|m| m.borrow_mut().insert(id, p.clone()));
        p.refresh();
        p
    }

    /// Forgets the panel (its tab closed).
    pub fn close(&self) {
        let t = self.st.borrow_mut().texture;
        if t != R_INVALID_ID {
            unsafe { Rtexture_destroy(t) };
        }
        PANELS.with(|m| m.borrow_mut().remove(&self.id));
    }

    pub fn set_shown(&self, on: bool) {
        self.shown.set(on);
        if on {
            self.refresh();
        }
    }

    /// Shows the active cell of the grid.
    pub fn refresh(&self) {
        if !self.shown.get() {
            return;
        }
        let cur = self.grid.current();
        let r = self.root;
        let Some((col, value, can, full)) = cur else {
            ui::set_text(find(r, "sqlvp.name"), "Value");
            ui::set_text(find(r, "sqlvp.info"), "Select a cell.");
            unsafe { Rtext_editor_set_text(find(r, "sqlvp.text"), cstr("").as_ptr()) };
            self.st.borrow_mut().col = None;
            for b in ["sqlvp.loadbtn", "sqlvp.nullbtn", "sqlvp.applybtn"] {
                ui::visible(find(r, b), false);
            }
            return;
        };
        let same = {
            let s = self.st.borrow();
            s.col.as_ref().is_some_and(|c| c.name == col.name) && s.value == value
        };
        if same {
            return;
        }
        let binary = matches!(value, Value::Bin { .. });
        let json = as_json(&value);
        let size = match &value {
            Value::Bin { bytes, size } => format!("{size} bytes{}", if *size > bytes.len() { format!(", the first {} loaded", bytes.len()) } else { String::new() }),
            Value::Cut { text, size } => format!("{size} characters, the first {} loaded", text.chars().count()),
            Value::Null => "NULL".into(),
            v => format!("{} characters", v.full_text().chars().count()),
        };
        let bytes: Vec<u8> = match &value {
            Value::Bin { bytes, .. } => bytes.clone(),
            Value::Null => Vec::new(),
            v => v.full_text().into_bytes(),
        };
        let image = if binary { image_kind(&bytes) } else { None };
        ui::set_text(find(r, "sqlvp.name"), &col.name);
        ui::set_text(find(r, "sqlvp.info"), &format!("{}{}{size}{}{}", col.type_, if col.type_.is_empty() { "" } else { " · " }, if json.is_some() { " · JSON" } else { "" }, image.map(|i| format!(" · {i} image")).unwrap_or_default()));
        // text: pretty JSON, the text, or binary as UTF-8 where it is
        let ed = find(r, "sqlvp.text");
        let text = match (&json, &value) {
            (Some(j), _) => serde_json::to_string_pretty(j).unwrap_or_default(),
            (None, Value::Bin { bytes, .. }) => String::from_utf8_lossy(bytes).into_owned(),
            (None, Value::Null) => String::new(),
            (None, v) => v.full_text(),
        };
        unsafe {
            Rtext_editor_set_language(ed, cstr(if json.is_some() { "JSON" } else { "None" }).as_ptr());
            Rtext_editor_set_text(ed, cstr(&text).as_ptr());
            Rtext_editor_set_read_only(ed, (!can || binary || !full) as i32);
            Rtext_editor_set_text(find(r, "sqlvp.hex"), cstr(&hex_dump(&bytes[..bytes.len().min(256 * 1024)])).as_ptr());
        }
        // the tree
        let tree = find(r, "sqlvp.tree");
        unsafe { Rtree_view_clear_items(tree) };
        if let Some(j) = &json {
            let mut budget = 5000usize;
            add_tree(tree, R_INVALID_ID, "", j, 0, &mut budget);
        }
        // the picture
        let old = self.st.borrow().texture;
        if old != R_INVALID_ID {
            unsafe { Rtexture_destroy(old) };
        }
        let mut tex = R_INVALID_ID;
        let img = find(r, "sqlvp.img");
        if image.is_some() && full {
            // decoded first: bytes that only look like an image make no texture (and no warning)
            let (mut iw, mut ih) = (0, 0);
            let px = unsafe { Rimage_decode(bytes.as_ptr() as *const _, bytes.len(), &mut iw, &mut ih) };
            if !px.is_null() {
                if iw > 0 && ih > 0 {
                    tex = unsafe { Rtexture_create_from_pixels(px, iw, ih) };
                }
                unsafe { Rpixels_free(px) };
            }
        }
        unsafe { Rimage_set_texture(img, tex) };
        let (mut w, mut h) = (0, 0);
        if tex != R_INVALID_ID {
            unsafe { Rtexture_get_size(tex, &mut w, &mut h) };
        }
        ui::set_text(find(r, "sqlvp.imginfo"), &if tex != R_INVALID_ID { format!("{w} × {h} pixels") } else if image.is_some() { if full { "The image cannot be read.".into() } else { "Only the start of the image is loaded in the grid.".into() } } else { "Not an image.".into() });
        let modes_ok = [true, json.is_some(), true, image.is_some()];
        for (i, ok) in modes_ok.iter().enumerate() {
            ui::visible(find(r, &format!("sqlvp.m{i}")), *ok);
        }
        let mode = if image.is_some() && full { 3 } else if binary { 2 } else { 0 };
        {
            let mut s = self.st.borrow_mut();
            s.col = Some(col.clone());
            s.value = value.clone();
            s.can = can;
            s.full = full;
            s.texture = tex;
        }
        self.set_mode(mode);
        ui::visible(find(r, "sqlvp.loadbtn"), can);
        ui::visible(find(r, "sqlvp.nullbtn"), can && !value.is_null());
        ui::visible(find(r, "sqlvp.applybtn"), can && !binary && full);
    }

    fn set_mode(&self, m: usize) {
        let m = m.min(3);
        self.st.borrow_mut().mode = m;
        unsafe { Rswitcher_set_index(find(self.root, "sqlvp.sw"), m as i32) };
        for i in 0..4 {
            ui::set_attr(find(self.root, &format!("sqlvp.m{i}")), "Style", if i == m { "Primary" } else { "Flat" });
        }
    }

    fn expand_all(&self, on: bool) {
        fn walk(item: Rid, on: bool, depth: usize) {
            unsafe {
                Rtree_item_set_expanded(item, (on || depth == 0) as i32);
                for i in 0..Rtree_item_get_child_count(item) {
                    walk(Rtree_item_get_child(item, i), on, depth + 1);
                }
            }
        }
        let tree = find(self.root, "sqlvp.tree");
        unsafe {
            for i in 0..Rtree_view_get_item_count(tree) {
                walk(Rtree_view_get_item(tree, i), on, 0);
            }
        }
    }

    fn copy(&self) {
        let s = self.st.borrow();
        let t = match &s.value {
            Value::Bin { bytes, .. } if s.mode == 2 => hex_dump(bytes),
            Value::Bin { bytes, .. } => format!("0x{}", crate::views::sql::sqlcore::hex(bytes)),
            _ => ui::editor_text(find(self.root, "sqlvp.text")),
        };
        ui::clipboard_set(&t);
        crate::views::toast("Copied");
    }

    fn save(&self) {
        let (value, name, full) = {
            let s = self.st.borrow();
            (s.value.clone(), s.col.as_ref().map(|c| c.name.clone()).unwrap_or_else(|| "value".into()), s.full)
        };
        if value.is_null() {
            return crate::views::toast("The value is NULL.");
        }
        let (bytes, ext) = match &value {
            Value::Bin { bytes, .. } => (bytes.clone(), image_kind(bytes).map(|k| k.to_lowercase().replace("jpeg", "jpg")).unwrap_or_else(|| "bin".into())),
            v => (v.full_text().into_bytes(), if as_json(v).is_some() { "json".into() } else { "txt".into() }),
        };
        let home = crate::store::home().to_string_lossy().into_owned();
        let Some(path) = kit::save_file("Save the value to", &format!("{name}.{ext}"), &home) else { return };
        match crate::os::fs::write(&path, &bytes) {
            Ok(()) => crate::views::toast(&format!("Saved {}{}", kit::bytes(bytes.len() as u64), if full { String::new() } else { " (only the part loaded in the grid)".into() })),
            Err(e) => crate::views::toast_error(&format!("Cannot write {path}: {e}")),
        }
    }

    fn load(&self) {
        let (col, can) = {
            let s = self.st.borrow();
            (s.col.clone(), s.can)
        };
        let Some(col) = col.filter(|_| can) else { return };
        let Some(path) = kit::open_file("Load the value from") else { return };
        let bytes = match crate::os::fs::read(&path) {
            Ok(b) => b,
            Err(e) => return crate::views::toast_error(&format!("Cannot read {path}: {e}")),
        };
        let binary_col = col.cat == Cat::Bin || matches!(self.st.borrow().value, Value::Bin { .. });
        let value = if binary_col {
            let size = bytes.len();
            Value::Bin { bytes, size }
        } else {
            match String::from_utf8(bytes) {
                Ok(t) => Value::Text(t),
                Err(e) => {
                    let bytes = e.into_bytes();
                    let size = bytes.len();
                    Value::Bin { bytes, size }
                }
            }
        };
        if self.grid.set_current(value) {
            self.refresh();
            crate::views::toast("Loaded: the new value is staged");
        } else {
            crate::views::toast_error("This cell cannot be set (switch the grid to edit mode).");
        }
    }

    fn apply(&self) {
        let text = ui::editor_text(find(self.root, "sqlvp.text"));
        if self.grid.set_current(Value::Text(text)) {
            self.st.borrow_mut().col = None;
            self.refresh();
        }
    }
}

fn add_tree(tree: Rid, parent: Rid, key: &str, v: &serde_json::Value, depth: usize, budget: &mut usize) {
    if *budget == 0 {
        return;
    }
    *budget -= 1;
    let item = unsafe { Rtree_view_add_item(tree, parent, cstr(&tree_label(key, v)).as_ptr()) };
    match v {
        serde_json::Value::Object(o) => {
            for (k, x) in o {
                add_tree(tree, item, k, x, depth + 1, budget);
            }
        }
        serde_json::Value::Array(a) => {
            for (i, x) in a.iter().enumerate() {
                add_tree(tree, item, &i.to_string(), x, depth + 1, budget);
            }
        }
        _ => {}
    }
    unsafe { Rtree_item_set_expanded(item, (depth < 2) as i32) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_value_panel_helpers() {
        assert_eq!(image_kind(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0]), Some("PNG"));
        assert_eq!(image_kind(&[0xff, 0xd8, 0xff, 0xe0]), Some("JPEG"));
        assert_eq!(image_kind(b"hello"), None);
        assert!(as_json(&Value::Text(" {\"a\": [1, 2]}".into())).is_some());
        assert!(as_json(&Value::Text("{nope".into())).is_none());
        assert!(as_json(&Value::Int(1)).is_none());
        let j: serde_json::Value = serde_json::json!({"a": [1, 2], "b": {"c": "x"}});
        assert_eq!(tree_label("", &j), "{2}");
        assert_eq!(tree_label("a", &j["a"]), "a [2]");
        assert_eq!(tree_label("c", &j["b"]["c"]), "c: \"x\"");
        assert_eq!(tree_label("0", &j["a"][0]), "0: 1");
        assert_eq!(hex_dump(b"AB\x00"), format!("00000000  {:<47}  AB.", "41 42 00"));
    }
}
