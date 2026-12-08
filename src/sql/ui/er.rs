//! ER diagram tab of the SQL menu (legacy/public/js/sql-er.js), on Raven's NodeGraph: a node per table with its
//! columns and keys, and a link for every foreign key. Tables are dragged, the canvas pans and zooms, the layout is
//! remembered per connection (sql/er/<connection>.json, the same file the Electron app keeps), and the diagram can
//! be saved as SVG or PNG.
//!
//! Editing (phase 2): tables are added (a name and their first columns), their columns edited (name, type from the
//! dialect, NULL, default, primary key) and deleted; a relation is drawn by dragging from the dot right of a column
//! to a column of another table (a foreign key with its ON DELETE / ON UPDATE), and deleted by pulling its line
//! away. Every edit waits in a pending model (kept with the layout) until "Review changes" shows the DDL of the
//! dialect and applies it: the structure editor's create path for new tables, manager::alter_table for changed
//! ones, DROP for deleted ones. Read-only connections can look and copy the DDL, not apply it.
mod png;

use super::kit::{self, Step};
use super::Tab;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::sql as menu;
use crate::views::sql::sqlcore::common::{self, FK_ACTIONS};
use crate::views::sql::sqlcore::{manager, records, ColumnInfo, Ctx, ErCol, ErModel, ErRel, ErTable, FkInfo, IndexInfo, TableInfo};
use raven::*;
use serde_json::{json, Value as J};
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::c_void;
use std::rc::Rc;

const HEAD: f32 = 28.0;
const ROW: f32 = 19.0;
const MAX_COLS: usize = 40;
const GAP_X: f32 = 90.0;
const GAP_Y: f32 = 36.0;

fn box_width(t: &ErTable) -> f32 {
    let mut w = t.name.chars().count() as f32 * 8.2 + 30.0;
    for c in &t.columns {
        w = w.max((c.name.chars().count() + c.type_.chars().count()) as f32 * 6.7 + 56.0);
    }
    w.clamp(170.0, 340.0).round()
}

fn box_height(t: &ErTable) -> f32 {
    HEAD + t.columns.len().min(MAX_COLS) as f32 * ROW + if t.columns.len() > MAX_COLS { ROW } else { 0.0 } + 6.0
}

/// Tables that are referenced go left, the ones that refer to them right of them; unrelated tables fill a grid below.
pub fn auto_layout(model: &ErModel) -> HashMap<String, (f32, f32)> {
    let mut refs: HashMap<&str, HashSet<&str>> = model.tables.iter().map(|t| (t.name.as_str(), HashSet::new())).collect();
    let mut related: HashSet<&str> = HashSet::new();
    for r in &model.relations {
        if r.from == r.to {
            continue;
        }
        if let Some(s) = refs.get_mut(r.from.as_str()) {
            s.insert(r.to.as_str());
        }
        related.insert(&r.from);
        related.insert(&r.to);
    }
    fn visit<'a>(name: &'a str, refs: &HashMap<&'a str, HashSet<&'a str>>, level: &mut HashMap<&'a str, usize>, path: &mut HashSet<&'a str>) -> usize {
        if let Some(l) = level.get(name) {
            return *l;
        }
        if path.contains(name) {
            return 0; // a cycle: cut it here
        }
        path.insert(name);
        let mut l = 0;
        let tos: Vec<&str> = refs.get(name).map(|s| s.iter().copied().collect()).unwrap_or_default();
        for to in tos {
            l = l.max(visit(to, refs, level, path) + 1);
        }
        path.remove(name);
        level.insert(name, l);
        l
    }
    let mut level: HashMap<&str, usize> = HashMap::new();
    for t in &model.tables {
        if related.contains(t.name.as_str()) {
            visit(&t.name, &refs, &mut level, &mut HashSet::new());
        }
    }
    let size: HashMap<&str, (f32, f32)> = model.tables.iter().map(|t| (t.name.as_str(), (box_width(t), box_height(t)))).collect();
    let mut columns: BTreeMap<usize, Vec<&str>> = BTreeMap::new();
    for t in &model.tables {
        if let Some(l) = level.get(t.name.as_str()) {
            columns.entry(*l).or_default().push(&t.name);
        }
    }
    let mut layout = HashMap::new();
    let (mut x, mut bottom) = (40.0f32, 40.0f32);
    for list in columns.values_mut() {
        list.sort();
        let (mut y, mut width) = (40.0f32, 0.0f32);
        for name in list.iter() {
            layout.insert(name.to_string(), (x, y));
            y += size[name].1 + GAP_Y;
            width = width.max(size[name].0);
        }
        bottom = bottom.max(y);
        x += width + GAP_X;
    }
    let loose: Vec<&ErTable> = model.tables.iter().filter(|t| !related.contains(t.name.as_str())).collect();
    let per_row = ((loose.len() as f32 * 1.6).sqrt().ceil() as usize).max(1);
    let (mut gx, mut gy, mut row_h) = (40.0f32, bottom + if related.is_empty() { 0.0 } else { 30.0 }, 0.0f32);
    for (i, t) in loose.iter().enumerate() {
        if i > 0 && i % per_row == 0 {
            gx = 40.0;
            gy += row_h + GAP_Y;
            row_h = 0.0;
        }
        layout.insert(t.name.clone(), (gx, gy));
        gx += size[t.name.as_str()].0 + 40.0;
        row_h = row_h.max(size[t.name.as_str()].1);
    }
    layout
}

// ---------- the pending model ----------

/// Edits made on the diagram and not applied yet.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Pending {
    /// new tables, in the order they were added
    pub created: Vec<TableInfo>,
    /// existing tables (by their name in the database) -> their edited structure (`orig` set as loaded)
    pub altered: BTreeMap<String, TableInfo>,
    pub dropped: BTreeSet<String>,
}

/// How a table of the diagram differs from the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    New,
    Edited,
    Dropped,
}

impl Pending {
    pub fn count(&self) -> usize {
        self.created.len() + self.altered.len() + self.dropped.len()
    }
    pub fn is_empty(&self) -> bool {
        self.count() == 0
    }
    pub fn to_json(&self) -> J {
        json!({
            "created": self.created.iter().map(table_json).collect::<Vec<_>>(),
            "altered": self.altered.iter().map(|(k, v)| (k.clone(), table_json(v))).collect::<serde_json::Map<String, J>>(),
            "dropped": self.dropped.iter().collect::<Vec<_>>(),
        })
    }
    pub fn from_json(v: &J) -> Pending {
        Pending {
            created: v["created"].as_array().map(|a| a.iter().filter_map(table_from_json).collect()).unwrap_or_default(),
            altered: v["altered"].as_object().map(|o| o.iter().filter_map(|(k, t)| table_from_json(t).map(|t| (k.clone(), t))).collect()).unwrap_or_default(),
            dropped: v["dropped"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default(),
        }
    }
}

fn table_json(t: &TableInfo) -> J {
    json!({
        "name": t.name, "comment": t.comment,
        "columns": t.columns.iter().map(|c| json!({ "name": c.name, "type": c.type_, "nullable": c.nullable, "default": c.default, "autoIncrement": c.auto_increment, "comment": c.comment, "pk": c.pk, "orig": c.orig })).collect::<Vec<_>>(),
        "indexes": t.indexes.iter().map(|i| json!({ "name": i.name, "columns": i.columns, "unique": i.unique, "orig": i.orig })).collect::<Vec<_>>(),
        "foreignKeys": t.foreign_keys.iter().map(|f| json!({ "name": f.name, "columns": f.columns, "refSchema": f.ref_schema, "refTable": f.ref_table, "refColumns": f.ref_columns, "onUpdate": f.on_update, "onDelete": f.on_delete, "orig": f.orig })).collect::<Vec<_>>(),
    })
}

fn table_from_json(v: &J) -> Option<TableInfo> {
    let s = |v: &J, k: &str| v[k].as_str().unwrap_or("").to_string();
    let o = |v: &J, k: &str| v[k].as_str().map(String::from);
    let list = |v: &J, k: &str| v[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    let name = v["name"].as_str()?.to_string();
    Some(TableInfo {
        kind: "table".into(),
        name,
        comment: s(v, "comment"),
        columns: v["columns"].as_array()?.iter().map(|c| ColumnInfo { name: s(c, "name"), type_: s(c, "type"), nullable: c["nullable"].as_bool().unwrap_or(true), default: s(c, "default"), auto_increment: c["autoIncrement"].as_bool().unwrap_or(false), comment: s(c, "comment"), pk: c["pk"].as_bool().unwrap_or(false), generated: None, orig: o(c, "orig") }).collect(),
        indexes: v["indexes"].as_array().map(|a| a.iter().map(|i| IndexInfo { name: s(i, "name"), columns: list(i, "columns"), unique: i["unique"].as_bool().unwrap_or(false), orig: o(i, "orig"), ..Default::default() }).collect()).unwrap_or_default(),
        foreign_keys: v["foreignKeys"].as_array().map(|a| a.iter().map(|f| FkInfo { name: s(f, "name"), columns: list(f, "columns"), ref_schema: o(f, "refSchema"), ref_table: s(f, "refTable"), ref_columns: list(f, "refColumns"), on_update: s(f, "onUpdate"), on_delete: s(f, "onDelete"), orig: o(f, "orig") }).collect()).unwrap_or_default(),
        ..Default::default()
    })
}

fn er_table(t: &TableInfo) -> ErTable {
    let fk_cols: HashSet<&str> = t.foreign_keys.iter().flat_map(|f| f.columns.iter().map(|c| c.as_str())).collect();
    ErTable { name: t.name.clone(), columns: t.columns.iter().map(|c| ErCol { name: c.name.clone(), type_: c.type_.clone(), pk: c.pk, nullable: c.nullable, fk: fk_cols.contains(c.name.as_str()) }).collect() }
}

fn er_rels(t: &TableInfo) -> Vec<ErRel> {
    t.foreign_keys.iter().map(|f| ErRel { name: f.name.clone(), from: t.name.clone(), columns: f.columns.clone(), to: f.ref_table.clone(), ref_columns: f.ref_columns.clone() }).collect()
}

/// The diagram as it will be once the pending edits are applied, with what marks each table.
pub fn apply_pending(db: &ErModel, p: &Pending) -> (ErModel, HashMap<String, Mark>) {
    let mut marks = HashMap::new();
    let renamed: HashMap<&str, &str> = p.altered.iter().filter(|(k, v)| **k != v.name).map(|(k, v)| (k.as_str(), v.name.as_str())).collect();
    let mut tables = Vec::new();
    let mut relations: Vec<ErRel> = Vec::new();
    for t in &db.tables {
        match p.altered.get(&t.name) {
            Some(spec) => {
                tables.push(er_table(spec));
                relations.extend(er_rels(spec));
                marks.insert(spec.name.clone(), if p.dropped.contains(&t.name) { Mark::Dropped } else { Mark::Edited });
            }
            None => {
                tables.push(t.clone());
                relations.extend(db.relations.iter().filter(|r| r.from == t.name).cloned());
                if p.dropped.contains(&t.name) {
                    marks.insert(t.name.clone(), Mark::Dropped);
                }
            }
        }
    }
    for spec in &p.created {
        tables.push(er_table(spec));
        relations.extend(er_rels(spec));
        marks.insert(spec.name.clone(), Mark::New);
    }
    for r in &mut relations {
        if let Some(n) = renamed.get(r.to.as_str()) {
            r.to = n.to_string();
        }
    }
    (ErModel { tables, relations }, marks)
}

/// New tables in an order that creates the ones referenced first.
pub fn create_order(created: &[TableInfo]) -> Vec<usize> {
    let mut done: Vec<usize> = Vec::new();
    let names: Vec<&str> = created.iter().map(|t| t.name.as_str()).collect();
    while done.len() < created.len() {
        let before = done.len();
        for (i, t) in created.iter().enumerate() {
            if done.contains(&i) {
                continue;
            }
            let waits = t.foreign_keys.iter().any(|f| f.ref_table != t.name && names.iter().position(|n| *n == f.ref_table).is_some_and(|j| !done.contains(&j)));
            if !waits {
                done.push(i);
            }
        }
        if done.len() == before {
            // a cycle between new tables: the rest as they come (the database says what it thinks)
            done.extend((0..created.len()).filter(|i| !done.contains(i)).collect::<Vec<_>>());
        }
    }
    done
}

/// The columns edited in the dialog put into a table: rows are (the column's name before the edit, None for a new
/// one; the column now). Renames carry into the indexes and keys; indexes and keys of removed columns go.
pub fn apply_columns(spec: &mut TableInfo, rows: Vec<(Option<String>, ColumnInfo)>) {
    let rename: HashMap<String, String> = rows.iter().filter_map(|(cur, c)| cur.clone().map(|o| (o, c.name.clone()))).collect();
    let fix = |list: &[String]| -> Option<Vec<String>> { list.iter().map(|n| rename.get(n).cloned()).collect() };
    spec.indexes = spec.indexes.iter().filter_map(|i| fix(&i.columns).map(|columns| IndexInfo { columns, ..i.clone() })).collect();
    spec.foreign_keys = spec.foreign_keys.iter().filter_map(|f| fix(&f.columns).map(|columns| FkInfo { columns, ..f.clone() })).collect();
    spec.columns = rows.into_iter().map(|(_, c)| c).collect();
}

// ---------- the picture (SVG and PNG) ----------

struct SBox {
    name: String,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    /// name, type, pk, fk, nullable
    cols: Vec<(String, String, bool, bool, bool)>,
    more: usize,
    mark: Option<Mark>,
}

struct SLine {
    /// start, two control points, end (a little before the box, where the arrow goes)
    p: [(f32, f32); 4],
    title: String,
}

struct Scene {
    boxes: Vec<SBox>,
    lines: Vec<SLine>,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
}

fn short_type(t: &str) -> String {
    if t.chars().count() > 22 {
        format!("{}…", t.chars().take(21).collect::<String>())
    } else {
        t.to_string()
    }
}

fn scene(model: &ErModel, layout: &HashMap<String, (f32, f32)>, marks: &HashMap<String, Mark>) -> Scene {
    let size: HashMap<String, (f32, f32)> = model.tables.iter().map(|t| (t.name.clone(), (box_width(t), box_height(t)))).collect();
    let pos = |n: &str| layout.get(n).copied().unwrap_or((0.0, 0.0));
    let anchor = |table: &str, column: &str, right: bool| -> (f32, f32) {
        let t = model.tables.iter().find(|t| t.name == table);
        let i = t.and_then(|t| t.columns.iter().position(|c| c.name == column)).unwrap_or(0).min(MAX_COLS);
        let (x, y) = pos(table);
        (if right { x + size.get(table).map(|s| s.0).unwrap_or(0.0) } else { x }, y + HEAD + i as f32 * ROW + ROW / 2.0)
    };
    let mut lines = Vec::new();
    for r in &model.relations {
        if !size.contains_key(&r.from) || !size.contains_key(&r.to) {
            continue;
        }
        let (a, b) = (pos(&r.from), pos(&r.to));
        let (aw, bw) = (size[&r.from].0, size[&r.to].0);
        let c0 = r.columns.first().cloned().unwrap_or_default();
        let c1 = r.ref_columns.first().cloned().unwrap_or_default();
        let p = if r.from == r.to {
            let (f, t) = (anchor(&r.from, &c0, true), anchor(&r.to, &c1, true));
            [f, (f.0 + 60.0, f.1), (t.0 + 60.0, t.1), (t.0 + 7.0, t.1)]
        } else if a.0 + aw + 30.0 < b.0 || b.0 + bw + 30.0 < a.0 {
            let fwd = a.0 + aw + 30.0 < b.0;
            let (f, t) = (anchor(&r.from, &c0, fwd), anchor(&r.to, &c1, !fwd));
            let dir = if t.0 > f.0 { 1.0 } else { -1.0 };
            let bend = ((t.0 - f.0).abs() / 2.0).max(40.0);
            [f, (f.0 + dir * bend, f.1), (t.0 - dir * bend, t.1), (t.0 - dir * 7.0, t.1)]
        } else {
            // the boxes overlap sideways: go around on the right of both
            let (f, t) = (anchor(&r.from, &c0, true), anchor(&r.to, &c1, true));
            let out = f.0.max(t.0) + 50.0;
            [f, (out, f.1), (out, t.1), (t.0 + 7.0, t.1)]
        };
        lines.push(SLine { p, title: format!("{}: {}({}) → {}({})", r.name, r.from, r.columns.join(", "), r.to, r.ref_columns.join(", ")) });
    }
    let (mut x1, mut y1, mut x2, mut y2) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    let mut boxes = Vec::new();
    for t in &model.tables {
        let (x, y) = pos(&t.name);
        let (w, h) = size[&t.name];
        x1 = x1.min(x);
        y1 = y1.min(y);
        x2 = x2.max(x + w);
        y2 = y2.max(y + h);
        boxes.push(SBox { name: t.name.clone(), x, y, w, h, cols: t.columns.iter().take(MAX_COLS).map(|c| (c.name.clone(), short_type(&c.type_), c.pk, c.fk, c.nullable)).collect(), more: t.columns.len().saturating_sub(MAX_COLS), mark: marks.get(&t.name).copied() });
    }
    for l in &lines {
        for p in &l.p {
            x2 = x2.max(p.0 + 10.0);
        }
    }
    Scene { boxes, lines, x1, y1, x2, y2 }
}

fn svg_text(sc: &Scene) -> String {
    let mut lines = String::new();
    for l in &sc.lines {
        let [f, a, b, t] = l.p;
        lines.push_str(&format!(r#"<path class="er-line" d="M{},{} C{},{} {},{} {},{}" marker-end="url(#er-arrow)"><title>{}</title></path>"#, f.0, f.1, a.0, a.1, b.0, b.1, t.0, t.1, esc(&l.title)));
    }
    let mut tables = String::new();
    for bx in &sc.boxes {
        let mut cols = String::new();
        for (i, (name, ty, pk, fk, nullable)) in bx.cols.iter().enumerate() {
            let cy = HEAD + i as f32 * ROW + ROW / 2.0 + 4.0;
            cols.push_str(&format!(
                r#"<text class="er-col{}{}" x="10" y="{cy}"><tspan class="er-mark">{}</tspan> {}</text><text class="er-type" x="{}" y="{cy}" text-anchor="end">{}{}</text>"#,
                if *pk { " pk" } else { "" },
                if *fk { " fk" } else { "" },
                if *pk { "◆" } else if *fk { "◇" } else { "·" },
                esc(name),
                bx.w - 8.0,
                esc(ty),
                if *nullable { "" } else { " !" }
            ));
        }
        if bx.more > 0 {
            cols.push_str(&format!(r#"<text class="er-type" x="10" y="{}">… {} more columns</text>"#, HEAD + MAX_COLS as f32 * ROW + ROW / 2.0 + 4.0, bx.more));
        }
        let class = match bx.mark {
            Some(Mark::New) => "er-box er-new",
            Some(Mark::Dropped) => "er-box er-drop",
            Some(Mark::Edited) => "er-box er-edit",
            None => "er-box",
        };
        tables.push_str(&format!(r#"<g transform="translate({},{})"><rect class="{class}" width="{}" height="{}"/><rect class="er-head" width="{}" height="{HEAD}"/><text class="er-name" x="10" y="{}">{}</text>{cols}</g>"#, bx.x, bx.y, bx.w, bx.h, bx.w, HEAD / 2.0 + 4.5, esc(&bx.name)));
    }
    let css = ".er-box{fill:#1a1d29;stroke:#4b5270;stroke-width:2}.er-new{stroke:#4ade80}.er-edit{stroke:#facc15}.er-drop{stroke:#f87171;stroke-dasharray:6 4}.er-head{fill:#2f3448}.er-name{font:700 13px Consolas,monospace;fill:#e6e8f0}.er-col{font:12px Consolas,monospace;fill:#cbd5e1}.er-col.pk{fill:#fde68a}.er-col.fk{fill:#93c5fd}.er-type{font:11px Consolas,monospace;fill:#8b90a5}.er-line{fill:none;stroke:#7c86a8;stroke-width:1.5}.er-arrow{fill:#7c86a8}";
    let (bw, bh) = (sc.x2 - sc.x1 + 40.0, sc.y2 - sc.y1 + 40.0);
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{}" height="{}" viewBox="{} {} {bw} {bh}"><style>{css}</style><defs><marker id="er-arrow" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="9" markerHeight="9" orient="auto-start-reverse"><path d="M0,1 L10,5 L0,9 z" class="er-arrow"/></marker></defs><rect x="{}" y="{}" width="100%" height="100%" fill="#12141c"/><g>{lines}</g><g>{tables}</g></svg>"##,
        bw.ceil(),
        bh.ceil(),
        sc.x1 - 20.0,
        sc.y1 - 20.0,
        sc.x1 - 20.0,
        sc.y1 - 20.0
    )
}

/// The same picture as a PNG, twice the size when it stays reasonable.
fn png_bytes(sc: &Scene) -> Result<Vec<u8>, String> {
    let (bw, bh) = (sc.x2 - sc.x1 + 40.0, sc.y2 - sc.y1 + 40.0);
    let k: f32 = if bw * bh * 4.0 <= 24e6 { 2.0 } else { 1.0 };
    if bw * k * bh * k > 60e6 {
        return Err("The diagram is too large for a PNG: save it as SVG.".into());
    }
    let hex = |h: &str| -> png::Rgb {
        let p = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).unwrap_or(0);
        [p(1), p(3), p(5)]
    };
    let (w, h) = ((bw * k).ceil() as usize, (bh * k).ceil() as usize);
    let mut c = png::Canvas::new(w.max(1), h.max(1), hex("#12141c"));
    let ox = |x: f32| (x - sc.x1 + 20.0) * k;
    let oy = |y: f32| (y - sc.y1 + 20.0) * k;
    let fs = k as usize;
    let line = hex("#7c86a8");
    for l in &sc.lines {
        let p = l.p.map(|(x, y)| (ox(x), oy(y)));
        c.curve(p, 1.5 * k, line);
        // the arrow at the end, along the last bit of the curve
        let (dx, dy) = (p[3].0 - p[2].0, p[3].1 - p[2].1);
        let len = (dx * dx + dy * dy).sqrt().max(0.001);
        let (ux, uy) = (dx / len, dy / len);
        let tip = (p[3].0 + ux * 7.0 * k, p[3].1 + uy * 7.0 * k);
        let base = (tip.0 - ux * 10.0 * k, tip.1 - uy * 10.0 * k);
        c.triangle(tip, (base.0 - uy * 4.5 * k, base.1 + ux * 4.5 * k), (base.0 + uy * 4.5 * k, base.1 - ux * 4.5 * k), line);
    }
    let glyph_h = 7.0 * k;
    let adv = png::ADVANCE as f32 * k;
    for bx in &sc.boxes {
        let (x, y, bw, bh) = (ox(bx.x), oy(bx.y), bx.w * k, bx.h * k);
        c.fill_rect(x, y, bw, bh, hex("#1a1d29"));
        c.fill_rect(x, y, bw, HEAD * k, hex("#2f3448"));
        let border = match bx.mark {
            Some(Mark::New) => hex("#4ade80"),
            Some(Mark::Edited) => hex("#facc15"),
            Some(Mark::Dropped) => hex("#f87171"),
            None => hex("#4b5270"),
        };
        c.stroke_rect(x, y, bw, bh, 2.0 * k / 2.0 + 0.5, border);
        let fit = |s: &str, room: f32| -> String {
            let n = (room / adv).floor().max(1.0) as usize;
            if s.chars().count() > n {
                format!("{}..", s.chars().take(n.saturating_sub(2)).collect::<String>())
            } else {
                s.to_string()
            }
        };
        let name = fit(&bx.name, bw - 20.0 * k);
        let ty = y + (HEAD * k - glyph_h) / 2.0;
        c.text(x + 10.0 * k, ty, &name, fs, hex("#e6e8f0"));
        c.text(x + 10.0 * k + 1.0, ty, &name, fs, hex("#e6e8f0"));
        for (i, (name, typ, pk, fk, nullable)) in bx.cols.iter().enumerate() {
            let ry = y + (HEAD + i as f32 * ROW) * k;
            let ty = ry + (ROW * k - glyph_h) / 2.0;
            let mid = ry + ROW * k / 2.0;
            let color = if *pk { hex("#fde68a") } else if *fk { hex("#93c5fd") } else { hex("#cbd5e1") };
            if *pk || *fk {
                c.diamond(x + 13.0 * k, mid, 3.5 * k, *pk, color);
            } else {
                c.fill_rect(x + 12.0 * k, mid - k, 2.0 * k, 2.0 * k, color);
            }
            let t = format!("{typ}{}", if *nullable { "" } else { " !" });
            let t = t.replace('…', "..");
            let tw = t.chars().count() as f32 * adv;
            c.text(x + bw - 8.0 * k - tw, ty, &t, fs, hex("#8b90a5"));
            c.text(x + 22.0 * k, ty, &fit(name, bw - 40.0 * k - tw), fs, color);
        }
        if bx.more > 0 {
            let ry = y + (HEAD + MAX_COLS as f32 * ROW) * k + (ROW * k - glyph_h) / 2.0;
            c.text(x + 10.0 * k, ry, &format!(".. {} more columns", bx.more), fs, hex("#8b90a5"));
        }
    }
    Ok(c.png())
}

// ---------- the tab ----------

#[derive(Default)]
struct St {
    model: Option<ErModel>,
    pending: Pending,
    layout: HashMap<String, (f32, f32)>,
    nodes: HashMap<i32, String>,
    /// pin -> (table, column)
    pins: HashMap<i32, (String, String)>,
    /// link -> the relation it draws
    links: HashMap<i32, ErRel>,
    building: bool,
    loaded: bool,
}

pub struct ErTab {
    id: String,
    conn: String,
    ctx: Ctx,
    root: Rid,
    graph: Rid,
    st: RefCell<St>,
}

thread_local! {
    static TABS: RefCell<HashMap<String, Rc<ErTab>>> = RefCell::new(HashMap::new());
}

fn tab(id: &str) -> Option<Rc<ErTab>> {
    TABS.with(|m| m.borrow().get(id).cloned())
}

fn init_actions() {
    thread_local! { static DONE: Cell<bool> = const { Cell::new(false) }; }
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    let bind = |name: &str, f: fn(&Rc<ErTab>)| {
        rt::on_arg(name, move |id, _| {
            if let Some(t) = tab(id) {
                f(&t);
            }
        });
    };
    bind("sqler.refresh", |t| t.refresh());
    bind("sqler.connect", |t| {
        if menu::connect(&t.conn) {
            t.refresh();
        }
    });
    bind("sqler.auto", |t| {
        let layout = t.effective().map(|(m, _)| auto_layout(&m));
        if let Some(l) = layout {
            t.st.borrow_mut().layout = l;
            t.draw();
            unsafe { Rnode_graph_frame_all(t.graph) };
            t.save();
        }
    });
    bind("sqler.fit", |t| {
        unsafe { Rnode_graph_frame_all(t.graph) };
        t.save();
    });
    bind("sqler.in", |t| t.zoom(1.25));
    bind("sqler.out", |t| t.zoom(0.8));
    bind("sqler.svg", |t| t.export(false));
    bind("sqler.png", |t| t.export(true));
    bind("sqler.add", |t| {
        let t = t.clone();
        rt::later(0.0, move || t.table_dialog(None, None));
    });
    bind("sqler.review", |t| {
        let t = t.clone();
        rt::later(0.0, move || t.review());
    });
    bind("sqler.discard", |t| {
        let n = t.st.borrow().pending.count();
        if n > 0 && kit::confirm_action("Discard the changes", &format!("Forget the {} that were not applied?", kit::plural(n, "change", "changes")), "Discard", true) {
            t.st.borrow_mut().pending = Pending::default();
            t.changed();
        }
    });
}

fn tab_of(d: *mut c_void) -> Option<Rc<ErTab>> {
    let id = unsafe { &*(d as *const String) };
    tab(id)
}

unsafe extern "C" fn connect_cb(_g: Rid, out: i32, inp: i32, d: *mut c_void) -> i32 {
    // a relation is drawn from a column to a column of another table, while the diagram can be edited
    let Some(t) = tab_of(d) else { return 0 };
    if t.read_only() {
        return 0;
    }
    let s = t.st.borrow();
    (s.pins.contains_key(&out) && s.pins.contains_key(&inp)) as i32
}

unsafe extern "C" fn linked_cb(g: Rid, link: i32, d: *mut c_void) {
    let Some(t) = tab_of(d) else { return };
    if t.st.borrow().building {
        return;
    }
    let (out, inp) = (Rnode_graph_get_link_output(g, link), Rnode_graph_get_link_input(g, link));
    let ends = {
        let s = t.st.borrow();
        (s.pins.get(&out).cloned(), s.pins.get(&inp).cloned())
    };
    rt::later(0.0, move || {
        if let (Some((ft, fc)), Some((tt, tc))) = ends {
            t.relation_dialog(&ft, &fc, &tt, &tc, None);
        }
        t.draw();
    });
}

unsafe extern "C" fn moved_cb(_g: Rid, node: i32, d: *mut c_void) {
    let Some(t) = tab_of(d) else { return };
    let name = t.st.borrow().nodes.get(&node).cloned();
    if let Some(name) = name {
        let (mut x, mut y) = (0.0, 0.0);
        Rnode_graph_get_node_position(t.graph, node, &mut x, &mut y);
        t.st.borrow_mut().layout.insert(name, (x.round(), y.round()));
        t.save();
    }
}

unsafe extern "C" fn activated_cb(_g: Rid, node: i32, d: *mut c_void) {
    let Some(t) = tab_of(d) else { return };
    let name = t.st.borrow().nodes.get(&node).cloned();
    if let Some(name) = name {
        rt::later(0.0, move || {
            // a table that is only in the diagram is edited; one of the database opens
            if t.st.borrow().pending.created.iter().any(|c| c.name == name) {
                t.table_dialog(Some(&name), None);
            } else {
                menu::open_table(&t.conn, &t.ctx.named(&name), "table", None, false, Ctx::default());
            }
        });
    }
}

unsafe extern "C" fn unlinked_cb(_g: Rid, link: i32, d: *mut c_void) {
    // a line pulled away: delete that relation (after asking), else it comes back
    let Some(t) = tab_of(d) else { return };
    if t.st.borrow().building {
        return;
    }
    let rel = t.st.borrow().links.get(&link).cloned();
    rt::later(0.0, move || {
        if let Some(r) = rel {
            if !t.read_only() {
                t.delete_relation(&r);
            }
        }
        if !t.st.borrow().building {
            t.draw();
        }
    });
}

unsafe extern "C" fn removed_cb(_g: Rid, node: i32, d: *mut c_void) {
    let Some(t) = tab_of(d) else { return };
    let name = t.st.borrow().nodes.get(&node).cloned();
    rt::later(0.0, move || {
        if let Some(n) = name {
            t.delete_table(&n);
        }
        t.draw();
    });
}

unsafe extern "C" fn context_cb(g: Rid, node: i32, x: f32, y: f32, d: *mut c_void) {
    let Some(t) = tab_of(d) else { return };
    let link = if node == 0 { Rnode_graph_get_link_at(g, x, y) } else { 0 };
    let name = t.st.borrow().nodes.get(&node).cloned();
    let rel = t.st.borrow().links.get(&link).cloned();
    let (mut cx, mut cy) = (0.0, 0.0);
    Rnode_graph_to_canvas(g, x, y, &mut cx, &mut cy);
    rt::later(0.0, move || t.context(name, rel, (cx, cy)));
}

impl ErTab {
    pub fn new(conn: &str, ctx: Ctx) -> Rc<ErTab> {
        init_actions();
        let id = format!("er-{}", records::uuid());
        let c = menu::conn(conn);
        let place = [ctx.db.clone(), ctx.schema.clone()].into_iter().flatten().collect::<Vec<_>>().join(".");
        let xml = format!(
            r#"<VBox Spacing="0">
  <WrapBox Spacing="6" Slot.Padding="8,6">
    <Label Text="●" Color="{}" Slot.VAlign="Center"/><Label Text="{}" TextSize="15" Slot.VAlign="Center"/><Label Name="sqler.info" Class="muted" Text="" Slot.VAlign="Center"/>
    <TextInput Name="sqler.find" Placeholder="Find a table" Width="160"/>
    <Button Text="+ Table" Tooltip="Add a table to the diagram (created when you apply the changes)" OnClicked="sqler.add:{id}"/>
    <Button Name="sqler.review" Text="Review changes" Style="Primary" Visibility="Collapsed" Tooltip="Show the statements of the changes and apply them" OnClicked="sqler.review:{id}"/>
    <Button Name="sqler.discard" Text="Discard" Visibility="Collapsed" Tooltip="Forget the changes not applied" OnClicked="sqler.discard:{id}"/>
    <Button Text="Auto layout" Tooltip="Arrange the tables again" OnClicked="sqler.auto:{id}"/>
    <Button Text="Fit" Tooltip="Show everything" OnClicked="sqler.fit:{id}"/>
    <Button Text="−" Tooltip="Zoom out" OnClicked="sqler.out:{id}"/>
    <Button Text="+" Tooltip="Zoom in" OnClicked="sqler.in:{id}"/>
    <Button Text="SVG" Tooltip="Save the diagram as an SVG image" OnClicked="sqler.svg:{id}"/>
    <Button Text="PNG" Tooltip="Save the diagram as a PNG image" OnClicked="sqler.png:{id}"/>
    <Button Text="Refresh" OnClicked="sqler.refresh:{id}"/>
  </WrapBox>
  <Label Name="sqler.hint" Class="muted" Wrap="true" Text="Right-click a table to edit or delete it · drag from the dot right of a column to a column of another table for a new relation · pull a line away to delete it." Slot.Padding="10,0,10,4"/>
  <Overlay Slot.Fill="1">
    <NodeGraph Name="sqler.graph" Flow="false"/>
    <VBox Name="sqler.msg" Spacing="8" Slot.HAlign="Center" Slot.VAlign="Center"/>
  </Overlay>
</VBox>"#,
            esc(&c.as_ref().map(|c| c.color.clone()).unwrap_or_else(|| "#94a3b8".into())),
            esc(&if place.is_empty() { c.map(|c| c.name).unwrap_or_default() } else { place })
        );
        let root = widget_from_xml(&xml);
        let graph = find(root, "sqler.graph");
        let t = Rc::new(ErTab { id: id.clone(), conn: conn.into(), ctx, root, graph, st: RefCell::new(St::default()) });
        TABS.with(|m| m.borrow_mut().insert(id.clone(), t.clone()));
        let data = Box::into_raw(Box::new(id.clone())) as *mut c_void;
        unsafe {
            Rnode_graph_set_connect_callback(graph, Some(connect_cb), data);
            Rnode_graph_set_linked_callback(graph, Some(linked_cb), data);
            Rnode_graph_set_moved_callback(graph, Some(moved_cb), data);
            Rnode_graph_set_activated_callback(graph, Some(activated_cb), data);
            Rnode_graph_set_unlinked_callback(graph, Some(unlinked_cb), data);
            Rnode_graph_set_removed_callback(graph, Some(removed_cb), data);
            Rnode_graph_set_context_callback(graph, Some(context_cb), data);
        }
        let tid = id.clone();
        ui::on_text_changed(find(root, "sqler.find"), move |q| {
            if let Some(t) = tab(&tid) {
                t.find(&q);
            }
        });
        t
    }

    pub fn matches(&self, conn: &str, ctx: &Ctx) -> bool {
        self.conn == conn && self.ctx.db_str() == ctx.db_str() && self.ctx.schema_str() == ctx.schema_str()
    }

    fn scope(&self) -> String {
        format!("{}/{}", self.ctx.db_str(), self.ctx.schema_str())
    }

    fn read_only(&self) -> bool {
        manager::live(&self.conn).map(|l| l.read_only()).unwrap_or(false)
    }

    /// Refuses an edit on a read-only connection (true: refused).
    fn refuse(&self) -> bool {
        if self.read_only() {
            crate::views::toast("This connection is read-only: the diagram can be looked at, not changed.");
            return true;
        }
        if !menu::is_connected(&self.conn) {
            crate::views::toast("Connect first.");
            return true;
        }
        false
    }

    fn message(&self, xml: &str) {
        let m = find(self.root, "sqler.msg");
        ui::clear(m);
        if !xml.is_empty() {
            ui::add_xml(m, xml);
        }
        ui::visible(m, !xml.is_empty());
    }

    fn refresh(&self) {
        if !menu::is_connected(&self.conn) {
            unsafe { Rnode_graph_clear(self.graph) };
            return self.message(&format!(r#"<VBox Spacing="8"><Label Class="muted" Text="Not connected." Slot.HAlign="Center"/><Button Text="Connect" Style="Primary" OnClicked="sqler.connect:{}" Slot.HAlign="Center"/></VBox>"#, self.id));
        }
        self.message(&crate::views::loading_xml("Loading the tables…"));
        let (conn, ctx, tid, scope) = (self.conn.clone(), self.ctx.clone(), self.id.clone(), self.scope());
        let conn2 = conn.clone();
        kit::bg(
            move || (manager::er(&conn, &ctx), records::er_layout(&conn2, &scope)),
            move |(r, saved)| {
                let Some(t) = tab(&tid) else { return };
                match r {
                    Ok(model) => t.loaded(model, saved),
                    Err(e) => t.message(&format!(r#"<Label Class="bad" Text="{}" Wrap="true"/>"#, esc(&e.message))),
                }
            },
        );
    }

    fn loaded(&self, model: ErModel, saved: Option<J>) {
        // edits kept with the layout come back once
        if self.st.borrow().pending.is_empty() && !self.st.borrow().loaded {
            if let Some(p) = saved.as_ref().map(|s| &s["pending"]).filter(|p| p.is_object()) {
                self.st.borrow_mut().pending = Pending::from_json(p);
            }
        }
        let pending = self.st.borrow().pending.clone();
        let (effective, _) = apply_pending(&model, &pending);
        let auto = auto_layout(&effective);
        let known = self.st.borrow().layout.clone();
        // remembered places win; tables that are new since then get their automatic place
        let layout: HashMap<String, (f32, f32)> = effective
            .tables
            .iter()
            .map(|tb| {
                let p = known.get(&tb.name).copied().or_else(|| saved.as_ref().and_then(|s| s["tables"][&tb.name].as_object().map(|o| (o.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32, o.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32))));
                (tb.name.clone(), p.unwrap_or_else(|| auto.get(&tb.name).copied().unwrap_or((40.0, 40.0))))
            })
            .collect();
        let first = !self.st.borrow().loaded;
        {
            let mut s = self.st.borrow_mut();
            s.model = Some(model);
            s.layout = layout;
            s.loaded = true;
        }
        self.changed();
        if self.st.borrow().model.as_ref().is_some_and(|m| m.tables.is_empty()) && pending.created.is_empty() {
            self.message(r#"<Label Class="muted" Text="There are no tables here yet. + Table adds one."/>"#);
        } else {
            self.message("");
        }
        if first {
            match saved.as_ref().map(|s| s["view"].clone()).filter(|v| v.is_object()) {
                Some(v) => self.apply_view(&v),
                None => unsafe { Rnode_graph_frame_all(self.graph) },
            }
        }
    }

    /// The diagram with the pending edits.
    fn effective(&self) -> Option<(ErModel, HashMap<String, Mark>)> {
        let s = self.st.borrow();
        s.model.as_ref().map(|m| apply_pending(m, &s.pending))
    }

    /// After an edit: the info line, the buttons, the drawing, the saved layout.
    fn changed(&self) {
        let n = self.st.borrow().pending.count();
        if let Some((m, _)) = self.effective() {
            let mut info = format!("{} · {}", kit::plural(m.tables.len(), "table", "tables"), kit::plural(m.relations.len(), "foreign key", "foreign keys"));
            if n > 0 {
                info.push_str(&format!(" · {} not applied", kit::plural(n, "change", "changes")));
            }
            ui::set_text(find(self.root, "sqler.info"), &info);
        }
        let review = find(self.root, "sqler.review");
        ui::set_text(review, &format!("Review changes ({n})"));
        ui::visible(review, n > 0);
        ui::visible(find(self.root, "sqler.discard"), n > 0);
        ui::visible(find(self.root, "sqler.hint"), !self.read_only());
        self.draw();
        self.save();
    }

    fn draw(&self) {
        let Some((model, marks)) = self.effective() else { return };
        let layout = self.st.borrow().layout.clone();
        self.st.borrow_mut().building = true;
        let g = self.graph;
        unsafe { Rnode_graph_clear(g) };
        let mut nodes = HashMap::new();
        let mut pin_of = HashMap::new();
        // (table, column) -> (input pin, output pin)
        let mut pins: HashMap<(String, String), (i32, i32)> = HashMap::new();
        let head = kit::theme(R_COLOR_ACCENT);
        let editable = !self.read_only();
        for t in &model.tables {
            let (x, y) = layout.get(&t.name).copied().unwrap_or((40.0, 40.0));
            let node = unsafe { Rnode_graph_add_node(g, cstr(&t.name).as_ptr(), x, y) };
            let mark = marks.get(&t.name).copied();
            let color = match mark {
                Some(Mark::New) => kit::theme(R_COLOR_SUCCESS),
                Some(Mark::Edited) => kit::theme(R_COLOR_WARNING),
                Some(Mark::Dropped) => kit::theme(R_COLOR_DANGER),
                None => head,
            };
            unsafe {
                Rnode_graph_set_node_name(g, node, cstr(&t.name).as_ptr());
                Rnode_graph_set_node_deletable(g, node, (editable && mark != Some(Mark::Dropped)) as i32);
                Rnode_graph_set_node_color(g, node, color.0, color.1, color.2);
                Rnode_graph_set_node_shown(g, node);
                if let Some(m) = mark {
                    let badge = match m {
                        Mark::New => "new",
                        Mark::Edited => "edited",
                        Mark::Dropped => "drop",
                    };
                    Rnode_graph_set_node_badge(g, node, cstr(badge).as_ptr());
                }
            }
            nodes.insert(node, t.name.clone());
            for c in t.columns.iter().take(MAX_COLS) {
                let mark = if c.pk { "◆" } else if c.fk { "◇" } else { "·" };
                let label = format!("{mark} {}   {}{}", c.name, short_type(&c.type_), if c.nullable { "" } else { " !" });
                let input = unsafe { Rnode_graph_add_input(g, node, cstr(&label).as_ptr(), cstr("").as_ptr()) };
                let output = unsafe { Rnode_graph_add_output(g, node, cstr("").as_ptr(), cstr("").as_ptr()) };
                unsafe { Rnode_graph_set_pin_multiple(g, input, 1) };
                pins.insert((t.name.clone(), c.name.clone()), (input, output));
                pin_of.insert(input, (t.name.clone(), c.name.clone()));
                pin_of.insert(output, (t.name.clone(), c.name.clone()));
            }
            if t.columns.len() > MAX_COLS {
                unsafe { Rnode_graph_add_input(g, node, cstr(&format!("… {} more columns", t.columns.len() - MAX_COLS)).as_ptr(), cstr("").as_ptr()) };
            }
        }
        let mut links = HashMap::new();
        for r in &model.relations {
            let from = pins.get(&(r.from.clone(), r.columns.first().cloned().unwrap_or_default()));
            let to = pins.get(&(r.to.clone(), r.ref_columns.first().cloned().unwrap_or_default()));
            if let (Some(f), Some(t)) = (from, to) {
                let link = unsafe { Rnode_graph_connect(g, f.1, t.0) };
                if link != 0 {
                    unsafe { Rnode_graph_set_link_shown(g, link) };
                    links.insert(link, r.clone());
                }
            }
        }
        let mut s = self.st.borrow_mut();
        s.nodes = nodes;
        s.pins = pin_of;
        s.links = links;
        s.building = false;
    }

    fn find(&self, q: &str) {
        let q = q.trim().to_lowercase();
        unsafe { Rnode_graph_clear_selection(self.graph) };
        if q.is_empty() {
            return;
        }
        let nodes = self.st.borrow().nodes.clone();
        let mut hits: Vec<(&i32, &String)> = nodes.iter().filter(|(_, n)| n.to_lowercase().contains(&q)).collect();
        hits.sort_by(|a, b| a.1.cmp(b.1));
        for (n, _) in &hits {
            unsafe { Rnode_graph_select_node(self.graph, **n, 1) };
        }
        // bring the first match to the middle
        if let Some((n, _)) = hits.first() {
            unsafe {
                let (mut x, mut y, mut w, mut h) = (0.0, 0.0, 0.0, 0.0);
                Rnode_graph_get_node_position(self.graph, **n, &mut x, &mut y);
                Rnode_graph_get_node_size(self.graph, **n, &mut w, &mut h);
                let (mut cx, mut cy, mut k) = (0.0, 0.0, 1.0);
                Rnode_graph_get_view(self.graph, &mut cx, &mut cy, &mut k);
                Rnode_graph_set_view(self.graph, x + w / 2.0, y + h / 2.0, k);
            }
        }
    }

    fn zoom(&self, factor: f32) {
        unsafe {
            let (mut cx, mut cy, mut k) = (0.0, 0.0, 1.0);
            Rnode_graph_get_view(self.graph, &mut cx, &mut cy, &mut k);
            Rnode_graph_set_view(self.graph, cx, cy, (k * factor).clamp(0.15, 2.5));
        }
        self.save();
    }

    fn canvas_size(&self) -> (f32, f32) {
        let (mut x, mut y, mut w, mut h) = (0.0, 0.0, 0.0, 0.0);
        unsafe { Rwidget_get_rect(self.graph, &mut x, &mut y, &mut w, &mut h) };
        (if w > 0.0 { w } else { 800.0 }, if h > 0.0 { h } else { 500.0 })
    }

    /// The view as the Electron app keeps it: a translation and a scale of the canvas.
    fn apply_view(&self, v: &J) {
        let (w, h) = self.canvas_size();
        let k = v["k"].as_f64().unwrap_or(1.0) as f32;
        let (tx, ty) = (v["x"].as_f64().unwrap_or(0.0) as f32, v["y"].as_f64().unwrap_or(0.0) as f32);
        let k = if k > 0.0 { k } else { 1.0 };
        unsafe { Rnode_graph_set_view(self.graph, (w / 2.0 - tx) / k, (h / 2.0 - ty) / k, k) };
    }

    /// The layout as the Electron app keeps it, and the edits not applied yet ("pending", ours only).
    fn save(&self) {
        if !self.st.borrow().loaded {
            return;
        }
        let (cx, cy, k) = unsafe {
            let (mut cx, mut cy, mut k) = (0.0, 0.0, 1.0);
            Rnode_graph_get_view(self.graph, &mut cx, &mut cy, &mut k);
            (cx, cy, k)
        };
        let (w, h) = self.canvas_size();
        let s = self.st.borrow();
        let tables: serde_json::Map<String, J> = s.layout.iter().map(|(n, (x, y))| (n.clone(), json!({ "x": x, "y": y }))).collect();
        let mut layout = json!({ "tables": tables, "view": { "x": w / 2.0 - cx * k, "y": h / 2.0 - cy * k, "k": k } });
        if !s.pending.is_empty() {
            layout["pending"] = s.pending.to_json();
        }
        drop(s);
        records::save_er_layout(&self.conn, &self.scope(), Some(layout));
    }

    // ----- editing -----

    /// The structure of a table to edit: its pending version, else loaded from the database (with `orig` set).
    fn spec_of(&self, name: &str) -> Option<TableInfo> {
        {
            let s = self.st.borrow();
            if let Some(t) = s.pending.created.iter().find(|t| t.name == name) {
                return Some(t.clone());
            }
            if let Some(t) = s.pending.altered.values().find(|t| t.name == name) {
                return Some(t.clone());
            }
        }
        let (c, x) = (self.conn.clone(), self.ctx.named(name));
        match kit::wait(move || manager::table(&c, &x)) {
            Ok(mut t) => {
                for c in &mut t.columns {
                    c.orig = Some(c.name.clone());
                }
                for i in &mut t.indexes {
                    i.orig = Some(i.name.clone());
                }
                for f in &mut t.foreign_keys {
                    f.orig = Some(f.name.clone());
                }
                t.indexes.retain(|i| !i.primary);
                Some(t)
            }
            Err(e) => {
                crate::views::toast_error(&e.message);
                None
            }
        }
    }

    /// Keeps an edited table: `shown` is its name in the diagram before the edit.
    fn store(&self, shown: &str, spec: TableInfo) {
        let mut s = self.st.borrow_mut();
        if let Some(t) = s.pending.created.iter_mut().find(|t| t.name == shown) {
            *t = spec;
            return;
        }
        let key = s.pending.altered.iter().find(|(_, v)| v.name == shown).map(|(k, _)| k.clone()).unwrap_or_else(|| shown.to_string());
        s.pending.altered.insert(key, spec);
    }

    /// Adds a table (name None) or edits the columns of one; at: where a new table goes on the canvas.
    pub fn table_dialog(self: &Rc<Self>, name: Option<&str>, at: Option<(f32, f32)>) {
        if self.refuse() {
            return;
        }
        let types: Vec<String> = menu::meta(&self.conn).map(|m| m.types.iter().map(|t| t.to_string()).collect()).unwrap_or_default();
        let spec = match name {
            Some(n) => match self.spec_of(n) {
                Some(s) => s,
                None => return,
            },
            None => TableInfo {
                kind: "table".into(),
                name: String::new(),
                columns: vec![ColumnInfo { name: "id".into(), type_: types.iter().find(|t| t.contains("int")).cloned().unwrap_or_else(|| "integer".into()), nullable: false, pk: true, ..Default::default() }],
                ..Default::default()
            },
        };
        let creating = name.is_none();
        let shown = spec.name.clone();
        // rows: (the column's name before the edit, the column as loaded)
        let rows: Rc<RefCell<Vec<(Option<String>, ColumnInfo)>>> = Rc::new(RefCell::new(spec.columns.iter().map(|c| (if creating { None } else { Some(c.name.clone()) }, c.clone())).collect()));
        let row_xml = {
            let types = types.clone();
            move |i: usize, c: &ColumnInfo| -> String {
                let mut list: Vec<String> = types.clone();
                if !c.type_.is_empty() && !list.iter().any(|t| t.eq_ignore_ascii_case(&c.type_)) {
                    list.insert(0, c.type_.clone());
                }
                if list.is_empty() {
                    list.push("text".into());
                }
                let at = list.iter().position(|t| t.eq_ignore_ascii_case(&c.type_)).unwrap_or(0);
                let refs: Vec<&str> = list.iter().map(|s| s.as_str()).collect();
                format!(
                    r#"<WrapBox Spacing="4"><TextInput Name="sqled.n{i}" Text="{}" Placeholder="column" Width="140"/>{}<TextInput Name="sqled.tc{i}" Placeholder="other type" Width="100"/><Checkbox Name="sqled.nn{i}" Text="NULL" Checked="{}" Slot.VAlign="Center"/><Checkbox Name="sqled.pk{i}" Text="Key" Checked="{}" Tooltip="Part of the primary key" Slot.VAlign="Center"/><TextInput Name="sqled.d{i}" Text="{}" Placeholder="default" Width="100"/><Checkbox Name="sqled.x{i}" Text="remove" Slot.VAlign="Center"/></WrapBox>"#,
                    esc(&c.name),
                    kit::combo_xml(&format!("sqled.t{i}"), &refs, at, r#"Width="150""#),
                    c.nullable,
                    c.pk,
                    esc(&c.default),
                )
            }
        };
        let mut rows_xml = String::new();
        for (i, (_, c)) in rows.borrow().iter().enumerate() {
            rows_xml.push_str(&row_xml(i, c));
        }
        let body = format!(
            r#"{}<Label Class="dim" Text="Columns: name, type (or another type written beside it), NULL allowed, primary key, default (SQL, e.g. 0 or 'x')"/><VBox Name="sqled.rows" Spacing="4">{rows_xml}</VBox>"#,
            kit::field("Table name", &format!(r#"<TextInput Name="sqled.name" Text="{}" Placeholder="new_table"/>"#, esc(&spec.name))),
        );
        let types2 = types.clone();
        let out: Rc<RefCell<Option<(String, Vec<(Option<String>, ColumnInfo)>)>>> = Rc::new(RefCell::new(None));
        let (rows2, out2) = (rows.clone(), out.clone());
        let taken: Vec<String> = self.effective().map(|(m, _)| m.tables.iter().map(|t| t.name.clone()).filter(|n| *n != shown).collect()).unwrap_or_default();
        let r = kit::dialog(
            if creating { "New table" } else { "Edit the table" },
            760,
            &body,
            &[("add", "+ Column", ""), ("ok", if creating { "Add to the diagram" } else { "Keep the changes" }, "primary")],
            "Cancel",
            |_| {},
            move |v, content| {
                if v == "add" {
                    let i = rows2.borrow().len();
                    let c = ColumnInfo { type_: types2.first().cloned().unwrap_or_else(|| "text".into()), nullable: true, ..Default::default() };
                    ui::add_xml(find(content, "sqled.rows"), &row_xml(i, &c));
                    rows2.borrow_mut().push((None, c));
                    return Step::Stay(None);
                }
                let name = kit::text_of(content, "sqled.name").trim().to_string();
                if let Err(e) = common::ident(&name, "Table name") {
                    return Step::Stay(Some(e.message));
                }
                if taken.iter().any(|t| t.eq_ignore_ascii_case(&name)) {
                    return Step::Stay(Some(format!("There is already a table {name}.")));
                }
                let mut cols: Vec<(Option<String>, ColumnInfo)> = Vec::new();
                for (i, (cur, base)) in rows2.borrow().iter().enumerate() {
                    if kit::checked(content, &format!("sqled.x{i}")) {
                        continue;
                    }
                    let cname = kit::text_of(content, &format!("sqled.n{i}")).trim().to_string();
                    if cname.is_empty() && cur.is_none() {
                        continue;
                    }
                    let custom = kit::text_of(content, &format!("sqled.tc{i}")).trim().to_string();
                    let picked = {
                        let w = find(content, &format!("sqled.t{i}"));
                        let sel = unsafe { Rcombo_box_get_selected(w) };
                        unsafe { text(Rcombo_box_get_item_text(w, sel)) }
                    };
                    let type_ = if custom.is_empty() { picked } else { custom };
                    if let Err(e) = common::ident(&cname, "Column name").and_then(|_| common::type_text(&type_)) {
                        return Step::Stay(Some(e.message));
                    }
                    let pk = kit::checked(content, &format!("sqled.pk{i}"));
                    let c = ColumnInfo { name: cname, type_, nullable: kit::checked(content, &format!("sqled.nn{i}")) && !pk, default: kit::text_of(content, &format!("sqled.d{i}")).trim().to_string(), pk, ..base.clone() };
                    cols.push((cur.clone(), c));
                }
                if cols.is_empty() {
                    return Step::Stay(Some("A table needs at least one column.".into()));
                }
                let mut seen = HashSet::new();
                if let Some((_, dup)) = cols.iter().find(|(_, c)| !seen.insert(c.name.to_lowercase())) {
                    return Step::Stay(Some(format!("Column \"{}\" is listed twice.", dup.name)));
                }
                *out2.borrow_mut() = Some((name, cols));
                Step::Close(1)
            },
        );
        let got = out.borrow_mut().take();
        if r != 1 {
            return;
        }
        let Some((new_name, cols)) = got else { return };
        let mut spec = spec;
        apply_columns(&mut spec, cols);
        spec.name = new_name.clone();
        if creating {
            let place = at.unwrap_or_else(|| {
                let (cx, cy, _) = unsafe {
                    let (mut cx, mut cy, mut k) = (0.0, 0.0, 1.0);
                    Rnode_graph_get_view(self.graph, &mut cx, &mut cy, &mut k);
                    (cx, cy, k)
                };
                (cx.round() - 90.0, cy.round() - 40.0)
            });
            let mut s = self.st.borrow_mut();
            s.layout.insert(new_name, place);
            s.pending.created.push(spec);
        } else {
            if new_name != shown {
                let p = self.st.borrow().layout.get(&shown).copied();
                if let Some(p) = p {
                    self.st.borrow_mut().layout.insert(new_name, p);
                }
            }
            self.store(&shown, spec);
        }
        self.changed();
    }

    /// A new relation from `ft.fc` to `tt.tc` (existing: edits that foreign key of `ft`).
    pub fn relation_dialog(self: &Rc<Self>, ft: &str, fc: &str, tt: &str, tc: &str, existing: Option<&ErRel>) {
        if self.refuse() {
            return;
        }
        let Some(mut spec) = self.spec_of(ft) else { return };
        let at = existing.and_then(|r| spec.foreign_keys.iter().position(|f| f.columns == r.columns && f.ref_table == r.to));
        let fk = at.map(|i| spec.foreign_keys[i].clone()).unwrap_or_else(|| FkInfo {
            name: format!("fk_{ft}_{tt}").chars().map(|c| if c.is_alphanumeric() || c == '_' { c } else { '_' }).collect(),
            columns: vec![fc.to_string()],
            ref_schema: self.ctx.schema.clone(),
            ref_table: tt.to_string(),
            ref_columns: vec![tc.to_string()],
            on_update: "NO ACTION".into(),
            on_delete: "NO ACTION".into(),
            orig: None,
        });
        let action = |a: &str| FK_ACTIONS.iter().position(|x| x.eq_ignore_ascii_case(a)).unwrap_or(0);
        let body = format!(
            r#"<Label Text="{}" Wrap="true"/>{}{}{}<Label Class="muted" Text="The foreign key is added to {} when you apply the changes." Wrap="true"/>"#,
            esc(&format!("{ft} ({}) → {tt} ({})", fk.columns.join(", "), fk.ref_columns.join(", "))),
            kit::field("Name", &format!(r#"<TextInput Name="sqlerd.name" Text="{}"/>"#, esc(&fk.name))),
            kit::field("On delete of the referenced row", &kit::combo_xml("sqlerd.del", &FK_ACTIONS, action(&fk.on_delete), r#"Width="180""#)),
            kit::field("On update of the referenced key", &kit::combo_xml("sqlerd.upd", &FK_ACTIONS, action(&fk.on_update), r#"Width="180""#)),
            esc(ft),
        );
        let out: Rc<RefCell<Option<FkInfo>>> = Rc::new(RefCell::new(None));
        let out2 = out.clone();
        let fk2 = fk.clone();
        let r = kit::dialog(if at.is_some() { "Edit the relation" } else { "New relation" }, 520, &body, &[("ok", "Keep", "primary")], "Cancel", |_| {}, move |_, content| {
            let name = kit::text_of(content, "sqlerd.name").trim().to_string();
            if let Err(e) = common::ident(&name, "Foreign key name") {
                return Step::Stay(Some(e.message));
            }
            let pick = |n: &str| FK_ACTIONS.get(kit::combo(content, n).max(0) as usize).copied().unwrap_or("NO ACTION").to_string();
            *out2.borrow_mut() = Some(FkInfo { name, on_delete: pick("sqlerd.del"), on_update: pick("sqlerd.upd"), ..fk2.clone() });
            Step::Close(1)
        });
        let got = out.borrow_mut().take();
        if r != 1 {
            return;
        }
        let Some(fk) = got else { return };
        match at {
            Some(i) => spec.foreign_keys[i] = fk,
            None => spec.foreign_keys.push(fk),
        }
        self.store(ft, spec);
        self.changed();
    }

    fn delete_relation(self: &Rc<Self>, r: &ErRel) {
        if !kit::confirm_action("Delete the relation", &format!("Delete the foreign key {} of {} ({} → {})? It goes when you apply the changes.", r.name, r.from, r.columns.join(", "), r.to), "Delete", true) {
            return;
        }
        let Some(mut spec) = self.spec_of(&r.from) else { return };
        spec.foreign_keys.retain(|f| !(f.columns == r.columns && f.ref_table == r.to));
        self.store(&r.from, spec);
        self.changed();
    }

    fn delete_table(self: &Rc<Self>, name: &str) {
        if self.refuse() {
            return;
        }
        if !kit::confirm_action("Delete the table", &format!("Delete {name} and all its rows? It goes when you apply the changes."), "Delete", true) {
            return;
        }
        {
            let mut s = self.st.borrow_mut();
            if let Some(i) = s.pending.created.iter().position(|t| t.name == name) {
                s.pending.created.remove(i);
                s.layout.remove(name);
            } else {
                let key = s.pending.altered.iter().find(|(_, v)| v.name == name).map(|(k, _)| k.clone()).unwrap_or_else(|| name.to_string());
                s.pending.dropped.insert(key);
            }
        }
        self.changed();
    }

    fn context(self: &Rc<Self>, table: Option<String>, rel: Option<ErRel>, at: (f32, f32)) {
        let mut items = Vec::new();
        let dropped = table.as_ref().is_some_and(|n| {
            let s = self.st.borrow();
            let key = s.pending.altered.iter().find(|(_, v)| &v.name == n).map(|(k, _)| k.clone()).unwrap_or_else(|| n.clone());
            s.pending.dropped.contains(&key)
        });
        let is_new = table.as_ref().is_some_and(|n| self.st.borrow().pending.created.iter().any(|t| &t.name == n));
        if let Some(n) = table {
            if dropped {
                let (t, n2) = (self.clone(), n.clone());
                items.push(kit::item("Keep this table (undo the delete)", move || {
                    {
                        let mut s = t.st.borrow_mut();
                        let key = s.pending.altered.iter().find(|(_, v)| v.name == n2).map(|(k, _)| k.clone()).unwrap_or_else(|| n2.clone());
                        s.pending.dropped.remove(&key);
                    }
                    t.changed();
                }));
            } else {
                let (t, n2) = (self.clone(), n.clone());
                items.push(kit::item("Edit the columns…", move || t.table_dialog(Some(&n2), None)));
                if !is_new {
                    let (t, n2) = (self.clone(), n.clone());
                    items.push(kit::item("Open the table", move || {
                        menu::open_table(&t.conn, &t.ctx.named(&n2), "table", None, false, Ctx::default());
                    }));
                }
                items.push(kit::sep());
                let (t, n2) = (self.clone(), n.clone());
                items.push(kit::item("Delete the table…", move || t.delete_table(&n2)));
            }
        } else if let Some(r) = rel {
            let (t, r2) = (self.clone(), r.clone());
            items.push(kit::item("Edit the relation…", move || {
                let (fc, tc) = (r2.columns.first().cloned().unwrap_or_default(), r2.ref_columns.first().cloned().unwrap_or_default());
                t.relation_dialog(&r2.from, &fc, &r2.to, &tc, Some(&r2));
            }));
            let t = self.clone();
            items.push(kit::item("Delete the relation…", move || {
                t.delete_relation(&r);
                t.draw();
            }));
        } else {
            let t = self.clone();
            items.push(kit::item("+ New table here…", move || t.table_dialog(None, Some(at))));
            let t = self.clone();
            items.push(kit::item("Show everything", move || unsafe { Rnode_graph_frame_all(t.graph) }));
        }
        let (x, y) = kit::mouse();
        kit::menu_at(x, y, items);
    }

    /// The statements of the pending edits, in the order they run: (what, statements) per step.
    fn statements(&self) -> Result<Vec<(Step2, Vec<String>)>, String> {
        let p = self.st.borrow().pending.clone();
        let (conn, base) = (self.conn.clone(), Ctx { db: self.ctx.db.clone(), schema: self.ctx.schema.clone(), ..Default::default() });
        kit::wait(move || {
            let mut out = Vec::new();
            for i in create_order(&p.created) {
                let t = &p.created[i];
                let (st, _) = manager::alter_table(&conn, &base, None, t, false).map_err(|e| format!("{}: {}", t.name, e.message))?;
                out.push((Step2::Create(t.clone()), st));
            }
            for (orig, t) in &p.altered {
                if p.dropped.contains(orig) {
                    continue;
                }
                let (st, _) = manager::alter_table(&conn, &base, Some(orig), t, false).map_err(|e| format!("{orig}: {}", e.message))?;
                out.push((Step2::Alter(orig.clone(), t.clone()), st));
            }
            for name in &p.dropped {
                let sql = manager::object_action(&conn, "drop", "table", &base.named(name), false).map_err(|e| format!("{name}: {}", e.message))?;
                out.push((Step2::Drop(name.clone()), vec![sql]));
            }
            Ok(out)
        })
    }

    /// Shows the DDL of the pending edits and applies it (a read-only connection can copy it).
    pub fn review(self: &Rc<Self>) {
        if self.st.borrow().pending.is_empty() {
            return crate::views::toast("Nothing changed.");
        }
        let steps = match self.statements() {
            Ok(s) => s,
            Err(e) => return kit::show_text("The changes cannot be written", &e),
        };
        let all: Vec<String> = steps.iter().flat_map(|(_, s)| s.iter().cloned()).collect();
        let read_only = self.read_only();
        let danger = steps.iter().any(|(s, _)| matches!(s, Step2::Drop(_))) || all.iter().any(|s| s.to_uppercase().contains("DROP "));
        if read_only {
            if kit::confirm_statements("Diagram changes", "The connection is read-only: these statements cannot run here.", &all, "Copy", false, "") {
                ui::clipboard_set(&all.join(";\n\n"));
                crate::views::toast("Copied");
            }
            return;
        }
        let note = "New tables are created first, then the changed ones altered, then the deleted ones dropped. Each table's change runs on its own; if one fails, the ones before it stay applied.";
        if !kit::confirm_statements("Apply the diagram changes", "", &all, "Apply", danger, note) {
            return;
        }
        let (conn, base) = (self.conn.clone(), Ctx { db: self.ctx.db.clone(), schema: self.ctx.schema.clone(), ..Default::default() });
        let plan: Vec<Step2> = steps.into_iter().map(|(s, _)| s).collect();
        let (done, err) = kit::wait(move || apply_steps(&conn, &base, plan));
        {
            let mut s = self.st.borrow_mut();
            for d in &done {
                match d {
                    Step2::Create(t) => s.pending.created.retain(|x| x.name != t.name),
                    Step2::Alter(orig, _) => {
                        s.pending.altered.remove(orig);
                    }
                    Step2::Drop(name) => {
                        s.pending.dropped.remove(name);
                        s.pending.altered.remove(name);
                        s.layout.remove(name);
                    }
                }
            }
        }
        if !done.is_empty() {
            menu::structure_changed(&self.conn);
            crate::views::toast(&format!("Applied {}", kit::plural(done.len(), "change", "changes")));
        }
        if let Some(e) = err {
            kit::show_text("A change failed", &e);
        }
        self.save();
        self.refresh();
    }

    // ----- pictures -----

    fn picture(&self) -> Option<Scene> {
        let (model, marks) = self.effective()?;
        if model.tables.is_empty() {
            crate::views::toast("There are no tables to save.");
            return None;
        }
        let layout = self.st.borrow().layout.clone();
        Some(scene(&model, &layout, &marks))
    }

    /// The diagram as a standalone SVG file (colours inlined) or a PNG image.
    fn export(&self, as_png: bool) {
        let Some(sc) = self.picture() else { return };
        let name = format!("ER {}", if self.scope() == "/" { menu::conn(&self.conn).map(|c| c.name).unwrap_or_default() } else { self.ctx.schema.clone().or(self.ctx.db.clone()).unwrap_or_default() });
        let file: String = name.chars().map(|c| if c.is_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).collect();
        let bytes = if as_png {
            match png_bytes(&sc) {
                Ok(b) => b,
                Err(e) => return crate::views::toast_error(&e),
            }
        } else {
            svg_text(&sc).into_bytes()
        };
        let Some(path) = kit::save_file("Save the diagram", &format!("{file}.{}", if as_png { "png" } else { "svg" }), &crate::store::home().to_string_lossy()) else { return };
        match crate::os::fs::write(&path, bytes) {
            Ok(_) => crate::views::toast(&format!("Saved {path}")),
            Err(e) => crate::views::toast_error(&format!("Cannot write {path}: {e}")),
        }
    }
}

/// Runs the steps in order until one fails: the ones done, and the error.
fn apply_steps(conn: &str, base: &Ctx, plan: Vec<Step2>) -> (Vec<Step2>, Option<String>) {
    let mut done = Vec::new();
    for s in plan {
        let r = match &s {
            Step2::Create(t) => manager::alter_table(conn, base, None, t, true).map(|_| ()),
            Step2::Alter(orig, t) => manager::alter_table(conn, base, Some(orig), t, true).map(|_| ()),
            Step2::Drop(name) => manager::object_action(conn, "drop", "table", &base.named(name), true).map(|_| ()),
        };
        match r {
            Ok(()) => done.push(s),
            Err(e) => return (done, Some(format!("{}: {}", s.label(), e.message))),
        }
    }
    (done, None)
}

/// One step of applying the diagram.
#[derive(Debug, Clone)]
enum Step2 {
    Create(TableInfo),
    Alter(String, TableInfo),
    Drop(String),
}

impl Step2 {
    fn label(&self) -> String {
        match self {
            Step2::Create(t) => format!("Creating {}", t.name),
            Step2::Alter(o, _) => format!("Changing {o}"),
            Step2::Drop(n) => format!("Dropping {n}"),
        }
    }
}

impl Tab for ErTab {
    fn id(&self) -> String {
        self.id.clone()
    }
    fn kind(&self) -> &'static str {
        "er"
    }
    fn conn_id(&self) -> Option<String> {
        Some(self.conn.clone())
    }
    fn title(&self) -> String {
        format!("ER {}", self.ctx.schema.clone().or(self.ctx.db.clone()).or_else(|| menu::conn(&self.conn).map(|c| c.name)).unwrap_or_default()).trim().to_string()
    }
    fn root(&self) -> Rid {
        self.root
    }
    fn show(&self) {
        if !self.st.borrow().loaded {
            self.refresh();
        }
    }
    fn close(&self) -> bool {
        let n = self.st.borrow().pending.count();
        if n > 0 && !kit::confirm_action("Changes not applied", &format!("The diagram has {} that were not applied. They are kept with the layout and come back when you open it again.", kit::plural(n, "change", "changes")), "Close", false) {
            return false;
        }
        if self.st.borrow().loaded {
            self.save();
        }
        TABS.with(|m| m.borrow_mut().remove(&self.id));
        true
    }
    fn on_state(&self) {
        if !menu::is_connected(&self.conn) && self.st.borrow().loaded {
            self.st.borrow_mut().loaded = false;
            self.refresh();
        }
    }
    fn dirty(&self) -> bool {
        !self.st.borrow().pending.is_empty()
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Headless self-test hook (sqlui::selftest): the ER tab on the throwaway SQLite database, the add-table and
/// edit-column dialogs, a relation, the DDL review of pending edits, and both pictures.
pub fn selftest(conn: &str) {
    let t = ErTab::new(conn, Ctx::default());
    menu::add_tab(t.clone(), true);
    let (c, x) = (conn.to_string(), Ctx::default());
    match kit::wait(move || manager::er(&c, &x)) {
        Ok(model) => t.loaded(model, None),
        Err(e) => return println!("sql selftest er: FAILED {}", e.message),
    }
    // the dialogs, once each (they close by themselves)
    t.table_dialog(None, None);
    t.table_dialog(Some("customers"), None);
    t.relation_dialog("orders", "customer_id", "customers", "id", None);
    // pending edits as the dialogs would leave them: a new table that refers to customers, a new column, a drop
    let mut spec = t.spec_of("customers").expect("customers");
    let mut rows: Vec<(Option<String>, ColumnInfo)> = spec.columns.iter().map(|c| (Some(c.name.clone()), c.clone())).collect();
    rows.push((None, ColumnInfo { name: "city".into(), type_: "TEXT".into(), nullable: true, ..Default::default() }));
    apply_columns(&mut spec, rows);
    t.store("customers", spec);
    t.st.borrow_mut().pending.created.push(TableInfo {
        kind: "table".into(),
        name: "er_notes".into(),
        columns: vec![ColumnInfo { name: "id".into(), type_: "INTEGER".into(), pk: true, ..Default::default() }, ColumnInfo { name: "customer_id".into(), type_: "INTEGER".into(), nullable: true, ..Default::default() }],
        foreign_keys: vec![FkInfo { name: "fk_notes_customer".into(), columns: vec!["customer_id".into()], ref_table: "customers".into(), ref_columns: vec!["id".into()], on_update: "NO ACTION".into(), on_delete: "CASCADE".into(), ..Default::default() }],
        ..Default::default()
    });
    t.st.borrow_mut().pending.dropped.insert("orders".into());
    t.changed();
    let steps = t.statements();
    t.review();
    let sizes = t.picture().map(|sc| (svg_text(&sc).len(), png_bytes(&sc).map(|b| b.len()).unwrap_or(0))).unwrap_or_default();
    match steps {
        Ok(s) => println!("sql selftest er: {} pending, {} statements ({}), svg {} bytes, png {} bytes", t.st.borrow().pending.count(), s.iter().map(|x| x.1.len()).sum::<usize>(), kit::one_line(&s.iter().flat_map(|x| x.1.iter().cloned()).collect::<Vec<_>>().join("; "), 120), sizes.0, sizes.1),
        Err(e) => println!("sql selftest er: FAILED {e}"),
    }
    // the new table and the new column applied to the throwaway database (orders stays: other hooks use it)
    let plan: Vec<Step2> = t.statements().map(|s| s.into_iter().map(|x| x.0).filter(|x| !matches!(x, Step2::Drop(_))).collect()).unwrap_or_default();
    let c = conn.to_string();
    let (done, err) = kit::wait(move || apply_steps(&c, &Ctx::default(), plan));
    let (c, x) = (conn.to_string(), Ctx::default().named("customers"));
    let city = kit::wait(move || manager::table(&c, &x)).map(|t| t.columns.iter().any(|c| c.name == "city")).unwrap_or(false);
    println!("sql selftest er: applied {}{}, customers.city {}", done.len(), err.map(|e| format!(", FAILED {e}")).unwrap_or_default(), if city { "added" } else { "MISSING" });
    // leave nothing pending in the data copy
    t.st.borrow_mut().pending = Pending::default();
    t.changed();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn col(n: &str, pk: bool) -> ColumnInfo {
        ColumnInfo { name: n.into(), type_: "int".into(), pk, nullable: !pk, orig: Some(n.into()), ..Default::default() }
    }

    #[test]
    fn layout_puts_referenced_tables_left() {
        let t = |n: &str| ErTable { name: n.into(), columns: vec![ErCol { name: "id".into(), type_: "int".into(), pk: true, ..Default::default() }] };
        let model = ErModel { tables: vec![t("orders"), t("customers"), t("loose")], relations: vec![ErRel { name: "fk".into(), from: "orders".into(), columns: vec!["id".into()], to: "customers".into(), ref_columns: vec!["id".into()] }] };
        let l = auto_layout(&model);
        assert!(l["customers"].0 < l["orders"].0);
        assert!(l["loose"].1 > l["customers"].1);
    }

    #[test]
    fn sql_er_pending_model() {
        let db = ErModel {
            tables: vec![ErTable { name: "customers".into(), columns: vec![ErCol { name: "id".into(), pk: true, ..Default::default() }] }, ErTable { name: "orders".into(), columns: vec![ErCol { name: "id".into(), pk: true, ..Default::default() }, ErCol { name: "cid".into(), fk: true, ..Default::default() }] }],
            relations: vec![ErRel { name: "fk1".into(), from: "orders".into(), columns: vec!["cid".into()], to: "customers".into(), ref_columns: vec!["id".into()] }],
        };
        let mut p = Pending::default();
        // customers renamed to clients, with a new column; a new table referring to it; orders dropped
        p.altered.insert("customers".into(), TableInfo { kind: "table".into(), name: "clients".into(), columns: vec![col("id", true), ColumnInfo { name: "city".into(), type_: "text".into(), nullable: true, ..Default::default() }], ..Default::default() });
        p.created.push(TableInfo { kind: "table".into(), name: "notes".into(), columns: vec![col("id", true), col("client_id", false)], foreign_keys: vec![FkInfo { name: "n_c".into(), columns: vec!["client_id".into()], ref_table: "clients".into(), ref_columns: vec!["id".into()], ..Default::default() }], ..Default::default() });
        p.dropped.insert("orders".into());
        let (m, marks) = apply_pending(&db, &p);
        let names: Vec<&str> = m.tables.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["clients", "orders", "notes"]);
        assert_eq!(marks["clients"], Mark::Edited);
        assert_eq!(marks["orders"], Mark::Dropped);
        assert_eq!(marks["notes"], Mark::New);
        // the relation of orders follows the rename of its table
        assert!(m.relations.iter().any(|r| r.from == "orders" && r.to == "clients"));
        assert!(m.relations.iter().any(|r| r.from == "notes" && r.to == "clients"));
        assert!(m.tables[2].columns[1].fk);
        // kept with the layout and read back
        let back = Pending::from_json(&p.to_json());
        assert_eq!(back, p);
    }

    #[test]
    fn sql_er_create_order_and_columns() {
        let t = |n: &str, refs: &[&str]| TableInfo { name: n.into(), foreign_keys: refs.iter().map(|r| FkInfo { ref_table: r.to_string(), ..Default::default() }).collect(), ..Default::default() };
        let list = vec![t("lines", &["orders", "products"]), t("orders", &["customers"]), t("products", &[]), t("me", &["me"])];
        assert_eq!(create_order(&list), vec![1, 2, 3, 0]);
        // renamed and removed columns carry into the keys and indexes
        let mut spec = TableInfo { name: "t".into(), columns: vec![col("a", true), col("b", false), col("c", false)], ..Default::default() };
        spec.indexes = vec![IndexInfo { name: "ib".into(), columns: vec!["b".into()], ..Default::default() }, IndexInfo { name: "ic".into(), columns: vec!["c".into()], ..Default::default() }];
        spec.foreign_keys = vec![FkInfo { name: "fb".into(), columns: vec!["b".into()], ref_table: "x".into(), ref_columns: vec!["id".into()], ..Default::default() }];
        let rows = vec![(Some("a".to_string()), col("a", true)), (Some("b".to_string()), ColumnInfo { name: "bb".into(), ..col("b", false) }), (None, col("d", false))];
        apply_columns(&mut spec, rows);
        assert_eq!(spec.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), vec!["a", "bb", "d"]);
        assert_eq!(spec.indexes.len(), 1);
        assert_eq!(spec.indexes[0].columns, vec!["bb"]);
        assert_eq!(spec.foreign_keys[0].columns, vec!["bb"]);
        assert_eq!(spec.columns[1].orig.as_deref(), Some("b"));
    }

    #[test]
    fn sql_er_pictures() {
        let model = ErModel {
            tables: vec![ErTable { name: "customers".into(), columns: vec![ErCol { name: "id".into(), type_: "integer".into(), pk: true, ..Default::default() }] }, ErTable { name: "orders".into(), columns: vec![ErCol { name: "id".into(), type_: "integer".into(), pk: true, ..Default::default() }, ErCol { name: "customer_id".into(), type_: "integer".into(), fk: true, nullable: true, ..Default::default() }] }],
            relations: vec![ErRel { name: "fk1".into(), from: "orders".into(), columns: vec!["customer_id".into()], to: "customers".into(), ref_columns: vec!["id".into()] }],
        };
        let layout = auto_layout(&model);
        let sc = scene(&model, &layout, &HashMap::from([("orders".to_string(), Mark::New)]));
        let svg = svg_text(&sc);
        assert!(svg.starts_with("<svg") && svg.contains("er-new") && svg.contains("marker-end"));
        let png = png_bytes(&sc).unwrap();
        assert_eq!(&png[1..4], b"PNG");
        let w = u32::from_be_bytes(png[16..20].try_into().unwrap()) as f32;
        assert!((w - (sc.x2 - sc.x1 + 40.0) * 2.0).abs() <= 1.0);
    }
}
