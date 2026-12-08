//! Diffs of two texts for the side-by-side and unified views (with what changed inside a line), copying a hunk from
//! one side to the other, and the comparison of two folders.
#[allow(unused_imports)]
use crate::os::NxPath;
use similar::{capture_diff_slices, Algorithm, DiffOp};
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Same,
    /// only on the left
    Del,
    /// only on the right
    Add,
    /// a line of the left paired with a line of the right
    Change,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub kind: Kind,
    /// 0-based line indexes
    pub old: Option<usize>,
    pub new: Option<usize>,
    /// byte ranges that differ inside the paired lines
    pub old_spans: Vec<(usize, usize)>,
    pub new_spans: Vec<(usize, usize)>,
    pub hunk: Option<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hunk {
    pub old: Range<usize>,
    pub new: Range<usize>,
    /// index of its first row
    pub row: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Diff {
    pub rows: Vec<Row>,
    pub hunks: Vec<Hunk>,
    pub added: usize,
    pub removed: usize,
}

/// The lines of a text with their line breaks.
pub fn lines(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

/// A line without its line break.
pub fn body(line: &str) -> &str {
    let b = line.strip_suffix('\n').unwrap_or(line);
    b.strip_suffix('\r').unwrap_or(b)
}

/// Words, runs of spaces and single other characters, with their byte offsets.
fn tokens(s: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut start: Option<(usize, u8)> = None;
    let class = |c: char| if c.is_alphanumeric() || c == '_' { 1u8 } else if c.is_whitespace() { 2 } else { 0 };
    for (i, c) in s.char_indices() {
        let k = class(c);
        if let Some((st, sk)) = start {
            if sk == k && k != 0 {
                continue;
            }
            out.push((st, &s[st..i]));
        }
        start = Some((i, k));
    }
    if let Some((st, _)) = start {
        out.push((st, &s[st..]));
    }
    out
}

fn merge(mut v: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    v.sort();
    let mut out: Vec<(usize, usize)> = Vec::new();
    for (a, b) in v {
        match out.last_mut() {
            Some(l) if a <= l.1 => l.1 = l.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

/// What differs between two lines, word by word: byte ranges in each.
pub fn inline_spans(a: &str, b: &str) -> (Vec<(usize, usize)>, Vec<(usize, usize)>) {
    let ta = tokens(a);
    let tb = tokens(b);
    let sa: Vec<&str> = ta.iter().map(|t| t.1).collect();
    let sb: Vec<&str> = tb.iter().map(|t| t.1).collect();
    let (mut ra, mut rb) = (Vec::new(), Vec::new());
    let span = |t: &[(usize, &str)], r: Range<usize>| (t[r.start].0, t[r.end - 1].0 + t[r.end - 1].1.len());
    for op in capture_diff_slices(Algorithm::Myers, &sa, &sb) {
        let (_, o, n) = op.as_tag_tuple();
        if matches!(op, DiffOp::Equal { .. }) {
            continue;
        }
        if !o.is_empty() {
            ra.push(span(&ta, o));
        }
        if !n.is_empty() {
            rb.push(span(&tb, n));
        }
    }
    (merge(ra), merge(rb))
}

pub fn diff(a: &str, b: &str) -> Diff {
    let la = lines(a);
    let lb = lines(b);
    let mut d = Diff::default();
    let ops = capture_diff_slices(Algorithm::Myers, &la, &lb);
    let mut open: Option<usize> = None;
    let start_hunk = |d: &mut Diff, open: &mut Option<usize>, o: usize, n: usize| {
        if open.is_none() {
            d.hunks.push(Hunk { old: o..o, new: n..n, row: d.rows.len() });
            *open = Some(d.hunks.len() - 1);
        }
        open.unwrap()
    };
    for op in ops {
        match op {
            DiffOp::Equal { old_index, new_index, len } => {
                open = None;
                for k in 0..len {
                    d.rows.push(Row { kind: Kind::Same, old: Some(old_index + k), new: Some(new_index + k), old_spans: vec![], new_spans: vec![], hunk: None });
                }
            }
            _ => {
                let (_, o, n) = op.as_tag_tuple();
                let h = start_hunk(&mut d, &mut open, o.start, n.start);
                d.hunks[h].old.end = o.end.max(d.hunks[h].old.end);
                d.hunks[h].new.end = n.end.max(d.hunks[h].new.end);
                d.removed += o.len();
                d.added += n.len();
                let pairs = o.len().min(n.len());
                for k in 0..pairs {
                    let (sa, sb) = inline_spans(body(la[o.start + k]), body(lb[n.start + k]));
                    d.rows.push(Row { kind: Kind::Change, old: Some(o.start + k), new: Some(n.start + k), old_spans: sa, new_spans: sb, hunk: Some(h) });
                }
                for k in pairs..o.len() {
                    d.rows.push(Row { kind: Kind::Del, old: Some(o.start + k), new: None, old_spans: vec![], new_spans: vec![], hunk: Some(h) });
                }
                for k in pairs..n.len() {
                    d.rows.push(Row { kind: Kind::Add, old: None, new: Some(n.start + k), old_spans: vec![], new_spans: vec![], hunk: Some(h) });
                }
            }
        }
    }
    d
}

/// A row of the unified view: '-' a line of the left, '+' a line of the right, ' ' both.
#[derive(Clone, Debug, PartialEq)]
pub struct URow {
    pub sign: char,
    pub old: Option<usize>,
    pub new: Option<usize>,
    pub spans: Vec<(usize, usize)>,
    pub hunk: Option<usize>,
}

/// The unified rows: in each hunk, what was removed, then what was added.
pub fn unified(d: &Diff) -> Vec<URow> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < d.rows.len() {
        let r = &d.rows[i];
        if r.kind == Kind::Same {
            out.push(URow { sign: ' ', old: r.old, new: r.new, spans: vec![], hunk: None });
            i += 1;
            continue;
        }
        let h = r.hunk;
        let mut j = i;
        while j < d.rows.len() && d.rows[j].hunk == h && d.rows[j].kind != Kind::Same {
            j += 1;
        }
        for r in &d.rows[i..j] {
            if r.old.is_some() {
                out.push(URow { sign: '-', old: r.old, new: None, spans: r.old_spans.clone(), hunk: h });
            }
        }
        for r in &d.rows[i..j] {
            if r.new.is_some() {
                out.push(URow { sign: '+', old: None, new: r.new, spans: r.new_spans.clone(), hunk: h });
            }
        }
        i = j;
    }
    out
}

/// The text of one side after a hunk of the other side was copied over it. `to_right`: the left lines replace the
/// right ones (the result is the new right text); else the other way.
pub fn copy_hunk(a: &str, b: &str, h: &Hunk, to_right: bool) -> String {
    let la = lines(a);
    let lb = lines(b);
    let (src, src_r, dst, dst_r) = if to_right { (&la, h.old.clone(), &lb, h.new.clone()) } else { (&lb, h.new.clone(), &la, h.old.clone()) };
    let mut out = String::new();
    for l in &dst[..dst_r.start] {
        out.push_str(l);
    }
    let mut piece: String = src[src_r.clone()].concat();
    // a copied last line without a line break, put before other lines, needs one
    if dst_r.end < dst.len() && !piece.is_empty() && !piece.ends_with('\n') {
        piece.push('\n');
    }
    out.push_str(&piece);
    for l in &dst[dst_r.end..] {
        out.push_str(l);
    }
    out
}

/// A line for display (tabs as spaces) and the byte ranges given, as ranges of characters of the displayed line.
pub fn display(line: &str, spans: &[(usize, usize)], tab: usize) -> (String, Vec<(usize, usize)>) {
    let mut out = String::with_capacity(line.len());
    let mut cols: Vec<usize> = Vec::with_capacity(line.len() + 1);
    let mut col = 0usize;
    for (i, c) in line.char_indices() {
        while cols.len() < i {
            cols.push(col);
        }
        cols.push(col);
        if c == '\t' {
            let n = tab - col % tab;
            out.extend(std::iter::repeat_n(' ', n));
            col += n;
        } else if c.is_control() {
            out.push('·');
            col += 1;
        } else {
            out.push(c);
            col += 1;
        }
    }
    while cols.len() <= line.len() {
        cols.push(col);
    }
    let conv = spans.iter().map(|&(a, b)| (cols[a.min(line.len())], cols[b.min(line.len())])).filter(|(a, b)| b > a).collect();
    (out, conv)
}

// ---------- folders ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FState {
    Different,
    OnlyLeft,
    OnlyRight,
    Same,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FEntry {
    pub rel: String,
    pub state: FState,
}

pub fn tree(root: &Path, cancel: &AtomicBool) -> BTreeMap<String, u64> {
    if crate::os::remote() {
        return crate::os::calls::call("textdiff.tree", serde_json::json!({ "root": root })).ok().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
    }
    let mut out = BTreeMap::new();
    let walk = ignore::WalkBuilder::new(root)
        .hidden(false)
        .git_ignore(true)
        .require_git(false)
        .filter_entry(|e| e.file_name() != ".git")
        .build();
    for e in walk.flatten() {
        if cancel.load(Ordering::Relaxed) || out.len() > 100_000 {
            break;
        }
        if e.file_type().is_some_and(|t| t.nx_is_file()) {
            if let Ok(rel) = e.path().strip_prefix(root) {
                out.insert(rel.to_string_lossy().into_owned(), e.metadata().map(|m| m.len()).unwrap_or(0));
            }
        }
    }
    out
}

fn same_content(a: &Path, b: &Path) -> bool {
    match (crate::os::fs::read(a), crate::os::fs::read(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

/// The files of two folders (what .gitignore hides left out), compared by content.
pub fn compare_dirs(a: &Path, b: &Path, cancel: &AtomicBool) -> Vec<FEntry> {
    let ta = tree(a, cancel);
    let tb = tree(b, cancel);
    let mut out = Vec::new();
    for (rel, size) in &ta {
        let state = match tb.get(rel) {
            None => FState::OnlyLeft,
            Some(s) if s != size => FState::Different,
            Some(_) => {
                if same_content(&a.join(rel), &b.join(rel)) {
                    FState::Same
                } else {
                    FState::Different
                }
            }
        };
        out.push(FEntry { rel: rel.clone(), state });
    }
    for rel in tb.keys() {
        if !ta.contains_key(rel) {
            out.push(FEntry { rel: rel.clone(), state: FState::OnlyRight });
        }
    }
    out.sort_by(|x, y| x.state.cmp(&y.state).then(x.rel.cmp(&y.rel)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_hunks_and_inline() {
        let a = "one\ntwo\nthree\nfour\n";
        let b = "one\n2\nthree\nfour\nfive\n";
        let d = diff(a, b);
        assert_eq!(d.hunks.len(), 2);
        assert_eq!((d.added, d.removed), (2, 1));
        assert_eq!(d.rows[1].kind, Kind::Change);
        assert_eq!(d.rows.last().unwrap().kind, Kind::Add);
        assert_eq!(d.hunks[0], Hunk { old: 1..2, new: 1..2, row: 1 });
        assert_eq!(d.hunks[1], Hunk { old: 4..4, new: 4..5, row: 4 });
        let (sa, sb) = inline_spans("let x = foo(1);", "let x = bar(1, 2);");
        assert_eq!(sa, vec![(8, 11)]);
        assert_eq!(&"let x = bar(1, 2);"[sb[0].0..sb[0].1], "bar");
        assert_eq!(&"let x = bar(1, 2);"[sb[1].0..sb[1].1], ", 2");
    }

    #[test]
    fn unified_order() {
        let d = diff("a\nb\nc\n", "a\nB\nC\nD\nc\n");
        let u = unified(&d);
        let signs: String = u.iter().map(|r| r.sign).collect();
        assert_eq!(signs, " -+++ ");
    }

    #[test]
    fn copies_hunks() {
        let a = "one\ntwo\nthree\n";
        let b = "one\nTWO\nthree\nfour";
        let d = diff(a, b);
        assert_eq!(copy_hunk(a, b, &d.hunks[0], true), "one\ntwo\nthree\nfour");
        assert_eq!(copy_hunk(a, b, &d.hunks[0], false), "one\nTWO\nthree\n");
        // the added last line, copied to the left
        let left = copy_hunk(a, b, &d.hunks[1], false);
        assert_eq!(left, "one\ntwo\nthree\nfour");
        // and removed again from the right by copying the empty left hunk over it
        assert_eq!(copy_hunk(a, b, &d.hunks[1], true), "one\nTWO\nthree\n");
        assert_eq!(diff(a, &copy_hunk(a, b, &d.hunks[0], true)).hunks.len(), 1);
    }

    #[test]
    fn display_tabs() {
        let (s, sp) = display("\tfoo é bar", &[(1, 4), (5, 11)], 4);
        assert_eq!(s, "    foo é bar");
        assert_eq!(sp, vec![(4, 7), (8, 13)]);
    }

    #[test]
    fn folders() {
        let base = std::env::temp_dir().join(format!("nx-code-dirs-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&base);
        for d in ["l/sub", "r/sub", "l/.git", "r/.git"] {
            crate::os::fs::create_dir_all(base.join(d)).unwrap();
        }
        crate::os::fs::write(base.join("l/same.txt"), "x").unwrap();
        crate::os::fs::write(base.join("r/same.txt"), "x").unwrap();
        crate::os::fs::write(base.join("l/sub/diff.txt"), "abc").unwrap();
        crate::os::fs::write(base.join("r/sub/diff.txt"), "abd").unwrap();
        crate::os::fs::write(base.join("l/left.txt"), "").unwrap();
        crate::os::fs::write(base.join("r/right.txt"), "").unwrap();
        crate::os::fs::write(base.join("l/.git/HEAD"), "a").unwrap();
        let no = AtomicBool::new(false);
        let v = compare_dirs(&base.join("l"), &base.join("r"), &no);
        assert_eq!(
            v,
            vec![
                FEntry { rel: "sub/diff.txt".into(), state: FState::Different },
                FEntry { rel: "left.txt".into(), state: FState::OnlyLeft },
                FEntry { rel: "right.txt".into(), state: FState::OnlyRight },
                FEntry { rel: "same.txt".into(), state: FState::Same },
            ]
        );
        let _ = crate::os::fs::remove_dir_all(&base);
    }
}
