//! The catalogue (ui/ssh-help/catalog.json, shipped in the ui folder) and its types. Every text is in English
//! and Indonesian.
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

/// A text in both languages.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Text {
    #[serde(default)]
    pub en: String,
    #[serde(default)]
    pub id: String,
}

impl Text {
    /// The text in `lang` ("id" or "en"), the other one when it is missing.
    pub fn get(&self, lang: &str) -> &str {
        let (want, other) = if lang == "id" { (&self.id, &self.en) } else { (&self.en, &self.id) };
        if want.trim().is_empty() {
            other
        } else {
            want
        }
    }
    pub fn both(&self) -> String {
        format!("{} {}", self.en, self.id)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Category {
    pub key: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub title: Text,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Param {
    pub name: String,
    #[serde(default)]
    pub label: Text,
    #[serde(default)]
    pub default: String,
}

/// One part of a command, explained.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Part {
    #[serde(default)]
    pub part: String,
    #[serde(default)]
    pub en: String,
    #[serde(default)]
    pub id: String,
}

impl Part {
    pub fn text(&self, lang: &str) -> &str {
        if (lang == "id" && !self.id.trim().is_empty()) || self.en.trim().is_empty() {
            &self.id
        } else {
            &self.en
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Snippet {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub cat: String,
    #[serde(default)]
    pub title: Text,
    #[serde(default)]
    pub desc: Text,
    #[serde(default)]
    pub cmd: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub debian: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rhel: String,
    #[serde(default)]
    pub danger: bool,
    #[serde(default)]
    pub sudo: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<Param>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub explain: Vec<Part>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// one of the user's own (stored in the "sshSnippets" collection)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub custom: bool,
}

impl Snippet {
    /// Every word search looks at.
    pub fn haystack(&self) -> String {
        format!("{} {} {} {} {} {} {} {}", self.title.both(), self.desc.both(), self.cmd, self.debian, self.rhel, self.tags.join(" "), self.cat, self.needs.join(" "))
    }
    /// A multi-line script (the "scripts" category, or any command of several lines).
    pub fn is_script(&self) -> bool {
        self.cat == "scripts" || self.cmd.trim().contains('\n') || self.debian.trim().contains('\n') || self.rhel.trim().contains('\n')
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Step {
    #[serde(default)]
    pub title: Text,
    #[serde(default)]
    pub text: Text,
    #[serde(default)]
    pub cmd: String,
    #[serde(default)]
    pub debian: String,
    #[serde(default)]
    pub rhel: String,
    #[serde(default)]
    pub danger: bool,
    #[serde(default)]
    pub sudo: bool,
    #[serde(default)]
    pub needs: Vec<String>,
    #[serde(default)]
    pub params: Vec<Param>,
    #[serde(default)]
    pub read: Text,
}

impl Step {
    /// The step as a snippet (so it is sent, filled in and checked the same way).
    pub fn as_snippet(&self, id: String) -> Snippet {
        Snippet {
            id,
            cat: "runbook".into(),
            title: self.title.clone(),
            desc: self.text.clone(),
            cmd: self.cmd.clone(),
            debian: self.debian.clone(),
            rhel: self.rhel.clone(),
            danger: self.danger,
            sudo: self.sudo,
            needs: self.needs.clone(),
            params: self.params.clone(),
            ..Default::default()
        }
    }
    pub fn has_command(&self) -> bool {
        !(self.cmd.trim().is_empty() && self.debian.trim().is_empty() && self.rhel.trim().is_empty())
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Runbook {
    pub id: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub title: Text,
    #[serde(default)]
    pub desc: Text,
    #[serde(default)]
    pub steps: Vec<Step>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Catalog {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub categories: Vec<Category>,
    #[serde(default)]
    pub snippets: Vec<Snippet>,
    #[serde(default)]
    pub runbooks: Vec<Runbook>,
}

/// The catalogue file in the ui folder (shipped with the app like the Help pages).
pub fn path() -> std::path::PathBuf {
    crate::ui_dir().join("ssh-help").join("catalog.json")
}

pub fn parse(text: &str) -> Result<Catalog, String> {
    serde_json::from_str(text).map_err(|e| format!("ssh-help catalog: {e}"))
}

/// The catalogue (read once).
pub fn get() -> &'static Catalog {
    static C: OnceLock<Catalog> = OnceLock::new();
    C.get_or_init(|| match crate::os::fs::read_to_string(path()).map_err(|e| format!("{}: {e}", path().display())).and_then(|t| parse(&t)) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            Catalog::default()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sshhelp::{placeholders, variants, Family};
    use std::collections::HashSet;

    #[test]
    fn text_fallback() {
        let t = Text { en: "Disk".into(), id: String::new() };
        assert_eq!(t.get("id"), "Disk");
        assert_eq!(Text { en: "Disk".into(), id: "Diska".into() }.get("id"), "Diska");
    }

    /// The bundled catalogue: it parses, its ids are unique, every mark has a parameter and back, every text has
    /// both languages, every category is known.
    #[test]
    fn bundled_catalog_is_consistent() {
        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/ssh-help/catalog.json");
        let c = parse(&crate::os::fs::read_to_string(&file).expect("ui/ssh-help/catalog.json")).expect("catalog.json parses");
        assert!(c.categories.len() >= 8, "categories");
        let cats: HashSet<&str> = c.categories.iter().map(|x| x.key.as_str()).collect();
        let mut ids = HashSet::new();
        assert!(c.snippets.len() >= 60, "only {} snippets", c.snippets.len());
        let check_params = |what: &str, cmds: [&str; 3], params: &[Param]| {
            let mut marks: Vec<String> = Vec::new();
            for m in cmds.iter().flat_map(|c| placeholders(c)) {
                if !marks.contains(&m) {
                    marks.push(m);
                }
            }
            let names: Vec<String> = params.iter().map(|p| p.name.clone()).collect();
            for m in &marks {
                assert!(names.contains(m), "{what}: {{{{{m}}}}} has no parameter");
            }
            for n in &names {
                assert!(marks.contains(n), "{what}: parameter {n} is not used");
            }
            for p in params {
                assert!(!p.label.en.is_empty() && !p.label.id.is_empty(), "{what}: label of {}", p.name);
            }
        };
        for s in &c.snippets {
            assert!(ids.insert(s.id.clone()), "duplicate id {}", s.id);
            assert!(cats.contains(s.cat.as_str()), "{}: unknown category {}", s.id, s.cat);
            assert!(!s.title.en.is_empty() && !s.title.id.is_empty(), "{}: title", s.id);
            assert!(!s.desc.en.is_empty() && !s.desc.id.is_empty(), "{}: desc", s.id);
            assert!(!variants(&s.cmd, &s.debian, &s.rhel, Family::Unknown).is_empty(), "{}: no command", s.id);
            check_params(&s.id, [&s.cmd, &s.debian, &s.rhel], &s.params);
        }
        let mut rids = HashSet::new();
        for r in &c.runbooks {
            assert!(rids.insert(r.id.clone()), "duplicate runbook {}", r.id);
            assert!(!r.title.en.is_empty() && !r.title.id.is_empty(), "{}: title", r.id);
            assert!(r.steps.len() >= 3, "{}: steps", r.id);
            for (i, st) in r.steps.iter().enumerate() {
                assert!(!st.title.en.is_empty() && !st.title.id.is_empty(), "{} step {i}: title", r.id);
                check_params(&format!("{} step {i}", r.id), [&st.cmd, &st.debian, &st.rhel], &st.params);
            }
        }
    }
}
