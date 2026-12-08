//! The collection runner: the requests of a collection or folder in order, for some iterations (or one per row of a
//! CSV / JSON data file, whose columns become variables), with a delay between requests; `next "Name"` / `next stop`
//! in a script change the order. Results as rows, exported as JSON or CSV.
use super::cookies::Jar;
use super::exec;
use super::model::{self, Req};
use super::vars::{Layer, Scope};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[derive(Clone, Debug, Default)]
pub struct Row {
    pub iteration: usize,
    pub name: String,
    pub method: String,
    pub url: String,
    pub status: Option<u16>,
    pub ms: f64,
    pub size: usize,
    pub passed: usize,
    pub failed: usize,
    pub error: String,
    /// "name: message" of each failed test
    pub failures: Vec<String>,
    pub skipped: bool,
}

/// Parses a CSV text: the first line names the columns. Quotes and doubled quotes are understood.
pub fn parse_csv(text: &str) -> Vec<Vec<(String, String)>> {
    let mut records: Vec<Vec<String>> = vec![];
    let mut field = String::new();
    let mut rec: Vec<String> = vec![];
    let mut quoted = false;
    let c: Vec<char> = text.trim_start_matches('\u{feff}').chars().collect();
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        if quoted {
            if ch == '"' {
                if c.get(i + 1) == Some(&'"') {
                    field.push('"');
                    i += 1;
                } else {
                    quoted = false;
                }
            } else {
                field.push(ch);
            }
        } else {
            match ch {
                '"' if field.is_empty() => quoted = true,
                ',' => rec.push(std::mem::take(&mut field)),
                '\r' => {}
                '\n' => {
                    rec.push(std::mem::take(&mut field));
                    if !(rec.len() == 1 && rec[0].is_empty()) {
                        records.push(std::mem::take(&mut rec));
                    }
                    rec.clear();
                }
                _ => field.push(ch),
            }
        }
        i += 1;
    }
    if !field.is_empty() || !rec.is_empty() {
        rec.push(field);
        records.push(rec);
    }
    let Some(head) = records.first().cloned() else { return vec![] };
    records[1..].iter().map(|r| head.iter().enumerate().map(|(i, h)| (h.trim().to_string(), r.get(i).cloned().unwrap_or_default())).collect()).collect()
}

/// A data file: CSV, or a JSON array of objects.
pub fn parse_data(text: &str) -> Result<Vec<Vec<(String, String)>>, String> {
    let t = text.trim();
    if t.starts_with('[') {
        let v: Value = serde_json::from_str(t).map_err(|e| format!("JSON: {e}"))?;
        return Ok(v
            .as_array()
            .into_iter()
            .flatten()
            .map(|o| o.as_object().into_iter().flatten().map(|(k, x)| (k.clone(), super::script::text(x))).collect())
            .collect());
    }
    Ok(parse_csv(text))
}

#[derive(Clone)]
pub struct Plan {
    /// the collection (for inherited auth and scripts)
    pub col: Value,
    /// the requests to run, in order
    pub items: Vec<Value>,
    pub iterations: usize,
    pub delay_ms: u64,
    pub data: Vec<Vec<(String, String)>>,
    pub stop_on_failure: bool,
}

pub enum Progress {
    Row(Row),
    /// done: the variables of each layer at the end, the cookies
    Done(Scope, Jar),
}

/// Runs a plan (blocking). `on` gets each row as it finishes, then Done.
pub fn run(plan: Plan, mut scope: Scope, mut jar: Jar, stop: Arc<AtomicBool>, on: &dyn Fn(Progress)) {
    let iterations = if plan.data.is_empty() { plan.iterations.max(1) } else { plan.data.len() };
    let reqs: Vec<Req> = plan.items.iter().map(Req::from_item).collect();
    'outer: for it in 0..iterations {
        scope.layers.remove(&Layer::Data);
        scope.layers.remove(&Layer::Local);
        if let Some(row) = plan.data.get(it) {
            for (k, v) in row {
                scope.set(Layer::Data, k, v);
            }
        }
        let mut i = 0;
        let mut steps = 0;
        while i < reqs.len() {
            if stop.load(Ordering::Relaxed) {
                break 'outer;
            }
            steps += 1;
            if steps > reqs.len() * 50 {
                // a `next` loop that does not end
                break;
            }
            let req = &reqs[i];
            let ex = exec::execute(req, Some(&plan.col), &mut scope, &mut jar);
            let mut row = Row { iteration: it + 1, name: req.name.clone(), method: req.method.clone(), url: ex.http.url.clone(), skipped: ex.skipped, ..Default::default() };
            match &ex.resp {
                Some(Ok(r)) => {
                    row.status = Some(r.status);
                    row.ms = r.timing.total;
                    row.size = r.body.len();
                }
                Some(Err(e)) => row.error = e.msg.clone(),
                None => row.error = ex.error.clone().unwrap_or_default(),
            }
            for t in &ex.tests.tests {
                if t.passed {
                    row.passed += 1;
                } else {
                    row.failed += 1;
                    row.failures.push(format!("{}: {}", t.name, t.message));
                }
            }
            for e in ex.pre.errors.iter().chain(ex.tests.errors.iter()) {
                if !row.failures.iter().any(|f| f.contains(e.as_str())) {
                    row.failures.push(e.clone());
                }
            }
            let failed = row.failed > 0 || !row.error.is_empty();
            on(Progress::Row(row));
            if failed && plan.stop_on_failure {
                break 'outer;
            }
            let next = ex.tests.next.clone().or(ex.pre.next.clone());
            match next {
                Some(None) => break,
                Some(Some(name)) => match reqs.iter().position(|r| r.name == name) {
                    Some(j) => i = j,
                    None => i += 1,
                },
                None => i += 1,
            }
            if plan.delay_ms > 0 && !stop.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(plan.delay_ms));
            }
        }
    }
    on(Progress::Done(scope, jar));
}

pub fn rows_json(rows: &[Row]) -> Value {
    Value::Array(
        rows.iter()
            .map(|r| json!({"iteration": r.iteration, "name": r.name, "method": r.method, "url": r.url, "status": r.status, "ms": (r.ms * 10.0).round() / 10.0, "size": r.size, "passed": r.passed, "failed": r.failed, "error": r.error, "failures": r.failures, "skipped": r.skipped}))
            .collect(),
    )
}

fn csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

pub fn rows_csv(rows: &[Row]) -> String {
    let mut out = String::from("iteration,name,method,url,status,ms,size,passed,failed,error,failures\n");
    for r in rows {
        out.push_str(
            &[
                r.iteration.to_string(),
                csv_field(&r.name),
                r.method.clone(),
                csv_field(&r.url),
                r.status.map(|s| s.to_string()).unwrap_or_default(),
                format!("{:.1}", r.ms),
                r.size.to_string(),
                r.passed.to_string(),
                r.failed.to_string(),
                csv_field(&r.error),
                csv_field(&r.failures.join("; ")),
            ]
            .join(","),
        );
        out.push('\n');
    }
    out
}

/// The requests of a collection or of one of its folders.
pub fn items_of(col: &Value, folder: Option<&str>) -> Vec<Value> {
    match folder {
        Some(id) => model::find(&col["item"], id).map(|f| if model::is_folder(f) { model::requests_in(&f["item"]) } else { vec![f.clone()] }).unwrap_or_default(),
        None => model::requests_in(&col["item"]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_files() {
        let rows = parse_csv("id,name\n1,\"Ann, \"\"A\"\"\"\r\n2,Bob\n\n");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0][1], ("name".to_string(), "Ann, \"A\"".to_string()));
        let j = parse_data(r#"[{"id": 1, "ok": true}, {"id": 2}]"#).unwrap();
        assert_eq!(j[1], vec![("id".to_string(), "2".to_string())]);
        let csv = rows_csv(&[Row { iteration: 1, name: "a,b".into(), status: Some(200), ..Default::default() }]);
        assert!(csv.lines().nth(1).unwrap().starts_with("1,\"a,b\",,,200,"));
    }

    #[test]
    fn runs_a_collection_with_data_and_next() {
        let srv = super::super::mock::start("127.0.0.1", 0, vec![], |_| {}).unwrap();
        let mut col = model::new_collection("C", "W");
        let mut a = Req::new("first");
        a.url = format!("http://127.0.0.1:{}/a/{{{{id}}}}", srv.port);
        a.test = "assert status == 200\nassert json.path == \"/a/\" + {{id}}\nnext \"third\"".into();
        let mut b = Req::new("second");
        b.url = format!("http://127.0.0.1:{}/b", srv.port);
        let mut c = Req::new("third");
        c.url = format!("http://127.0.0.1:{}/c", srv.port);
        c.test = "assert status == 404".into();
        for r in [&a, &b, &c] {
            model::insert(&mut col["item"], None, None, r.to_item());
        }
        let plan = Plan { items: items_of(&col, None), col, iterations: 1, delay_ms: 0, data: parse_csv("id\n1\n2\n"), stop_on_failure: false };
        let rows = std::sync::Mutex::new(vec![]);
        run(plan, Scope::default(), Jar::default(), Arc::new(AtomicBool::new(false)), &|p| {
            if let Progress::Row(r) = p {
                rows.lock().unwrap().push(r);
            }
        });
        let rows = rows.into_inner().unwrap();
        // "second" is skipped by `next "third"`, two data rows
        assert_eq!(rows.iter().map(|r| (r.iteration, r.name.as_str())).collect::<Vec<_>>(), [(1, "first"), (1, "third"), (2, "first"), (2, "third")]);
        assert_eq!(rows[0].passed, 2, "{:?}", rows[0].failures);
        assert_eq!(rows[2].url, format!("http://127.0.0.1:{}/a/2", srv.port));
        assert_eq!(rows[1].failed, 1);
    }
}
