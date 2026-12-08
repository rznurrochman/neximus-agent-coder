//! Diffs of the Git menu (legacy/public/js/gitk/diff.js): reading a unified diff, pairing its lines for the split
//! view, making the patch for the hunks and lines someone picked (to stage, unstage or discard just those), and the
//! conflict markers of a file stopped in a merge.
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq)]
pub struct DiffLine {
    /// ' ' context, '-' removed, '+' added, '\\' "no newline at end of file"
    pub t: char,
    pub s: String,
    pub o: Option<u32>,
    pub n: Option<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hunk {
    pub head: String,
    pub old_start: u32,
    pub new_start: u32,
    pub context: String,
    pub lines: Vec<DiffLine>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Parsed {
    pub header: Vec<String>,
    pub hunks: Vec<Hunk>,
    pub is_new: bool,
    pub is_deleted: bool,
    pub is_rename: bool,
    pub binary: bool,
}

/// Lines picked per hunk: hunk index -> line indexes.
pub type Selection = BTreeMap<usize, BTreeSet<usize>>;

fn hunk_head(line: &str) -> Option<(u32, u32, String)> {
    // @@ -12,3 +12,4 @@ context
    let rest = line.strip_prefix("@@ -")?;
    let (old, rest) = rest.split_once(' ')?;
    let rest = rest.strip_prefix('+')?;
    let (new, rest) = rest.split_once(' ')?;
    let rest = rest.strip_prefix("@@")?;
    let num = |s: &str| s.split(',').next().and_then(|n| n.parse::<u32>().ok());
    Some((num(old)?, num(new)?, rest.trim().to_string()))
}

pub fn parse_diff(text: &str) -> Parsed {
    let mut header: Vec<String> = Vec::new();
    let mut hunks: Vec<Hunk> = Vec::new();
    let (mut o, mut n) = (0u32, 0u32);
    for line in text.split('\n') {
        if let Some((os, ns, ctx)) = hunk_head(line) {
            hunks.push(Hunk { head: line.to_string(), old_start: os, new_start: ns, context: ctx, lines: Vec::new() });
            o = os;
            n = ns;
            continue;
        }
        let Some(h) = hunks.last_mut() else {
            if !line.is_empty() || !header.is_empty() {
                header.push(line.to_string());
            }
            continue;
        };
        let mut chars = line.chars();
        match chars.next() {
            Some(' ') => {
                h.lines.push(DiffLine { t: ' ', s: chars.as_str().to_string(), o: Some(o), n: Some(n) });
                o += 1;
                n += 1;
            }
            Some('-') => {
                h.lines.push(DiffLine { t: '-', s: chars.as_str().to_string(), o: Some(o), n: None });
                o += 1;
            }
            Some('+') => {
                h.lines.push(DiffLine { t: '+', s: chars.as_str().to_string(), o: None, n: Some(n) });
                n += 1;
            }
            Some('\\') => h.lines.push(DiffLine { t: '\\', s: chars.as_str().trim().to_string(), o: None, n: None }),
            _ => {}
        }
    }
    while header.last().is_some_and(|l| l.is_empty()) {
        header.pop();
    }
    let has = |prefix: &str| header.iter().any(|l| l.starts_with(prefix));
    let binary = header.iter().any(|l| l.starts_with("Binary files ") && l.ends_with(" differ"));
    Parsed { is_new: has("new file mode"), is_deleted: has("deleted file mode"), is_rename: has("rename from"), binary, header, hunks }
}

/// Can single hunks / lines of this file be staged? Only a plain change of an existing file.
pub fn partial(d: &Parsed) -> bool {
    !d.hunks.is_empty() && !d.is_new && !d.is_deleted && !d.is_rename && !d.binary
}

/// A patch with only the chosen lines. `reverse`: it will be applied with -R (unstage, discard), which flips what
/// an unchosen line becomes.
pub fn build_patch(d: &Parsed, selected: &Selection, reverse: bool) -> String {
    let keep = |l: &str| ["diff --git", "--- ", "+++ ", "old mode", "new mode"].iter().any(|p| l.starts_with(p));
    let mut out: Vec<String> = d.header.iter().filter(|l| keep(l)).cloned().collect();
    let mut any = false;
    for (hi, h) in d.hunks.iter().enumerate() {
        let Some(pick) = selected.get(&hi).filter(|p| !p.is_empty()) else { continue };
        let mut body = Vec::new();
        let (mut old_count, mut new_count) = (0, 0);
        let mut kept = false;
        for (li, l) in h.lines.iter().enumerate() {
            if l.t == '\\' {
                if kept {
                    body.push(format!("\\ {}", l.s));
                }
                continue;
            }
            kept = true;
            if l.t == ' ' {
                body.push(format!(" {}", l.s));
                old_count += 1;
                new_count += 1;
            } else if pick.contains(&li) {
                body.push(format!("{}{}", l.t, l.s));
                if l.t == '-' {
                    old_count += 1;
                } else {
                    new_count += 1;
                }
                any = true;
            } else if (l.t == '-' && !reverse) || (l.t == '+' && reverse) {
                body.push(format!(" {}", l.s));
                old_count += 1;
                new_count += 1;
            } else {
                kept = false;
            }
        }
        out.push(format!("@@ -{},{} +{},{} @@", h.old_start, old_count, h.new_start, new_count));
        out.extend(body);
    }
    if any {
        format!("{}\n", out.join("\n"))
    } else {
        String::new()
    }
}

/// Every changed line of one hunk, as a selection.
pub fn hunk_selection(d: &Parsed, hi: usize) -> Selection {
    let mut set = BTreeSet::new();
    if let Some(h) = d.hunks.get(hi) {
        for (li, l) in h.lines.iter().enumerate() {
            if l.t == '-' || l.t == '+' {
                set.insert(li);
            }
        }
    }
    BTreeMap::from([(hi, set)])
}

/// The rows of the split view of one hunk: (old line, new line), each an index into `hunk.lines`.
pub fn split_pairs(h: &Hunk) -> Vec<(Option<usize>, Option<usize>)> {
    let mut pairs = Vec::new();
    let (mut dels, mut adds): (Vec<usize>, Vec<usize>) = (Vec::new(), Vec::new());
    fn flush(pairs: &mut Vec<(Option<usize>, Option<usize>)>, dels: &mut Vec<usize>, adds: &mut Vec<usize>) {
        let n = dels.len().max(adds.len());
        for i in 0..n {
            pairs.push((dels.get(i).copied(), adds.get(i).copied()));
        }
        dels.clear();
        adds.clear();
    }
    for (i, l) in h.lines.iter().enumerate() {
        match l.t {
            '-' => dels.push(i),
            '+' => adds.push(i),
            ' ' => {
                flush(&mut pairs, &mut dels, &mut adds);
                pairs.push((Some(i), Some(i)));
            }
            _ => {}
        }
    }
    flush(&mut pairs, &mut dels, &mut adds);
    pairs
}

// ---------- conflicts ----------

#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    Text(Vec<String>),
    Conflict { ours: Vec<String>, base: Option<Vec<String>>, theirs: Vec<String>, ours_label: String, theirs_label: String },
}

/// A conflict marker line: exactly the seven characters, alone or followed by a space and a label. A longer run (a
/// "==========" underline in a Markdown or text file) is content, not a marker.
fn marker<'a>(line: &'a str, m: &str) -> Option<&'a str> {
    let rest = line.strip_prefix(m)?.trim_end_matches('\r');
    if rest.is_empty() || rest.starts_with(' ') {
        Some(rest)
    } else {
        None
    }
}

/// The working file with conflict markers, as plain text and conflict blocks.
pub fn parse_conflicts(text: &str) -> Vec<Part> {
    let mut parts = Vec::new();
    let lines: Vec<&str> = text.split('\n').collect();
    let mut plain: Vec<String> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if let Some(label) = marker(line, "<<<<<<<") {
            if !plain.is_empty() {
                parts.push(Part::Text(std::mem::take(&mut plain)));
            }
            let (mut ours, mut base, mut theirs): (Vec<String>, Option<Vec<String>>, Vec<String>) = (Vec::new(), None, Vec::new());
            let mut theirs_label = String::new();
            let mut where_ = 0; // 0 ours, 1 base, 2 theirs
            i += 1;
            while i < lines.len() {
                let l = lines[i];
                if where_ == 0 && marker(l, "|||||||").is_some() {
                    where_ = 1;
                    base = Some(Vec::new());
                } else if where_ < 2 && marker(l, "=======").is_some() {
                    where_ = 2;
                } else if let Some(label) = marker(l, ">>>>>>>").filter(|_| where_ == 2) {
                    theirs_label = label.trim().to_string();
                    break;
                } else {
                    match where_ {
                        0 => ours.push(l.to_string()),
                        1 => base.get_or_insert_with(Vec::new).push(l.to_string()),
                        _ => theirs.push(l.to_string()),
                    }
                }
                i += 1;
            }
            parts.push(Part::Conflict { ours, base, theirs, ours_label: label.trim().to_string(), theirs_label });
            i += 1;
            continue;
        }
        plain.push(line.to_string());
        i += 1;
    }
    if !plain.is_empty() {
        parts.push(Part::Text(plain));
    }
    parts
}

/// The resolved text: per conflict, ours and / or theirs as chosen (choice: (ours, theirs)).
pub fn resolve_conflicts(parts: &[Part], choices: &[(bool, bool)]) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut k = 0;
    for p in parts {
        match p {
            Part::Text(t) => out.extend(t.iter().cloned()),
            Part::Conflict { ours, theirs, .. } => {
                let c = choices.get(k).copied().unwrap_or((false, false));
                k += 1;
                if c.0 {
                    out.extend(ours.iter().cloned());
                }
                if c.1 {
                    out.extend(theirs.iter().cloned());
                }
            }
        }
    }
    out.join("\n")
}

/// Whether the text still has conflict markers (asked before saving it as resolved).
pub fn has_markers(text: &str) -> bool {
    text.lines().any(|l| {
        let marker = l.starts_with("<<<<<<<") || l.starts_with(">>>>>>>");
        marker && (l.len() == 7 || l.as_bytes().get(7) == Some(&b' '))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIFF: &str = "diff --git a/f.txt b/f.txt\nindex 1..2 100644\n--- a/f.txt\n+++ b/f.txt\n@@ -1,4 +1,4 @@ fn main\n a\n-b\n+B\n c\n-d\n+D\n";

    #[test]
    fn parses_hunks_and_numbers() {
        let d = parse_diff(DIFF);
        assert_eq!(d.header.len(), 4);
        assert_eq!(d.hunks.len(), 1);
        let h = &d.hunks[0];
        assert_eq!((h.old_start, h.new_start, h.context.as_str()), (1, 1, "fn main"));
        assert_eq!(h.lines[0], DiffLine { t: ' ', s: "a".into(), o: Some(1), n: Some(1) });
        assert_eq!(h.lines[1], DiffLine { t: '-', s: "b".into(), o: Some(2), n: None });
        assert_eq!(h.lines[2], DiffLine { t: '+', s: "B".into(), o: None, n: Some(2) });
        assert!(partial(&d));
        assert!(!parse_diff("diff --git a/x b/x\nnew file mode 100644\n@@ -0,0 +1 @@\n+x\n").is_new.eq(&false));
    }

    #[test]
    fn patch_of_one_line() {
        let d = parse_diff(DIFF);
        let sel: Selection = BTreeMap::from([(0, BTreeSet::from([1, 2]))]);
        let p = build_patch(&d, &sel, false);
        assert_eq!(p, "diff --git a/f.txt b/f.txt\n--- a/f.txt\n+++ b/f.txt\n@@ -1,4 +1,4 @@\n a\n-b\n+B\n c\n d\n");
        // reversed (unstage / discard): an unchosen "+" stays as context, an unchosen "-" is left out
        let p = build_patch(&d, &sel, true);
        assert_eq!(p, "diff --git a/f.txt b/f.txt\n--- a/f.txt\n+++ b/f.txt\n@@ -1,4 +1,4 @@\n a\n-b\n+B\n c\n D\n");
        assert_eq!(build_patch(&d, &Selection::new(), false), "");
        assert_eq!(hunk_selection(&d, 0)[&0].len(), 4);
    }

    #[test]
    fn split_pairs_side_by_side() {
        let d = parse_diff(DIFF);
        let pairs = split_pairs(&d.hunks[0]);
        assert_eq!(pairs, vec![(Some(0), Some(0)), (Some(1), Some(2)), (Some(3), Some(3)), (Some(4), Some(5))]);
    }

    #[test]
    fn a_long_run_of_equal_signs_is_not_a_marker() {
        let text = "<<<<<<< HEAD\nTitle\n==========\nours\n=======\ntheirs\n>>>>>>> feature\n";
        match &parse_conflicts(text)[0] {
            Part::Conflict { ours, theirs, .. } => {
                assert_eq!(ours, &vec!["Title".to_string(), "==========".to_string(), "ours".to_string()]);
                assert_eq!(theirs, &vec!["theirs".to_string()]);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn conflicts_round_trip() {
        let text = "top\n<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> feature\nend";
        let parts = parse_conflicts(text);
        assert_eq!(parts.len(), 3);
        match &parts[1] {
            Part::Conflict { ours, theirs, ours_label, theirs_label, .. } => {
                assert_eq!((ours[0].as_str(), theirs[0].as_str(), ours_label.as_str(), theirs_label.as_str()), ("ours", "theirs", "HEAD", "feature"));
            }
            _ => panic!(),
        }
        assert_eq!(resolve_conflicts(&parts, &[(true, false)]), "top\nours\nend");
        assert_eq!(resolve_conflicts(&parts, &[(true, true)]), "top\nours\ntheirs\nend");
        assert!(has_markers(text));
        assert!(!has_markers("top\nours\nend"));
    }
}
