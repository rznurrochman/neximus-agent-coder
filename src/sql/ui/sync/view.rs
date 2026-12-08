//! What a preview shows: a row per table pair (what each side gets), the notes, the conflicts with a pick per row,
//! and the scripts.
use super::*;
use crate::views::sql::sqlcore::{Col, Value};

/// Conflicts listed with a pick (the rest follow the task's rule).
const MAX_CONFLICTS: usize = 300;

impl SyncTab {
    pub(super) fn show_plan(&self, p: &Plan, script: Option<(String, String)>) {
        let cfg = p.cfg.clone().unwrap_or_default();
        let two = cfg.mode == "twoway";
        let cont = cfg.mode == "continuous";
        let mut names = vec!["table", "target"];
        if cont {
            names.push("rows to look at");
        } else {
            names.extend(["insert", "update", "delete"]);
            if two {
                names.extend(["source: insert", "source: update", "source: delete", "conflicts"]);
            }
            names.extend(["same", "skipped"]);
        }
        names.push("notes");
        let cols: Vec<Col> = names.iter().map(|n| Col { name: n.to_string(), ..Default::default() }).collect();
        let t = |s: &str| Value::Text(s.to_string());
        let n = |v: u64| Value::Int(v as i64);
        let mut rows = Vec::new();
        for tp in &p.tables {
            let c = &tp.counts;
            let mut row = vec![t(&tp.source), t(&tp.target)];
            if cont {
                row.push(n(c.insert));
            } else {
                row.extend([if let Some(r) = tp.create_rows { t(&format!("{r} (new table)")) } else { n(c.insert) }, n(c.update), n(c.delete)]);
                if two {
                    row.extend([n(c.src_insert), n(c.src_update), n(c.src_delete), n(c.conflicts)]);
                }
                row.extend([n(c.same), n(c.skipped)]);
            }
            let mut notes: Vec<String> = tp.error.iter().map(|e| format!("Error: {e}")).collect();
            if tp.capped {
                notes.push("more changes than one run takes".into());
            }
            if tp.keys.as_ref().is_some_and(|k| k.fresh) {
                notes.push("first sync of this pair: nothing is deleted".into());
            }
            notes.extend(tp.notes.iter().take(3).cloned());
            row.push(t(&notes.join(" · ")));
            rows.push(row);
        }
        self.grid.set_data(cols, rows, None, false);
        self.grid.set_empty_text("No tables.");
        let c = p.counts();
        let impact = p.impact();
        let mut head = if p.empty() && c.conflicts == 0 {
            "In sync: nothing would change.".to_string()
        } else if cont {
            format!("{} rows past the marks would be looked at (dry run: nothing was changed).", c.insert)
        } else {
            let mut s = format!("Dry run: the target would get {} inserts, {} updates, {} deletes", c.insert, c.update, c.delete);
            if two {
                s.push_str(&format!("; the source {} inserts, {} updates, {} deletes; {} conflicts", c.src_insert, c.src_update, c.src_delete, c.conflicts));
            }
            if !p.schema.is_empty() {
                s.push_str(&format!("; {} structure statements", p.schema.iter().filter(|x| !x.starts_with("--")).count()));
            }
            s.push('.');
            if impact.destructive {
                s.push_str(" It drops or deletes much: Apply asks you to type the name.");
            }
            s
        };
        if p.tables.iter().any(|t| t.error.is_some()) {
            head.push_str(" Some tables could not be compared (see the notes).");
        }
        self.status(&head);
        let mut notes: Vec<String> = p.schema_items.iter().map(|s| format!("Structure: {s}")).collect();
        notes.extend(p.notes.iter().cloned());
        ui::set_text(self.w("sqlsy.notes"), &notes.join("\n"));
        self.render_conflicts(p);
        let text = match script {
            Some((t, s)) if !s.is_empty() => format!("-- on the TARGET\n{t}\n\n-- on the SOURCE\n{s}"),
            Some((t, _)) if !t.trim().is_empty() => t,
            Some(_) => "-- nothing to change".to_string(),
            None => "-- the script could not be written".to_string(),
        };
        set_editor(self.root, "sqlsy.sql", &text);
        unsafe { Rtab_view_set_active(self.w("sqlsy.views"), if c.conflicts > 0 && cfg.conflict == "ask" { 1 } else { 0 }) };
    }

    fn render_conflicts(&self, p: &Plan) {
        let box_ = self.w("sqlsy.conflicts");
        ui::clear(box_);
        let mut list = Vec::new();
        let mut xml = String::new();
        for (ti, tp) in p.tables.iter().enumerate() {
            let Some(m) = &tp.mapped else { continue };
            for (ci, c) in tp.conflicts.iter().enumerate() {
                if list.len() >= MAX_CONFLICTS {
                    break;
                }
                let n = list.len();
                list.push((ti, ci));
                let key = c.key.iter().map(|v| v.cell_text()).collect::<Vec<_>>().join(", ");
                let (s, g) = (c.source.clone().unwrap_or_default(), c.target.clone().unwrap_or_default());
                let cells: Vec<String> = s
                    .iter()
                    .zip(&g)
                    .enumerate()
                    .filter(|(i, (a, b))| !m.key.contains(i) && a.cell_text() != b.cell_text())
                    .map(|(i, (a, b))| format!("{}: {} | {}", m.cols[i].src, kit::one_line(&a.cell_text(), 60), kit::one_line(&b.cell_text(), 60)))
                    .collect();
                let sel = match c.pick {
                    Pick::Source => 0,
                    Pick::Target => 1,
                    Pick::Skip => 2,
                };
                xml.push_str(&format!(
                    r#"<Border Class="card" Padding="8"><VBox Spacing="4"><WrapBox Spacing="8"><Label Text="{}" Slot.VAlign="Center"/>{}<Label Class="muted" Text="{}" Wrap="true" Slot.VAlign="Center"/></WrapBox><Label Class="dim" Text="{}" Wrap="true" Selectable="true"/></VBox></Border>"#,
                    esc(&format!("{} · key {key}", tp.source)),
                    kit::combo_xml(&format!("sqlsy.cf{n}"), &["Source wins", "Target wins", "Skip"], sel, r#"MinWidth="150""#),
                    esc(&c.why),
                    esc(&format!("source | target  —  {}", cells.join(" · ")))
                ));
            }
        }
        let total: usize = p.tables.iter().map(|t| t.conflicts.len()).sum();
        if total == 0 {
            xml.push_str(r#"<Label Class="muted" Text="No conflicts."/>"#);
        } else if total > list.len() {
            xml.push_str(&format!(r#"<Label Class="muted" Wrap="true" Text="… and {} more: they follow the rule of the sync (ask: skipped)."/>"#, total - list.len()));
        }
        ui::add_xml(box_, &format!(r#"<VBox Spacing="4">{xml}</VBox>"#));
        self.st.borrow_mut().conflicts = list;
    }

    pub(super) fn pick_all(&self, pick: Pick) {
        let n = self.st.borrow().conflicts.len();
        let i = match pick {
            Pick::Source => 0,
            Pick::Target => 1,
            Pick::Skip => 2,
        };
        for k in 0..n {
            kit::set_combo(self.root, &format!("sqlsy.cf{k}"), i);
        }
    }
}
