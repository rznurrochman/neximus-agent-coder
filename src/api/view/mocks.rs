//! The Mock · Webhooks page: the listener, what it received (live), replays, and the mock routes.
use super::super::apicore::client::{self, HttpReq};
use super::super::apicore::mock::{self, Captured, Route};
use super::super::apicore::model::{self, Body, Kv, Req};
use super::{combo_fill, combo_get, editor, enable, is_filling, on_table_select, set_editor, set_setting, setting, spin, st, table_add, table_fill, table_selected, toast, toast_error, w};
use crate::rt;
use crate::ui::{self, esc, find};
use serde_json::{json, Value};

#[derive(Default)]
pub struct MockSt {
    pub server: Option<mock::Server>,
    pub received: Vec<Captured>,
    pub routes: Vec<Route>,
    pub selected: Option<usize>,
}

const KEPT: usize = 2000;

pub fn bind() {
    on_table_select(w("api.mock.list"), |i| {
        if is_filling() {
            return;
        }
        let c = st(|s| s.mock.received.get(i.max(0) as usize).cloned());
        st(|s| s.mock.selected = (i >= 0).then_some(i as usize));
        if let Some(c) = c {
            set_editor(w("api.mock.detail"), &dump(&c));
        }
    });
    rt::on("api.mock.start", start);
    rt::on("api.mock.stop", stop);
    rt::on("api.mock.copyurl", || {
        let u = base_url();
        ui::clipboard_set(&u);
        toast(&format!("Copied {u}"));
    });
    rt::on("api.mock.clear", || {
        st(|s| {
            s.mock.received.clear();
            s.mock.selected = None;
        });
        table_fill(w("api.mock.list"), &[]);
        set_editor(w("api.mock.detail"), "");
        ui::set_text(w("api.mock.count"), "0");
    });
    rt::on("api.mock.export", || {
        super::defer(|| {
            let all: Vec<Value> = st(|s| s.mock.received.iter().map(|c| c.to_json()).collect());
            super::write_out("Export received requests", "webhooks.json", serde_json::to_string_pretty(&all).unwrap_or_default().as_bytes());
        })
    });
    rt::on("api.mock.replay", replay);
    rt::on("api.mock.open", || {
        let Some(c) = selected() else {
            toast_error("Select a request first.");
            return;
        };
        let base = ui::input_text(w("api.mock.replayurl")).trim().trim_end_matches('/').to_string();
        let base = if base.is_empty() { base_url() } else { base };
        let mut r = Req::new(&format!("{} {}", c.method, c.path()));
        r.method = c.method.to_uppercase();
        r.url = format!("{base}{}", c.target);
        r.params = model::params_from_url(&r.url, &[]);
        r.headers = c.headers.iter().filter(|(k, _)| !skip_header(k)).map(|(k, v)| Kv::new(k, v)).collect();
        if !c.body.is_empty() {
            let text = String::from_utf8_lossy(&c.body).into_owned();
            let ct = c.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("content-type")).map(|(_, v)| v.to_lowercase()).unwrap_or_default();
            r.body = Body { mode: "raw".into(), lang: if ct.contains("json") { "json" } else if ct.contains("xml") { "xml" } else { "text" }.into(), raw: text, ..Default::default() };
        }
        unsafe { raven::Rtab_view_set_active(w("api.main"), 0) };
        editor::new_tab(r, None, false);
    });
    rt::on("api.mock.route-from", || {
        let Some(c) = selected() else {
            toast_error("Select a request first.");
            return;
        };
        let r = Route { id: crate::agents::uuid(), enabled: true, name: String::new(), method: c.method.to_uppercase(), path: c.path().to_string(), status: 200, headers: vec![("Content-Type".into(), "application/json".into())], body: "{\"ok\": true}".into(), delay_ms: 0 };
        super::defer(move || {
            if let Some(r) = route_dialog(r) {
                st(|s| s.mock.routes.insert(0, r));
                routes_changed();
            }
        });
    });
    rt::on("api.route.add", || super::defer(add_route));
    rt::on("api.route.edit", || {
        let i = table_selected(w("api.routes"));
        let Some(r) = st(|s| s.mock.routes.get(i.max(0) as usize).cloned()).filter(|_| i >= 0) else {
            toast_error("Select a route first.");
            return;
        };
        super::defer(move || {
            if let Some(n) = route_dialog(r) {
                st(|s| {
                    if let Some(x) = s.mock.routes.get_mut(i as usize) {
                        *x = n;
                    }
                });
                routes_changed();
            }
        });
    });
    rt::on("api.route.toggle", || {
        let i = table_selected(w("api.routes"));
        if i < 0 {
            return;
        }
        st(|s| {
            if let Some(r) = s.mock.routes.get_mut(i as usize) {
                r.enabled = !r.enabled;
            }
        });
        routes_changed();
        unsafe { raven::Rtable_set_selected(w("api.routes"), i) };
    });
    rt::on("api.route.up", || {
        let i = table_selected(w("api.routes"));
        if i <= 0 {
            return;
        }
        st(|s| s.mock.routes.swap(i as usize, i as usize - 1));
        routes_changed();
        unsafe { raven::Rtable_set_selected(w("api.routes"), i - 1) };
    });
    rt::on("api.route.delete", || {
        let i = table_selected(w("api.routes"));
        if i < 0 {
            return;
        }
        st(|s| {
            if (i as usize) < s.mock.routes.len() {
                s.mock.routes.remove(i as usize);
            }
        });
        routes_changed();
    });
    rt::on("api.route.examples", || super::defer(examples_dialog));
}

pub fn add_route() {
    let r = Route { id: crate::agents::uuid(), enabled: true, name: String::new(), method: "GET".into(), path: "/hello/:name".into(), status: 200, headers: vec![("Content-Type".into(), "application/json".into())], body: "{\"hello\": \"{{name}}\", \"id\": \"{{$guid}}\"}".into(), delay_ms: 0 };
    if let Some(r) = route_dialog(r) {
        st(|s| s.mock.routes.push(r));
        routes_changed();
    }
}

fn skip_header(k: &str) -> bool {
    ["host", "content-length", "connection", "accept-encoding", "transfer-encoding"].iter().any(|h| k.eq_ignore_ascii_case(h))
}

fn selected() -> Option<Captured> {
    st(|s| s.mock.selected.and_then(|i| s.mock.received.get(i).cloned()))
}

fn base_url() -> String {
    let port = st(|s| s.mock.server.as_ref().map(|x| x.port)).unwrap_or(spin(w("api.mock.port")) as u16);
    format!("http://127.0.0.1:{port}")
}

fn dump(c: &Captured) -> String {
    let mut t = format!("{} {} HTTP/1.1\n", c.method, c.target);
    for (k, v) in &c.headers {
        t.push_str(&format!("{k}: {v}\n"));
    }
    t.push('\n');
    if !c.body.is_empty() {
        match client::printable(&c.body) {
            Some(b) => t.push_str(&crate::views::tools::tools_core::http::pretty_json(&b).unwrap_or(b)),
            None => t.push_str(&format!("(binary body, {})", crate::views::tools::tools_core::http::size(c.body.len()))),
        }
    }
    t.push_str(&format!("\n\n— from {} at {} · answered {} {}", c.remote, super::clock(c.time_ms), c.status, if c.route.is_empty() { "(default receipt)".to_string() } else { format!("by {}", c.route) }));
    t
}

pub fn start() {
    if st(|s| s.mock.server.is_some()) {
        return;
    }
    let bind = if combo_get(w("api.mock.bind")) == 1 { "0.0.0.0" } else { "127.0.0.1" };
    let port = spin(w("api.mock.port")).clamp(1.0, 65535.0) as u16;
    let routes = st(|s| s.mock.routes.clone());
    match mock::start(bind, port, routes, |c| {
        rt::post(move || received(c));
    }) {
        Ok(srv) => {
            let p = srv.port;
            st(|s| s.mock.server = Some(srv));
            ui::set_text(w("api.mock.state"), &format!("Listening on http://{bind}:{p}"));
            enable(w("api.mock.start"), false);
            enable(w("api.mock.stop"), true);
            set_setting("apiMockPort", &json!(p));
        }
        Err(e) => toast_error(&e),
    }
}

pub fn stop() {
    if let Some(s) = st(|s| s.mock.server.take()) {
        s.stop();
    }
    ui::set_text(w("api.mock.state"), "Stopped");
    enable(w("api.mock.start"), true);
    enable(w("api.mock.stop"), false);
}

fn received(c: Captured) {
    let row = vec![c.n.to_string(), super::clock(c.time_ms), c.method.clone(), c.target.clone(), format!("{} {}", c.status, if c.route.is_empty() { "receipt".to_string() } else { c.route.clone() })];
    let over = st(|s| {
        s.mock.received.push(c);
        if s.mock.received.len() > KEPT {
            s.mock.received.remove(0);
            s.mock.selected = None;
            true
        } else {
            false
        }
    });
    if over {
        let rows: Vec<Vec<String>> = st(|s| s.mock.received.iter().map(|c| vec![c.n.to_string(), super::clock(c.time_ms), c.method.clone(), c.target.clone(), format!("{} {}", c.status, c.route)]).collect());
        table_fill(w("api.mock.list"), &rows);
    } else {
        table_add(w("api.mock.list"), &row);
    }
    ui::set_text(w("api.mock.count"), &st(|s| s.mock.received.len()).to_string());
}

pub fn replay() {
    let Some(c) = selected() else {
        toast_error("Select a request first.");
        return;
    };
    let base = ui::input_text(w("api.mock.replayurl")).trim().trim_end_matches('/').to_string();
    if base.is_empty() {
        toast_error("Type where to send it: http://localhost:3000");
        return;
    }
    let base = super::scope_for(None).r(&base);
    let req = HttpReq {
        method: c.method.clone(),
        url: super::super::apicore::exec::clean_url(&format!("{base}{}", c.target)),
        headers: c.headers.iter().filter(|(k, _)| !skip_header(k)).cloned().collect(),
        body: c.body.clone(),
        timeout_ms: 30_000,
        follow: false,
        verify: true,
    };
    ui::set_text(w("api.mock.replaystate"), &format!("Sending to {}…", req.url));
    std::thread::spawn(move || {
        let r = client::send(&req, None);
        rt::post(move || match r {
            Ok(r) => ui::set_text(w("api.mock.replaystate"), &format!("→ {} in {:.0} ms · {}", r.status, r.timing.total, crate::views::tools::tools_core::http::size(r.body.len()))),
            Err(e) => ui::set_text(w("api.mock.replaystate"), &format!("✗ {}", e.msg)),
        });
    });
}

// ---------- routes ----------

pub fn load_routes() {
    let routes: Vec<Route> = setting("apiMockRoutes").as_array().into_iter().flatten().map(Route::from_json).collect();
    st(|s| s.mock.routes = routes);
    if let Some(p) = setting("apiMockPort").as_u64() {
        super::set_spin(w("api.mock.port"), p as f64);
    }
    render_routes();
}

fn routes_changed() {
    let routes = st(|s| s.mock.routes.clone());
    set_setting("apiMockRoutes", &Value::Array(routes.iter().map(|r| r.to_json()).collect()));
    st(|s| {
        if let Some(srv) = &s.mock.server {
            srv.set_routes(routes.clone());
        }
    });
    render_routes();
}

fn render_routes() {
    let rows: Vec<Vec<String>> = st(|s| {
        s.mock
            .routes
            .iter()
            .map(|r| vec![if r.enabled { "✓".into() } else { "–".into() }, r.method.clone(), r.path.clone(), r.status.to_string(), if r.delay_ms > 0 { format!("{} ms", r.delay_ms) } else { String::new() }, r.name.clone()])
            .collect()
    });
    table_fill(w("api.routes"), &rows);
}

/// One route per saved example of a collection; how many were added.
pub fn routes_from_collection(col: &Value) -> usize {
    let mut n = 0;
    for item in model::requests_in(&col["item"]) {
        let r = Req::from_item(&item);
        for ex in &r.examples {
            let route = Route::from_example(ex, &r.method, &r.url);
            let dup = st(|s| s.mock.routes.iter().any(|x| x.method == route.method && x.path == route.path && x.status == route.status && x.body == route.body));
            if !dup {
                st(|s| s.mock.routes.push(route));
                n += 1;
            }
        }
    }
    routes_changed();
    n
}

pub fn examples_dialog() {
    let cols = super::ws_collections();
    if cols.is_empty() {
        toast_error("No collection in this workspace.");
        return;
    }
    let labels: Vec<String> = cols
        .iter()
        .map(|c| {
            let n: usize = model::requests_in(&c["item"]).iter().map(|i| i["response"].as_array().map(|a| a.len()).unwrap_or(0)).sum();
            format!("{} ({})", model::collection_name(c), super::plural(n, "example"))
        })
        .collect();
    let xml = r#"<Border Class="dialog panel" Padding="18" Width="440"><VBox Spacing="10"><Label Text="Routes from examples" TextSize="16"/><Label Class="dim" Wrap="true" Text="Each saved example answers its request's method and path (the {{variables}} of the path match any segment)."/><ComboBox Name="api.ex.col"/><HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Cancel" OnClicked="dialog.cancel"/><Button Text="Add routes" Style="Primary" OnClicked="dialog.ok"/></HBox></VBox></Border>"#;
    let content = raven::widget_from_xml(xml);
    combo_fill(find(content, "api.ex.col"), &labels, 0);
    if crate::views::run_dialog_widget(content) != 1 {
        return;
    }
    let i = combo_get(find(content, "api.ex.col")).max(0) as usize;
    if let Some(c) = cols.get(i) {
        let n = routes_from_collection(c);
        toast(&format!("{} added.", super::plural(n, "route")));
    }
}

fn route_dialog(r: Route) -> Option<Route> {
    let methods = ["*", "GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];
    let headers: String = r.headers.iter().map(|(k, v)| format!("{k}: {v}")).collect::<Vec<_>>().join("\n");
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="560">
  <VBox Spacing="8">
    <Label Text="Mock route" TextSize="16"/>
    <HBox Spacing="8"><Label Text="Name" Class="dim" Width="80" Slot.VAlign="Center"/><TextInput Name="api.rd.name" Text="{}" Placeholder="optional" Slot.Fill="1"/></HBox>
    <HBox Spacing="8"><Label Text="Request" Class="dim" Width="80" Slot.VAlign="Center"/><ComboBox Name="api.rd.method" Width="100"/><TextInput Name="api.rd.path" Text="{}" Placeholder="/users/:id" Slot.Fill="1"/></HBox>
    <HBox Spacing="8"><Label Text="Status" Class="dim" Width="80" Slot.VAlign="Center"/><SpinBox Name="api.rd.status" Min="100" Max="599" Value="{}" Width="100"/><Label Text="Delay (ms)" Class="dim" Slot.VAlign="Center"/><SpinBox Name="api.rd.delay" Min="0" Max="120000" Step="100" Value="{}" Width="110"/></HBox>
    <Label Text="Headers (Name: value)" Class="dim" TextSize="12"/>
    <TextEditor Name="api.rd.headers" Height="70" LineNumbers="false" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12">{}</TextEditor>
    <Label Text="Body · {{{{id}}}} for a :id of the path, {{{{$guid}}}}, {{{{$timestamp}}}}…" Class="dim" TextSize="12"/>
    <TextEditor Name="api.rd.body" Height="170" Language="JSON" LineNumbers="true" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12">{}</TextEditor>
    <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Cancel" OnClicked="dialog.cancel"/><Button Text="OK" Style="Primary" OnClicked="dialog.ok"/></HBox>
  </VBox>
</Border>"#,
        esc(&r.name),
        esc(&r.path),
        r.status,
        r.delay_ms,
        esc(&headers),
        esc(&r.body)
    );
    let content = raven::widget_from_xml(&xml);
    let mcombo = find(content, "api.rd.method");
    combo_fill(mcombo, &methods.iter().map(|m| m.to_string()).collect::<Vec<_>>(), methods.iter().position(|m| m.eq_ignore_ascii_case(&r.method)).unwrap_or(1) as i32);
    if crate::views::run_dialog_widget(content) != 1 {
        return None;
    }
    let path = ui::input_text(find(content, "api.rd.path")).trim().to_string();
    Some(Route {
        id: r.id,
        enabled: r.enabled,
        name: ui::input_text(find(content, "api.rd.name")).trim().to_string(),
        method: methods.get(combo_get(mcombo).max(0) as usize).unwrap_or(&"*").to_string(),
        path: if path.starts_with('/') { path } else { format!("/{path}") },
        status: spin(find(content, "api.rd.status")) as u16,
        headers: crate::views::tools::tools_core::http::parse_headers(&ui::editor_text(find(content, "api.rd.headers"))),
        body: ui::editor_text(find(content, "api.rd.body")),
        delay_ms: spin(find(content, "api.rd.delay")) as u64,
    })
}
