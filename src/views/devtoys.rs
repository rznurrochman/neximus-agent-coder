//! The DevToys menu: developer utilities (converters, encoders, generators, testers), network tools and the time
//! tracking of the agents per project. A searchable list of tools on the left, the tool on the right; the last tool
//! shown is remembered (setting "devtoysTool"). Logic without widgets is in src/devtoys/ (toyscore); the time tracking
//! screen and its 30 s recorder are in src/devtoys/ui_time.rs.
#[allow(unused_imports)]
use crate::os::NxPath;
#[path = "../devtoys/mod.rs"]
pub mod toyscore;

use crate::app;
use crate::rt;
use crate::ui::{self, esc, find};
use raven::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::os::raw::c_int;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use toyscore::{color, convert, cron, dns, encode, gen, net, testers, timefmt};

#[allow(unused_imports)] // called from main.rs (start) and the Workspace cards (minutes)
pub use toyscore::ui_time::{start_tracking, today_minutes};

// ---------- the tools ----------

/// The values of a tool's fields by id.
pub struct Vals(HashMap<String, String>);

impl Vals {
    pub fn s(&self, k: &str) -> String {
        self.0.get(k).cloned().unwrap_or_default()
    }
    pub fn b(&self, k: &str) -> bool {
        self.0.get(k).is_some_and(|v| v == "1")
    }
    pub fn n(&self, k: &str, default: f64) -> f64 {
        self.0.get(k).and_then(|v| v.trim().parse::<f64>().ok()).unwrap_or(default)
    }
}

#[derive(Clone, Copy)]
enum F {
    /// id, label, items ("A|B|C"), selected
    Combo(&'static str, &'static str, &'static str, i32),
    /// id, label, checked
    Check(&'static str, &'static str, bool),
    /// id, label, placeholder, default, width (0: a default width)
    Input(&'static str, &'static str, &'static str, &'static str, i32),
    /// as Input, hidden as typed
    Secret(&'static str, &'static str, &'static str, i32),
}

impl F {
    fn id(&self) -> &'static str {
        match self {
            F::Combo(i, ..) | F::Check(i, ..) | F::Input(i, ..) | F::Secret(i, ..) => i,
        }
    }
}

type LiveFn = fn(&Vals, &str) -> Result<String, String>;
type StreamFn = fn(&Vals, &str, &(dyn Fn(String) + Sync), &AtomicBool) -> Result<(), String>;

#[derive(Clone, Copy)]
enum Run {
    /// computed as the input or a field changes
    Live(LiveFn),
    /// computed when the button is pressed (and when the tool is first shown)
    Button(&'static str, LiveFn),
    /// in a thread, when the button is pressed or Enter typed in a field
    Thread(&'static str, LiveFn),
    /// in a thread, its output given line by line; a Stop button
    Stream(&'static str, StreamFn),
    /// its own screen
    Custom,
}

struct Tool {
    key: &'static str,
    group: &'static str,
    title: &'static str,
    icon: &'static str,
    /// more words the search finds it by
    words: &'static str,
    about: &'static str,
    /// the placeholder of the input editor; None: no input editor
    input: Option<&'static str>,
    fields: &'static [F],
    run: Run,
    /// a button that runs on a file (its path is the input), in a thread
    file: Option<(&'static str, LiveFn)>,
}

const G_CONV: &str = "Converters & formatters";
const G_ENC: &str = "Encoders & decoders";
const G_GEN: &str = "Generators";
const G_TEST: &str = "Testers";
const G_NET: &str = "Network";
const G_TIME: &str = "Time tracking";
const GROUPS: &[&str] = &[G_CONV, G_ENC, G_GEN, G_TEST, G_NET, G_TIME];

const TOOLS: &[Tool] = &[
    // converters & formatters
    Tool { key: "json", group: G_CONV, title: "JSON formatter", icon: "\u{e60b}", words: "json pretty beautify minify validate lint", about: "Format, minify or validate JSON; the keys stay in their order and errors show their line.", input: Some("Paste JSON here"), fields: &[F::Combo("mode", "", "Format (2 spaces)|Format (4 spaces)|Format (tabs)|Minify|Validate", 0)], run: Run::Live(t_json), file: None },
    Tool { key: "convert", group: G_CONV, title: "JSON ↔ YAML ↔ TOML ↔ XML", icon: "\u{f0ec}", words: "yaml toml xml convert config", about: "Converts between the four formats (XML: @name for attributes, #text for text).", input: Some("Paste a document"), fields: &[F::Combo("from", "From", "JSON|YAML|TOML|XML", 0), F::Combo("to", "To", "JSON|YAML|TOML|XML", 1)], run: Run::Live(t_convert), file: None },
    Tool { key: "types", group: G_CONV, title: "JSON → Types", icon: "\u{f121}", words: "typescript interface rust struct go struct serde codegen quicktype", about: "TypeScript interfaces, Rust structs (serde) or Go structs from a JSON sample.", input: Some("Paste a JSON sample"), fields: &[F::Combo("lang", "", "TypeScript|Rust|Go", 0), F::Input("root", "Root", "Root", "Root", 140)], run: Run::Live(t_types), file: None },
    Tool { key: "csv", group: G_CONV, title: "CSV ↔ JSON", icon: "\u{f0ce}", words: "csv tsv table spreadsheet", about: "CSV (the first line names the columns; , ; tab or | found by itself) to an array of objects, and back.", input: Some("Paste CSV or JSON"), fields: &[F::Combo("dir", "", "CSV → JSON|JSON → CSV", 0), F::Check("typed", "Numbers and booleans", true), F::Combo("delim", "Delimiter", ",|;|Tab||", 0)], run: Run::Live(t_csv), file: None },
    Tool { key: "query", group: G_CONV, title: "Query string ↔ JSON", icon: "\u{f0c1}", words: "url query string params parameters", about: "a=1&b[c]=2 to JSON (a full URL works too), and a JSON object to a query string.", input: Some("a=1&b=2&tags[]=x or a JSON object"), fields: &[F::Combo("dir", "", "Query → JSON|JSON → Query", 0)], run: Run::Live(t_query), file: None },
    // encoders & decoders
    Tool { key: "base64", group: G_ENC, title: "Base64", icon: "\u{f1c9}", words: "base64 encode decode data uri image", about: "Text to Base64 and back; a file to a data: URI.", input: Some("Text or Base64"), fields: &[F::Combo("mode", "", "Encode|Decode", 0), F::Check("url", "URL-safe", false)], run: Run::Live(t_base64), file: Some(("\u{f15b} File → data URI…", f_base64)) },
    Tool { key: "url", group: G_ENC, title: "URL encode / decode", icon: "\u{f0c1}", words: "url percent encoding escape", about: "Percent-encoding of the characters outside A-Z a-z 0-9 - _ . ~", input: Some("Text or %-encoded text"), fields: &[F::Combo("mode", "", "Encode|Decode", 0), F::Check("form", "Form (+ for spaces)", false)], run: Run::Live(t_url), file: None },
    Tool { key: "html", group: G_ENC, title: "HTML entities", icon: "\u{f13b}", words: "html entities escape &amp;", about: "& < > \" ' to entities and back (named and numeric entities).", input: Some("Text or HTML"), fields: &[F::Combo("mode", "", "Encode|Decode", 0), F::Check("all", "Non-ASCII too", false)], run: Run::Live(t_html), file: None },
    Tool { key: "jwt", group: G_ENC, title: "JWT decoder", icon: "\u{f084}", words: "jwt token bearer jws hs256 signature", about: "The header and payload of a token, its dates, and an HS256/384/512 signature check with a secret.", input: Some("eyJhbGciOi…"), fields: &[F::Secret("secret", "Secret", "to check the signature", 220), F::Check("b64", "Secret is Base64", false)], run: Run::Live(t_jwt), file: None },
    Tool { key: "gzip", group: G_ENC, title: "GZip", icon: "\u{f1c6}", words: "gzip compress decompress deflate zlib", about: "Compresses text to GZip in Base64, or decompresses Base64 GZip / zlib / deflate.", input: Some("Text, or Base64 GZip"), fields: &[F::Combo("mode", "", "Compress → Base64|Base64 → Decompress", 0)], run: Run::Live(t_gzip), file: None },
    Tool { key: "unicode", group: G_ENC, title: "Unicode escape", icon: "\u{f031}", words: "unicode escape \\u code point utf-8", about: "\\uXXXX escapes (JSON, JavaScript), their reverse, and the code points of a text.", input: Some("Text or \\u escapes"), fields: &[F::Combo("mode", "", "Escape|Unescape|Code points", 0), F::Check("all", "ASCII too", false), F::Check("braces", "\\u{…} form", false)], run: Run::Live(t_unicode), file: None },
    Tool { key: "hex", group: G_ENC, title: "Hex dump", icon: "\u{f0c9}", words: "hex dump xxd bytes binary", about: "Bytes as xxd shows them, and hex back to text; a file too (its first 1 MB).", input: Some("Text, or hex"), fields: &[F::Combo("mode", "", "Text → hex dump|Hex → text", 0), F::Input("width", "Bytes per line", "16", "16", 60)], run: Run::Live(t_hex), file: Some(("\u{f15b} Dump a file…", f_hex)) },
    // generators
    Tool { key: "uuid", group: G_GEN, title: "UUID / ULID / NanoID", icon: "\u{f292}", words: "uuid guid v4 v7 ulid nanoid id", about: "Random ids: UUID v4, time-ordered UUID v7 and ULID, NanoID.", input: None, fields: &[F::Combo("kind", "", "UUID v4|UUID v7|ULID|NanoID", 0), F::Input("count", "Count", "5", "5", 60), F::Check("upper", "Upper case", false), F::Check("hyphens", "Hyphens", true), F::Input("size", "NanoID size", "21", "21", 60), F::Input("inspect", "Read", "a UUID or ULID: its version and time", "", 250)], run: Run::Button("\u{f021} Generate", t_uuid), file: None },
    Tool { key: "password", group: G_GEN, title: "Passwords", icon: "\u{f023}", words: "password generator random secret", about: "Random passwords from the kernel's generator, with at least one character of each chosen set.", input: None, fields: &[F::Input("len", "Length", "20", "20", 60), F::Input("count", "Count", "5", "5", 60), F::Check("lower", "a-z", true), F::Check("upper", "A-Z", true), F::Check("digits", "0-9", true), F::Check("symbols", "!@#", true), F::Check("plain", "No look-alikes (Il1O0)", false)], run: Run::Button("\u{f021} Generate", t_password), file: None },
    Tool { key: "hash", group: G_GEN, title: "Hashes & HMAC", icon: "\u{f292}", words: "hash md5 sha1 sha256 sha512 hmac checksum digest", about: "MD5, SHA-1, SHA-256, SHA-384, SHA-512 of a text or a file; HMAC with a key.", input: Some("Text to hash"), fields: &[F::Secret("key", "HMAC key", "empty: plain hashes", 200), F::Check("upper", "Upper case", false), F::Check("b64", "Base64", false)], run: Run::Live(t_hash), file: Some(("\u{f15b} Hash a file…", f_hash)) },
    Tool { key: "lorem", group: G_GEN, title: "Lorem ipsum", icon: "\u{f036}", words: "lorem ipsum placeholder text dummy", about: "Placeholder text.", input: None, fields: &[F::Combo("unit", "", "Paragraphs|Sentences|Words", 0), F::Input("count", "Count", "3", "3", 60), F::Check("classic", "Start with \"Lorem ipsum\"", true)], run: Run::Button("\u{f021} Generate", t_lorem), file: None },
    Tool { key: "random", group: G_GEN, title: "Random numbers", icon: "\u{f522}", words: "random number dice integer", about: "Uniform random numbers (no modulo bias).", input: None, fields: &[F::Input("min", "Min", "1", "1", 80), F::Input("max", "Max", "100", "100", 80), F::Input("count", "Count", "10", "10", 60), F::Input("dec", "Decimals", "0", "0", 50), F::Check("unique", "Unique", false), F::Check("sorted", "Sorted", false)], run: Run::Button("\u{f021} Generate", t_random), file: None },
    Tool { key: "fake", group: G_GEN, title: "Fake people", icon: "\u{f007}", words: "fake data person address test fixtures mock", about: "People for tests: names, e-mails (example.* domains), phones, addresses, companies.", input: None, fields: &[F::Input("count", "Count", "5", "5", 60), F::Combo("format", "", "JSON|CSV", 0)], run: Run::Button("\u{f021} Generate", t_fake), file: None },
    // testers
    Tool { key: "regex", group: G_TEST, title: "Regex tester", icon: "\u{f002}", words: "regex regular expression match replace groups", about: "Matches underlined in the text, the groups as a table, and the replacement.", input: None, fields: &[], run: Run::Custom, file: None },
    Tool { key: "cron", group: G_TEST, title: "Cron expressions", icon: "\u{f017}", words: "cron crontab schedule next runs", about: "A cron expression in words and its next runs (local time).", input: None, fields: &[F::Input("expr", "", "*/15 9-17 * * 1-5", "*/15 9-17 * * 1-5", 0), F::Input("count", "Runs", "10", "10", 60)], run: Run::Live(t_cron), file: None },
    Tool { key: "time", group: G_TEST, title: "Timestamp ↔ date", icon: "\u{f073}", words: "timestamp unix epoch date iso time zone", about: "A Unix time (s, ms, µs, ns) or a date, in every form and in other time zones. Empty or \"now\": now.", input: None, fields: &[F::Input("value", "", "1714547000, 2024-05-01 14:03, now", "now", 0), F::Combo("unit", "", "Auto|Seconds|Milliseconds|Microseconds|Nanoseconds", 0), F::Input("zones", "Zones", "UTC, Asia/Tokyo", "UTC, America/New_York, Europe/London, Asia/Jakarta, Asia/Tokyo", 0)], run: Run::Live(t_time), file: None },
    Tool { key: "base", group: G_TEST, title: "Number bases", icon: "\u{f292}", words: "binary hex octal decimal base convert radix", about: "A number in binary, octal, decimal, hexadecimal and any base up to 36 (128 bits).", input: None, fields: &[F::Input("value", "", "255, 0xff, 0b1010…", "", 0), F::Combo("from", "Read as", "Auto|2|8|10|16|36", 0), F::Input("custom", "Also base", "36", "36", 50)], run: Run::Live(t_base), file: None },
    Tool { key: "color", group: G_TEST, title: "Colours", icon: "\u{f1fc}", words: "color colour picker hex rgb hsl oklch contrast wcag", about: "HEX / RGB / HSL / OKLCH, and the WCAG contrast with a background.", input: None, fields: &[], run: Run::Custom, file: None },
    Tool { key: "diff", group: G_TEST, title: "Text diff", icon: "\u{f440}", words: "diff compare text changes", about: "The lines that changed between two texts.", input: None, fields: &[], run: Run::Custom, file: None },
    Tool { key: "case", group: G_TEST, title: "Text case", icon: "\u{f031}", words: "case camel snake kebab pascal title upper lower", about: "camelCase, snake_case, kebab-case, Title Case… (line by line).", input: Some("Text or identifiers"), fields: &[F::Combo("case", "", "All cases|camelCase|PascalCase|snake_case|SCREAMING_SNAKE_CASE|kebab-case|COBOL-CASE|Train-Case|dot.case|path/case|Title Case|Sentence case|lower case|UPPER CASE|aLtErNaTiNg|InVERSE", 0)], run: Run::Live(t_case), file: None },
    Tool { key: "inspect", group: G_TEST, title: "String inspector", icon: "\u{f002}", words: "length count characters bytes words lines", about: "Characters, bytes, lines, words, invisible characters, the most used words.", input: Some("Text to inspect"), fields: &[], run: Run::Live(t_inspect), file: None },
    Tool { key: "markdown", group: G_TEST, title: "Markdown preview", icon: "\u{f48a}", words: "markdown md preview readme", about: "Markdown as it renders.", input: None, fields: &[], run: Run::Custom, file: None },
    // network
    Tool { key: "dns", group: G_NET, title: "DNS lookup", icon: "\u{f0ac}", words: "dns dig nslookup resolve mx txt cname ns soa ptr", about: "Asks a DNS server directly (UDP, TCP when truncated). An IP address gives its PTR name.", input: None, fields: &[F::Input("name", "", "example.com or an IP", "", 0), F::Combo("type", "", "A|AAAA|MX|TXT|CNAME|NS|SOA|PTR|SRV|CAA|All common", 0), F::Combo("server", "Server", "System|1.1.1.1 (Cloudflare)|8.8.8.8 (Google)|9.9.9.9 (Quad9)|208.67.222.222 (OpenDNS)|Custom", 0), F::Input("custom", "", "custom server", "", 130)], run: Run::Thread("\u{f002} Look up", t_dns), file: None },
    Tool { key: "ping", group: G_NET, title: "Ping", icon: "\u{f1eb}", words: "ping icmp latency reachable", about: "The system ping, line by line.", input: None, fields: &[F::Input("host", "", "host or IP", "", 0), F::Input("count", "Count (0: until stopped)", "4", "4", 50), F::Input("interval", "Interval s", "1", "1", 50), F::Check("v6", "IPv6", false)], run: Run::Stream("\u{f04b} Ping", s_ping), file: None },
    Tool { key: "trace", group: G_NET, title: "Traceroute", icon: "\u{f126}", words: "traceroute tracepath route hops", about: "The route to a host (traceroute, or tracepath when it is not installed).", input: None, fields: &[F::Input("host", "", "host or IP", "", 0), F::Input("hops", "Max hops", "30", "30", 50), F::Check("numeric", "No names (faster)", true)], run: Run::Stream("\u{f04b} Trace", s_trace), file: None },
    Tool { key: "ports", group: G_NET, title: "TCP port check", icon: "\u{f6ff}", words: "port scan tcp open listen nmap", about: "Which TCP ports of a host accept a connection: a list or ranges (22,80,8000-8100).", input: None, fields: &[F::Input("host", "", "host or IP", "localhost", 0), F::Input("ports", "Ports", "22,80,443,3000-3010", "22,80,443,3000,3306,5432,6379,8000,8080,8443", 220), F::Input("timeout", "Timeout ms", "800", "800", 60), F::Input("threads", "Threads", "64", "64", 50), F::Check("closed", "Show closed", false)], run: Run::Stream("\u{f04b} Check", s_ports), file: None },
    Tool { key: "tls", group: G_NET, title: "SSL / TLS certificate", icon: "\u{f023}", words: "ssl tls certificate https expiry x509 san", about: "The certificate a server shows: subject, issuer, names, validity, days left, fingerprints.", input: None, fields: &[F::Input("host", "", "example.com or example.com:8443", "", 0)], run: Run::Thread("\u{f002} Check", t_tls), file: None },
    Tool { key: "whois", group: G_NET, title: "Whois", icon: "\u{f2bb}", words: "whois domain registrar owner ip network", about: "Asks whois.iana.org, then the servers it refers to.", input: None, fields: &[F::Input("q", "", "example.com or an IP", "", 0)], run: Run::Stream("\u{f002} Whois", s_whois), file: None },
    Tool { key: "myip", group: G_NET, title: "My public IP", icon: "\u{f0ac}", words: "ip address public external wan", about: "One HTTPS request to api.ipify.org, only when you press the button; and the addresses of this machine.", input: None, fields: &[], run: Run::Thread("\u{f0ac} Get my public IP", t_myip), file: None },
    Tool { key: "headers", group: G_NET, title: "HTTP headers", icon: "\u{f0f6}", words: "http headers curl security hsts csp redirect", about: "The answer headers of a URL, its redirects, and the security headers it has or lacks.", input: None, fields: &[F::Input("url", "", "https://example.com", "", 0), F::Combo("method", "", "HEAD|GET", 0), F::Check("follow", "Follow redirects", true)], run: Run::Thread("\u{f1d8} Check", t_headers), file: None },
    // time tracking
    Tool { key: "timelog", group: G_TIME, title: "Time per project", icon: "\u{f017}", words: "time tracking hours report project agent timesheet", about: "What the agents did, per project and per agent, recorded every 30 s.", input: None, fields: &[], run: Run::Custom, file: None },
];

fn tool(key: &str) -> Option<&'static Tool> {
    TOOLS.iter().find(|t| t.key == key)
}

// ---------- what the tools compute ----------

fn t_json(v: &Vals, s: &str) -> Result<String, String> {
    match v.s("mode").as_str() {
        "Format (4 spaces)" => convert::json_format(s, 4),
        "Format (tabs)" => convert::json_format(s, 0),
        "Minify" => convert::json_minify(s),
        "Validate" => convert::json_validate(s),
        _ => convert::json_format(s, 2),
    }
}
fn t_convert(v: &Vals, s: &str) -> Result<String, String> {
    convert::convert(&v.s("from"), &v.s("to"), s)
}
fn t_types(v: &Vals, s: &str) -> Result<String, String> {
    convert::json_to_types(s, &v.s("lang"), &v.s("root"))
}
fn t_csv(v: &Vals, s: &str) -> Result<String, String> {
    if v.s("dir").starts_with("JSON") {
        let d = match v.s("delim").as_str() {
            ";" => ';',
            "Tab" => '\t',
            "|" => '|',
            _ => ',',
        };
        convert::json_to_csv(s, d)
    } else {
        convert::csv_to_json(s, v.b("typed"))
    }
}
fn t_query(v: &Vals, s: &str) -> Result<String, String> {
    if v.s("dir").starts_with("JSON") { convert::json_to_query(s) } else { convert::query_to_json(s) }
}
fn t_base64(v: &Vals, s: &str) -> Result<String, String> {
    if s.is_empty() {
        return Ok(String::new());
    }
    if v.s("mode") == "Decode" { encode::base64_decode(s).map(|b| encode::bytes_text(&b)) } else { Ok(encode::base64_encode(s.as_bytes(), v.b("url"))) }
}
fn f_base64(_: &Vals, path: &str) -> Result<String, String> {
    let meta = crate::os::fs::metadata(path).map_err(|e| e.to_string())?;
    if meta.len() > 20 << 20 {
        return Err("The file is over 20 MB: too big for a data URI.".into());
    }
    let data = crate::os::fs::read(path).map_err(|e| e.to_string())?;
    Ok(encode::data_uri(path, &data))
}
fn t_url(v: &Vals, s: &str) -> Result<String, String> {
    Ok(if v.s("mode") == "Decode" { encode::url_decode(s, v.b("form")) } else { encode::url_encode(s, v.b("form")) })
}
fn t_html(v: &Vals, s: &str) -> Result<String, String> {
    Ok(if v.s("mode") == "Decode" { encode::html_decode(s) } else { encode::html_encode(s, v.b("all")) })
}
fn t_jwt(v: &Vals, s: &str) -> Result<String, String> {
    encode::jwt_report(s, &v.s("secret"), v.b("b64"))
}
fn t_gzip(v: &Vals, s: &str) -> Result<String, String> {
    if s.is_empty() {
        return Ok(String::new());
    }
    if v.s("mode").starts_with("Base64") { encode::gunzip_text(s) } else { encode::gzip_text(s) }
}
fn t_unicode(v: &Vals, s: &str) -> Result<String, String> {
    match v.s("mode").as_str() {
        "Unescape" => encode::unicode_unescape(s),
        "Code points" => Ok(encode::code_points(s)),
        _ => Ok(encode::unicode_escape(s, v.b("all"), v.b("braces"))),
    }
}
fn t_hex(v: &Vals, s: &str) -> Result<String, String> {
    if v.s("mode").starts_with("Hex") { encode::hex_parse(s).map(|b| encode::bytes_text(&b)) } else { Ok(encode::hex_dump(s.as_bytes(), v.n("width", 16.0) as usize)) }
}
fn f_hex(v: &Vals, path: &str) -> Result<String, String> {
    use std::io::Read;
    let mut data = Vec::new();
    let f = crate::os::fs::File::open(path).map_err(|e| e.to_string())?;
    let total = f.metadata().map(|m| m.len()).unwrap_or(0);
    f.take(1 << 20).read_to_end(&mut data).map_err(|e| e.to_string())?;
    let mut out = encode::hex_dump(&data, v.n("width", 16.0) as usize);
    if total > data.len() as u64 {
        out.push_str(&format!("… {} more bytes not shown\n", total - data.len() as u64));
    }
    Ok(out)
}
fn t_uuid(v: &Vals, _: &str) -> Result<String, String> {
    if !v.s("inspect").trim().is_empty() {
        return gen::inspect_id(&v.s("inspect"));
    }
    Ok(gen::ids(&v.s("kind"), v.n("count", 5.0) as usize, v.b("upper"), v.b("hyphens"), v.n("size", 21.0) as usize, ""))
}
fn t_password(v: &Vals, _: &str) -> Result<String, String> {
    let n = (v.n("count", 5.0) as usize).clamp(1, 1000);
    let len = v.n("len", 20.0) as usize;
    let mut out = Vec::new();
    for _ in 0..n {
        out.push(gen::password(len, v.b("lower"), v.b("upper"), v.b("digits"), v.b("symbols"), v.b("plain"))?);
    }
    Ok(out.join("\n"))
}
fn t_hash(v: &Vals, s: &str) -> Result<String, String> {
    gen::hash_report(s, &v.s("key"), v.b("upper"), v.b("b64"))
}
fn f_hash(v: &Vals, path: &str) -> Result<String, String> {
    let size = crate::os::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let mut out = format!("{path}\n{size} bytes\n\n");
    if v.s("key").is_empty() {
        for (n, d) in gen::hash_file(path)? {
            let mut s = if v.b("b64") { encode::base64_encode(&d, false) } else { gen::hex_of(&d) };
            if v.b("upper") && !v.b("b64") {
                s = s.to_uppercase();
            }
            out.push_str(&format!("{n:<13} {s}\n"));
        }
        Ok(out)
    } else {
        if size > 512 << 20 {
            return Err("HMAC of files over 512 MB is not done here.".into());
        }
        let data = crate::os::fs::read(path).map_err(|e| e.to_string())?;
        for n in gen::HASHES {
            let d = gen::hmac(n, v.s("key").as_bytes(), &data)?;
            out.push_str(&format!("HMAC-{n:<8} {}\n", if v.b("b64") { encode::base64_encode(&d, false) } else { gen::hex_of(&d) }));
        }
        Ok(out)
    }
}
fn t_lorem(v: &Vals, _: &str) -> Result<String, String> {
    Ok(gen::lorem(&v.s("unit"), v.n("count", 3.0) as usize, v.b("classic")))
}
fn t_random(v: &Vals, _: &str) -> Result<String, String> {
    gen::random_numbers(v.n("min", 1.0), v.n("max", 100.0), v.n("count", 10.0) as usize, v.n("dec", 0.0) as usize, v.b("unique"), v.b("sorted"))
}
fn t_fake(v: &Vals, _: &str) -> Result<String, String> {
    Ok(gen::fake_people(v.n("count", 5.0) as usize, &v.s("format")))
}
fn t_cron(v: &Vals, _: &str) -> Result<String, String> {
    cron::report(&v.s("expr"), (v.n("count", 10.0) as usize).clamp(1, 100))
}
fn zones(v: &Vals) -> Vec<String> {
    v.s("zones").split([',', ' ']).map(|z| z.trim().to_string()).filter(|z| !z.is_empty()).take(12).collect()
}
fn t_time(v: &Vals, _: &str) -> Result<String, String> {
    timefmt::timestamp_report(&v.s("value"), &v.s("unit"), &zones(v))
}
fn t_base(v: &Vals, _: &str) -> Result<String, String> {
    let from = v.s("from").parse::<u32>().unwrap_or(0);
    testers::base_report(&v.s("value"), from, v.n("custom", 36.0) as u32)
}
fn t_case(v: &Vals, s: &str) -> Result<String, String> {
    let c = v.s("case");
    Ok(if c == "All cases" { testers::all_cases(s) } else { testers::to_case(s, &c) })
}
fn t_inspect(_: &Vals, s: &str) -> Result<String, String> {
    Ok(testers::inspect(s))
}
fn dns_server(v: &Vals) -> String {
    match v.s("server").as_str() {
        "Custom" => v.s("custom"),
        "System" => String::new(),
        other => other.split(' ').next().unwrap_or("").to_string(),
    }
}
fn t_dns(v: &Vals, _: &str) -> Result<String, String> {
    let server = dns_server(v);
    let name = v.s("name");
    if v.s("type") == "All common" && name.trim().parse::<std::net::IpAddr>().is_err() {
        let mut out = String::new();
        for t in ["A", "AAAA", "CNAME", "MX", "TXT", "NS", "SOA", "CAA"] {
            match dns::lookup_report(&server, &name, t) {
                Ok(r) => out.push_str(&r),
                Err(e) => out.push_str(&format!(";; {t}: {e}\n")),
            }
            out.push('\n');
        }
        return Ok(out);
    }
    dns::lookup_report(&server, &name, &v.s("type"))
}
fn s_ping(v: &Vals, _: &str, emit: &(dyn Fn(String) + Sync), cancel: &AtomicBool) -> Result<(), String> {
    let args = net::ping_args(&v.s("host"), v.n("count", 4.0).max(0.0) as u32, v.n("interval", 1.0) as f32, v.b("v6"))?;
    let ping = crate::agents::which("ping").ok_or("ping is not installed (package iputils).")?;
    emit(format!("$ ping {}\n", args.join(" ")));
    let code = net::stream_command(&ping, &args, emit, cancel)?;
    emit(format!("\n(exit code {code})\n"));
    Ok(())
}
fn s_trace(v: &Vals, _: &str, emit: &(dyn Fn(String) + Sync), cancel: &AtomicBool) -> Result<(), String> {
    let (prog, args) = net::trace_command(&v.s("host"), v.b("numeric"), v.n("hops", 30.0) as u32)?;
    emit(format!("$ {} {}\n", prog.rsplit('/').next().unwrap_or(&prog), args.join(" ")));
    net::stream_command(&prog, &args, emit, cancel)?;
    Ok(())
}
fn s_ports(v: &Vals, _: &str, emit: &(dyn Fn(String) + Sync), cancel: &AtomicBool) -> Result<(), String> {
    net::port_scan(&v.s("host"), &v.s("ports"), v.n("timeout", 800.0) as u64, v.n("threads", 64.0) as usize, v.b("closed"), emit, cancel)
}
fn t_tls(v: &Vals, _: &str) -> Result<String, String> {
    net::tls_check(&v.s("host"))
}
fn s_whois(v: &Vals, _: &str, emit: &(dyn Fn(String) + Sync), _cancel: &AtomicBool) -> Result<(), String> {
    net::whois(&v.s("q"), emit)
}
fn t_myip(_: &Vals, _: &str) -> Result<String, String> {
    let ip = net::public_ip()?;
    let mut out = format!("Public IP   {ip}\n");
    if let Ok(o) = crate::os::process::Command::new("ip").args(["-brief", "address"]).output() {
        out.push_str("\nThis machine\n");
        for l in String::from_utf8_lossy(&o.stdout).lines() {
            out.push_str(&format!("  {l}\n"));
        }
    }
    Ok(out)
}
fn t_headers(v: &Vals, _: &str) -> Result<String, String> {
    net::http_headers(&v.s("url"), &v.s("method"), v.b("follow"))
}

// ---------- state ----------

#[derive(Default)]
struct St {
    current: String,
    panels: HashMap<String, Rid>,
    narrow: bool,
    side_shown: bool,
    /// debounce counters per tool
    gens: HashMap<String, u64>,
    /// the tools running in a thread, with their stop flag
    cancel: HashMap<String, Arc<AtomicBool>>,
    /// the output of the streaming tools
    out: HashMap<String, String>,
    flush_pending: HashMap<String, bool>,
    /// the colour tool: its formats ("NAME  value") for the copy buttons
    color_vals: Vec<String>,
    color_from_picker: bool,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
    static ROOT: Cell<Rid> = const { Cell::new(R_INVALID_ID) };
    static BOUND: Cell<bool> = const { Cell::new(false) };
}

fn st<R>(f: impl FnOnce(&mut St) -> R) -> R {
    ST.with(|s| f(&mut s.borrow_mut()))
}

fn root() -> Rid {
    ROOT.with(|r| {
        let id = r.get();
        if id != R_INVALID_ID && unsafe { Rwidget_is_valid(id) } == 0 {
            r.set(R_INVALID_ID);
        }
        r.get()
    })
}

/// A widget of the menu by name (R_INVALID_ID when the menu is not built).
pub(crate) fn w(name: &str) -> Rid {
    let r = root();
    if r == R_INVALID_ID {
        return R_INVALID_ID;
    }
    find(r, name)
}

fn wt(key: &str, id: &str) -> Rid {
    w(&format!("dt.{key}.{id}"))
}

// ---------- small widget helpers ----------

type ComboFn = Box<dyn Fn(i32)>;
unsafe extern "C" fn combo_cb(_c: Rid, index: c_int, d: *mut c_void) {
    (*(d as *const ComboFn))(index)
}
pub(crate) fn on_combo(combo: Rid, f: impl Fn(i32) + 'static) {
    let data = Box::into_raw(Box::new(Box::new(f) as ComboFn)) as *mut c_void;
    unsafe { Rcombo_box_set_changed_callback(combo, Some(combo_cb), data) };
}

pub(crate) fn combo_text(combo: Rid) -> String {
    unsafe {
        let i = Rcombo_box_get_selected(combo);
        if i < 0 {
            return String::new();
        }
        text(Rcombo_box_get_item_text(combo, i))
    }
}

pub(crate) fn set_editor(editor: Rid, value: &str) {
    if editor != R_INVALID_ID {
        unsafe { Rtext_editor_set_text(editor, cstr(value).as_ptr()) };
    }
}

pub(crate) fn checked(cb: Rid) -> bool {
    unsafe { Rcheckbox_is_checked(cb) != 0 }
}

pub(crate) fn set_class(widget: Rid, class: &str, on: bool) {
    if widget == R_INVALID_ID {
        return;
    }
    unsafe {
        if on {
            Rwidget_add_class(widget, cstr(class).as_ptr());
        } else {
            Rwidget_remove_class(widget, cstr(class).as_ptr());
        }
    }
}

/// A status line: plain (dim) or an error (bad).
pub(crate) fn status(label: Rid, value: &str, bad: bool) {
    if label == R_INVALID_ID {
        return;
    }
    ui::set_text(label, value);
    set_class(label, "bad", bad);
    set_class(label, "dim", !bad);
}

pub(crate) fn open_file_dialog(title: &str) -> Option<String> {
    unsafe {
        let mut desc: RFileDialogDesc = std::mem::zeroed();
        let t = cstr(title);
        desc.parent = app::window();
        desc.title = t.as_ptr();
        let p = text(crate::os::dialog::Rfile_dialog_open(&desc));
        (!p.is_empty()).then_some(p)
    }
}

pub(crate) fn save_file_dialog(title: &str, name: &str) -> Option<String> {
    unsafe {
        let mut desc: RFileDialogDesc = std::mem::zeroed();
        let t = cstr(title);
        let n = cstr(name);
        desc.parent = app::window();
        desc.title = t.as_ptr();
        desc.file_name = n.as_ptr();
        let p = text(crate::os::dialog::Rfile_dialog_save(&desc));
        (!p.is_empty()).then_some(p)
    }
}

const MONO: &str = r#"Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12""#;

// ---------- the menu ----------

/// The Border of the Switcher (main.xml may name another widget "view.devtoys" too).
fn real_host(host: Rid) -> Rid {
    let views = find(app::window(), "views");
    if views != R_INVALID_ID {
        let n = unsafe { Rwidget_get_child_count(views) };
        for i in 0..n {
            let c = unsafe { Rwidget_get_child(views, i) };
            if unsafe { text(Rwidget_get_name(c)) } == "view.devtoys" {
                return c;
            }
        }
    }
    host
}

pub fn show(host: Rid) {
    let host = real_host(host);
    if host == R_INVALID_ID {
        return;
    }
    let built = root() != R_INVALID_ID && unsafe { Rwidget_get_parent(root()) } == host;
    if built {
        if st(|s| s.current.clone()) == "timelog" {
            toyscore::ui_time::refresh();
        }
        return;
    }
    let file = crate::ui_dir().join("devtoys.xml");
    let r = unsafe { Rwidget_create_from_xml_file(cstr(&file.to_string_lossy()).as_ptr()) };
    if r == R_INVALID_ID {
        return;
    }
    unsafe {
        Rwidget_add_child(host, r);
        Rwidget_set_destroy_callback(r, Some(root_destroyed), std::ptr::null_mut());
    }
    ROOT.with(|x| x.set(r));
    st(|s| {
        s.panels.clear();
        s.current.clear();
    });
    build();
}

unsafe extern "C" fn root_destroyed(wd: Rid, _data: *mut c_void) {
    ROOT.with(|r| {
        if r.get() == wd {
            r.set(R_INVALID_ID);
        }
    });
}

/// The "+ …" button of the top bar: DevToys has none.
pub fn action() {}

fn visible_now() -> bool {
    app::with(|a| a.view == "devtoys")
}

fn build() {
    bind_once();
    let q = w("devtoys.q");
    ui::on_text_changed(q, |_| render_list());
    ui::on_text_committed(q, |t| {
        let t = t.to_lowercase();
        if let Some(first) = TOOLS.iter().find(|x| matches(x, &t)) {
            select(first.key);
        }
    });
    render_list();
    crate::views::responsive::fit_label(w("devtoys.about"), 70.0);
    let last = app::with(|a| a.setting_str("devtoysTool", "json"));
    select(if tool(&last).is_some() { &last } else { "json" });
    // the list goes behind a button on a narrow window
    rt::every(1.0, || {
        if root() == R_INVALID_ID {
            return false;
        }
        if !visible_now() {
            return true;
        }
        let (mut x, mut y, mut wd, mut h) = (0.0, 0.0, 0.0, 0.0);
        unsafe { Rwidget_get_rect(root(), &mut x, &mut y, &mut wd, &mut h) };
        let narrow = wd > 0.0 && wd < 700.0;
        if narrow != st(|s| s.narrow) {
            st(|s| {
                s.narrow = narrow;
                s.side_shown = false;
            });
            apply_narrow();
        }
        true
    });
}

fn apply_narrow() {
    let (narrow, side) = st(|s| (s.narrow, s.side_shown));
    ui::visible(w("devtoys.narrowbar"), narrow);
    ui::visible(w("devtoys.side"), !narrow || side);
    ui::visible(w("devtoys.main"), !narrow || !side);
    ui::set_text(w("devtoys.menu"), if narrow && side { "\u{f00d} Close" } else { "\u{f0c9} Tools" });
}

fn matches(t: &Tool, q: &str) -> bool {
    q.is_empty() || q.split_whitespace().all(|word| t.title.to_lowercase().contains(word) || t.words.contains(word) || t.group.to_lowercase().contains(word) || t.key.contains(word))
}

fn render_list() {
    let list = w("devtoys.list");
    if list == R_INVALID_ID {
        return;
    }
    let q = ui::input_text(w("devtoys.q")).to_lowercase();
    let current = st(|s| s.current.clone());
    let mut xml = String::from(r#"<VBox Spacing="2">"#);
    let mut any = false;
    for g in GROUPS {
        let tools: Vec<&Tool> = TOOLS.iter().filter(|t| t.group == *g && matches(t, &q)).collect();
        if tools.is_empty() {
            continue;
        }
        any = true;
        xml.push_str(&format!(r#"<Label Class="muted" Text="{}" TextSize="11" Slot.Padding="6,10,0,2"/>"#, esc(&g.to_uppercase())));
        for t in tools {
            let style = if t.key == current { "Primary" } else { "Flat" };
            xml.push_str(&format!(r#"<Button Text="{}  {}" Style="{style}" TextAlign="Left" Tint="false" Tooltip="{}" OnClicked="devtoys.select:{}"/>"#, t.icon, esc(t.title), esc(t.about), t.key));
        }
    }
    if !any {
        xml.push_str(r#"<Label Class="muted" Text="No tool matches." Slot.Padding="6,10,6,10"/>"#);
    }
    xml.push_str("</VBox>");
    ui::clear(list);
    ui::add_xml(list, &xml);
}

fn select(key: &str) {
    let Some(t) = tool(key) else { return };
    let pane = w("devtoys.pane");
    if pane == R_INVALID_ID {
        return;
    }
    let prev = st(|s| std::mem::replace(&mut s.current, key.to_string()));
    let existing = st(|s| s.panels.get(key).copied()).filter(|p| unsafe { Rwidget_is_valid(*p) } != 0);
    let panel = match existing {
        Some(p) => p,
        None => {
            let xml = match t.run {
                Run::Custom => custom_xml(t),
                _ => tool_xml(t),
            };
            let p = ui::add_xml(pane, &xml);
            st(|s| s.panels.insert(key.to_string(), p));
            match t.run {
                Run::Custom => custom_bind(t),
                _ => bind_tool(t),
            }
            p
        }
    };
    for (k, p) in st(|s| s.panels.clone()) {
        ui::visible(p, k == key);
    }
    ui::visible(panel, true);
    ui::set_text(w("devtoys.title"), &format!("{}  {}", t.icon, t.title));
    ui::set_text(w("devtoys.about"), t.about);
    ui::set_text(w("devtoys.crumb"), t.title);
    if prev != key {
        render_list();
        app::with(|a| a.store.set_setting("devtoysTool", &serde_json::Value::String(key.to_string())));
    }
    if st(|s| s.narrow) {
        st(|s| s.side_shown = false);
        apply_narrow();
    }
    if key == "timelog" {
        toyscore::ui_time::refresh();
    }
}

// ---------- the generic tool screen ----------

fn field_xml(key: &str, f: &F) -> String {
    let name = format!("dt.{key}.{}", f.id());
    let label = |l: &str| if l.is_empty() { String::new() } else { format!(r#"<Label Text="{}" Class="dim" Slot.VAlign="Center"/>"#, esc(l)) };
    match f {
        F::Combo(_, l, items, sel) => format!(r#"<HBox Spacing="6">{}<ComboBox Name="{name}" Items="{}" Selected="{sel}"/></HBox>"#, label(l), esc(items)),
        F::Check(_, l, on) => format!(r#"<Checkbox Name="{name}" Text="{}" Checked="{on}" Slot.VAlign="Center"/>"#, esc(l)),
        F::Input(_, l, ph, def, width) => {
            let wd = if *width > 0 { *width } else { 260 };
            format!(r#"<HBox Spacing="6">{}<TextInput Name="{name}" Placeholder="{}" Text="{}" Width="{wd}"/></HBox>"#, label(l), esc(ph), esc(def))
        }
        F::Secret(_, l, ph, width) => format!(r#"<HBox Spacing="6">{}<TextInput Name="{name}" Placeholder="{}" Password="true" Width="{width}"/></HBox>"#, label(l), esc(ph)),
    }
}

fn tool_xml(t: &Tool) -> String {
    let k = t.key;
    let mut bar = String::new();
    for f in t.fields {
        bar.push_str(&field_xml(k, f));
    }
    match t.run {
        Run::Button(label, _) | Run::Thread(label, _) => bar.push_str(&format!(r#"<Button Name="dt.{k}.run" Text="{}" Style="Primary" OnClicked="devtoys.run:{k}"/>"#, esc(label))),
        Run::Stream(label, _) => {
            bar.push_str(&format!(r#"<Button Name="dt.{k}.run" Text="{}" Style="Primary" OnClicked="devtoys.run:{k}"/>"#, esc(label)));
            bar.push_str(&format!(r#"<Button Name="dt.{k}.stop" Text="&#xf04d; Stop" Class="danger" Visibility="Collapsed" OnClicked="devtoys.stop:{k}"/>"#));
        }
        _ => {}
    }
    if let Some((label, _)) = t.file {
        bar.push_str(&format!(r#"<Button Text="{}" OnClicked="devtoys.file:{k}"/>"#, esc(label)));
    }
    let mut tools = String::new();
    if t.input.is_some() {
        tools.push_str(&format!(r#"<Button Text="&#xf0ea;" Style="Flat" Tooltip="Paste into the input" OnClicked="devtoys.paste:{k}"/>"#));
        if matches!(t.run, Run::Live(_)) {
            tools.push_str(&format!(r#"<Button Text="&#xf0dc;" Style="Flat" Tooltip="Use the result as the input" OnClicked="devtoys.useout:{k}"/>"#));
        }
        tools.push_str(&format!(r#"<Button Text="&#xf1f8;" Style="Flat" Tooltip="Clear" OnClicked="devtoys.clear:{k}"/>"#));
    }
    tools.push_str(&format!(r#"<Button Text="&#xf0c5;" Style="Flat" Tooltip="Copy the result" OnClicked="devtoys.copy:{k}"/>"#));
    tools.push_str(&format!(r#"<Button Text="&#xf0c7;" Style="Flat" Tooltip="Save the result to a file" OnClicked="devtoys.save:{k}"/>"#));
    let out = format!(r#"<TextEditor Name="dt.{k}.out" ReadOnly="true" LineNumbers="false" Wrap="true" {MONO} Slot.Fill="1"/>"#);
    let body = match t.input {
        Some(ph) => format!(
            r#"<Splitter Orientation="Vertical" MinPaneSize="70" Slot.Fill="1">
    <TextEditor Name="dt.{k}.in" Slot.Fill="0.45" LineNumbers="true" Wrap="true" TabSize="2" TabSpaces="true" AutoPairs="false" Completion="false" {MONO} Placeholder="{}"/>
    <VBox Slot.Fill="0.55" Spacing="0">{out}</VBox>
</Splitter>"#,
            esc(ph)
        ),
        None => out,
    };
    format!(
        r#"<VBox Name="dt.{k}" Spacing="8" Slot.Fill="1" Visibility="Collapsed">
    <WrapBox Spacing="8">{bar}<Spacer Width="4"/>{tools}</WrapBox>
    <Label Name="dt.{k}.status" Class="dim" Text="" Wrap="true"/>
    {body}
</VBox>"#
    )
}

fn read_vals(t: &Tool) -> Vals {
    let mut m = HashMap::new();
    for f in t.fields {
        let wd = wt(t.key, f.id());
        let v = match f {
            F::Combo(..) => combo_text(wd),
            F::Check(..) => (if checked(wd) { "1" } else { "0" }).to_string(),
            F::Input(..) | F::Secret(..) => ui::input_text(wd),
        };
        m.insert(f.id().to_string(), v);
    }
    Vals(m)
}

fn input_of(t: &Tool) -> String {
    if t.input.is_some() { ui::editor_text(wt(t.key, "in")) } else { String::new() }
}

fn bind_tool(t: &'static Tool) {
    let key = t.key;
    let live = matches!(t.run, Run::Live(_));
    for f in t.fields {
        let wd = wt(key, f.id());
        match f {
            F::Combo(..) => on_combo(wd, move |_| if live { schedule(key) } else { field_changed(key) }),
            F::Check(..) => ui::on_check(wd, move |_| if live { schedule(key) } else { field_changed(key) }),
            F::Input(..) | F::Secret(..) => {
                if live {
                    ui::on_text_changed(wd, move |_| schedule(key));
                } else {
                    ui::on_text_committed(wd, move |_| run(key));
                }
            }
        }
    }
    if t.input.is_some() && live {
        ui::on_editor_changed(wt(key, "in"), move || schedule(key));
    }
    match t.run {
        Run::Live(_) => compute(key),
        Run::Button(..) => run(key),
        _ => {}
    }
}

/// A field of a button tool changed: generators make new values at once; network tools wait for the button.
fn field_changed(key: &str) {
    if let Some(t) = tool(key) {
        if matches!(t.run, Run::Button(..)) {
            run(key);
        }
    }
}

fn schedule(key: &'static str) {
    let g = st(|s| {
        let g = s.gens.entry(key.to_string()).or_default();
        *g += 1;
        *g
    });
    rt::later(0.12, move || {
        if st(|s| s.gens.get(key).copied()) == Some(g) {
            compute(key);
        }
    });
}

/// "Line 3, column 7: ..." at the start of an error: (line, column) from 1.
fn error_pos(msg: &str) -> Option<(i32, i32)> {
    let rest = msg.strip_prefix("Line ")?;
    let (l, rest) = rest.split_once(", column ")?;
    let c = rest.split(':').next()?;
    Some((l.trim().parse().ok()?, c.trim().parse().ok()?))
}

fn show_result(key: &str, r: Result<String, String>) {
    let out = wt(key, "out");
    let input = wt(key, "in");
    if input != R_INVALID_ID {
        unsafe { Rtext_editor_clear_markers(input) };
    }
    match r {
        Ok(text) => {
            set_editor(out, &text);
            let lines = if text.is_empty() { 0 } else { text.lines().count() };
            let msg = if text.is_empty() { String::new() } else { format!("{} characters · {} line{}", text.chars().count(), lines, if lines == 1 { "" } else { "s" }) };
            status(wt(key, "status"), &msg, false);
        }
        Err(e) => {
            set_editor(out, "");
            status(wt(key, "status"), &e, true);
            if let Some((l, c)) = error_pos(&e) {
                if input != R_INVALID_ID {
                    unsafe {
                        Rtext_editor_add_marker(input, l - 1, (c - 1).max(0), -1, R_MARKER_ERROR, cstr(&e).as_ptr());
                    }
                }
            }
        }
    }
}

fn compute(key: &str) {
    let Some(t) = tool(key) else { return };
    let Run::Live(f) = t.run else { return };
    if wt(key, "out") == R_INVALID_ID {
        return;
    }
    let r = f(&read_vals(t), &input_of(t));
    show_result(key, r);
}

thread_local! {
    /// the Run buttons spinning while their tool works
    static SPIN: RefCell<HashMap<String, crate::views::motion::Busy>> = RefCell::new(HashMap::new());
}

fn busy(key: &str, on: bool) {
    busy_ok(key, on, true)
}

/// The Run button of a tool: a spinner while it works, then a tick (ok) or a cross.
fn busy_ok(key: &str, on: bool, ok: bool) {
    let run_btn = wt(key, "run");
    if on {
        if run_btn != R_INVALID_ID && !SPIN.with(|m| m.borrow().contains_key(key)) {
            let b = crate::views::motion::busy(run_btn, "Working…");
            SPIN.with(|m| m.borrow_mut().insert(key.to_string(), b));
        }
    } else if let Some(b) = SPIN.with(|m| m.borrow_mut().remove(key)) {
        b.done(ok);
    } else if run_btn != R_INVALID_ID {
        unsafe { Rwidget_set_enabled(run_btn, 1) };
    }
    ui::visible(wt(key, "stop"), on);
}

/// A tool that reads a file (hashes of a file…): it reads `path`.
fn run_file(t: &'static Tool, path: String) {
    let Some((_, f)) = t.file else { return };
    let vals = read_vals(t);
    let key: &'static str = t.key;
    status(wt(key, "status"), &format!("Reading {path}…"), false);
    std::thread::spawn(move || {
        let r = f(&vals, &path);
        rt::post(move || {
            if root() != R_INVALID_ID {
                show_result(key, r);
            }
        });
    });
}

/// A file dropped on DevToys.
fn drop_file(path: String) {
    let lower = path.to_lowercase();
    let ext = std::path::Path::new(&lower).extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
    let current = st(|s| s.current.clone());
    // (a YAML, TOML, XML, CSV or Markdown file on a JSON tool goes to the tool for its kind)
    let kind_tool = match ext.as_str() {
        "yaml" | "yml" | "toml" | "xml" => Some("convert"),
        "csv" | "tsv" => Some("csv"),
        "md" | "markdown" => Some("markdown"),
        _ => None,
    };
    let current = match kind_tool {
        Some(_) if matches!(current.as_str(), "json" | "types") => String::new(),
        _ => current,
    };
    let t = tool(&current).filter(|t| t.file.is_some() || t.input.is_some());
    // the tool shown takes it; else the one for its kind
    let t = match t {
        Some(t) => t,
        None => {
            let key = match ext.as_str() {
                "yaml" | "yml" | "toml" | "xml" => "convert",
                "csv" | "tsv" => "csv",
                "md" | "markdown" => "markdown",
                _ => "json",
            };
            select(key);
            match tool(key) {
                Some(t) => t,
                None => return,
            }
        }
    };
    if t.file.is_some() && t.input.is_none() {
        return run_file(t, path);
    }
    match crate::views::tools::tools_core::lively::read_text(&path) {
        Ok(text) => {
            // the converter reads it as what it is (and gives JSON, or YAML for a JSON file)
            if t.key == "convert" {
                let from = match ext.as_str() {
                    "yaml" | "yml" => 1,
                    "toml" => 2,
                    "xml" => 3,
                    _ => 0,
                };
                unsafe {
                    Rcombo_box_set_selected(wt("convert", "from"), from);
                    Rcombo_box_set_selected(wt("convert", "to"), if from == 0 { 1 } else { 0 });
                }
            }
            set_editor(wt(t.key, "in"), &text);
            if matches!(t.run, Run::Live(_)) {
                schedule(t.key);
            }
            crate::views::motion::toast_ok(&format!("{} loaded", std::path::Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
        }
        Err(e) => crate::views::toast_error(&e),
    }
}

fn run(key: &str) {
    let Some(t) = tool(key) else { return };
    let vals = read_vals(t);
    let input = input_of(t);
    let k: &'static str = t.key;
    match t.run {
        Run::Live(_) => compute(key),
        Run::Button(_, f) => show_result(key, f(&vals, &input)),
        Run::Thread(_, f) => {
            if st(|s| s.cancel.contains_key(key)) {
                return;
            }
            st(|s| s.cancel.insert(key.to_string(), Arc::new(AtomicBool::new(false))));
            busy(key, true);
            status(wt(key, "status"), "Working…", false);
            std::thread::spawn(move || {
                let r = f(&vals, &input);
                rt::post(move || {
                    st(|s| s.cancel.remove(k));
                    if root() == R_INVALID_ID {
                        return;
                    }
                    busy_ok(k, false, r.is_ok());
                    show_result(k, r);
                });
            });
        }
        Run::Stream(_, f) => {
            if st(|s| s.cancel.contains_key(key)) {
                return;
            }
            let cancel = Arc::new(AtomicBool::new(false));
            st(|s| {
                s.cancel.insert(key.to_string(), cancel.clone());
                s.out.insert(key.to_string(), String::new());
            });
            set_editor(wt(key, "out"), "");
            busy(key, true);
            status(wt(key, "status"), "Running…", false);
            std::thread::spawn(move || {
                let emit = move |line: String| rt::post(move || append(k, &line));
                let r = f(&vals, &input, &emit, &cancel);
                let stopped = cancel.load(Ordering::Relaxed);
                rt::post(move || {
                    st(|s| s.cancel.remove(k));
                    if root() == R_INVALID_ID {
                        return;
                    }
                    flush(k);
                    busy_ok(k, false, r.is_ok());
                    match r {
                        Ok(()) => status(wt(k, "status"), if stopped { "Stopped" } else { "Done" }, false),
                        Err(e) => status(wt(k, "status"), &e, true),
                    }
                });
            });
        }
        Run::Custom => {}
    }
}

const STREAM_MAX: usize = 2 << 20;

fn append(key: &'static str, line: &str) {
    let pending = st(|s| {
        let o = s.out.entry(key.to_string()).or_default();
        o.push_str(line);
        if o.len() > STREAM_MAX {
            let cut = o.len() - STREAM_MAX / 2;
            let cut = (cut..o.len()).find(|&i| o.is_char_boundary(i)).unwrap_or(o.len());
            o.drain(..cut);
        }
        std::mem::replace(s.flush_pending.entry(key.to_string()).or_default(), true)
    });
    if !pending {
        rt::later(0.1, move || flush(key));
    }
}

fn flush(key: &str) {
    let text = st(|s| {
        s.flush_pending.insert(key.to_string(), false);
        s.out.get(key).cloned().unwrap_or_default()
    });
    if root() == R_INVALID_ID {
        return;
    }
    let out = wt(key, "out");
    set_editor(out, &text);
    unsafe { Rtext_editor_scroll_to_line(out, text.lines().count() as i32) };
}

fn output_text(key: &str) -> String {
    match key {
        "regex" => ui::editor_text(w("dt.regex.replaced")),
        "diff" => ui::editor_text(w("dt.diff.out")),
        "color" => color::report(&ui::input_text(w("dt.color.fg")), &ui::input_text(w("dt.color.bg"))).unwrap_or_default(),
        _ => ui::editor_text(wt(key, "out")),
    }
}

fn bind_once() {
    if BOUND.with(|b| b.replace(true)) {
        return;
    }
    rt::on_arg("devtoys.select", |k, _| select(k));
    rt::on("devtoys.list.toggle", || {
        st(|s| s.side_shown = !s.side_shown);
        apply_narrow();
    });
    rt::on_arg("devtoys.run", |k, _| run(k));
    rt::on_arg("devtoys.stop", |k, _| {
        if let Some(c) = st(|s| s.cancel.get(k).cloned()) {
            c.store(true, Ordering::Relaxed);
            status(wt(k, "status"), "Stopping…", false);
        }
    });
    rt::on_arg("devtoys.copy", |k, _| {
        let t = output_text(k);
        if t.is_empty() {
            crate::views::toast("Nothing to copy");
        } else {
            ui::clipboard_set(&t);
            crate::views::toast("Copied");
        }
    });
    rt::on_arg("devtoys.save", |k, _| {
        let t = output_text(k);
        if t.is_empty() {
            crate::views::toast("Nothing to save");
            return;
        }
        if let Some(p) = save_file_dialog("Save the result", &format!("{k}.txt")) {
            match crate::os::fs::write(&p, t) {
                Ok(()) => crate::views::toast(&format!("Saved {p}")),
                Err(e) => crate::views::toast_error(&format!("{p}: {e}")),
            }
        }
    });
    rt::on_arg("devtoys.paste", |k, _| {
        let c = ui::clipboard_get();
        set_editor(wt(k, "in"), &c);
        if let Some(t) = tool(k) {
            schedule(t.key);
        }
    });
    rt::on_arg("devtoys.clear", |k, _| {
        set_editor(wt(k, "in"), "");
        if let Some(t) = tool(k) {
            schedule(t.key);
        }
    });
    rt::on_arg("devtoys.useout", |k, _| {
        let o = ui::editor_text(wt(k, "out"));
        set_editor(wt(k, "in"), &o);
        if let Some(t) = tool(k) {
            schedule(t.key);
        }
    });
    rt::on_arg("devtoys.file", |k, _| {
        let Some(t) = tool(k) else { return };
        let Some(path) = open_file_dialog("Choose a file") else { return };
        run_file(t, path);
    });
    // a file dropped on the tools: into the tool shown (its input, or its file), else into the tool for its kind
    crate::views::tools::tools_core::lively::file_target(w("devtoys.main"), |p| std::path::Path::new(p).nx_is_file(), |paths, _, _| {
        if let Some(p) = paths.into_iter().next() {
            drop_file(p);
        }
    });
    rt::on_arg("devtoys.color.copy", |i, _| {
        let v = st(|s| i.parse::<usize>().ok().and_then(|i| s.color_vals.get(i).cloned()));
        if let Some(v) = v {
            let v = v.split_once("  ").map(|x| x.1.trim().to_string()).unwrap_or(v);
            ui::clipboard_set(&v);
            crate::views::toast(&format!("Copied {v}"));
        }
    });
    rt::on("devtoys.diff.swap", || {
        let (a, b) = (ui::editor_text(w("dt.diff.a")), ui::editor_text(w("dt.diff.b")));
        set_editor(w("dt.diff.a"), &b);
        set_editor(w("dt.diff.b"), &a);
        diff_update();
    });
    rt::on("devtoys.color.swap", || {
        let (a, b) = (ui::input_text(w("dt.color.fg")), ui::input_text(w("dt.color.bg")));
        ui::set_input_text(w("dt.color.fg"), &b);
        ui::set_input_text(w("dt.color.bg"), &a);
        color_from_text();
    });
    toyscore::ui_time::bind();
}

// ---------- the tools with their own screen ----------

fn custom_xml(t: &Tool) -> String {
    let body = match t.key {
        "regex" => format!(
            r#"<VBox Spacing="8" Slot.Fill="1">
    <HBox Spacing="6"><Label Text="/" Class="dim" Slot.VAlign="Center"/><TextInput Name="dt.regex.pattern" Placeholder="Pattern, e.g. (?P&lt;user&gt;\w+)@(\w+)\.com" Text="(\w+)@(\w+)\.com" Slot.Fill="1"/><Label Text="/" Class="dim" Slot.VAlign="Center"/></HBox>
    <WrapBox Spacing="10">
        <Checkbox Name="dt.regex.g" Text="All matches (g)" Checked="true"/>
        <Checkbox Name="dt.regex.i" Text="Ignore case (i)"/>
        <Checkbox Name="dt.regex.m" Text="Multi-line ^$ (m)"/>
        <Checkbox Name="dt.regex.s" Text="Dot matches new line (s)"/>
        <Checkbox Name="dt.regex.x" Text="Verbose (x)"/>
        <Checkbox Name="dt.regex.U" Text="Lazy (U)"/>
    </WrapBox>
    <HBox Spacing="6"><Label Text="Replace with" Class="dim" Slot.VAlign="Center"/><TextInput Name="dt.regex.with" Placeholder="$1, ${{name}}, $0" Text="$2: $1" Slot.Fill="1"/></HBox>
    <Label Name="dt.regex.status" Class="dim" Text="" Wrap="true"/>
    <Splitter Orientation="Vertical" MinPaneSize="70" Slot.Fill="1">
        <TextEditor Name="dt.regex.text" Slot.Fill="0.45" LineNumbers="true" Wrap="true" AutoPairs="false" Completion="false" {MONO} Placeholder="The text to search">ana@example.com, bo@test.com
nobody here, cy@mail.com</TextEditor>
        <TabView Slot.Fill="0.55">
            <ScrollBox Slot.Title="Matches"><VBox Name="dt.regex.table" Spacing="2" Slot.Padding="0,6,6,6"/></ScrollBox>
            <TextEditor Slot.Title="Replace preview" Name="dt.regex.replaced" ReadOnly="true" Wrap="true" LineNumbers="false" {MONO}/>
        </TabView>
    </Splitter>
</VBox>"#
        ),
        "color" => r##"<ScrollBox Slot.Fill="1">
<WrapBox Spacing="16" Slot.Padding="0,0,6,6">
    <ColorPicker Name="dt.color.picker" Color="#3B82F6" Alpha="true" Width="270"/>
    <VBox Spacing="10" Width="330">
        <HBox Spacing="6"><Label Text="Colour" Class="dim" Width="90" Slot.VAlign="Center"/><TextInput Name="dt.color.fg" Text="#3b82f6" Placeholder="#hex, rgb(), hsl(), oklch()" Slot.Fill="1"/></HBox>
        <HBox Spacing="6"><Label Text="Background" Class="dim" Width="90" Slot.VAlign="Center"/><TextInput Name="dt.color.bg" Text="#ffffff" Placeholder="for the contrast" Slot.Fill="1"/><Button Text="&#xf0ec;" Style="Flat" Tooltip="Swap the colours" OnClicked="devtoys.color.swap"/></HBox>
        <Label Name="dt.color.status" Class="dim" Text="" Wrap="true"/>
        <Border Name="dt.color.preview" Padding="14" CornerRadius="10" BorderWidth="1" BorderColor="#88888855" Background="#ffffff">
            <VBox Spacing="4">
                <Label Name="dt.color.sample1" Text="The quick brown fox" TextSize="22" Color="#3b82f6"/>
                <Label Name="dt.color.sample2" Text="Normal text at 13 px, as most of the interface." Color="#3b82f6" Wrap="true"/>
            </VBox>
        </Border>
        <VBox Name="dt.color.formats" Spacing="2"/>
        <Label Text="WCAG 2.1" TextSize="15"/>
        <VBox Name="dt.color.wcag" Spacing="2"/>
    </VBox>
</WrapBox>
</ScrollBox>"##
            .to_string(),
        "diff" => format!(
            r#"<VBox Spacing="8" Slot.Fill="1">
    <WrapBox Spacing="10">
        <Checkbox Name="dt.diff.ws" Text="Ignore whitespace"/>
        <Checkbox Name="dt.diff.case" Text="Ignore case"/>
        <Button Text="&#xf0ec; Swap" Style="Flat" OnClicked="devtoys.diff.swap"/>
        <Button Text="&#xf0c5; Copy diff" Style="Flat" OnClicked="devtoys.copy:diff"/>
        <Label Name="dt.diff.status" Class="dim" Text="" Slot.VAlign="Center"/>
    </WrapBox>
    <Splitter Orientation="Vertical" MinPaneSize="70" Slot.Fill="1">
        <Splitter Orientation="Horizontal" MinPaneSize="120" Slot.Fill="0.5">
            <TextEditor Name="dt.diff.a" Slot.Fill="0.5" LineNumbers="true" AutoPairs="false" Completion="false" {MONO} Placeholder="Before"/>
            <TextEditor Name="dt.diff.b" Slot.Fill="0.5" LineNumbers="true" AutoPairs="false" Completion="false" {MONO} Placeholder="After"/>
        </Splitter>
        <TextEditor Name="dt.diff.out" Slot.Fill="0.5" ReadOnly="true" LineNumbers="false" {MONO}/>
    </Splitter>
</VBox>"#
        ),
        "markdown" => format!(
            r#"<Splitter Orientation="Horizontal" MinPaneSize="140" Slot.Fill="1">
    <TextEditor Name="dt.markdown.in" Slot.Fill="0.5" Markdown="true" Wrap="true" LineNumbers="false" AutoPairs="false" Completion="false" {MONO} Placeholder="Markdown"># Title

Some **bold**, *italic* and `code`.

- a list
- [x] a done task

| a | b |
|---|---|
| 1 | 2 |
</TextEditor>
    <ScrollBox Slot.Fill="0.5"><Label Name="dt.markdown.out" Markdown="true" Wrap="true" Selectable="true" Text="" Slot.Padding="8,4,8,8"/></ScrollBox>
</Splitter>"#
        ),
        "timelog" => toyscore::ui_time::xml(),
        _ => String::new(),
    };
    format!(r#"<VBox Name="dt.{}" Spacing="8" Slot.Fill="1" Visibility="Collapsed">{body}</VBox>"#, t.key)
}

fn custom_bind(t: &Tool) {
    match t.key {
        "regex" => {
            ui::on_text_changed(w("dt.regex.pattern"), |_| regex_schedule());
            ui::on_text_changed(w("dt.regex.with"), |_| regex_schedule());
            for f in ["g", "i", "m", "s", "x", "U"] {
                ui::on_check(w(&format!("dt.regex.{f}")), |_| regex_schedule());
            }
            ui::on_editor_changed(w("dt.regex.text"), regex_schedule);
            regex_update();
        }
        "color" => {
            unsafe { Rcolor_picker_set_changed_callback(w("dt.color.picker"), Some(picker_cb), std::ptr::null_mut()) };
            ui::on_text_changed(w("dt.color.fg"), |_| color_from_text());
            ui::on_text_changed(w("dt.color.bg"), |_| color_from_text());
            color_from_text();
        }
        "diff" => {
            ui::on_editor_changed(w("dt.diff.a"), diff_update);
            ui::on_editor_changed(w("dt.diff.b"), diff_update);
            ui::on_check(w("dt.diff.ws"), |_| diff_update());
            ui::on_check(w("dt.diff.case"), |_| diff_update());
            diff_update();
        }
        "markdown" => {
            ui::on_editor_changed(w("dt.markdown.in"), || ui::set_text(w("dt.markdown.out"), &ui::editor_text(w("dt.markdown.in"))));
            ui::set_text(w("dt.markdown.out"), &ui::editor_text(w("dt.markdown.in")));
        }
        "timelog" => toyscore::ui_time::bind_screen(),
        _ => {}
    }
}

// regex

fn regex_schedule() {
    let g = st(|s| {
        let g = s.gens.entry("regex".into()).or_default();
        *g += 1;
        *g
    });
    rt::later(0.15, move || {
        if st(|s| s.gens.get("regex").copied()) == Some(g) {
            regex_update();
        }
    });
}

fn regex_update() {
    let text_ed = w("dt.regex.text");
    if text_ed == R_INVALID_ID {
        return;
    }
    let pattern = ui::input_text(w("dt.regex.pattern"));
    let flags: String = ["i", "m", "s", "x", "U"].iter().filter(|f| checked(w(&format!("dt.regex.{f}")))).copied().collect();
    let all = checked(w("dt.regex.g"));
    let text = ui::editor_text(text_ed);
    unsafe { Rtext_editor_clear_markers(text_ed) };
    let table = w("dt.regex.table");
    ui::clear(table);
    if pattern.is_empty() {
        status(w("dt.regex.status"), "Type a pattern (Rust regex syntax: as PCRE, without look-around and back-references).", false);
        set_editor(w("dt.regex.replaced"), "");
        return;
    }
    let re = match testers::build_regex(&pattern, &flags) {
        Ok(r) => r,
        Err(e) => {
            status(w("dt.regex.status"), &e, true);
            set_editor(w("dt.regex.replaced"), "");
            return;
        }
    };
    let matches = testers::regex_matches(&re, &text, all, 5000);
    status(
        w("dt.regex.status"),
        &format!("{} match{}{}", matches.len(), if matches.len() == 1 { "" } else { "es" }, if matches.len() >= 5000 { " (the first 5000)" } else { "" }),
        false,
    );
    for (n, m) in matches.iter().enumerate().take(2000) {
        let (l1, c1) = testers::line_col(&text, m.start);
        let (l2, c2) = testers::line_col(&text, m.end);
        let msg = cstr(&format!("Match {}", n + 1));
        unsafe {
            if l1 == l2 {
                Rtext_editor_add_marker(text_ed, l1 as i32, c1 as i32, c2.max(c1 + 1) as i32, R_MARKER_INFO, msg.as_ptr());
            } else {
                Rtext_editor_add_marker(text_ed, l1 as i32, c1 as i32, -1, R_MARKER_INFO, msg.as_ptr());
                for l in l1 + 1..l2 {
                    Rtext_editor_add_marker(text_ed, l as i32, 0, -1, R_MARKER_INFO, msg.as_ptr());
                }
                Rtext_editor_add_marker(text_ed, l2 as i32, 0, c2 as i32, R_MARKER_INFO, msg.as_ptr());
            }
        }
    }
    // the table: one row per match, a column per group
    let groups = matches.first().map(|m| m.groups.len()).unwrap_or(0).min(9);
    let mut cols = vec!["auto".to_string(), "auto".to_string(), "1".to_string()];
    cols.extend((0..groups).map(|_| "1".to_string()));
    let mut xml = format!(r#"<Grid Spacing="6" Columns="{}">"#, cols.join(","));
    let cell = |row: usize, col: usize, t: &str, class: &str| format!(r#"<Label Class="{class}" Text="{}" Clip="true" Selectable="true" Slot.Row="{row}" Slot.Column="{col}"/>"#, esc(t));
    xml.push_str(&cell(0, 0, "#", "muted"));
    xml.push_str(&cell(0, 1, "Line:col", "muted"));
    xml.push_str(&cell(0, 2, "Match", "muted"));
    if let Some(m) = matches.first() {
        for (i, (label, _)) in m.groups.iter().take(groups).enumerate() {
            xml.push_str(&cell(0, 3 + i, &format!("Group {label}"), "muted"));
        }
    }
    for (n, m) in matches.iter().enumerate().take(300) {
        let (l, c) = testers::line_col(&text, m.start);
        let row = n + 1;
        xml.push_str(&cell(row, 0, &(n + 1).to_string(), "dim"));
        xml.push_str(&cell(row, 1, &format!("{}:{}", l + 1, c + 1), "dim"));
        xml.push_str(&cell(row, 2, &m.text.replace('\n', "⏎"), "mono"));
        for (i, (_, v)) in m.groups.iter().take(groups).enumerate() {
            xml.push_str(&cell(row, 3 + i, v.as_deref().unwrap_or("—"), "mono"));
        }
    }
    xml.push_str("</Grid>");
    if matches.len() > 300 {
        xml = format!(r#"<VBox Spacing="6">{xml}<Label Class="muted" Text="… {} more matches not listed"/></VBox>"#, matches.len() - 300);
    }
    if !matches.is_empty() {
        ui::add_xml(table, &xml);
    } else {
        ui::add_xml(table, r#"<Label Class="muted" Text="No match."/>"#);
    }
    set_editor(w("dt.regex.replaced"), &testers::regex_replace(&re, &text, &ui::input_text(w("dt.regex.with")), all));
}

// colour

unsafe extern "C" fn picker_cb(picker: Rid, _r: f32, _g: f32, _b: f32, _a: f32, _d: *mut c_void) {
    let hex = text(Rcolor_picker_get_hex(picker)).to_lowercase();
    st(|s| s.color_from_picker = true);
    ui::set_input_text(w("dt.color.fg"), &hex);
    st(|s| s.color_from_picker = false);
    color_show();
}

fn color_from_text() {
    if w("dt.color.fg") == R_INVALID_ID || st(|s| s.color_from_picker) {
        return;
    }
    if let Ok(c) = color::parse(&ui::input_text(w("dt.color.fg"))) {
        unsafe { Rcolor_picker_set_color(w("dt.color.picker"), c.r as f32, c.g as f32, c.b as f32, c.a as f32) };
    }
    color_show();
}

fn color_show() {
    let fg_text = ui::input_text(w("dt.color.fg"));
    let bg_text = ui::input_text(w("dt.color.bg"));
    let formats = w("dt.color.formats");
    let wcag_box = w("dt.color.wcag");
    if formats == R_INVALID_ID {
        return;
    }
    ui::clear(formats);
    ui::clear(wcag_box);
    let fg = match color::parse(&fg_text) {
        Ok(c) => c,
        Err(e) => {
            status(w("dt.color.status"), &e, true);
            return;
        }
    };
    let bg = color::parse(&bg_text).ok();
    let bg_bad = bg.is_none() && !bg_text.trim().is_empty();
    status(w("dt.color.status"), if bg_bad { "The background is not a colour." } else { "" }, bg_bad);
    let mut vals = Vec::new();
    let mut xml = String::from(r#"<VBox Spacing="2">"#);
    for (i, (k, v)) in color::formats(&fg).iter().enumerate() {
        xml.push_str(&format!(
            r#"<HBox Spacing="6"><Label Text="{}" Class="dim" Width="100" Slot.VAlign="Center"/><Label Text="{}" Class="mono" Selectable="true" Slot.Fill="1" Slot.VAlign="Center"/><Button Text="&#xf0c5;" Style="Flat" Tooltip="Copy" OnClicked="devtoys.color.copy:{i}"/></HBox>"#,
            esc(k),
            esc(v)
        ));
        vals.push(format!("{k}  {v}"));
    }
    xml.push_str(&format!(r#"<Label Class="muted" Text="Luminance {:.4}"/></VBox>"#, color::luminance(&fg)));
    ui::add_xml(formats, &xml);
    st(|s| s.color_vals = vals);
    let hex = color::hex(&fg);
    for name in ["dt.color.sample1", "dt.color.sample2"] {
        ui::set_attr(w(name), "Color", &hex);
    }
    if let Some(bg) = bg {
        ui::set_attr(w("dt.color.preview"), "Background", &color::hex(&bg));
        // the contrast of the colour over the background, its opacity blended in
        let blended = color::Rgba { r: fg.r * fg.a + bg.r * (1.0 - fg.a), g: fg.g * fg.a + bg.g * (1.0 - fg.a), b: fg.b * fg.a + bg.b * (1.0 - fg.a), a: 1.0 };
        let ratio = color::contrast(&blended, &bg);
        let mut x = format!(r#"<VBox Spacing="2"><Label Text="Contrast {ratio:.2}:1" TextSize="18"/>"#);
        for (n, need, ok) in color::wcag(ratio) {
            x.push_str(&format!(r#"<Label Class="{}" Text="{} {n} (needs {need}:1)"/>"#, if ok { "good" } else { "bad" }, if ok { "✓" } else { "✗" }));
        }
        x.push_str("</VBox>");
        ui::add_xml(wcag_box, &x);
    } else {
        ui::add_xml(wcag_box, r#"<Label Class="muted" Text="Give a background colour to see the contrast."/>"#);
    }
}

// diff

fn diff_update() {
    let a = w("dt.diff.a");
    if a == R_INVALID_ID {
        return;
    }
    let (ta, tb) = (ui::editor_text(a), ui::editor_text(w("dt.diff.b")));
    let d = testers::diff(&ta, &tb, checked(w("dt.diff.ws")), checked(w("dt.diff.case")));
    let msg = if ta.is_empty() && tb.is_empty() {
        "Paste the two texts.".to_string()
    } else if d.added == 0 && d.removed == 0 {
        "Identical".to_string()
    } else {
        format!("+{} added, −{} removed lines", d.added, d.removed)
    };
    status(w("dt.diff.status"), &msg, false);
    set_editor(w("dt.diff.out"), &d.unified);
}

// ---------- for the web version (src/server/pages_dev.rs): the same tools, run off the app's thread ----------

/// The tools as the web page builds them: groups, fields (with their defaults) and how each one runs.
pub fn web_tools() -> serde_json::Value {
    use serde_json::json;
    let tools: Vec<serde_json::Value> = TOOLS
        .iter()
        .map(|t| {
            let fields: Vec<serde_json::Value> = t
                .fields
                .iter()
                .map(|f| match f {
                    F::Combo(id, l, items, sel) => json!({ "kind": "combo", "id": id, "label": l, "items": items.split('|').collect::<Vec<_>>(), "selected": sel }),
                    F::Check(id, l, on) => json!({ "kind": "check", "id": id, "label": l, "checked": on }),
                    F::Input(id, l, ph, def, wd) => json!({ "kind": "input", "id": id, "label": l, "placeholder": ph, "value": def, "width": wd }),
                    F::Secret(id, l, ph, wd) => json!({ "kind": "secret", "id": id, "label": l, "placeholder": ph, "width": wd }),
                })
                .collect();
            let (run, button) = match t.run {
                Run::Live(_) => ("live", ""),
                Run::Button(b, _) => ("button", b),
                Run::Thread(b, _) => ("thread", b),
                Run::Stream(b, _) => ("stream", b),
                Run::Custom => ("custom", ""),
            };
            // (the icons are glyphs of the app's icon font: the page shows the words only)
            let strip = |s: &str| s.trim_start_matches(|c: char| ('\u{e000}'..='\u{f8ff}').contains(&c)).trim().to_string();
            json!({
                "key": t.key, "group": t.group, "title": t.title, "words": t.words, "about": t.about, "input": t.input,
                "fields": fields, "run": run, "button": strip(button), "file": t.file.map(|(l, _)| strip(l)),
            })
        })
        .collect();
    json!({ "groups": GROUPS, "tools": tools })
}

fn web_tool(key: &str) -> Result<&'static Tool, String> {
    tool(key).ok_or_else(|| format!("No tool \"{key}\"."))
}

/// Runs a tool that gives one result (live, button or thread kinds). Blocking: not on the app's thread.
pub fn web_run(key: &str, vals: HashMap<String, String>, input: &str) -> Result<String, String> {
    match web_tool(key)?.run {
        Run::Live(f) | Run::Button(_, f) | Run::Thread(_, f) => f(&Vals(vals), input),
        _ => Err("This tool streams its output or has its own screen.".into()),
    }
}

/// Runs the file button of a tool on a file (uploaded by the page). Blocking.
pub fn web_file(key: &str, vals: HashMap<String, String>, path: &str) -> Result<String, String> {
    match web_tool(key)?.file {
        Some((_, f)) => f(&Vals(vals), path),
        None => Err("This tool does not read files.".into()),
    }
}

/// Runs a streaming tool (ping, traceroute, port check, whois): its output given piece by piece until it ends or
/// `cancel` is set. Blocking.
pub fn web_stream(key: &str, vals: HashMap<String, String>, emit: &(dyn Fn(String) + Sync), cancel: &AtomicBool) -> Result<(), String> {
    match web_tool(key)?.run {
        Run::Stream(_, f) => f(&Vals(vals), "", emit, cancel),
        _ => Err("This tool does not stream.".into()),
    }
}
