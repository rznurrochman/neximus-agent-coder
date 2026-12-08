//! A QMP client (QEMU Machine Protocol): JSON lines over the VM's monitor socket. One connection per VM is kept
//! open (QEMU serves one QMP client at a time on a socket); events that arrive between answers are kept.
use super::host::Stream;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::time::Duration;

pub struct Qmp {
    reader: BufReader<Stream>,
    writer: Stream,
    next_id: u64,
    pub version: String,
    pub events: Vec<Value>,
}

impl Qmp {
    /// The greeting, then capabilities negotiation.
    pub fn open(stream: Stream) -> Result<Qmp, String> {
        stream.set_read_timeout(Some(Duration::from_secs(10))).map_err(|e| e.to_string())?;
        let writer = stream.try_clone().map_err(|e| e.to_string())?;
        let mut q = Qmp { reader: BufReader::new(stream), writer, next_id: 1, version: String::new(), events: Vec::new() };
        let greeting = q.read_value()?;
        q.version = version_of(&greeting).ok_or_else(|| format!("not a QMP greeting: {greeting}"))?;
        q.execute("qmp_capabilities", None)?;
        Ok(q)
    }

    fn read_value(&mut self) -> Result<Value, String> {
        let mut line = String::new();
        loop {
            line.clear();
            let n = self.reader.read_line(&mut line).map_err(|e| format!("QMP: {e}"))?;
            if n == 0 {
                return Err("QMP: the monitor closed the connection".into());
            }
            if line.trim().is_empty() {
                continue;
            }
            return serde_json::from_str(line.trim()).map_err(|e| format!("QMP: {e}: {}", line.trim()));
        }
    }

    /// Runs a command and returns its "return" value.
    pub fn execute(&mut self, command: &str, args: Option<Value>) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let msg = request(command, args, id);
        self.writer.write_all(format!("{msg}\r\n").as_bytes()).map_err(|e| format!("QMP: {e}"))?;
        loop {
            let v = self.read_value()?;
            match answer(&v, id) {
                Answer::Event => {
                    self.events.push(v);
                    if self.events.len() > 200 {
                        self.events.remove(0);
                    }
                }
                Answer::Other => {}
                Answer::Return(r) => return Ok(r),
                Answer::Error(e) => return Err(e),
            }
        }
    }

    /// A command of the human monitor (savevm, loadvm, info snapshots...): its text output.
    pub fn hmp(&mut self, line: &str) -> Result<String, String> {
        let r = self.execute("human-monitor-command", Some(json!({"command-line": line})))?;
        let text = r.as_str().unwrap_or_default().to_string();
        // the human monitor reports errors as text
        let t = text.trim();
        if t.starts_with("Error") || t.contains("Error:") || t.starts_with("Could not") {
            return Err(t.to_string());
        }
        Ok(text)
    }

    pub fn status(&mut self) -> Result<String, String> {
        let r = self.execute("query-status", None)?;
        Ok(r["status"].as_str().unwrap_or("unknown").to_string())
    }
}

pub fn request(command: &str, args: Option<Value>, id: u64) -> Value {
    let mut m = json!({"execute": command, "id": id});
    if let Some(a) = args {
        m["arguments"] = a;
    }
    m
}

pub enum Answer {
    Return(Value),
    Error(String),
    Event,
    Other,
}

/// What a message of QEMU is to the request `id`.
pub fn answer(v: &Value, id: u64) -> Answer {
    if v.get("event").is_some() {
        return Answer::Event;
    }
    let mine = v.get("id").map(|i| i.as_u64() == Some(id)).unwrap_or(true);
    if !mine {
        return Answer::Other;
    }
    if let Some(r) = v.get("return") {
        return Answer::Return(r.clone());
    }
    if let Some(e) = v.get("error") {
        let class = e["class"].as_str().unwrap_or("Error");
        let desc = e["desc"].as_str().unwrap_or("unknown error");
        return Answer::Error(if class == "GenericError" { desc.to_string() } else { format!("{class}: {desc}") });
    }
    Answer::Other
}

pub fn version_of(greeting: &Value) -> Option<String> {
    let v = &greeting.get("QMP")?["version"]["qemu"];
    Some(format!("{}.{}.{}", v["major"].as_u64()?, v["minor"].as_u64()?, v["micro"].as_u64()?))
}

/// Disk counters of query-blockstats: (bytes read, bytes written), every device summed.
pub fn block_totals(r: &Value) -> (u64, u64) {
    let mut rd = 0;
    let mut wr = 0;
    for d in r.as_array().into_iter().flatten() {
        rd += d["stats"]["rd_bytes"].as_u64().unwrap_or(0);
        wr += d["stats"]["wr_bytes"].as_u64().unwrap_or(0);
    }
    (rd, wr)
}

/// The internal snapshots of `info snapshots` (human monitor): (tag, vm size, date, vm clock).
pub fn parse_snapshots(text: &str) -> Vec<(String, String, String, String)> {
    let mut out = Vec::new();
    let mut header = false;
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with("ID") && l.contains("TAG") {
            header = true;
            continue;
        }
        if !header || l.is_empty() || l.starts_with("---") {
            continue;
        }
        // ID TAG VM_SIZE DATE TIME VM_CLOCK [ICOUNT]
        let parts: Vec<&str> = l.split_whitespace().collect();
        if parts.len() < 6 {
            continue;
        }
        // the size may be "0 B" or "123 MiB" (two words)
        let (size, rest) = if parts.len() >= 7 && ["B", "KiB", "MiB", "GiB", "TiB"].contains(&parts[3]) { (format!("{} {}", parts[2], parts[3]), &parts[4..]) } else { (parts[2].to_string(), &parts[3..]) };
        if rest.len() < 3 {
            continue;
        }
        out.push((parts[1].to_string(), size, format!("{} {}", rest[0], rest[1]), rest[2].to_string()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages() {
        let g: Value = serde_json::from_str(r#"{"QMP": {"version": {"qemu": {"micro": 3, "minor": 1, "major": 11}, "package": ""}, "capabilities": ["oob"]}}"#).unwrap();
        assert_eq!(version_of(&g).as_deref(), Some("11.1.3"));
        assert_eq!(request("stop", None, 4).to_string(), r#"{"execute":"stop","id":4}"#);
        let r = request("eject", Some(json!({"id": "cd0"})), 5);
        assert_eq!(r["arguments"]["id"], "cd0");
        let ok: Value = serde_json::from_str(r#"{"return": {"status": "running", "running": true}, "id": 7}"#).unwrap();
        assert!(matches!(answer(&ok, 7), Answer::Return(v) if v["status"] == "running"));
        assert!(matches!(answer(&ok, 8), Answer::Other));
        let err: Value = serde_json::from_str(r#"{"error": {"class": "GenericError", "desc": "Device 'x' not found"}, "id": 9}"#).unwrap();
        assert!(matches!(answer(&err, 9), Answer::Error(e) if e == "Device 'x' not found"));
        let ev: Value = serde_json::from_str(r#"{"timestamp": {"seconds": 1, "microseconds": 2}, "event": "STOP"}"#).unwrap();
        assert!(matches!(answer(&ev, 1), Answer::Event));
    }

    #[test]
    fn stats_and_snapshots() {
        let b: Value = serde_json::from_str(r#"[{"device": "", "qdev": "disk0", "stats": {"rd_bytes": 100, "wr_bytes": 50}}, {"device": "cd0", "stats": {"rd_bytes": 7, "wr_bytes": 0}}]"#).unwrap();
        assert_eq!(block_totals(&b), (107, 50));
        let text = "List of snapshots present on all disks:\r\nID        TAG               VM_SIZE                DATE        VM_CLOCK     ICOUNT\r\n--        before-update     23.5 MiB 2026-11-16 10:20:01  00:01:02.345         \r\n--        clean              0 B 2026-11-16 11:00:00  00:00:00.000\r\n";
        let s = parse_snapshots(text);
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].0, "before-update");
        assert_eq!(s[0].1, "23.5 MiB");
        assert_eq!(s[0].2, "2026-11-16 10:20:01");
        assert_eq!(s[1].0, "clean");
        assert!(parse_snapshots("There is no snapshot available.").is_empty());
    }
}
