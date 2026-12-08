//! JSON-RPC 2.0 messages as language servers frame them on stdio: a `Content-Length: N` header, an empty line, then
//! N bytes of JSON.
use serde_json::{json, Value};

/// A message with its header, ready to write.
pub fn encode(msg: &Value) -> Vec<u8> {
    let body = msg.to_string();
    let mut out = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    out.extend_from_slice(body.as_bytes());
    out
}

pub fn request(id: i64, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

pub fn notification(method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "method": method, "params": params })
}

pub fn response(id: &Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

pub fn error_response(id: &Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// What a message is.
#[derive(Debug, PartialEq)]
pub enum Kind {
    /// an answer to one of our requests: (id, Ok(result) or Err(message))
    Response(i64, Result<Value, String>),
    /// a request of the server: (id as sent, method, params)
    Request(Value, String, Value),
    Notification(String, Value),
    Invalid,
}

pub fn classify(msg: Value) -> Kind {
    let method = msg.get("method").and_then(Value::as_str).map(String::from);
    let id = msg.get("id").cloned().filter(|v| !v.is_null());
    match (method, id) {
        (Some(m), Some(id)) => Kind::Request(id, m, msg.get("params").cloned().unwrap_or(Value::Null)),
        (Some(m), None) => Kind::Notification(m, msg.get("params").cloned().unwrap_or(Value::Null)),
        (None, Some(id)) => {
            let Some(n) = id.as_i64().or_else(|| id.as_str().and_then(|s| s.parse().ok())) else { return Kind::Invalid };
            if let Some(e) = msg.get("error").filter(|e| !e.is_null()) {
                let text = e.get("message").and_then(Value::as_str).unwrap_or("error").to_string();
                Kind::Response(n, Err(text))
            } else {
                Kind::Response(n, Ok(msg.get("result").cloned().unwrap_or(Value::Null)))
            }
        }
        (None, None) => Kind::Invalid,
    }
}

/// Reads messages out of a byte stream that arrives in pieces of any size.
#[derive(Default)]
pub struct Decoder {
    buf: Vec<u8>,
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

impl Decoder {
    pub fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }

    /// The next whole message, if it has arrived. An Err is a message that could not be read (it is skipped).
    pub fn next_message(&mut self) -> Option<Result<Value, String>> {
        loop {
            let end = find(&self.buf, b"\r\n\r\n")?;
            let head = String::from_utf8_lossy(&self.buf[..end]).to_string();
            let len = head.lines().find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.trim().eq_ignore_ascii_case("content-length").then(|| v.trim().parse::<usize>().ok()).flatten()
            });
            let Some(len) = len else {
                // not a header (a server that printed a line on stdout): skip it
                self.buf.drain(..end + 4);
                continue;
            };
            if self.buf.len() < end + 4 + len {
                return None;
            }
            let body: Vec<u8> = self.buf[end + 4..end + 4 + len].to_vec();
            self.buf.drain(..end + 4 + len);
            return Some(serde_json::from_slice(&body).map_err(|e| e.to_string()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip_in_pieces() {
        let a = request(1, "initialize", json!({"x": "é"}));
        let b = notification("initialized", json!({}));
        let mut bytes = encode(&a);
        bytes.extend(encode(&b));
        // the header counts bytes, not characters
        assert!(String::from_utf8_lossy(&encode(&a)).starts_with(&format!("Content-Length: {}\r\n", a.to_string().len())));
        let mut d = Decoder::default();
        let mut got = Vec::new();
        for chunk in bytes.chunks(7) {
            d.push(chunk);
            while let Some(m) = d.next_message() {
                got.push(m.unwrap());
            }
        }
        assert_eq!(got, vec![a, b]);
    }

    #[test]
    fn other_headers_and_junk() {
        let body = r#"{"jsonrpc":"2.0","id":3,"result":null}"#;
        let text = format!("hello from server\r\n\r\ncontent-type: application/vscode-jsonrpc\r\ncontent-length: {}\r\n\r\n{body}", body.len());
        let mut d = Decoder::default();
        d.push(text.as_bytes());
        let m = d.next_message().unwrap().unwrap();
        assert_eq!(classify(m), Kind::Response(3, Ok(Value::Null)));
        assert!(d.next_message().is_none());
    }

    #[test]
    fn kinds() {
        assert_eq!(classify(json!({"id": 2, "error": {"code": -1, "message": "no"}})), Kind::Response(2, Err("no".into())));
        assert!(matches!(classify(json!({"id": "a", "method": "workspace/configuration", "params": {}})), Kind::Request(_, m, _) if m == "workspace/configuration"));
        assert!(matches!(classify(json!({"method": "textDocument/publishDiagnostics", "params": {}})), Kind::Notification(m, _) if m == "textDocument/publishDiagnostics"));
    }
}
