//! Versions as the package managers write them, compared leniently: "1.2.3", "v1.2", "2.0.0-beta.1", "1.0.0rc1",
//! "2024.1". Also Cargo's version requirements (caret, tilde, exact, ranges, wildcards) to find the newest version a
//! Cargo.toml accepts, and the kind of an update (major / minor / patch).
use std::cmp::Ordering;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    pub nums: [u64; 3],
    /// how many numbers were written (1 for "2", 3 for "1.2.3")
    pub given: usize,
    /// the pre-release ("beta.1", "rc1"), empty for a release
    pub pre: String,
}

impl Version {
    pub fn parse(s: &str) -> Option<Version> {
        let s = s.trim().trim_start_matches(['v', 'V', '=']);
        let s = s.split('+').next().unwrap_or("");
        if !s.starts_with(|c: char| c.is_ascii_digit()) {
            return None;
        }
        let mut nums = [0u64; 3];
        let mut given = 0;
        let mut rest = s;
        while given < 3 {
            let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
            if end == 0 {
                break;
            }
            nums[given] = rest[..end].parse().ok()?;
            given += 1;
            rest = &rest[end..];
            match rest.strip_prefix('.') {
                Some(r) if r.starts_with(|c: char| c.is_ascii_digit()) => rest = r,
                _ => break,
            }
        }
        // a fourth number (2.1.0.4) is ignored; what follows is the pre-release
        while let Some(r) = rest.strip_prefix('.').filter(|r| r.starts_with(|c: char| c.is_ascii_digit())) {
            rest = r.trim_start_matches(|c: char| c.is_ascii_digit());
        }
        let pre = rest.trim_start_matches(['-', '.', '_']).to_string();
        Some(Version { nums, given, pre })
    }

    pub fn is_pre(&self) -> bool {
        !self.pre.is_empty()
    }
}

impl Ord for Version {
    fn cmp(&self, o: &Self) -> Ordering {
        self.nums.cmp(&o.nums).then_with(|| match (self.pre.is_empty(), o.pre.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => cmp_pre(&self.pre, &o.pre),
        })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}

fn cmp_pre(a: &str, b: &str) -> Ordering {
    let pa: Vec<&str> = a.split('.').collect();
    let pb: Vec<&str> = b.split('.').collect();
    for (x, y) in pa.iter().zip(pb.iter()) {
        let o = match (x.parse::<u64>(), y.parse::<u64>()) {
            (Ok(m), Ok(n)) => m.cmp(&n),
            _ => x.cmp(y),
        };
        if o != Ordering::Equal {
            return o;
        }
    }
    pa.len().cmp(&pb.len())
}

/// What an update from `current` to `latest` is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum Kind {
    Major,
    Minor,
    Patch,
    /// newer, but not by its numbers (a pre-release, a build)
    Other,
    /// up to date, or unknown
    #[default]
    None,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Major => "major",
            Kind::Minor => "minor",
            Kind::Patch => "patch",
            Kind::Other => "other",
            Kind::None => "",
        }
    }
}

/// The kind of the update. Below 1.0 a new minor is breaking (Cargo and npm treat it so): it counts as major.
pub fn kind(current: &str, latest: &str) -> Kind {
    let (Some(c), Some(l)) = (Version::parse(current), Version::parse(latest)) else {
        return if !latest.is_empty() && current != latest && !current.is_empty() { Kind::Other } else { Kind::None };
    };
    if l <= c {
        return Kind::None;
    }
    if l.nums[0] != c.nums[0] {
        Kind::Major
    } else if l.nums[1] != c.nums[1] {
        if c.nums[0] == 0 { Kind::Major } else { Kind::Minor }
    } else if l.nums[2] != c.nums[2] {
        if c.nums[0] == 0 && c.nums[1] == 0 { Kind::Major } else { Kind::Patch }
    } else {
        Kind::Other
    }
}

// ---------- Cargo requirements ----------

#[derive(Clone, Debug, PartialEq)]
enum Op {
    Caret,
    Tilde,
    Exact,
    Gt,
    Ge,
    Lt,
    Le,
    Wild,
}

#[derive(Clone, Debug)]
struct Comparator {
    op: Op,
    v: Version,
}

/// A Cargo version requirement: comparators joined by commas, all of which must match.
#[derive(Clone, Debug)]
pub struct Req {
    comps: Vec<Comparator>,
}

impl Req {
    pub fn parse(s: &str) -> Option<Req> {
        let mut comps = Vec::new();
        for part in s.split(',') {
            let p = part.trim();
            if p.is_empty() || p == "*" {
                continue;
            }
            let (op, rest) = if let Some(r) = p.strip_prefix(">=") {
                (Op::Ge, r)
            } else if let Some(r) = p.strip_prefix("<=") {
                (Op::Le, r)
            } else if let Some(r) = p.strip_prefix('>') {
                (Op::Gt, r)
            } else if let Some(r) = p.strip_prefix('<') {
                (Op::Lt, r)
            } else if let Some(r) = p.strip_prefix('=') {
                (Op::Exact, r)
            } else if let Some(r) = p.strip_prefix('~') {
                (Op::Tilde, r)
            } else if let Some(r) = p.strip_prefix('^') {
                (Op::Caret, r)
            } else {
                (Op::Caret, p)
            };
            let rest = rest.trim();
            let op = if rest.contains('*') || rest.contains(['x', 'X']) { Op::Wild } else { op };
            let clean: String = rest.split('.').take_while(|x| !x.contains(['*', 'x', 'X'])).collect::<Vec<_>>().join(".");
            let v = if clean.is_empty() { Version { nums: [0; 3], given: 0, pre: String::new() } } else { Version::parse(&clean)? };
            comps.push(Comparator { op, v });
        }
        Some(Req { comps })
    }

    pub fn matches(&self, v: &Version) -> bool {
        // a pre-release only matches a comparator that names a pre-release of the same numbers
        if v.is_pre() && !self.comps.iter().any(|c| c.v.is_pre() && c.v.nums == v.nums) {
            return false;
        }
        self.comps.iter().all(|c| c.matches(v))
    }
}

impl Comparator {
    fn matches(&self, v: &Version) -> bool {
        let c = &self.v;
        let [ma, mi, pa] = c.nums;
        match self.op {
            Op::Exact => match c.given {
                0 => true,
                1 => v.nums[0] == ma,
                2 => v.nums[0] == ma && v.nums[1] == mi,
                _ => v == c,
            },
            Op::Gt => v > c,
            Op::Ge => v >= c,
            Op::Lt => v < c,
            Op::Le => v <= c,
            Op::Wild => match c.given {
                0 => true,
                1 => v.nums[0] == ma,
                _ => v.nums[0] == ma && v.nums[1] == mi,
            },
            Op::Tilde => {
                if v < c {
                    return false;
                }
                match c.given {
                    1 => v.nums[0] == ma,
                    _ => v.nums[0] == ma && v.nums[1] == mi,
                }
            }
            Op::Caret => {
                if v < c {
                    return false;
                }
                if ma > 0 || c.given == 1 {
                    v.nums[0] == ma
                } else if mi > 0 || c.given == 2 {
                    v.nums[0] == 0 && v.nums[1] == mi
                } else {
                    v.nums == [0, 0, pa]
                }
            }
        }
    }
}

/// The newest of `versions` that `req` accepts (pre-releases only when the requirement names one).
pub fn newest_matching<'a>(req: &str, versions: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let r = Req::parse(req)?;
    versions.into_iter().filter_map(|s| Version::parse(s).map(|v| (v, s))).filter(|(v, _)| r.matches(v)).max_by(|a, b| a.0.cmp(&b.0)).map(|(_, s)| s.to_string())
}

/// The newest release (no pre-release) of `versions`.
pub fn newest<'a>(versions: impl IntoIterator<Item = &'a str>) -> Option<String> {
    versions.into_iter().filter_map(|s| Version::parse(s).map(|v| (v, s))).filter(|(v, _)| !v.is_pre()).max_by(|a, b| a.0.cmp(&b.0)).map(|(_, s)| s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    #[test]
    fn parse_and_order() {
        assert_eq!(v("1.2.3").nums, [1, 2, 3]);
        assert_eq!(v("v2").nums, [2, 0, 0]);
        assert_eq!(v("1.0.0rc1").pre, "rc1");
        assert_eq!(v("2.0.0-beta.1").pre, "beta.1");
        assert_eq!(v("2024.1").nums, [2024, 1, 0]);
        assert_eq!(v("1.2.3.4").nums, [1, 2, 3]);
        assert!(Version::parse("latest").is_none());
        assert!(v("1.0.0") > v("1.0.0-rc.1"));
        assert!(v("1.0.0-beta.2") < v("1.0.0-beta.10"));
        assert!(v("0.10.0") > v("0.9.9"));
    }

    #[test]
    fn kinds() {
        assert_eq!(kind("1.2.3", "2.0.0"), Kind::Major);
        assert_eq!(kind("1.2.3", "1.3.0"), Kind::Minor);
        assert_eq!(kind("1.2.3", "1.2.4"), Kind::Patch);
        assert_eq!(kind("0.2.3", "0.3.0"), Kind::Major);
        assert_eq!(kind("0.2.3", "0.2.4"), Kind::Patch);
        assert_eq!(kind("0.0.3", "0.0.4"), Kind::Major);
        assert_eq!(kind("1.2.3", "1.2.3"), Kind::None);
        assert_eq!(kind("1.2.3", "1.2.2"), Kind::None);
        assert_eq!(kind("v0.9.0", "v0.10.1"), Kind::Major);
        assert_eq!(kind("abc", "def"), Kind::Other);
    }

    #[test]
    fn cargo_requirements() {
        let all = ["0.9.0", "1.0.0", "1.2.0", "1.9.3", "2.0.0", "2.1.0-alpha.1"];
        assert_eq!(newest_matching("1.0", all).as_deref(), Some("1.9.3"));
        assert_eq!(newest_matching("^1.2", all).as_deref(), Some("1.9.3"));
        assert_eq!(newest_matching("~1.2", all).as_deref(), Some("1.2.0"));
        assert_eq!(newest_matching("=1.0.0", all).as_deref(), Some("1.0.0"));
        assert_eq!(newest_matching(">=1.0, <2", all).as_deref(), Some("1.9.3"));
        assert_eq!(newest_matching("*", all).as_deref(), Some("2.0.0"));
        assert_eq!(newest_matching("1.*", all).as_deref(), Some("1.9.3"));
        assert_eq!(newest_matching("0.9", all).as_deref(), Some("0.9.0"));
        assert_eq!(newest_matching("3", all), None);
        assert_eq!(newest(all).as_deref(), Some("2.0.0"));
        let zero = ["0.1.0", "0.1.5", "0.2.0", "0.0.3", "0.0.4"];
        assert_eq!(newest_matching("0.1", zero).as_deref(), Some("0.1.5"));
        assert_eq!(newest_matching("0.0.3", zero).as_deref(), Some("0.0.3"));
        assert_eq!(newest_matching("2.1.0-alpha.1", all).as_deref(), Some("2.1.0-alpha.1"));
    }
}
