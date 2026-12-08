//! JSON with comments (the format of VS Code's settings and launch.json): `//` and `/* */` comments and trailing
//! commas. `parse` reads it; `config_spans`, `insert_config` and `replace_config` change the "configurations" array
//! of a launch.json in place, so the comments and the layout of the rest of the file stay as they were.
use serde_json::Value;

/// The text as plain JSON: comments become spaces (offsets and line numbers stay), trailing commas are removed.
pub fn strip(text: &str) -> String {
    let b = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'"' {
            // a string, escapes included
            out.push(c);
            i += 1;
            while i < b.len() {
                out.push(b[i]);
                if b[i] == b'\\' && i + 1 < b.len() {
                    out.push(b[i + 1]);
                    i += 2;
                    continue;
                }
                if b[i] == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if c == b'/' && i + 1 < b.len() && b[i + 1] == b'/' {
            while i < b.len() && b[i] != b'\n' {
                out.push(b' ');
                i += 1;
            }
            continue;
        }
        if c == b'/' && i + 1 < b.len() && b[i + 1] == b'*' {
            out.extend_from_slice(b"  ");
            i += 2;
            while i < b.len() && !(b[i] == b'*' && i + 1 < b.len() && b[i + 1] == b'/') {
                out.push(if b[i] == b'\n' { b'\n' } else { b' ' });
                i += 1;
            }
            if i < b.len() {
                out.extend_from_slice(b"  ");
                i += 2;
            }
            continue;
        }
        out.push(c);
        i += 1;
    }
    // trailing commas: a comma followed (after blanks) by } or ]
    let mut res = out.clone();
    let mut in_str = false;
    let mut j = 0;
    while j < out.len() {
        let c = out[j];
        if in_str {
            if c == b'\\' {
                j += 2;
                continue;
            }
            if c == b'"' {
                in_str = false;
            }
        } else if c == b'"' {
            in_str = true;
        } else if c == b',' {
            let mut k = j + 1;
            while k < out.len() && out[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < out.len() && (out[k] == b'}' || out[k] == b']') {
                res[j] = b' ';
            }
        }
        j += 1;
    }
    String::from_utf8(res).unwrap_or_default()
}

pub fn parse(text: &str) -> Result<Value, String> {
    let t = strip(text.trim_start_matches('\u{feff}'));
    if t.trim().is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(&t).map_err(|e| format!("line {}, column {}: {e}", e.line(), e.column()))
}

/// Walks the stripped text: the byte range of the value of key `key` at the top level of the root object.
fn top_value_span(s: &[u8], key: &str) -> Option<(usize, usize)> {
    let mut depth = 0i32;
    let mut i = 0;
    let mut last_string: Option<(usize, usize)> = None;
    while i < s.len() {
        match s[i] {
            b'"' => {
                let start = i;
                i += 1;
                while i < s.len() && s[i] != b'"' {
                    if s[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                last_string = Some((start + 1, i));
            }
            b'{' | b'[' => depth += 1,
            b'}' | b']' => depth -= 1,
            b':' if depth == 1 => {
                if let Some((a, z)) = last_string {
                    if &s[a..z] == key.as_bytes() {
                        let mut k = i + 1;
                        while k < s.len() && s[k].is_ascii_whitespace() {
                            k += 1;
                        }
                        let end = value_end(s, k)?;
                        return Some((k, end));
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// The end (exclusive) of the value that starts at `k`.
fn value_end(s: &[u8], k: usize) -> Option<usize> {
    if k >= s.len() {
        return None;
    }
    match s[k] {
        b'{' | b'[' => {
            let mut depth = 0i32;
            let mut i = k;
            while i < s.len() {
                match s[i] {
                    b'"' => {
                        i += 1;
                        while i < s.len() && s[i] != b'"' {
                            if s[i] == b'\\' {
                                i += 1;
                            }
                            i += 1;
                        }
                    }
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(i + 1);
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            None
        }
        b'"' => {
            let mut i = k + 1;
            while i < s.len() && s[i] != b'"' {
                if s[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            Some(i + 1)
        }
        _ => {
            let mut i = k;
            while i < s.len() && !matches!(s[i], b',' | b'}' | b']') && !s[i].is_ascii_whitespace() {
                i += 1;
            }
            Some(i)
        }
    }
}

/// The byte ranges of the elements of the top-level "configurations" array, and the range of the array itself.
pub fn config_spans(text: &str) -> Option<((usize, usize), Vec<(usize, usize)>)> {
    let st = strip(text);
    let s = st.as_bytes();
    let (a, z) = top_value_span(s, "configurations")?;
    if s.get(a) != Some(&b'[') {
        return None;
    }
    let mut items = Vec::new();
    let mut i = a + 1;
    while i < z - 1 {
        while i < z - 1 && (s[i].is_ascii_whitespace() || s[i] == b',') {
            i += 1;
        }
        if i >= z - 1 {
            break;
        }
        let end = value_end(s, i)?;
        items.push((i, end));
        i = end;
    }
    Some(((a, z), items))
}

/// The indentation of the line that holds byte `pos`.
fn indent_at(text: &str, pos: usize) -> String {
    let line_start = text[..pos].rfind('\n').map(|p| p + 1).unwrap_or(0);
    text[line_start..].chars().take_while(|c| *c == ' ' || *c == '\t').collect()
}

fn pretty(value: &Value, indent: &str) -> String {
    let s = serde_json::to_string_pretty(value).unwrap_or_default();
    // serde's pretty uses 2 spaces; the lines after the first get the indentation of the place
    s.lines().enumerate().map(|(i, l)| if i == 0 { l.to_string() } else { format!("{indent}{l}") }).collect::<Vec<_>>().join("\n")
}

/// A new launch.json holding one configuration.
pub fn new_launch_json(config: &Value) -> String {
    let doc = serde_json::json!({"version": "0.2.0", "configurations": [config]});
    format!("{}\n", serde_json::to_string_pretty(&doc).unwrap_or_default())
}

/// Adds a configuration at the end of the array (or a whole file when `text` has none).
pub fn insert_config(text: &str, config: &Value) -> Result<String, String> {
    if text.trim().is_empty() {
        return Ok(new_launch_json(config));
    }
    parse(text)?;
    let Some(((a, z), items)) = config_spans(text) else {
        // no "configurations": add it after the opening brace
        let st = strip(text);
        let open = st.find('{').ok_or("launch.json is not an object")?;
        let has_members = st[open + 1..].trim_start().starts_with('"');
        let body = format!("\n  \"configurations\": [\n    {}\n  ]{}", pretty(config, "    "), if has_members { "," } else { "\n" });
        return Ok(format!("{}{}{}", &text[..open + 1], body, &text[open + 1..]));
    };
    if let Some(&(_, last_end)) = items.last() {
        let ind = indent_at(text, items.last().unwrap().0);
        // after the last element (and its trailing comma, if it has one)
        let st = strip(text);
        let after = &st[last_end..z - 1];
        let trailing = after.trim_start().starts_with(',');
        let insert = if trailing { format!("\n{ind}{},", pretty(config, &ind)) } else { format!(",\n{ind}{}", pretty(config, &ind)) };
        let at = if trailing { last_end + after.find(',').unwrap() + 1 } else { last_end };
        Ok(format!("{}{}{}", &text[..at], insert, &text[at..]))
    } else {
        let outer = indent_at(text, a);
        let ind = format!("{outer}    ");
        Ok(format!("{}[\n{ind}{}\n{outer}]{}", &text[..a], pretty(config, &ind), &text[z..]))
    }
}

/// Replaces the configuration at `index`.
pub fn replace_config(text: &str, index: usize, config: &Value) -> Result<String, String> {
    let (_, items) = config_spans(text).ok_or("launch.json has no \"configurations\" array")?;
    let &(a, z) = items.get(index).ok_or("that configuration is not in launch.json any more")?;
    let ind = indent_at(text, a);
    Ok(format!("{}{}{}", &text[..a], pretty(config, &ind), &text[z..]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SAMPLE: &str = r#"{
    // Use IntelliSense to learn about possible attributes.
    "version": "0.2.0",
    /* the configurations
       of this project */
    "configurations": [
        {
            "name": "Python: file", // the open file
            "type": "debugpy",
            "request": "launch",
            "program": "${file}",
            "url": "http://x//y", /* a comment after */
            "args": ["a,]", "b\"//c",],
        },
        {
            "name": "C",
            "type": "cppdbg",
            "request": "launch",
            "program": "${workspaceFolder}/build/app",
        },
    ],
}
"#;

    #[test]
    fn parses_comments_and_trailing_commas() {
        let v = parse(SAMPLE).unwrap();
        let c = v["configurations"].as_array().unwrap();
        assert_eq!(c.len(), 2);
        assert_eq!(c[0]["url"], "http://x//y");
        assert_eq!(c[0]["args"], json!(["a,]", "b\"//c"]));
        assert_eq!(c[1]["type"], "cppdbg");
    }

    #[test]
    fn strip_keeps_line_numbers() {
        assert_eq!(strip(SAMPLE).lines().count(), SAMPLE.lines().count());
        let e = parse("{\n  // x\n  \"a\": x\n}").unwrap_err();
        assert!(e.starts_with("line 3"), "{e}");
    }

    #[test]
    fn spans_of_the_configurations() {
        let ((a, z), items) = config_spans(SAMPLE).unwrap();
        assert_eq!(&SAMPLE[a..a + 1], "[");
        assert_eq!(&SAMPLE[z - 1..z], "]");
        assert_eq!(items.len(), 2);
        assert!(SAMPLE[items[1].0..items[1].1].contains("cppdbg"));
    }

    #[test]
    fn insert_keeps_comments() {
        let out = insert_config(SAMPLE, &json!({"name": "Go", "type": "go", "request": "launch"})).unwrap();
        assert!(out.contains("// Use IntelliSense"));
        assert!(out.contains("/* a comment after */"));
        let v = parse(&out).unwrap();
        let c = v["configurations"].as_array().unwrap();
        assert_eq!(c.len(), 3);
        assert_eq!(c[2]["name"], "Go");
        // without a trailing comma
        let plain = r#"{"version": "0.2.0", "configurations": [ {"name": "a"} ]}"#;
        let v = parse(&insert_config(plain, &json!({"name": "b"})).unwrap()).unwrap();
        assert_eq!(v["configurations"][1]["name"], "b");
        // an empty array
        let empty = "{\n  \"configurations\": []\n}";
        let v = parse(&insert_config(empty, &json!({"name": "b"})).unwrap()).unwrap();
        assert_eq!(v["configurations"][0]["name"], "b");
        // no array at all, and no file
        let v = parse(&insert_config("{\"version\": \"0.2.0\"}", &json!({"name": "c"})).unwrap()).unwrap();
        assert_eq!(v["configurations"][0]["name"], "c");
        assert_eq!(v["version"], "0.2.0");
        let v = parse(&insert_config("", &json!({"name": "d"})).unwrap()).unwrap();
        assert_eq!(v["configurations"][0]["name"], "d");
    }

    #[test]
    fn replace_one_configuration() {
        let out = replace_config(SAMPLE, 1, &json!({"name": "C2", "type": "lldb", "request": "launch"})).unwrap();
        let v = parse(&out).unwrap();
        assert_eq!(v["configurations"][1]["name"], "C2");
        assert_eq!(v["configurations"][0]["name"], "Python: file");
        assert!(out.contains("// the open file"));
        assert!(replace_config(SAMPLE, 5, &json!({})).is_err());
    }
}
