//! The editor's AI box (collapsible, under the toolbar): a request in plain words becomes SQL written by an agent
//! CLI that is installed (claude, codex or gemini, picked by the user), with a summary of the tab's schema; also
//! "Explain this query" and "Optimize this query". The agent runs on a thread with a timeout and a Stop button;
//! what it writes goes into the editor (or the Output tab) and is never run by itself. sqlcore::nl does the work.
use super::{kit, tab, EditorTab, LogLine};
use crate::ui::{self, find};
use crate::views::sql as menu;
use crate::views::sql::sqlcore::nl::{self, ColSum, TableSum};
use crate::views::sql::sqlcore::{manager, Ctx};
use raven::*;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// How long an agent may think.
const TIMEOUT: Duration = Duration::from_secs(240);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Ask {
    Write,
    Explain,
    Optimize,
}

/// The AI box's XML (inside the editor tab, `{id}` is the tab).
pub(super) fn xml(id: &str) -> String {
    format!(
        r#"<VBox Name="sqle.ai" Spacing="4" Slot.Padding="8,0,8,6" Visibility="Collapsed">
    <HBox Spacing="6"><TextInput Name="sqle.prompt" Placeholder="Describe the query in plain words, e.g. the ten customers who spent most this year" Slot.Fill="1"/></HBox>
    <WrapBox Spacing="6">
      <ComboBox Name="sqle.agent" Width="110" Tooltip="The agent that writes the SQL (claude, codex or gemini, whichever is installed)"/>
      <Button Name="sqle.aiwrite" Text="Write SQL" Style="Primary" Tooltip="The agent writes a query for your request; it goes into the editor at the cursor (or replaces the selection). Nothing runs by itself." OnClicked="sqle.aiwrite:{id}"/>
      <Button Name="sqle.aiexplain" Text="Explain this query" Tooltip="What the selection or the statement at the cursor does, in plain words (in the Output tab)" OnClicked="sqle.aiexplain:{id}"/>
      <Button Name="sqle.aiopt" Text="Optimize this query" Tooltip="A faster version of the selection or the statement at the cursor, and indexes that would help" OnClicked="sqle.aiopt:{id}"/>
      <Button Name="sqle.aiinsert" Text="Insert suggested SQL" Visibility="Collapsed" OnClicked="sqle.aiinsert:{id}"/>
      <Button Name="sqle.aistop" Text="■ Stop" Class="danger" Visibility="Collapsed" OnClicked="sqle.aistop:{id}"/>
      <Label Name="sqle.aistatus" Class="muted" Text="" Wrap="true" Slot.VAlign="Center"/>
    </WrapBox>
  </VBox>"#
    )
}

pub(super) fn init_actions() {
    let bind = |name: &str, f: fn(&Rc<EditorTab>)| {
        crate::rt::on_arg(name, move |id, _| {
            if let Some(t) = tab(id) {
                f(&t);
            }
        });
    };
    bind("sqle.aitoggle", |t| t.ai_toggle());
    bind("sqle.aiwrite", |t| t.ai_ask(Ask::Write));
    bind("sqle.aiexplain", |t| t.ai_ask(Ask::Explain));
    bind("sqle.aiopt", |t| t.ai_ask(Ask::Optimize));
    bind("sqle.aistop", |t| t.st.borrow().ai_stop.store(true, Ordering::SeqCst));
    bind("sqle.aiinsert", |t| {
        let sql = t.st.borrow().ai_sql.clone();
        if let Some(sql) = sql {
            t.put_sql(&sql);
        }
    });
}

/// The tables of the tab's database for the summary: the detailed model (types, keys, relations) of its main
/// schema, then the names of the other tables' columns.
fn tables(conn: &str, db: Option<&str>, schema: Option<&str>) -> Vec<TableSum> {
    let mut out = Vec::new();
    if let Ok(er) = manager::er(conn, &Ctx { db: db.map(String::from), schema: schema.map(String::from), ..Default::default() }) {
        out = nl::from_er(schema.unwrap_or(""), &er);
        if schema.is_some() {
            for t in out.iter_mut() {
                t.schema.clear();
            }
        }
    }
    if let Ok(comp) = manager::completion(conn, db) {
        for (sch, list) in comp {
            let main = sch.is_empty() || Some(sch.as_str()) == schema;
            for (name, cols) in list {
                if main && out.iter().any(|t| t.name == name) {
                    continue;
                }
                out.push(TableSum { schema: if main { String::new() } else { sch.clone() }, name, columns: cols.into_iter().map(|c| ColSum { name: c, ..Default::default() }).collect() });
            }
        }
    }
    out
}

impl EditorTab {
    fn ai_toggle(&self) {
        let r = self.root;
        let shown = {
            let mut s = self.st.borrow_mut();
            s.ai_shown = !s.ai_shown;
            s.ai_shown
        };
        ui::visible(find(r, "sqle.ai"), shown);
        if shown {
            self.ai_fill_agents();
            unsafe { Rwidget_focus(find(r, "sqle.prompt")) };
        }
        self.ai_render();
    }

    fn ai_fill_agents(&self) {
        let list = nl::available();
        let combo = find(self.root, "sqle.agent");
        let want = self.st.borrow().ai_agent.clone();
        let at = list.iter().position(|a| Some(a) == want.as_ref()).unwrap_or(0) as i32;
        if list.is_empty() {
            kit::fill_combo(combo, &["none found".to_string()], 0);
        } else {
            kit::fill_combo(combo, &list, at);
        }
        self.st.borrow_mut().ai_agents = list;
    }

    fn ai_render(&self) {
        let r = self.root;
        let (running, agents, has_sql) = {
            let s = self.st.borrow();
            (s.ai_running, !s.ai_agents.is_empty(), s.ai_sql.is_some())
        };
        for b in ["sqle.aiwrite", "sqle.aiexplain", "sqle.aiopt", "sqle.agent"] {
            unsafe { Rwidget_set_enabled(find(r, b), (!running && agents) as i32) };
        }
        ui::visible(find(r, "sqle.aistop"), running);
        ui::visible(find(r, "sqle.aiinsert"), has_sql && !running);
        if !agents && !running {
            self.ai_status("No agent CLI found on PATH: install claude, codex or gemini to write SQL from plain words.", false);
        }
    }

    fn ai_status(&self, text: &str, bad: bool) {
        self.st.borrow_mut().ai_note = text.to_string();
        let l = find(self.root, "sqle.aistatus");
        ui::set_text(l, text);
        ui::set_attr(l, "Class", if bad { "bad" } else { "muted" });
    }

    /// Writes SQL into the editor: replaces the selection, else goes in at the cursor (on a line of its own).
    fn put_sql(&self, sql: &str) {
        let has_sel = !unsafe { super::text_of_selection(self.editor) }.is_empty();
        let text = if has_sel {
            sql.to_string()
        } else {
            let all = self.text();
            let (mut line, mut col) = (0, 0);
            unsafe { Rtext_editor_get_cursor(self.editor, &mut line, &mut col) };
            let at = kit::offset_of(&all, line, col);
            let before = &all[..at];
            let lead = if before.is_empty() || before.ends_with("\n\n") {
                ""
            } else if before.ends_with('\n') {
                "\n"
            } else {
                "\n\n"
            };
            format!("{lead}{}\n", sql.trim_end())
        };
        unsafe {
            Rtext_editor_insert_text(self.editor, cstr(&text).as_ptr());
            Rwidget_focus(self.editor);
        }
    }

    pub(super) fn ai_ask(self: &Rc<Self>, ask: Ask) {
        if self.st.borrow().ai_running {
            return;
        }
        let Some(conn) = self.conn() else { return crate::views::toast_error("Choose a connection for this script first.") };
        if !self.ensure_connected() {
            return;
        }
        let agent = {
            let s = self.st.borrow();
            let i = kit::combo(self.root, "sqle.agent");
            s.ai_agents.get(i.max(0) as usize).cloned()
        };
        let Some(agent) = agent else { return self.ai_status("No agent CLI found on PATH: install claude, codex or gemini.", true) };
        let request = kit::text_of(self.root, "sqle.prompt").trim().to_string();
        let query = if ask == Ask::Write { None } else { self.explain_target() };
        if ask == Ask::Write && request.is_empty() {
            return self.ai_status("Write what the query should do first.", true);
        }
        if ask != Ask::Write && query.is_none() {
            return self.ai_status("Put the cursor in a statement (or select one) first.", true);
        }
        let kind = self.kind();
        let m = menu::meta(&conn);
        let version = m.as_ref().map(|m| m.version.clone()).unwrap_or_default();
        let db = self.st.borrow().db.clone().or(m.as_ref().map(|m| m.default_db.clone()).filter(|d| !d.is_empty()));
        let schema = m.as_ref().filter(|m| m.has_schemas).and_then(|m| m.default_schema).map(String::from);
        let stop = Arc::new(AtomicBool::new(false));
        {
            let mut s = self.st.borrow_mut();
            s.ai_running = true;
            s.ai_stop = stop.clone();
            s.ai_agent = Some(agent.clone());
            if ask != Ask::Optimize {
                s.ai_sql = None;
            }
        }
        self.ai_status(&format!("Asking {agent}… (Stop ends it)"), false);
        self.ai_render();
        let tid = self.id.clone();
        let agent2 = agent.clone();
        let hint = format!("{request} {}", query.clone().unwrap_or_default());
        kit::bg(
            move || {
                let list = tables(&conn, db.as_deref(), schema.as_deref());
                let summary = nl::summary(kind, &list, &hint, nl::SUMMARY_CAP);
                let prompt = match ask {
                    Ask::Write => nl::prompt_sql(kind, &version, db.as_deref().unwrap_or(""), &summary, &request),
                    Ask::Explain => nl::prompt_explain(kind, &version, &summary, query.as_deref().unwrap_or("")),
                    Ask::Optimize => nl::prompt_optimize(kind, &version, &summary, query.as_deref().unwrap_or("")),
                };
                let Some((program, args)) = nl::command(&agent2, &prompt) else { return Err(format!("{agent2} is not a known agent.")) };
                nl::run(&program, &args, TIMEOUT, stop)
            },
            move |r: Result<String, String>| {
                let Some(t) = tab(&tid) else { return };
                t.st.borrow_mut().ai_running = false;
                t.ai_done(ask, &agent, r);
            },
        );
    }

    fn ai_done(&self, ask: Ask, agent: &str, r: Result<String, String>) {
        let note = |s: &mut super::St, text: String, ok: bool| s.log.push(LogLine { ok, notice: ok, summary: false, text, detail: None, at: None, ms: None, sql: String::new() });
        match r {
            Err(e) => {
                self.ai_status(&e, true);
            }
            Ok(answer) => match ask {
                Ask::Write => {
                    let sql = nl::extract_sql(&answer);
                    self.put_sql(&sql);
                    self.ai_status(&format!("{agent} wrote the query into the editor. Check it before you run it."), false);
                }
                Ask::Explain => {
                    {
                        let mut s = self.st.borrow_mut();
                        note(&mut s, format!("{agent} explains the query:\n\n{}", answer.trim()), true);
                        s.active = None;
                    }
                    self.ai_status("The explanation is in the Output tab.", false);
                    self.render_results();
                }
                Ask::Optimize => {
                    let sql = nl::extract_sql(&answer);
                    {
                        let mut s = self.st.borrow_mut();
                        note(&mut s, format!("{agent} suggests:\n\n{}", answer.trim()), true);
                        s.ai_sql = Some(sql).filter(|q| !q.trim().is_empty());
                        s.active = None;
                    }
                    self.ai_status("The suggestion is in the Output tab: Insert suggested SQL puts it into the editor.", false);
                    self.render_results();
                }
            },
        }
        self.ai_render();
    }

    /// For the self-test: the box shown, the agents listed, and one question to the stand-in agent if there is one.
    pub(super) fn ai_selftest(self: &Rc<Self>) {
        if !self.st.borrow().ai_shown {
            self.ai_toggle();
        }
        kit::set_text_of(self.root, "sqle.prompt", "count the customers");
        if std::env::var_os(nl::TEST_ENV).is_some() {
            let wait = |t: &Rc<EditorTab>| {
                for _ in 0..80 {
                    if !t.st.borrow().ai_running {
                        break;
                    }
                    kit::wait(|| std::thread::sleep(Duration::from_millis(100)));
                }
            };
            self.ai_ask(Ask::Write);
            wait(self);
            let wrote = self.text().contains("SELECT count(*) AS n FROM customers;");
            self.ai_ask(Ask::Optimize);
            wait(self);
            let note = self.st.borrow().ai_note.clone();
            self.st.borrow_mut().ai_note = format!("{note} (query in the editor: {wrote}, suggestion kept: {})", self.st.borrow().ai_sql.is_some());
        }
    }
}
