//! Search and replace across a project: a text or a regular expression, line by line, in the files that .gitignore
//! does not hide, with include / exclude globs.
#[allow(unused_imports)]
use crate::os::NxPath;
use regex::{Regex, RegexBuilder};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Query {
    pub text: String,
    pub regex: bool,
    pub case: bool,
    pub word: bool,
    /// globs separated by commas: "*.rs, src/**"
    pub include: String,
    pub exclude: String,
}

pub fn build_regex(q: &Query) -> Result<Regex, String> {
    if q.text.is_empty() {
        return Err("Type something to search for".into());
    }
    let mut pat = if q.regex { q.text.clone() } else { regex::escape(&q.text) };
    if q.word {
        pat = format!(r"\b(?:{pat})\b");
    }
    RegexBuilder::new(&pat).case_insensitive(!q.case).size_limit(1 << 24).build().map_err(|e| e.to_string())
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Hit {
    /// 1-based
    pub line: usize,
    pub text: String,
    /// byte ranges of the matches in `text`
    pub spans: Vec<(usize, usize)>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct FileHits {
    pub rel: String,
    pub hits: Vec<Hit>,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Outcome {
    pub files: Vec<FileHits>,
    pub matches: usize,
    pub scanned: usize,
    /// stopped at the limit of matches
    pub truncated: bool,
}

pub fn globs(s: &str) -> Vec<String> {
    s.split(',').map(|g| g.trim().to_string()).filter(|g| !g.is_empty()).collect()
}

/// The files of `root` a search looks at: not hidden, not ignored by .gitignore / .ignore (even outside a Git
/// repository), matching the include globs and none of the exclude globs. Relative paths, sorted.
pub fn files(root: &Path, include: &str, exclude: &str, cancel: &AtomicBool) -> Result<Vec<String>, String> {
    let mut ob = ignore::overrides::OverrideBuilder::new(root);
    for g in globs(include) {
        ob.add(&g).map_err(|e| format!("{g}: {e}"))?;
    }
    for g in globs(exclude) {
        ob.add(&format!("!{}", g.trim_start_matches('!'))).map_err(|e| format!("{g}: {e}"))?;
    }
    let ov = ob.build().map_err(|e| e.to_string())?;
    let walk = ignore::WalkBuilder::new(root).hidden(true).git_ignore(true).git_exclude(true).git_global(true).ignore(true).parents(true).require_git(false).overrides(ov).build();
    let mut out = Vec::new();
    for e in walk.flatten() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if !e.file_type().is_some_and(|t| t.nx_is_file()) {
            continue;
        }
        if let Ok(rel) = e.path().strip_prefix(root) {
            out.push(rel.to_string_lossy().into_owned());
        }
        if out.len() > 200_000 {
            break;
        }
    }
    out.sort();
    Ok(out)
}

/// The text of a file, unless it is binary or too large to search.
pub fn read_text(path: &Path) -> Option<String> {
    let meta = crate::os::fs::metadata(path).ok()?;
    if meta.len() > 4 * 1024 * 1024 {
        return None;
    }
    let bytes = crate::os::fs::read(path).ok()?;
    if bytes.iter().take(8000).any(|b| *b == 0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

/// The lines of a text with their line breaks (the last may have none).
fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.split_inclusive('\n')
}

fn content(line: &str) -> (&str, &str) {
    let body = line.strip_suffix('\n').unwrap_or(line);
    let body = body.strip_suffix('\r').unwrap_or(body);
    (body, &line[body.len()..])
}

pub fn search_text(text: &str, re: &Regex) -> Vec<Hit> {
    let mut hits = Vec::new();
    for (i, line) in lines(text).enumerate() {
        let (body, _) = content(line);
        let spans: Vec<(usize, usize)> = re.find_iter(body).filter(|m| m.end() > m.start()).map(|m| (m.start(), m.end())).collect();
        if !spans.is_empty() {
            hits.push(Hit { line: i + 1, text: body.to_string(), spans });
        }
    }
    hits
}

pub fn search(root: &Path, q: &Query, limit: usize, cancel: &AtomicBool) -> Result<Outcome, String> {
    // (the Android app: the project is on the server, which searches it)
    if crate::os::remote() {
        let v = crate::os::calls::call("code.search", serde_json::json!({ "root": root, "q": q, "limit": limit }))?;
        return serde_json::from_value(v).map_err(|e| e.to_string());
    }
    let re = build_regex(q)?;
    let mut out = Outcome::default();
    for rel in files(root, &q.include, &q.exclude, cancel)? {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        out.scanned += 1;
        let Some(text) = read_text(&root.join(&rel)) else { continue };
        let hits = search_text(&text, &re);
        if hits.is_empty() {
            continue;
        }
        out.matches += hits.iter().map(|h| h.spans.len()).sum::<usize>();
        out.files.push(FileHits { rel, hits });
        if out.matches >= limit {
            out.truncated = true;
            break;
        }
    }
    Ok(out)
}

/// A line that a replacement changes.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub line: usize,
    pub before: String,
    pub after: String,
}

fn replace_line(body: &str, re: &Regex, with: &str, literal: bool) -> (String, usize) {
    let n = re.find_iter(body).filter(|m| m.end() > m.start()).count();
    if n == 0 {
        return (body.to_string(), 0);
    }
    let out = if literal { re.replace_all(body, regex::NoExpand(with)).into_owned() } else { re.replace_all(body, with).into_owned() };
    (out, n)
}

/// Replaces every match (line by line, as the search finds them): the new text, the changed lines and the count.
/// `literal`: the replacement is plain text ($1 is not a group).
pub fn replace_all(text: &str, re: &Regex, with: &str, literal: bool) -> (String, Vec<Change>, usize) {
    let mut out = String::with_capacity(text.len());
    let mut changes = Vec::new();
    let mut count = 0;
    for (i, line) in lines(text).enumerate() {
        let (body, end) = content(line);
        let (new, n) = replace_line(body, re, with, literal);
        if n > 0 && new != body {
            changes.push(Change { line: i + 1, before: body.to_string(), after: new.clone() });
        }
        count += n;
        out.push_str(&new);
        out.push_str(end);
    }
    (out, changes, count)
}

/// Replaces the one match that starts at byte `start` of line `line` (1-based). None when it is not there any more.
pub fn replace_one(text: &str, re: &Regex, with: &str, literal: bool, line: usize, start: usize) -> Option<(String, Change)> {
    let mut out = String::with_capacity(text.len());
    let mut change = None;
    for (i, l) in lines(text).enumerate() {
        let (body, end) = content(l);
        if i + 1 == line {
            let caps = re.captures_iter(body).find(|c| c.get(0).is_some_and(|m| m.start() == start && m.end() > m.start()))?;
            let m = caps.get(0)?;
            let mut rep = String::new();
            if literal {
                rep.push_str(with);
            } else {
                caps.expand(with, &mut rep);
            }
            let new = format!("{}{}{}", &body[..m.start()], rep, &body[m.end()..]);
            change = Some(Change { line, before: body.to_string(), after: new.clone() });
            out.push_str(&new);
        } else {
            out.push_str(body);
        }
        out.push_str(end);
    }
    change.map(|c| (out, c))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(text: &str) -> Query {
        Query { text: text.into(), case: true, ..Default::default() }
    }

    #[test]
    fn regex_options() {
        let mut o = q("a.b");
        assert!(build_regex(&o).unwrap().is_match("a.b") && !build_regex(&o).unwrap().is_match("axb"));
        o.regex = true;
        assert!(build_regex(&o).unwrap().is_match("axb"));
        let mut o = q("Foo");
        o.case = false;
        assert!(build_regex(&o).unwrap().is_match("foo"));
        o.word = true;
        assert!(!build_regex(&o).unwrap().is_match("foobar"));
        assert!(build_regex(&o).unwrap().is_match("a foo."));
        assert!(build_regex(&Query { text: "(".into(), regex: true, ..Default::default() }).is_err());
    }

    #[test]
    fn walks_with_gitignore_and_globs() {
        let base = std::env::temp_dir().join(format!("nx-code-search-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&base);
        crate::os::fs::create_dir_all(base.join("src")).unwrap();
        crate::os::fs::create_dir_all(base.join("build")).unwrap();
        crate::os::fs::create_dir_all(base.join(".hidden")).unwrap();
        crate::os::fs::write(base.join(".gitignore"), "build/\n*.log\n").unwrap();
        crate::os::fs::write(base.join("src/a.rs"), "fn needle() {}\nlet x = needle();\n").unwrap();
        crate::os::fs::write(base.join("src/b.txt"), "needle needle\n").unwrap();
        crate::os::fs::write(base.join("build/out.rs"), "needle\n").unwrap();
        crate::os::fs::write(base.join("debug.log"), "needle\n").unwrap();
        crate::os::fs::write(base.join(".hidden/x.rs"), "needle\n").unwrap();
        crate::os::fs::write(base.join("bin.dat"), b"needle\0\x01").unwrap();
        let no = AtomicBool::new(false);
        let r = search(&base, &q("needle"), 1000, &no).unwrap();
        let rels: Vec<&str> = r.files.iter().map(|f| f.rel.as_str()).collect();
        assert_eq!(rels, vec!["src/a.rs", "src/b.txt"]);
        assert_eq!(r.matches, 4);
        assert_eq!(r.files[0].hits[1], Hit { line: 2, text: "let x = needle();".into(), spans: vec![(8, 14)] });
        let mut o = q("needle");
        o.include = "*.rs".into();
        assert_eq!(search(&base, &o, 1000, &no).unwrap().files.len(), 1);
        o.include = String::new();
        o.exclude = "*.txt, *.md".into();
        assert_eq!(search(&base, &o, 1000, &no).unwrap().files.iter().map(|f| f.rel.clone()).collect::<Vec<_>>(), vec!["src/a.rs".to_string()]);
        let r = search(&base, &q("needle"), 2, &no).unwrap();
        assert!(r.truncated);
        let _ = crate::os::fs::remove_dir_all(&base);
    }

    #[test]
    fn replace_preview_and_one() {
        let text = "a foo foo\r\nbar\nfoo end";
        let re = build_regex(&q("foo")).unwrap();
        let (out, changes, n) = replace_all(text, &re, "$x", true);
        assert_eq!(out, "a $x $x\r\nbar\n$x end");
        assert_eq!(n, 3);
        assert_eq!(changes, vec![Change { line: 1, before: "a foo foo".into(), after: "a $x $x".into() }, Change { line: 3, before: "foo end".into(), after: "$x end".into() }]);
        let re2 = build_regex(&Query { text: r"(\w+) end".into(), regex: true, case: true, ..Default::default() }).unwrap();
        let (out, _, _) = replace_all(text, &re2, "end $1", false);
        assert!(out.ends_with("end foo"));
        let (out, c) = replace_one(text, &re, "X", true, 1, 6).unwrap();
        assert_eq!(out, "a foo X\r\nbar\nfoo end");
        assert_eq!(c.after, "a foo X");
        assert!(replace_one(text, &re, "X", true, 1, 3).is_none());
        assert!(replace_one(text, &re2, "<$1>", false, 3, 0).unwrap().0.ends_with("<foo>"));
    }
}
