//! The Load test page: settings, live numbers, a plot of requests/s and latency over time, status codes and errors,
//! and the earlier runs to compare with.
use super::super::apicore::client::HttpReq;
use super::super::apicore::exec;
use super::super::apicore::load::{self, Config, Run, Summary};
use super::super::apicore::model::{self, Auth, Req};
use super::{collection, combo_fill, combo_get, combo_set, enable, is_filling, on_combo, on_table_select, scope_for, set_input, set_setting, setting, spin, st, table_fill, table_selected, toast_error, w};
use crate::rt;
use crate::ui::{self, find};
use raven::*;
use serde_json::Value;

#[derive(Default)]
pub struct LoadSt {
    pub run: Option<Run>,
    /// a request taken from a collection: (label, the request as sent, its URL as shown)
    pub picked: Option<(String, HttpReq, String)>,
    pub plot_ready: bool,
    pub shown_points: usize,
    pub last: Option<Summary>,
    pub compare_with: Option<usize>,
}

const RUNS_KEPT: usize = 30;

pub fn bind() {
    rt::on("api.load.go", start);
    rt::on("api.load.stop", || {
        if let Some(r) = st(|s| s.load.run.as_ref().map(|r| r.stop.clone())) {
            r.store(true, std::sync::atomic::Ordering::Relaxed);
            ui::set_text(w("api.load.state"), "Stopping…");
        }
    });
    rt::on("api.load.pick", || super::defer(pick_dialog));
    rt::on("api.load.forget", || {
        let i = table_selected(w("api.load.runs"));
        if i < 0 {
            return;
        }
        let mut runs = runs();
        if (i as usize) < runs.len() {
            runs.remove(i as usize);
            set_setting("apiLoadRuns", &Value::Array(runs));
            render_runs();
        }
    });
    on_table_select(w("api.load.runs"), |i| {
        if is_filling() {
            return;
        }
        st(|s| s.load.compare_with = (i >= 0).then_some(i as usize));
        render_compare();
    });
    ui::on_text_changed(w("api.load.url"), |t| {
        if is_filling() {
            return;
        }
        // typing another URL leaves the picked request
        let drop = st(|s| s.load.picked.as_ref().is_some_and(|p| p.2 != t));
        if drop {
            st(|s| s.load.picked = None);
            ui::visible(w("api.load.source"), false);
        }
    });
    on_combo(w("api.load.mode"), |i| {
        let v = if i == 0 { 10.0 } else { 1000.0 };
        super::set_spin(w("api.load.amount"), v);
    });
    setup_plot();
}

fn setup_plot() {
    let plot = w("api.load.plot");
    let series = [("Requests/s", (0.43, 0.64, 1.0), false), ("Mean latency (ms)", (0.20, 0.83, 0.60), true), ("p95 latency (ms)", (0.98, 0.75, 0.14), true)];
    unsafe {
        Rplot_clear(plot);
        for (name, (r, g, b), y2) in series {
            let i = Rplot_add_series(plot, cstr(name).as_ptr());
            Rplot_set_series_color(plot, i, r, g, b, 1.0);
            Rplot_set_series_line(plot, i, R_PLOT_LINE_SOLID, 1.6);
            if y2 {
                Rplot_set_series_axes(plot, i, R_PLOT_X, R_PLOT_Y2);
            } else {
                Rplot_set_series_fill(plot, i, 0.15);
            }
        }
        Rplot_set_legend(plot, R_PLOT_LEGEND_TOP_LEFT);
        Rplot_set_axis_label(plot, R_PLOT_X, cstr("seconds").as_ptr());
        Rplot_set_axis_label(plot, R_PLOT_Y, cstr("req/s").as_ptr());
        Rplot_set_axis_label(plot, R_PLOT_Y2, cstr("ms").as_ptr());
        Rplot_set_axis_visible(plot, R_PLOT_Y2, 1);
        Rplot_set_tooltips(plot, 1);
    }
    st(|s| s.load.plot_ready = true);
}

/// Load-tests a request of the editor: its URL, headers and body with the variables filled in.
pub fn use_request(req: &Req, col: Option<&Value>) {
    let scope = scope_for(col);
    let auth = match col {
        Some(c) => model::effective_auth(c, &req.id, &req.auth),
        None if req.auth.kind == "inherit" => Auth { kind: "noauth".into(), ..Default::default() },
        None => req.auth.clone(),
    };
    match exec::build(req, &auth, &scope, &[]) {
        Ok((http, missing)) => {
            let label = format!("Using \"{}\": {}, {} body{}", req.name, super::plural(http.headers.len(), "header"), crate::views::tools::tools_core::http::size(http.body.len()), if missing.is_empty() { String::new() } else { format!(" · no value for {}", missing.join(", ")) });
            combo_set(w("api.load.method"), model::METHODS.iter().position(|m| *m == http.method).unwrap_or(0) as i32);
            set_input(w("api.load.url"), &http.url);
            ui::set_text(w("api.load.source"), &label);
            ui::visible(w("api.load.source"), true);
            let url = http.url.clone();
            st(|s| s.load.picked = Some((label, http, url)));
        }
        Err(e) => toast_error(&e),
    }
}

pub fn pick_dialog() {
    let cols = super::ws_collections();
    let mut options: Vec<(String, String, String)> = vec![];
    for c in &cols {
        let mut labels = vec![];
        model::request_labels(&c["item"], "", &mut labels);
        for (l, id) in labels {
            options.push((format!("{} / {l}", model::collection_name(c)), c["id"].as_str().unwrap_or("").to_string(), id));
        }
    }
    if options.is_empty() {
        toast_error("No saved request in this workspace.");
        return;
    }
    let xml = r#"<Border Class="dialog panel" Padding="18" Width="480"><VBox Spacing="10"><Label Text="Load-test a request" TextSize="16"/><Label Class="dim" Wrap="true" Text="Its URL, headers, auth and body, with the variables of the active environment. Scripts do not run during a load test."/><ComboBox Name="api.lp.req"/><HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Cancel" OnClicked="dialog.cancel"/><Button Text="Use it" Style="Primary" OnClicked="dialog.ok"/></HBox></VBox></Border>"#;
    let content = widget_from_xml(xml);
    combo_fill(find(content, "api.lp.req"), &options.iter().map(|o| o.0.clone()).collect::<Vec<_>>(), 0);
    if crate::views::run_dialog_widget(content) != 1 {
        return;
    }
    let i = combo_get(find(content, "api.lp.req")).max(0) as usize;
    let Some((_, cid, rid)) = options.get(i).cloned() else { return };
    let Some(col) = collection(&cid) else { return };
    if let Some(item) = model::find(&col["item"], &rid) {
        use_request(&Req::from_item(item), Some(&col));
    }
}

pub fn start() {
    if st(|s| s.load.run.as_ref().is_some_and(|r| !r.finished())) {
        return;
    }
    let url_typed = ui::input_text(w("api.load.url")).trim().to_string();
    if url_typed.is_empty() {
        toast_error("Type a URL, or take a request of a collection.");
        return;
    }
    let method = model::METHODS.get(combo_get(w("api.load.method")).max(0) as usize).unwrap_or(&"GET").to_string();
    let req = match st(|s| s.load.picked.clone()) {
        Some((_, mut h, _)) => {
            h.method = method;
            h
        }
        None => HttpReq { method, url: exec::clean_url(&scope_for(None).r(&url_typed)), timeout_ms: 30_000, follow: false, verify: true, ..Default::default() },
    };
    if let Err(e) = crate::views::tools::tools_core::http::parse_url(&req.url) {
        toast_error(&e);
        return;
    }
    let by_count = combo_get(w("api.load.mode")) == 1;
    let amount = spin(w("api.load.amount")).max(1.0);
    let cfg = Config { req, users: spin(w("api.load.users")).max(1.0) as usize, duration_s: if by_count { 0.0 } else { amount }, count: if by_count { amount as u64 } else { 0 }, ramp_s: spin(w("api.load.ramp")).max(0.0), think_ms: spin(w("api.load.think")).max(0.0) as u64 };
    let run = Run::start(cfg);
    st(|s| {
        s.load.run = Some(run);
        s.load.shown_points = 0;
        s.load.last = None;
    });
    unsafe {
        let plot = w("api.load.plot");
        for i in 0..3 {
            Rplot_clear_series_data(plot, i);
        }
    }
    enable(w("api.load.go"), false);
    enable(w("api.load.stop"), true);
    ui::set_text(w("api.load.state"), "Running…");
}

/// Called four times a second: the live numbers, and the end of a run.
pub fn tick() {
    let Some((series, summary, finished, active, elapsed)) = st(|s| s.load.run.as_ref().map(|r| (r.series(), r.summary(), r.finished(), r.active_users(), r.started.elapsed().as_secs_f64()))) else { return };
    let done_before = st(|s| s.load.last.is_some());
    if done_before {
        return;
    }
    show_summary(&summary, active);
    // the last second is still filling: plot the complete ones
    let complete = if finished { series.len() } else { series.len().saturating_sub(1) };
    let shown = st(|s| s.load.shown_points);
    if complete > shown {
        let plot = w("api.load.plot");
        unsafe {
            for (i, (rps, mean, p95, _)) in series.iter().enumerate().take(complete).skip(shown) {
                let x = i as f64;
                Rplot_add_point(plot, 0, x, *rps);
                Rplot_add_point(plot, 1, x, *mean);
                Rplot_add_point(plot, 2, x, *p95);
            }
            Rplot_fit(plot);
        }
        st(|s| s.load.shown_points = complete);
    }
    ui::set_text(w("api.load.state"), &format!("{} {elapsed:.0} s", if finished { "Done in" } else { "Running for" }));
    if finished {
        enable(w("api.load.go"), true);
        enable(w("api.load.stop"), false);
        let url = st(|s| s.load.run.as_ref().map(|r| r.cfg.req.url.clone())).unwrap_or_default();
        let name = st(|s| s.load.picked.as_ref().map(|p| p.0.clone())).unwrap_or_default();
        let mut all = runs();
        all.insert(0, summary.to_json(&name, &url));
        all.truncate(RUNS_KEPT);
        set_setting("apiLoadRuns", &Value::Array(all));
        st(|s| {
            s.load.last = Some(summary.clone());
            // compare with the previous run of the same URL, else the one before
            s.load.compare_with = None;
        });
        render_runs();
    }
}

fn ms(v: f64) -> String {
    if v >= 1000.0 {
        format!("{:.2} s", v / 1000.0)
    } else {
        format!("{v:.0} ms")
    }
}

fn show_summary(s: &Summary, active: usize) {
    ui::set_text(w("api.load.rps"), &format!("{:.1}", s.rps));
    ui::set_text(w("api.load.total"), &s.requests.to_string());
    ui::set_text(w("api.load.p50"), &ms(s.p50));
    ui::set_text(w("api.load.p90"), &ms(s.p90));
    ui::set_text(w("api.load.p95"), &ms(s.p95));
    ui::set_text(w("api.load.p99"), &ms(s.p99));
    let pct = if s.requests == 0 { 0.0 } else { s.errors as f64 * 100.0 / s.requests as f64 };
    ui::set_text(w("api.load.errors"), &format!("{} ({pct:.1}%)", s.errors));
    ui::set_text(w("api.load.active"), &active.to_string());
    let codes: Vec<Vec<String>> = s.statuses.iter().map(|(k, v)| vec![k.to_string(), v.to_string()]).collect();
    table_fill(w("api.load.codes"), &codes);
    let errs: Vec<Vec<String>> = s.errors_by_kind.iter().map(|(k, v)| vec![k.clone(), v.to_string()]).collect();
    table_fill(w("api.load.errs"), &errs);
}

fn runs() -> Vec<Value> {
    setting("apiLoadRuns").as_array().cloned().unwrap_or_default()
}

pub fn render_runs() {
    let table = w("api.load.runs");
    if table == R_INVALID_ID {
        return;
    }
    let rows: Vec<Vec<String>> = runs()
        .iter()
        .map(|r| {
            let s = Summary::from_json(r);
            vec![r["at"].as_str().unwrap_or("").get(..16).unwrap_or("").replace('T', " "), r["url"].as_str().unwrap_or("").to_string(), s.users.to_string(), format!("{:.1}", s.rps), ms(s.p95), s.errors.to_string()]
        })
        .collect();
    table_fill(table, &rows);
    render_compare();
}

fn render_compare() {
    let all = runs();
    let (last, chosen) = st(|s| (s.load.last.clone(), s.load.compare_with));
    // this run: the one just finished (the newest saved), else the newest
    let this = last.or_else(|| all.first().map(Summary::from_json));
    let Some(this) = this else {
        table_fill(w("api.load.compare"), &[]);
        return;
    };
    let url = all.first().and_then(|r| r["url"].as_str()).unwrap_or("").to_string();
    let other = match chosen {
        Some(i) => all.get(i),
        None => all.iter().skip(1).find(|r| r["url"].as_str() == Some(url.as_str())).or_else(|| all.get(1)),
    };
    let Some(other) = other.map(Summary::from_json) else {
        table_fill(w("api.load.compare"), &[vec!["Run again to compare".into(), String::new(), String::new(), String::new()]]);
        return;
    };
    let rows: Vec<Vec<String>> = load::compare(&this, &other)
        .into_iter()
        .map(|(label, a, b, change, better)| {
            let unit = if label.contains("Errors") { " pts" } else { " %" };
            vec![label, format!("{a:.1}"), format!("{b:.1}"), format!("{}{change:+.1}{unit} {}", if better { "✓ " } else { "✗ " }, if better { "better" } else { "worse" })]
        })
        .collect();
    table_fill(w("api.load.compare"), &rows);
}
