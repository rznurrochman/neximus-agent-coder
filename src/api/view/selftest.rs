//! A scripted check of the menu without a window: `NEXIMUS_API_SELFTEST=1 NEXIMUS_VIEW=api neximus --test` (with
//! NEXIMUS_DATA on a copy of the data). It talks only to a mock server it starts on 127.0.0.1 and prints what
//! happened, one `api-selftest:` line per step.
use super::super::apicore::mock::{self, Route};
use super::super::apicore::model::{self, Req};
use super::{editor, st, w};
use raven::*;
use std::time::{Duration, Instant};

fn pump(until: impl Fn() -> bool, secs: f64) -> bool {
    let t = Instant::now();
    while t.elapsed().as_secs_f64() < secs {
        if until() {
            return true;
        }
        unsafe { Rdraw_frame() };
        std::thread::sleep(Duration::from_millis(5));
    }
    until()
}

fn say(s: &str) {
    println!("api-selftest: {s}");
}

pub fn run() {
    let routes = vec![
        Route { id: "1".into(), enabled: true, name: "login".into(), method: "POST".into(), path: "/login".into(), status: 200, headers: vec![("Content-Type".into(), "application/json".into()), ("Set-Cookie".into(), "sid=s3cr3t; Path=/".into())], body: "{\"token\": \"abc\", \"user\": {\"id\": 7, \"tags\": [\"a\", \"b\"]}}".into(), delay_ms: 0 },
        Route { id: "2".into(), enabled: true, name: "user".into(), method: "GET".into(), path: "/users/:id".into(), status: 200, headers: vec![("Content-Type".into(), "application/json".into())], body: "{\"id\": \"{{id}}\"}".into(), delay_ms: 0 },
    ];
    let srv = match mock::start("127.0.0.1", 0, routes, |_| {}) {
        Ok(s) => s,
        Err(e) => return say(&format!("FAIL mock server: {e}")),
    };
    let base = format!("http://127.0.0.1:{}", srv.port);
    // an environment to receive what the tests set
    let env = model::new_environment("Self test");
    let env_id = env["id"].as_str().unwrap_or("").to_string();
    super::put_env(&env);
    super::set_setting("apiEnvironment", &serde_json::json!(env_id));
    super::side::env_picker();
    // a curl command imported
    super::tree::import_text(&format!("curl -X POST {base}/login -H 'Content-Type: application/json' -d '{{\"user\":\"ann\"}}'"), "the self test");
    let (name, url) = st(|s| s.tabs.get(s.active).map(|t| (t.req.name.clone(), t.req.url.clone()))).unwrap_or_default();
    say(&format!("imported curl → tab \"{name}\" {url}"));
    editor::edit(|r| r.test = "assert status == 200\nassert json.user.tags.length == 2\nassert header Content-Type contains json\nset env token = json.token\nassert time < 5000".into());
    editor::load_tab();
    editor::send();
    let ok = pump(|| st(|s| s.tabs.get(s.active).is_some_and(|t| t.resp.is_some() && !t.busy)), 10.0);
    let tests = st(|s| s.tabs.get(s.active).and_then(|t| t.resp.clone())).map(|ex| (ex.tests.tests.iter().filter(|t| t.passed).count(), ex.tests.tests.len(), ex.resp.as_ref().map(|r| r.as_ref().map(|r| r.status).unwrap_or(0))));
    say(&format!("send: answered={ok} tests={tests:?} status label=\"{}\"", unsafe { text(Rlabel_get_text(w("api.resp.status"))) }));
    let token = super::scope_for(None).get("token");
    say(&format!("env token after the test script: {token:?}"));
    say(&format!("cookie jar: {} cookie(s)", super::jar().cookies.len()));
    say(&format!("history: {} entr(ies)", crate::app::with(|a| a.store.items(super::HIST)).len()));
    say(&format!("pretty tree rows: {}", unsafe { Rtree_view_get_item_count(w("api.resp.tree")) }));
    // a second request through a {{variable}} and the cookie
    let mut r = Req::new("User");
    r.url = format!("{base}/users/{{{{token}}}}");
    r.params = model::params_from_url(&r.url, &[]);
    r.test = "assert json.id == {{token}}".into();
    let col_id = st(|s| s.tabs.get(s.active).and_then(|t| t.col.clone())).unwrap_or_default();
    if let Some(mut c) = super::collection(&col_id) {
        model::insert(&mut c["item"], None, None, r.to_item());
        super::put_collection(&c);
        super::tree::render();
        editor::open_item(&col_id, &r.id, false);
        editor::send();
        pump(|| st(|s| s.tabs.get(s.active).is_some_and(|t| t.resp.is_some() && !t.busy)), 10.0);
        let r2 = st(|s| s.tabs.get(s.active).and_then(|t| t.resp.clone()));
        if let Some(ex) = r2 {
            say(&format!("variable request: url={} passed={}/{} sent cookie={}", ex.http.url, ex.tests.tests.iter().filter(|t| t.passed).count(), ex.tests.tests.len(), ex.resp.as_ref().and_then(|r| r.as_ref().ok()).map(|r| r.sent_headers.iter().any(|(k, v)| k == "Cookie" && v.contains("sid="))).unwrap_or(false)));
        }
        for lang in ["curl", "python", "go"] {
            let code = editor::code_for(&r, super::collection(&col_id).as_ref(), lang).unwrap_or_default();
            say(&format!("code {lang}: {}", code.lines().find(|l| l.contains("127.0.0.1")).unwrap_or("").trim()));
        }
        // the runner
        super::runner::choose(&col_id, None);
        super::runner::start();
        pump(|| st(|s| s.runner.stop.is_none() && !s.runner.rows.is_empty()), 15.0);
        let rows = st(|s| s.runner.rows.clone());
        say(&format!("runner: {} rows, {} tests passed, {} failed", rows.len(), rows.iter().map(|r| r.passed).sum::<usize>(), rows.iter().map(|r| r.failed).sum::<usize>()));
    }
    // the load test
    crate::ui::set_input_text(w("api.load.url"), &format!("{base}/users/1"));
    super::set_spin(w("api.load.users"), 4.0);
    super::combo_set(w("api.load.mode"), 1);
    super::set_spin(w("api.load.amount"), 60.0);
    super::loadtest::start();
    pump(|| st(|s| s.load.last.is_some()), 20.0);
    let sum = st(|s| s.load.last.clone());
    if let Some(s) = sum {
        say(&format!("load: {} requests, {} errors, p50 {:.1} ms, p99 {:.1} ms, codes {:?}", s.requests, s.errors, s.p50, s.p99, s.statuses));
    } else {
        say("FAIL load test did not finish");
    }
    // the webhook catcher of the page, a request sent to it, then replayed to the first server
    let free = std::net::TcpListener::bind("127.0.0.1:0").map(|l| l.local_addr().map(|a| a.port()).unwrap_or(0)).unwrap_or(0);
    super::set_spin(w("api.mock.port"), free as f64);
    super::mocks::start();
    let hook = Req { method: "POST".into(), url: format!("http://127.0.0.1:{free}/hooks/github?x=1"), body: model::Body { mode: "raw".into(), raw: "{\"event\":\"push\"}".into(), ..Default::default() }, ..Req::new("Hook") };
    editor::new_tab(hook, None, false);
    editor::send();
    pump(|| st(|s| !s.mock.received.is_empty()), 10.0);
    let got = st(|s| s.mock.received.first().map(|c| (c.method.clone(), c.target.clone(), String::from_utf8_lossy(&c.body).into_owned())));
    say(&format!("catcher received: {got:?}"));
    st(|s| s.mock.selected = Some(0));
    crate::ui::set_input_text(w("api.mock.replayurl"), &base);
    super::mocks::replay();
    pump(|| unsafe { text(Rlabel_get_text(w("api.mock.replaystate"))) }.starts_with('→'), 10.0);
    say(&format!("replay: {}", unsafe { text(Rlabel_get_text(w("api.mock.replaystate"))) }));
    // server-sent events from a route of the first server
    srv.set_routes(vec![Route { id: "3".into(), enabled: true, name: "events".into(), method: "GET".into(), path: "/events".into(), status: 200, headers: vec![("Content-Type".into(), "text/event-stream".into())], body: "event: tick\ndata: 1\n\ndata: {\"n\": 2}\n\n".into(), delay_ms: 0 }]);
    super::combo_set(w("api.rt.mode"), 1);
    crate::ui::set_input_text(w("api.rt.url"), &format!("{base}/events"));
    super::realtime::connect();
    pump(|| st(|s| s.rt.log.iter().filter(|l| l.1 == "↓").count() >= 2), 10.0);
    say(&format!("sse: {:?}", st(|s| s.rt.log.iter().filter(|l| l.1 == "↓").map(|l| l.2.clone()).collect::<Vec<_>>())));
    super::realtime::close();
    // every dialog once (closed by a timer), so that their XML is checked too
    let started = Instant::now();
    for (name, f) in [("code", editor::code_dialog as fn()), ("help", editor::script_help), ("save", editor::save), ("route", super::mocks::add_route), ("examples", super::mocks::examples_dialog), ("load-pick", super::loadtest::pick_dialog)] {
        crate::rt::later(0.3, || crate::views::close_dialog(0));
        f();
        say(&format!("dialog {name} opened and closed"));
    }
    if let Some(c) = super::ws_collections().first() {
        let id = c["id"].as_str().unwrap_or("").to_string();
        crate::rt::later(0.3, || crate::views::close_dialog(0));
        super::tree::settings_dialog(&id, None);
        say("dialog collection settings opened and closed");
    }
    say(&format!("dialogs took {:.1} s", started.elapsed().as_secs_f64()));
    st(|s| s.env_edit = env_id.clone());
    super::side::render_env_editor();
    say(&format!("environment rows shown: {}", st(|s| s.env_rows.len())));
    super::mocks::stop();
    srv.stop();
    say("done");
}
