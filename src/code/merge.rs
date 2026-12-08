//! 3-way merge of a file stopped with conflict markers: `<<<<<<< ours`, an optional `||||||| base` (diff3 style),
//! `=======`, `>>>>>>> theirs`. Each conflict gets a pick; the result is written back without markers.

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Conflict {
    pub ours: String,
    pub base: Option<String>,
    pub theirs: String,
    pub ours_label: String,
    pub base_label: String,
    pub theirs_label: String,
    /// 1-based line of its `<<<<<<<`
    pub line: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    Text(String),
    Conflict(Conflict),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pick {
    Unresolved,
    Ours,
    Theirs,
    /// ours, then theirs
    Both,
    /// theirs, then ours
    BothReversed,
    Base,
    /// neither side
    None,
}

fn marker<'a>(line: &'a str, m: &str) -> Option<&'a str> {
    let rest = line.strip_prefix(m)?;
    let rest = rest.trim_end_matches(['\n', '\r']);
    if rest.is_empty() {
        return Some("");
    }
    rest.strip_prefix(' ').map(|l| l.trim())
}

pub fn parse(text: &str) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut plain = String::new();
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut i = 0;
    while i < lines.len() {
        let Some(ours_label) = marker(lines[i], "<<<<<<<") else {
            plain.push_str(lines[i]);
            i += 1;
            continue;
        };
        // read the conflict; if it does not end, its lines are plain text
        let mut c = Conflict { ours_label: ours_label.to_string(), line: i + 1, ..Default::default() };
        let mut j = i + 1;
        let mut section = 0; // 0 ours, 1 base, 2 theirs
        let mut base = String::new();
        let mut closed = false;
        while j < lines.len() {
            let l = lines[j];
            if section == 0 {
                if let Some(lbl) = marker(l, "|||||||") {
                    c.base_label = lbl.to_string();
                    section = 1;
                    j += 1;
                    continue;
                }
            }
            if section < 2 && marker(l, "=======").is_some_and(|r| r.is_empty()) {
                section = 2;
                j += 1;
                continue;
            }
            if section == 2 {
                if let Some(lbl) = marker(l, ">>>>>>>") {
                    c.theirs_label = lbl.to_string();
                    closed = true;
                    break;
                }
            }
            if marker(l, "<<<<<<<").is_some() {
                break; // a new conflict before this one ended
            }
            match section {
                0 => c.ours.push_str(l),
                1 => base.push_str(l),
                _ => c.theirs.push_str(l),
            }
            j += 1;
        }
        if !closed {
            plain.push_str(lines[i]);
            i += 1;
            continue;
        }
        if !c.base_label.is_empty() || section_had_base(&lines[i..j]) {
            c.base = Some(base);
        }
        if !plain.is_empty() {
            parts.push(Part::Text(std::mem::take(&mut plain)));
        }
        parts.push(Part::Conflict(c));
        i = j + 1;
    }
    if !plain.is_empty() {
        parts.push(Part::Text(plain));
    }
    parts
}

fn section_had_base(lines: &[&str]) -> bool {
    lines.iter().any(|l| marker(l, "|||||||").is_some())
}

pub fn conflicts(parts: &[Part]) -> Vec<&Conflict> {
    parts.iter().filter_map(|p| if let Part::Conflict(c) = p { Some(c) } else { None }).collect()
}

fn with_break(s: &str) -> String {
    if s.is_empty() || s.ends_with('\n') { s.to_string() } else { format!("{s}\n") }
}

/// The file with each conflict replaced by its pick (`picks[k]` for the k-th conflict). Unresolved conflicts keep
/// their markers.
pub fn resolve(parts: &[Part], picks: &[Pick]) -> String {
    let mut out = String::new();
    let mut k = 0;
    for p in parts {
        match p {
            Part::Text(t) => out.push_str(t),
            Part::Conflict(c) => {
                let pick = picks.get(k).copied().unwrap_or(Pick::Unresolved);
                k += 1;
                match pick {
                    Pick::Ours => out.push_str(&c.ours),
                    Pick::Theirs => out.push_str(&c.theirs),
                    Pick::Both => {
                        out.push_str(&with_break(&c.ours));
                        out.push_str(&c.theirs);
                    }
                    Pick::BothReversed => {
                        out.push_str(&with_break(&c.theirs));
                        out.push_str(&c.ours);
                    }
                    Pick::Base => out.push_str(c.base.as_deref().unwrap_or("")),
                    Pick::None => {}
                    Pick::Unresolved => {
                        let label = |m: &str, l: &str| if l.is_empty() { format!("{m}\n") } else { format!("{m} {l}\n") };
                        out.push_str(&label("<<<<<<<", &c.ours_label));
                        out.push_str(&with_break(&c.ours));
                        if let Some(b) = &c.base {
                            out.push_str(&label("|||||||", &c.base_label));
                            out.push_str(&with_break(b));
                        }
                        out.push_str("=======\n");
                        out.push_str(&with_break(&c.theirs));
                        out.push_str(&label(">>>>>>>", &c.theirs_label));
                    }
                }
            }
        }
    }
    out
}

pub fn has_markers(text: &str) -> bool {
    parse(text).iter().any(|p| matches!(p, Part::Conflict(_)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIFF3: &str = "keep\n<<<<<<< HEAD\nours 1\nours 2\n||||||| merged common ancestors\nbase\n=======\ntheirs\n>>>>>>> feature\nmiddle\n<<<<<<< HEAD\nA\n=======\nB\n>>>>>>> feature\nend\n";

    #[test]
    fn parses_both_styles() {
        let parts = parse(DIFF3);
        let cs = conflicts(&parts);
        assert_eq!(cs.len(), 2);
        assert_eq!(cs[0].ours, "ours 1\nours 2\n");
        assert_eq!(cs[0].base.as_deref(), Some("base\n"));
        assert_eq!(cs[0].theirs, "theirs\n");
        assert_eq!((cs[0].ours_label.as_str(), cs[0].base_label.as_str(), cs[0].theirs_label.as_str()), ("HEAD", "merged common ancestors", "feature"));
        assert_eq!(cs[0].line, 2);
        assert_eq!(cs[1].base, None);
        assert_eq!(cs[1].line, 11);
        assert_eq!(parts[0], Part::Text("keep\n".into()));
        assert_eq!(parts.last().unwrap(), &Part::Text("end\n".into()));
    }

    #[test]
    fn resolves() {
        let parts = parse(DIFF3);
        assert_eq!(resolve(&parts, &[Pick::Ours, Pick::Theirs]), "keep\nours 1\nours 2\nmiddle\nB\nend\n");
        assert_eq!(resolve(&parts, &[Pick::Base, Pick::Both]), "keep\nbase\nmiddle\nA\nB\nend\n");
        assert_eq!(resolve(&parts, &[Pick::None, Pick::BothReversed]), "keep\nmiddle\nB\nA\nend\n");
        // unresolved conflicts come back as they were
        assert_eq!(resolve(&parts, &[]), DIFF3);
        assert!(has_markers(&resolve(&parts, &[Pick::Ours])));
        assert!(!has_markers(&resolve(&parts, &[Pick::Ours, Pick::Ours])));
    }

    #[test]
    fn not_conflicts() {
        // a marker that is never closed, and "=======" as a heading underline
        let t = "<<<<<<< HEAD\nx\nTitle\n=======\n";
        assert_eq!(parse(t), vec![Part::Text(t.into())]);
        assert!(!has_markers("a\n=======\nb\n"));
        // CRLF files
        let t = "<<<<<<< ours\r\na\r\n=======\r\nb\r\n>>>>>>> theirs\r\n";
        let c = parse(t);
        assert_eq!(conflicts(&c)[0].theirs, "b\r\n");
        assert_eq!(conflicts(&c)[0].theirs_label, "theirs");
    }
}
