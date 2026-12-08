//! Text edits of language servers (format, rename, completion): ranges in LSP positions, applied to a text.
use super::pos;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub struct TextEdit {
    pub start: (u32, u32),
    pub end: (u32, u32),
    pub new_text: String,
}

fn position(v: &Value) -> Option<(u32, u32)> {
    Some((v.get("line")?.as_u64()? as u32, v.get("character")?.as_u64()? as u32))
}

pub fn range(v: &Value) -> Option<((u32, u32), (u32, u32))> {
    Some((position(v.get("start")?)?, position(v.get("end")?)?))
}

/// A TextEdit[] (or an AnnotatedTextEdit[]).
pub fn parse_edits(v: &Value) -> Vec<TextEdit> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|e| {
                    let (start, end) = range(e.get("range")?)?;
                    Some(TextEdit { start, end, new_text: e.get("newText")?.as_str()?.to_string() })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Applies edits (all against the original text, as LSP says). Edits at the same place go in their order.
pub fn apply(text: &str, edits: &[TextEdit]) -> String {
    let starts = pos::line_starts(text);
    let mut spans: Vec<(usize, usize, usize, &str)> = edits
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let a = pos::offset(text, &starts, e.start.0, e.start.1);
            let b = pos::offset(text, &starts, e.end.0, e.end.1).max(a);
            (a, b, i, e.new_text.as_str())
        })
        .collect();
    spans.sort_by(|x, y| y.0.cmp(&x.0).then(y.2.cmp(&x.2)));
    let mut out = text.to_string();
    let mut limit = usize::MAX;
    for (a, b, _, t) in spans {
        // overlapping edits are invalid: keep the first one applied (the later in the text)
        if b > limit {
            continue;
        }
        out.replace_range(a..b, t);
        limit = a;
    }
    out
}

/// What a WorkspaceEdit does: the text edits per document URI, and the file operations it asks for (which are not
/// applied: they are reported).
#[derive(Debug, Default, PartialEq)]
pub struct WorkspaceEdit {
    pub files: Vec<(String, Vec<TextEdit>)>,
    pub skipped_ops: Vec<String>,
}

pub fn workspace_edit(v: &Value) -> WorkspaceEdit {
    let mut w = WorkspaceEdit::default();
    let add = |uri: &str, edits: Vec<TextEdit>, w: &mut WorkspaceEdit| {
        if let Some(f) = w.files.iter_mut().find(|f| f.0 == uri) {
            f.1.extend(edits);
        } else {
            w.files.push((uri.to_string(), edits));
        }
    };
    if let Some(dc) = v.get("documentChanges").and_then(Value::as_array) {
        for c in dc {
            if let Some(kind) = c.get("kind").and_then(Value::as_str) {
                let what = c.get("uri").or_else(|| c.get("oldUri")).and_then(Value::as_str).unwrap_or("");
                w.skipped_ops.push(format!("{kind} {what}"));
                continue;
            }
            if let Some(uri) = c.pointer("/textDocument/uri").and_then(Value::as_str) {
                let edits = parse_edits(c.get("edits").unwrap_or(&Value::Null));
                add(uri, edits, &mut w);
            }
        }
    } else if let Some(ch) = v.get("changes").and_then(Value::as_object) {
        for (uri, edits) in ch {
            add(uri, parse_edits(edits), &mut w);
        }
    }
    w
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn e(sl: u32, sc: u32, el: u32, ec: u32, t: &str) -> TextEdit {
        TextEdit { start: (sl, sc), end: (el, ec), new_text: t.into() }
    }

    #[test]
    fn applies_against_the_original() {
        let text = "let x = 1;\nlet y = x + x;\n";
        let out = apply(text, &[e(0, 4, 0, 5, "value"), e(1, 8, 1, 9, "value"), e(1, 12, 1, 13, "value")]);
        assert_eq!(out, "let value = 1;\nlet y = value + value;\n");
        // inserts at the same place keep their order; a UTF-16 column after an emoji
        let out = apply("a😀b\n", &[e(0, 3, 0, 3, "1"), e(0, 3, 0, 3, "2")]);
        assert_eq!(out, "a😀12b\n");
        // a format that rewrites lines
        let out = apply("fn  f(){\n}\n", &[e(0, 0, 2, 0, "fn f() {}\n")]);
        assert_eq!(out, "fn f() {}\n");
    }

    #[test]
    fn workspace_edits() {
        let v = json!({"changes": {"file:///a.rs": [{"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}, "newText": "b"}]}});
        let w = workspace_edit(&v);
        assert_eq!(w.files, vec![("file:///a.rs".to_string(), vec![e(0, 0, 0, 1, "b")])]);
        let v = json!({"documentChanges": [
            {"textDocument": {"uri": "file:///a.rs", "version": 3}, "edits": [{"range": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 2}}, "newText": "zz"}]},
            {"kind": "rename", "oldUri": "file:///a.rs", "newUri": "file:///b.rs"}
        ]});
        let w = workspace_edit(&v);
        assert_eq!(w.files.len(), 1);
        assert_eq!(w.skipped_ops, vec!["rename file:///a.rs".to_string()]);
    }
}
