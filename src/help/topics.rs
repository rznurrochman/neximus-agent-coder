//! The tutorials: Markdown files in ui/help/<lang>/<key>.md, their table of contents and the search across them.
#[allow(unused_imports)]
use crate::os::NxPath;
use std::path::Path;

/// (key, English, Indonesian)
pub const SECTIONS: &[(&str, &str, &str)] = &[
    ("start", "Getting started", "Memulai"),
    ("agents", "Agents", "Agen"),
    ("menus", "Menus", "Menu"),
    ("app", "The app", "Aplikasi"),
    ("help", "Troubleshooting & reference", "Masalah & referensi"),
    ("more", "More", "Lainnya"),
];

/// The topics in the order of the table of contents: (key, section).
pub const TOPICS: &[(&str, &str)] = &[
    ("intro", "start"),
    ("install-appimage", "start"),
    ("migrate-electron", "start"),
    ("first-agent", "start"),
    ("agent-logins", "start"),
    ("accounts", "start"),
    ("agent-window", "agents"),
    ("keep-running", "agents"),
    ("tray", "agents"),
    ("palette", "agents"),
    ("hotkey", "agents"),
    ("pet", "agents"),
    ("konsole", "menus"),
    ("ssh", "menus"),
    ("files", "menus"),
    ("containers", "menus"),
    ("kubernetes", "menus"),
    ("vms", "menus"),
    ("sql", "menus"),
    ("nosql", "menus"),
    ("git", "menus"),
    ("publish", "menus"),
    ("notes", "menus"),
    ("tools", "menus"),
    ("debug", "menus"),
    ("quality", "menus"),
    ("services", "menus"),
    ("network", "menus"),
    ("remote-access", "menus"),
    ("vps-setup", "menus"),
    ("plugins", "app"),
    ("backup", "app"),
    ("themes", "app"),
    ("troubleshooting", "help"),
    ("faq", "help"),
    ("shortcuts", "help"),
];

#[derive(Clone, Debug)]
pub struct Page {
    pub key: String,
    pub section: String,
    pub title: String,
    pub summary: String,
    pub body: String,
    /// the language it was read in ("en" when the asked one was missing)
    pub lang: String,
}

/// The title (first `# ` line) and the summary (the first paragraph after it) of a page.
pub fn title_and_summary(text: &str) -> (String, String) {
    let mut title = String::new();
    let mut summary = String::new();
    let mut lines = text.lines().map(str::trim);
    for l in lines.by_ref() {
        if let Some(t) = l.strip_prefix("# ") {
            title = t.trim().to_string();
            break;
        }
        if !l.is_empty() {
            // no title line: the first line is the summary
            summary = l.to_string();
            break;
        }
    }
    if summary.is_empty() {
        let mut para: Vec<&str> = Vec::new();
        for l in lines {
            if l.is_empty() {
                if para.is_empty() {
                    continue;
                }
                break;
            }
            if para.is_empty() && (l.starts_with('#') || l.starts_with("```") || l.starts_with('|') || l.starts_with('>')) {
                break;
            }
            para.push(l);
        }
        summary = para.join(" ");
    }
    (title, plain(&summary))
}

/// Markdown marks removed (for summaries and search snippets).
pub fn plain(md: &str) -> String {
    let link = regex::Regex::new(r"\[([^\]]*)\]\([^)]*\)").unwrap();
    let s = link.replace_all(md, "$1");
    s.chars().filter(|c| !matches!(c, '*' | '`' | '_' | '#')).collect::<String>().trim().to_string()
}

fn read(dir: &Path, lang: &str, key: &str) -> Option<String> {
    crate::os::fs::read_to_string(dir.join(lang).join(format!("{key}.md"))).ok()
}

/// Every page in `lang` (a page missing in it comes in the other language), in the order of TOPICS, then the files
/// of the folder that TOPICS does not name (section "more").
pub fn load(dir: &Path, lang: &str) -> Vec<Page> {
    let other = if lang == "id" { "en" } else { "id" };
    let mut keys: Vec<(String, String)> = TOPICS.iter().map(|(k, s)| (k.to_string(), s.to_string())).collect();
    let mut extra: Vec<String> = Vec::new();
    for l in [lang, other] {
        if let Ok(rd) = crate::os::fs::read_dir(dir.join(l)) {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().into_owned();
                if let Some(k) = n.strip_suffix(".md") {
                    if !keys.iter().any(|x| x.0 == k) && !extra.iter().any(|x| x == k) {
                        extra.push(k.to_string());
                    }
                }
            }
        }
    }
    extra.sort();
    keys.extend(extra.into_iter().map(|k| (k, "more".to_string())));
    keys.into_iter()
        .map(|(key, section)| {
            let (body, got) = match read(dir, lang, &key) {
                Some(b) => (b, lang.to_string()),
                None => match read(dir, other, &key) {
                    Some(b) => (b, other.to_string()),
                    None => (String::new(), lang.to_string()),
                },
            };
            let (title, summary) = title_and_summary(&body);
            let title = if title.is_empty() { key.clone() } else { title };
            Page { key, section, title, summary, body, lang: got }
        })
        .collect()
}

#[derive(Clone, Debug)]
pub struct Hit {
    pub key: String,
    pub title: String,
    pub snippet: String,
}

/// The pages where every word of `query` appears (title or text), the best first, with the line of the first match.
pub fn search(pages: &[Page], query: &str) -> Vec<Hit> {
    let words: Vec<String> = query.split_whitespace().map(|w| w.to_lowercase()).filter(|w| !w.is_empty()).collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut hits: Vec<(i64, usize, Hit)> = Vec::new();
    for (i, p) in pages.iter().enumerate() {
        if p.body.is_empty() {
            continue;
        }
        let title = p.title.to_lowercase();
        let body = p.body.to_lowercase();
        if !words.iter().all(|w| title.contains(w.as_str()) || body.contains(w.as_str())) {
            continue;
        }
        let mut score: i64 = 0;
        for w in &words {
            if title.contains(w.as_str()) {
                score += 100;
            }
            score += body.matches(w.as_str()).count().min(20) as i64;
        }
        // the line that holds the most words
        let snippet = p
            .body
            .lines()
            .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with("# "))
            .map(|l| (words.iter().filter(|w| l.to_lowercase().contains(w.as_str())).count(), l))
            .filter(|(n, _)| *n > 0)
            .max_by_key(|(n, _)| *n)
            .map(|(_, l)| plain(l))
            .unwrap_or_else(|| p.summary.clone());
        let snippet: String = if snippet.chars().count() > 140 { format!("{}…", snippet.chars().take(140).collect::<String>()) } else { snippet };
        hits.push((-score, i, Hit { key: p.key.clone(), title: p.title.clone(), snippet }));
    }
    hits.sort_by_key(|h| (h.0, h.1));
    hits.into_iter().map(|h| h.2).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles() {
        let (t, s) = title_and_summary("# Install the AppImage\n\nPut **Neximus** in your [menu](https://x).\nTwo lines.\n\n## Steps\n");
        assert_eq!(t, "Install the AppImage");
        assert_eq!(s, "Put Neximus in your menu. Two lines.");
        let (t, s) = title_and_summary("# Only a title\n\n## Section\ntext");
        assert_eq!((t.as_str(), s.as_str()), ("Only a title", ""));
    }

    #[test]
    fn topic_keys_are_unique() {
        let mut k: Vec<&str> = TOPICS.iter().map(|t| t.0).collect();
        k.sort();
        let n = k.len();
        k.dedup();
        assert_eq!(n, k.len());
        for (_, s) in TOPICS {
            assert!(SECTIONS.iter().any(|x| x.0 == *s));
        }
    }

    #[test]
    fn loads_with_fallback_and_extras() {
        let dir = std::env::temp_dir().join(format!("nx-help-test-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&dir);
        crate::os::fs::create_dir_all(dir.join("en")).unwrap();
        crate::os::fs::create_dir_all(dir.join("id")).unwrap();
        crate::os::fs::write(dir.join("en/ssh.md"), "# SSH\n\nConnect to servers.\n\n1. Click **+ Add server**.\n").unwrap();
        crate::os::fs::write(dir.join("id/ssh.md"), "# SSH\n\nTerhubung ke server.\n\n1. Klik **+ Add server**.\n").unwrap();
        crate::os::fs::write(dir.join("en/git.md"), "# Git\n\nCommit and push.\n").unwrap();
        crate::os::fs::write(dir.join("en/extra.md"), "# Extra page\n\nMore.\n").unwrap();
        let id = load(&dir, "id");
        let ssh = id.iter().find(|p| p.key == "ssh").unwrap();
        assert_eq!((ssh.summary.as_str(), ssh.lang.as_str()), ("Terhubung ke server.", "id"));
        let git = id.iter().find(|p| p.key == "git").unwrap();
        assert_eq!(git.lang, "en");
        let extra = id.iter().find(|p| p.key == "extra").unwrap();
        assert_eq!((extra.section.as_str(), extra.title.as_str()), ("more", "Extra page"));
        assert_eq!(id.iter().find(|p| p.key == "vms").unwrap().body, "");
        let en = load(&dir, "en");
        let hits = search(&en, "add server");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].key, "ssh");
        assert_eq!(hits[0].snippet, "1. Click + Add server.");
        assert!(search(&en, "commit").iter().any(|h| h.key == "git"));
        assert!(search(&en, "nothing-like-this").is_empty());
        let _ = crate::os::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bundled_pages_load() {
        // the pages shipped in ui/help: every topic has a title in both languages
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/help");
        if !dir.nx_exists() {
            return;
        }
        for lang in ["en", "id"] {
            for p in load(&dir, lang) {
                if !p.body.is_empty() {
                    assert!(p.body.trim_start().starts_with("# "), "{lang}/{}.md must start with a # title", p.key);
                }
            }
        }
    }
}
