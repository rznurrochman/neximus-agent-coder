//! `{{name}}` variables: the layers they come from (globals, collection, environment, data file, script locals;
//! the last one wins) and the dynamic ones Postman knows (`{{$guid}}`, `{{$timestamp}}`, `{{$randomInt}}`...).
use std::collections::BTreeMap;

pub const DYNAMIC: &[(&str, &str)] = &[
    ("$guid", "a v4 UUID"),
    ("$randomUUID", "a v4 UUID"),
    ("$timestamp", "Unix time in seconds"),
    ("$isoTimestamp", "the time, ISO 8601 (UTC)"),
    ("$randomInt", "a whole number 0..1000"),
    ("$randomFloat", "a number 0..1"),
    ("$randomBoolean", "true or false"),
    ("$randomAlphaNumeric", "one letter or digit"),
    ("$randomString", "10 letters and digits"),
    ("$randomEmail", "an e-mail address"),
];

/// Where a variable comes from, weakest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Layer {
    Global,
    Collection,
    Env,
    Data,
    Local,
}

impl Layer {
    pub fn label(self) -> &'static str {
        match self {
            Layer::Global => "global",
            Layer::Collection => "collection",
            Layer::Env => "environment",
            Layer::Data => "data",
            Layer::Local => "local",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Scope {
    pub layers: BTreeMap<Layer, BTreeMap<String, String>>,
}

impl Scope {
    pub fn set(&mut self, layer: Layer, key: &str, value: &str) {
        self.layers.entry(layer).or_default().insert(key.to_string(), value.to_string());
    }
    pub fn unset(&mut self, layer: Layer, key: &str) {
        if let Some(l) = self.layers.get_mut(&layer) {
            l.remove(key);
        }
    }
    pub fn layer(&self, layer: Layer) -> BTreeMap<String, String> {
        self.layers.get(&layer).cloned().unwrap_or_default()
    }
    /// The value and where it comes from.
    pub fn lookup(&self, key: &str) -> Option<(String, Layer)> {
        self.layers.iter().rev().find_map(|(l, m)| m.get(key).map(|v| (v.clone(), *l)))
    }
    pub fn get(&self, key: &str) -> Option<String> {
        self.lookup(key).map(|x| x.0)
    }
    /// Every name with its winning value.
    pub fn all(&self) -> BTreeMap<String, (String, Layer)> {
        let mut out = BTreeMap::new();
        for (l, m) in &self.layers {
            for (k, v) in m {
                out.insert(k.clone(), (v.clone(), *l));
            }
        }
        out
    }

    /// `{{name}}` replaced (several passes: a value may hold variables); the names that had no value.
    pub fn resolve(&self, text: &str) -> (String, Vec<String>) {
        let mut missing = vec![];
        let mut cur = text.to_string();
        for _ in 0..4 {
            let (next, miss) = substitute(&cur, &|name| self.get(name).or_else(|| dynamic(name)).or_else(|| crate::vault::lookup_ref(name)));
            let changed = next != cur;
            cur = next;
            missing = miss;
            if !changed || !cur.contains("{{") {
                break;
            }
        }
        (cur, missing)
    }

    pub fn r(&self, text: &str) -> String {
        self.resolve(text).0
    }
}

/// One pass of `{{name}}` replacement with a lookup.
pub fn substitute(text: &str, lookup: &dyn Fn(&str) -> Option<String>) -> (String, Vec<String>) {
    let mut out = String::with_capacity(text.len());
    let mut missing: Vec<String> = vec![];
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        match after.find("}}") {
            Some(end) => {
                let name = after[..end].trim();
                match lookup(name) {
                    Some(v) => out.push_str(&v),
                    None => {
                        if !missing.iter().any(|m| m == name) {
                            missing.push(name.to_string());
                        }
                        out.push_str(&rest[start..start + 2 + end + 2]);
                    }
                }
                rest = &after[end + 2..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    (out, missing)
}

/// The `{{names}}` a text uses, in order, once each.
pub fn names_in(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else { break };
        let n = after[..end].trim().to_string();
        if !n.is_empty() && !out.contains(&n) {
            out.push(n);
        }
        rest = &after[end + 2..];
    }
    out
}

pub fn random_u64() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    thread_local! {
        static N: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    }
    let n = N.with(|c| {
        c.set(c.get().wrapping_add(1));
        c.get()
    });
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(n);
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    h.finish()
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn alnum(n: usize) -> String {
    const A: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    (0..n).map(|_| A[(random_u64() % A.len() as u64) as usize] as char).collect()
}

/// The value of a dynamic variable (`$guid`...), None for another name.
pub fn dynamic(name: &str) -> Option<String> {
    Some(match name {
        "$guid" | "$randomUUID" => crate::agents::uuid(),
        "$timestamp" => (now_ms() / 1000).to_string(),
        "$isoTimestamp" => crate::agents::iso(now_ms()),
        "$randomInt" => (random_u64() % 1001).to_string(),
        "$randomFloat" => format!("{:.6}", (random_u64() % 1_000_000) as f64 / 1_000_000.0),
        "$randomBoolean" => (random_u64() % 2 == 0).to_string(),
        "$randomAlphaNumeric" => alnum(1),
        "$randomString" => alnum(10),
        "$randomEmail" => format!("{}@example.com", alnum(8).to_lowercase()),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layers_and_dynamic() {
        let mut s = Scope::default();
        s.set(Layer::Global, "host", "global.example");
        s.set(Layer::Env, "host", "env.example");
        s.set(Layer::Collection, "base", "http://{{host}}/v1");
        s.set(Layer::Local, "id", "7");
        let (out, missing) = s.resolve("{{base}}/users/{{ id }}?x={{nope}}");
        assert_eq!(out, "http://env.example/v1/users/7?x={{nope}}");
        assert_eq!(missing, ["nope"]);
        assert_eq!(s.lookup("host").unwrap().1, Layer::Env);
        let g = s.r("{{$guid}}");
        assert_eq!(g.len(), 36);
        assert_ne!(g, s.r("{{$guid}}"));
        let n: u64 = s.r("{{$randomInt}}").parse().unwrap();
        assert!(n <= 1000);
        let t: i64 = s.r("{{$timestamp}}").parse().unwrap();
        assert!(t > 1_600_000_000);
        assert_eq!(names_in("{{a}} {{ b }} {{a}} {{"), ["a", "b"]);
    }
}
