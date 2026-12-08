//! A cookie jar (RFC 6265, the parts a client needs): Set-Cookie parsed and kept per environment, the matching
//! cookies sent back on the next requests.
use serde_json::{json, Value};

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    /// Unix seconds; None: a session cookie
    pub expires: Option<i64>,
    pub secure: bool,
    pub http_only: bool,
    /// no Domain attribute: only this exact host
    pub host_only: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Jar {
    pub cookies: Vec<Cookie>,
}

fn now_s() -> i64 {
    super::vars::now_ms() / 1000
}

const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];

/// Days since 1970-01-01 of a civil date.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// An HTTP date ("Wed, 21 Oct 2015 07:28:00 GMT", also with dashes) as Unix seconds.
pub fn parse_http_date(s: &str) -> Option<i64> {
    let parts: Vec<&str> = s.split(|c: char| c == ' ' || c == '-' || c == ',').filter(|p| !p.is_empty()).collect();
    let (mut day, mut mon, mut year, mut hms) = (None, None, None, None);
    for p in parts {
        let lower = p.to_ascii_lowercase();
        if p.contains(':') {
            let t: Vec<i64> = p.split(':').filter_map(|x| x.parse().ok()).collect();
            if t.len() == 3 {
                hms = Some((t[0], t[1], t[2]));
            }
        } else if let Some(m) = MONTHS.iter().position(|m| lower.starts_with(m)) {
            mon = Some(m as i64 + 1);
        } else if let Ok(n) = p.parse::<i64>() {
            if day.is_none() && n <= 31 && p.len() <= 2 {
                day = Some(n);
            } else {
                year = Some(if n < 70 { n + 2000 } else if n < 100 { n + 1900 } else { n });
            }
        }
    }
    let (h, mi, se) = hms?;
    Some(days_from_civil(year?, mon?, day?) * 86400 + h * 3600 + mi * 60 + se)
}

/// The default path of a cookie: the directory of the request path.
fn default_path(path: &str) -> String {
    let p = path.split('?').next().unwrap_or("/");
    if !p.starts_with('/') {
        return "/".into();
    }
    match p.rfind('/') {
        Some(0) | None => "/".into(),
        Some(i) => p[..i].to_string(),
    }
}

pub fn parse_set_cookie(header: &str, host: &str, path: &str) -> Option<Cookie> {
    let mut parts = header.split(';');
    let (name, value) = parts.next()?.split_once('=')?;
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    let mut c = Cookie { name: name.to_string(), value: value.trim().trim_matches('"').to_string(), domain: host.to_ascii_lowercase(), path: default_path(path), host_only: true, ..Default::default() };
    let mut max_age = None;
    for attr in parts {
        let (k, v) = attr.split_once('=').map(|(k, v)| (k.trim(), v.trim())).unwrap_or((attr.trim(), ""));
        match k.to_ascii_lowercase().as_str() {
            "domain" if !v.is_empty() => {
                let d = v.trim_start_matches('.').to_ascii_lowercase();
                let h = host.to_ascii_lowercase();
                // a server may only set cookies for itself or a parent domain
                if h != d && !h.ends_with(&format!(".{d}")) {
                    return None;
                }
                c.domain = d;
                c.host_only = false;
            }
            "path" if v.starts_with('/') => c.path = v.to_string(),
            "expires" => {
                if c.expires.is_none() {
                    c.expires = parse_http_date(v);
                }
            }
            "max-age" => max_age = v.parse::<i64>().ok(),
            "secure" => c.secure = true,
            "httponly" => c.http_only = true,
            _ => {}
        }
    }
    if let Some(m) = max_age {
        c.expires = Some(now_s() + m);
    }
    Some(c)
}

fn domain_match(c: &Cookie, host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    if c.host_only {
        h == c.domain
    } else {
        h == c.domain || h.ends_with(&format!(".{}", c.domain))
    }
}

fn path_match(c: &Cookie, path: &str) -> bool {
    let p = path.split('?').next().unwrap_or("/");
    p == c.path || (p.starts_with(&c.path) && (c.path.ends_with('/') || p[c.path.len()..].starts_with('/')))
}

impl Jar {
    /// Keeps the cookies of a response (an expired one deletes its namesake).
    pub fn store(&mut self, set_cookie: &str, host: &str, path: &str) {
        let Some(c) = parse_set_cookie(set_cookie, host, path) else { return };
        self.cookies.retain(|o| !(o.name == c.name && o.domain == c.domain && o.path == c.path));
        if c.expires.is_none_or(|e| e > now_s()) {
            self.cookies.push(c);
        }
    }

    /// The Cookie header for a request, None when no cookie applies.
    pub fn header_for(&mut self, host: &str, path: &str, https: bool) -> Option<String> {
        let now = now_s();
        self.cookies.retain(|c| c.expires.is_none_or(|e| e > now));
        let mut list: Vec<&Cookie> = self.cookies.iter().filter(|c| domain_match(c, host) && path_match(c, path) && (!c.secure || https)).collect();
        list.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
        (!list.is_empty()).then(|| list.iter().map(|c| format!("{}={}", c.name, c.value)).collect::<Vec<_>>().join("; "))
    }

    pub fn to_json(&self) -> Value {
        Value::Array(
            self.cookies
                .iter()
                .map(|c| json!({"name": c.name, "value": c.value, "domain": c.domain, "path": c.path, "expires": c.expires, "secure": c.secure, "httpOnly": c.http_only, "hostOnly": c.host_only}))
                .collect(),
        )
    }

    pub fn from_json(v: &Value) -> Jar {
        let cookies = v
            .as_array()
            .into_iter()
            .flatten()
            .map(|x| Cookie {
                name: x["name"].as_str().unwrap_or("").into(),
                value: x["value"].as_str().unwrap_or("").into(),
                domain: x["domain"].as_str().unwrap_or("").into(),
                path: x["path"].as_str().unwrap_or("/").into(),
                expires: x["expires"].as_i64(),
                secure: x["secure"].as_bool().unwrap_or(false),
                http_only: x["httpOnly"].as_bool().unwrap_or(false),
                host_only: x["hostOnly"].as_bool().unwrap_or(true),
            })
            .filter(|c| !c.name.is_empty())
            .collect();
        Jar { cookies }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jar() {
        assert_eq!(parse_http_date("Wed, 21 Oct 2015 07:28:00 GMT"), Some(1445412480));
        assert_eq!(parse_http_date("Thu, 01-Jan-1970 00:00:10 GMT"), Some(10));
        let mut j = Jar::default();
        j.store("sid=abc; Path=/; HttpOnly", "api.example.com", "/login");
        j.store("pref=dark; Domain=example.com; Path=/app", "api.example.com", "/");
        j.store("sec=1; Secure", "api.example.com", "/x/y");
        j.store("evil=1; Domain=other.com", "api.example.com", "/");
        assert_eq!(j.cookies.len(), 3);
        assert_eq!(j.header_for("api.example.com", "/", false).unwrap(), "sid=abc");
        assert_eq!(j.header_for("www.example.com", "/app/page", false).unwrap(), "pref=dark");
        assert_eq!(j.header_for("api.example.com", "/x/z", true).unwrap(), "sec=1; sid=abc");
        assert!(j.header_for("api.example.com", "/x/z", false).unwrap() == "sid=abc");
        j.store("sid=; Max-Age=0", "api.example.com", "/");
        assert_eq!(j.header_for("api.example.com", "/", false), None);
        let back = Jar::from_json(&j.to_json());
        assert_eq!(back, j);
    }
}
