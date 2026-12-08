//! The "Tables and mapping" list of the Sync tab: a row per source table (ticked or not, its name on the target, a
//! WHERE of the source) and, behind Columns…, its columns (synced or ignored, renamed), the target's own WHERE, the
//! updated-at column and how a continuous sync finds new rows.
use super::*;
use crate::views::sql::sqlcore::copy;

const DETECT: [&str; 2] = ["A growing key (auto increment)", "The updated-at column"];

impl SyncTab {
    pub(super) fn render_tables(&self, list: Vec<String>) {
        let box_ = self.w("sqlsy.tables");
        ui::clear(box_);
        let (only, saved) = {
            let mut st = self.st.borrow_mut();
            st.cols.clear();
            st.shown.clear();
            st.plan = None;
            (st.only.take(), st.saved.clone())
        };
        let mut xml = String::new();
        for (i, name) in list.iter().enumerate() {
            let rule = saved.get(name);
            let on = if !saved.is_empty() { rule.is_some() } else { only.as_deref().is_none_or(|n| n == name) };
            let target = rule.map(|r| r.target_name().to_string()).unwrap_or_else(|| name.clone());
            let where_ = rule.map(|r| r.where_.clone()).unwrap_or_default();
            let extra = rule.map(|r| rule_note(r)).unwrap_or_default();
            xml.push_str(&format!(
                r#"<VBox Spacing="2"><WrapBox Spacing="8"><Checkbox Name="sqlsy.t{i}" Text="{n}" Checked="{on}" MinWidth="170" Slot.VAlign="Center"/><HBox Spacing="4"><Label Class="dim" Text="→" Slot.VAlign="Center"/><TextInput Name="sqlsy.tn{i}" Text="{t}" Width="160" Tooltip="The name of the table on the target"/></HBox><TextInput Name="sqlsy.w{i}" Text="{w}" Width="220" Placeholder="filter: WHERE of the source" Tooltip="Only these rows of the source (SQL of the source, without WHERE)"/><Button Style="Flat" Text="Columns…" OnClicked="sqlsy.cols:{id}|{i}"/><Label Name="sqlsy.tnote{i}" Class="muted" Text="{x}" Wrap="true" Slot.VAlign="Center"/></WrapBox>
  <VBox Name="sqlsy.m{i}" Spacing="3" Visibility="Collapsed" Slot.Padding="24,0,0,6"/></VBox>"#,
                id = self.id,
                n = esc(name),
                t = esc(&target),
                w = esc(&where_),
                x = esc(&extra)
            ));
        }
        if list.is_empty() {
            xml.push_str(r#"<Label Class="muted" Text="No tables here."/>"#);
        }
        ui::add_xml(box_, &format!(r#"<VBox Spacing="4">{xml}</VBox>"#));
        self.st.borrow_mut().tables = list;
    }

    pub(super) fn tick_tables(&self, on: bool) {
        for i in 0..self.st.borrow().tables.len() {
            kit::set_checked(self.root, &format!("sqlsy.t{i}"), on);
        }
    }

    pub(super) fn reload_tables(&self) {
        // keep what the form says as the saved rules, then list again
        let rules = self.rules();
        self.st.borrow_mut().saved = rules.into_iter().map(|r| (r.source.clone(), r)).collect();
        self.st.borrow_mut().tables.clear();
        let p = self.src.place.borrow().clone();
        let ctx = Ctx { db: p.db.clone(), schema: p.schema.clone(), ..Default::default() };
        self.src.start(&p.conn, &ctx);
    }

    pub(super) fn toggle_columns(&self, i: usize) {
        let box_ = self.w(&format!("sqlsy.m{i}"));
        if self.st.borrow().cols.contains_key(&i) {
            let shown = !self.st.borrow_mut().shown.remove(&i);
            if shown {
                self.st.borrow_mut().shown.insert(i);
            }
            ui::visible(box_, shown);
            return;
        }
        let Some(name) = self.st.borrow().tables.get(i).cloned() else { return };
        let place = self.src.place.borrow().clone();
        let id = self.id.clone();
        kit::bg(
            move || -> Result<Vec<(String, String, bool)>, String> {
                let (live, c) = manager::main(&place.conn, place.db.as_deref()).map_err(|e| e.message)?;
                let info = copy::table_info(&c, live.dialect(), &place.ctx(&name)).map_err(|e| e.message)?;
                let key = info.key().unwrap_or_default();
                Ok(info.columns.iter().filter(|c| c.generated.is_none()).map(|c| (c.name.clone(), c.type_.clone(), key.contains(&c.name))).collect())
            },
            move |r| {
                let Some(t) = tab(&id) else { return };
                match r {
                    Ok(cols) => t.render_columns(i, cols),
                    Err(e) => crate::views::toast_error(&e),
                }
            },
        );
    }

    fn render_columns(&self, i: usize, cols: Vec<(String, String, bool)>) {
        let box_ = self.w(&format!("sqlsy.m{i}"));
        ui::clear(box_);
        let name = self.st.borrow().tables.get(i).cloned().unwrap_or_default();
        let rule = self.st.borrow().saved.get(&name).cloned().unwrap_or_else(|| TableRule::new(&name));
        let mut xml = String::from(r#"<Label Class="dim" Wrap="true" Text="Sync · column (type) → its name on the target. An unticked column is ignored in the compare and the sync; the key always goes."/>"#);
        for (j, (c, ty, key)) in cols.iter().enumerate() {
            let on = *key || ((rule.columns.is_empty() || rule.columns.iter().any(|x| x.eq_ignore_ascii_case(c))) && !rule.ignore.iter().any(|x| x.eq_ignore_ascii_case(c)));
            let to = rule.rename.get(c).cloned().unwrap_or_else(|| c.clone());
            xml.push_str(&format!(
                r#"<WrapBox Spacing="6"><Checkbox Name="sqlsy.c{i}_{j}" Checked="{on}" Enabled="{}" Text="{}" MinWidth="220"/><HBox Spacing="4"><Label Class="dim" Text="→" Slot.VAlign="Center"/><TextInput Name="sqlsy.cn{i}_{j}" Text="{}" Width="160"/></HBox></WrapBox>"#,
                !key,
                esc(&format!("{c} ({ty}){}", if *key { " · key" } else { "" })),
                esc(&to)
            ));
        }
        let mut names = vec!["(none)".to_string()];
        names.extend(cols.iter().map(|c| c.0.clone()));
        let at = names.iter().position(|n| !rule.updated_at.is_empty() && n.eq_ignore_ascii_case(&rule.updated_at)).unwrap_or(0);
        let labels: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
        xml.push_str(&format!(
            r#"<WrapBox Spacing="12">{}{}{}</WrapBox>"#,
            kit::field("Updated-at column", &kit::combo_xml(&format!("sqlsy.up{i}"), &labels, at, r#"MinWidth="180""#)),
            kit::field("Continuous: new rows by", &kit::combo_xml(&format!("sqlsy.det{i}"), &DETECT, if rule.detect == "updated" { 1 } else { 0 }, r#"MinWidth="220""#)),
            kit::field("Filter of the target (WHERE; empty: the source's)", &format!(r#"<TextInput Name="sqlsy.tw{i}" Text="{}" Width="260"/>"#, esc(&rule.target_where))),
        ));
        ui::add_xml(box_, &format!(r#"<VBox Spacing="3">{xml}</VBox>"#));
        ui::visible(box_, true);
        let mut st = self.st.borrow_mut();
        st.cols.insert(i, cols);
        st.shown.insert(i);
    }

    /// The rules of the ticked tables, as the form says (what is not shown comes from the loaded task).
    pub(super) fn rules(&self) -> Vec<TableRule> {
        let st = self.st.borrow();
        let mut out = Vec::new();
        for (i, name) in st.tables.iter().enumerate() {
            if !kit::checked(self.root, &format!("sqlsy.t{i}")) {
                continue;
            }
            let mut r = st.saved.get(name).cloned().unwrap_or_else(|| TableRule::new(name));
            let target = kit::text_of(self.root, &format!("sqlsy.tn{i}")).trim().to_string();
            r.target = if target.is_empty() || &target == name { String::new() } else { target };
            r.where_ = kit::text_of(self.root, &format!("sqlsy.w{i}")).trim().to_string();
            if let Some(cols) = st.cols.get(&i) {
                r.columns.clear();
                r.ignore.clear();
                r.rename.clear();
                for (j, (c, _, _)) in cols.iter().enumerate() {
                    if !kit::checked(self.root, &format!("sqlsy.c{i}_{j}")) {
                        r.ignore.push(c.clone());
                    }
                    let to = kit::text_of(self.root, &format!("sqlsy.cn{i}_{j}")).trim().to_string();
                    if !to.is_empty() && &to != c {
                        r.rename.insert(c.clone(), to);
                    }
                }
                let up = kit::combo(self.root, &format!("sqlsy.up{i}"));
                r.updated_at = if up > 0 { cols.get(up as usize - 1).map(|c| c.0.clone()).unwrap_or_default() } else { String::new() };
                r.detect = if kit::combo(self.root, &format!("sqlsy.det{i}")) == 1 { "updated".into() } else { "key".into() };
                r.target_where = kit::text_of(self.root, &format!("sqlsy.tw{i}")).trim().to_string();
            }
            out.push(r);
        }
        out
    }
}

/// What a saved rule sets beyond the visible boxes ("2 columns ignored · updated_at").
fn rule_note(r: &TableRule) -> String {
    let mut parts = Vec::new();
    if !r.columns.is_empty() {
        parts.push(format!("{} columns", r.columns.len()));
    }
    if !r.ignore.is_empty() {
        parts.push(format!("{} ignored", r.ignore.len()));
    }
    if !r.rename.is_empty() {
        parts.push(format!("{} renamed", r.rename.len()));
    }
    if !r.updated_at.is_empty() {
        parts.push(format!("updated-at {}", r.updated_at));
    }
    if !r.target_where.is_empty() {
        parts.push("target filter".into());
    }
    parts.join(" · ")
}
