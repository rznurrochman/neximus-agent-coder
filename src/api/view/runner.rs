//! The Runner page: a collection or folder run in order, with iterations, a delay and a data file; the results
//! table, the tests summary and the export.
use super::super::apicore::model;
use super::super::apicore::runner::{self, Plan, Progress, Row};
use super::{checked, collection, combo_fill, combo_get, enable, is_filling, on_combo, on_table_select, scope_for, set_editor, spin, st, table_add, table_fill, toast_error, w, ws_collections};
use crate::rt;
use crate::ui;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[derive(Default)]
pub struct RunSt {
    pub col_ids: Vec<String>,
    pub folder_ids: Vec<Option<String>>,
    pub rows: Vec<Row>,
    pub stop: Option<Arc<AtomicBool>>,
    pub started: Option<std::time::Instant>,
    pub want: Option<(String, Option<String>)>,
    pub total_planned: usize,
}

pub fn bind() {
    on_combo(w("api.run.col"), |_| {
        if !is_filling() {
            fill_folders(None);
        }
    });
    on_table_select(w("api.run.rows"), |i| {
        let row = st(|s| s.runner.rows.get(i.max(0) as usize).cloned());
        if let Some(r) = row {
            let mut t = format!("{} {}\n{}\n", r.method, r.name, r.url);
            if let Some(s) = r.status {
                t.push_str(&format!("\nStatus {s} · {:.0} ms · {}\n", r.ms, crate::views::tools::tools_core::http::size(r.size)));
            }
            if r.skipped {
                t.push_str("\nSkipped by its pre-request script.\n");
            }
            if !r.error.is_empty() {
                t.push_str(&format!("\nError: {}\n", r.error));
            }
            t.push_str(&format!("\nTests: {} passed, {} failed\n", r.passed, r.failed));
            for f in &r.failures {
                t.push_str(&format!("  ✗ {f}\n"));
            }
            set_editor(w("api.run.detail"), &t);
        }
    });
    rt::on("api.run.pickdata", || {
        super::defer(|| {
            if let Some(p) = super::open_file("A CSV or JSON data file") {
                ui::set_input_text(w("api.run.data"), &p);
            }
        })
    });
    rt::on("api.run.go", start);
    rt::on("api.run.stop", || {
        if let Some(s) = st(|s| s.runner.stop.clone()) {
            s.store(true, Ordering::Relaxed);
            ui::set_text(w("api.run.state"), "Stopping…");
        }
    });
    rt::on_arg("api.run.export", |kind, _| {
        let kind = kind.to_string();
        super::defer(move || {
            let rows = st(|s| s.runner.rows.clone());
            if rows.is_empty() {
                toast_error("Run something first.");
                return;
            }
            if kind == "csv" {
                super::write_out("Export the results", "run-results.csv", runner::rows_csv(&rows).as_bytes());
            } else {
                super::write_out("Export the results", "run-results.json", serde_json::to_string_pretty(&runner::rows_json(&rows)).unwrap_or_default().as_bytes());
            }
        });
    });
}

/// Fills the collection and folder pickers.
pub fn refresh_choices() {
    let combo = w("api.run.col");
    if combo == R_INVALID_ID {
        return;
    }
    let cols = ws_collections();
    let want = st(|s| s.runner.want.clone());
    let prev = st(|s| s.runner.col_ids.get(combo_get(combo).max(0) as usize).cloned());
    let target = want.as_ref().map(|w| w.0.clone()).or(prev);
    let ids: Vec<String> = cols.iter().map(|c| c["id"].as_str().unwrap_or("").to_string()).collect();
    let labels: Vec<String> = if cols.is_empty() { vec!["No collection".into()] } else { cols.iter().map(model::collection_name).collect() };
    let sel = target.and_then(|t| ids.iter().position(|i| *i == t)).unwrap_or(0);
    st(|s| s.runner.col_ids = ids);
    combo_fill(combo, &labels, sel as i32);
    fill_folders(want.and_then(|w| w.1));
    st(|s| s.runner.want = None);
}

fn fill_folders(want: Option<String>) {
    let col = st(|s| s.runner.col_ids.get(combo_get(w("api.run.col")).max(0) as usize).cloned()).and_then(|id| collection(&id));
    let mut labels = vec!["The whole collection".to_string()];
    let mut ids: Vec<Option<String>> = vec![None];
    fn walk(items: &serde_json::Value, prefix: &str, labels: &mut Vec<String>, ids: &mut Vec<Option<String>>) {
        for x in items.as_array().into_iter().flatten().filter(|x| model::is_folder(x)) {
            let l = format!("{prefix}{}", model::s(&x["name"]));
            labels.push(format!("\u{f07b} {l}"));
            ids.push(x["id"].as_str().map(String::from));
            walk(&x["item"], &format!("{l} / "), labels, ids);
        }
    }
    if let Some(c) = &col {
        walk(&c["item"], "", &mut labels, &mut ids);
    }
    let sel = want.and_then(|f| ids.iter().position(|i| i.as_deref() == Some(f.as_str()))).unwrap_or(0);
    st(|s| s.runner.folder_ids = ids);
    combo_fill(w("api.run.folder"), &labels, sel as i32);
}

/// Picks a collection (and folder) from the tree's right click.
pub fn choose(col: &str, item: Option<&str>) {
    let folder = item.and_then(|i| collection(col).and_then(|c| model::find(&c["item"], i).filter(|x| model::is_folder(x)).map(|_| i.to_string())));
    st(|s| s.runner.want = Some((col.to_string(), folder)));
    refresh_choices();
}

pub fn start() {
    if st(|s| s.runner.stop.is_some()) {
        return;
    }
    let Some(col) = st(|s| s.runner.col_ids.get(combo_get(w("api.run.col")).max(0) as usize).cloned()).and_then(|id| collection(&id)) else {
        toast_error("Choose a collection.");
        return;
    };
    let folder = st(|s| s.runner.folder_ids.get(combo_get(w("api.run.folder")).max(0) as usize).cloned()).flatten();
    let items = runner::items_of(&col, folder.as_deref());
    if items.is_empty() {
        toast_error("There is no request to run there.");
        return;
    }
    let path = ui::input_text(w("api.run.data")).trim().to_string();
    let data = if path.is_empty() {
        vec![]
    } else {
        match crate::os::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|t| runner::parse_data(&t)) {
            Ok(d) => d,
            Err(e) => {
                toast_error(&format!("{path}: {e}"));
                return;
            }
        }
    };
    let iterations = if data.is_empty() { spin(w("api.run.iter")).max(1.0) as usize } else { data.len() };
    let plan = Plan { col: col.clone(), items: items.clone(), iterations, delay_ms: spin(w("api.run.delay")).max(0.0) as u64, data, stop_on_failure: checked(w("api.run.stopfail")) };
    let keep = checked(w("api.run.keep"));
    let scope = scope_for(Some(&col));
    let before = scope.clone();
    let jar = super::jar();
    let stop = Arc::new(AtomicBool::new(false));
    st(|s| {
        s.runner.rows.clear();
        s.runner.stop = Some(stop.clone());
        s.runner.started = Some(std::time::Instant::now());
        s.runner.total_planned = items.len() * iterations;
    });
    table_fill(w("api.run.rows"), &[]);
    set_editor(w("api.run.detail"), "");
    enable(w("api.run.go"), false);
    enable(w("api.run.stop"), true);
    ui::set_text(w("api.run.state"), "Running…");
    summary();
    let col_id = col["id"].as_str().map(String::from);
    std::thread::spawn(move || {
        runner::run(plan, scope, jar, stop, &|p| match p {
            Progress::Row(r) => rt::post(move || {
                let cells = vec![
                    r.iteration.to_string(),
                    format!("{} {}", r.method, r.name),
                    r.status.map(|s| s.to_string()).unwrap_or_else(|| if r.skipped { "skip".into() } else { "–".into() }),
                    format!("{:.0}", r.ms),
                    if r.passed + r.failed == 0 { String::new() } else { format!("{}/{}", r.passed, r.passed + r.failed) },
                    r.error.clone(),
                ];
                table_add(w("api.run.rows"), &cells);
                st(|s| s.runner.rows.push(r));
                summary();
            }),
            Progress::Done(scope, jar) => {
                let col_id = col_id.clone();
                let before = before.clone();
                rt::post(move || {
                    if keep {
                        super::store_changes(&before, &scope, col_id.as_deref());
                        super::put_jar(&jar);
                        super::side::render_env_editor();
                    }
                    st(|s| s.runner.stop = None);
                    enable(w("api.run.go"), true);
                    enable(w("api.run.stop"), false);
                    let secs = st(|s| s.runner.started.map(|t| t.elapsed().as_secs_f64())).unwrap_or(0.0);
                    ui::set_text(w("api.run.state"), &format!("Done in {secs:.1} s"));
                    summary();
                });
            }
        });
    });
}

fn summary() {
    let (rows, planned) = st(|s| (s.runner.rows.clone(), s.runner.total_planned));
    if rows.is_empty() {
        ui::set_text(w("api.run.summary"), "");
        return;
    }
    let passed: usize = rows.iter().map(|r| r.passed).sum();
    let failed: usize = rows.iter().map(|r| r.failed).sum();
    let errors = rows.iter().filter(|r| !r.error.is_empty()).count();
    let sent: Vec<&Row> = rows.iter().filter(|r| r.status.is_some()).collect();
    let avg = if sent.is_empty() { 0.0 } else { sent.iter().map(|r| r.ms).sum::<f64>() / sent.len() as f64 };
    let mut t = format!("{} of about {planned} · tests: {passed} passed, {failed} failed · average {avg:.0} ms", super::plural(rows.len(), "request"));
    if errors > 0 {
        t.push_str(&format!(" · {} not answered", errors));
    }
    let label = w("api.run.summary");
    ui::set_text(label, &t);
    unsafe {
        raven::Rwidget_remove_class(label, raven::cstr("good").as_ptr());
        raven::Rwidget_remove_class(label, raven::cstr("bad").as_ptr());
        if passed + failed > 0 || errors > 0 {
            raven::Rwidget_add_class(label, raven::cstr(if failed == 0 && errors == 0 { "good" } else { "bad" }).as_ptr());
        }
    }
}

use raven::R_INVALID_ID;
