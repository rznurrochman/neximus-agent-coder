//! S3-compatible storage (AWS S3, MinIO, ...) as a backup destination: PUT (multipart for big files), GET, LIST and
//! DELETE, signed with AWS Signature Version 4 (written here with hmac + sha2) over the small client of web.rs.
use super::web::{self, Body, Endpoint};
use super::{Res, SqlError};
use hmac::{Hmac, Mac};
use serde_json::{json, Value as J};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

/// Where backups go in a bucket. `secret` is the plain secret key (saved encrypted, see to_json).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct S3 {
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    /// a folder in the bucket ("" or "backups/shop")
    pub prefix: String,
    pub access_key: String,
    pub secret: String,
    /// bucket in the path (MinIO, most self-hosted servers) instead of in the host name (AWS)
    pub path_style: bool,
}

impl S3 {
    /// The JSON of a task: the secret encrypted with crate::secrets.
    pub fn to_json(&self) -> J {
        let enc = if self.secret.is_empty() { String::new() } else { crate::secrets::protect(&self.secret).unwrap_or_default() };
        json!({ "endpoint": self.endpoint, "region": self.region, "bucket": self.bucket, "prefix": self.prefix, "accessKey": self.access_key, "secretEnc": enc, "pathStyle": self.path_style })
    }
    pub fn from_json(v: &J) -> S3 {
        let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
        let enc = s("secretEnc");
        S3 {
            endpoint: s("endpoint"),
            region: s("region"),
            bucket: s("bucket"),
            prefix: s("prefix"),
            access_key: s("accessKey"),
            secret: if enc.is_empty() { String::new() } else { crate::secrets::unprotect(&enc).unwrap_or_default() },
            path_style: v["pathStyle"].as_bool().unwrap_or(false),
        }
    }
    fn region(&self) -> &str {
        if self.region.trim().is_empty() { "us-east-1" } else { self.region.trim() }
    }
    fn check(&self) -> Res<Endpoint> {
        if self.bucket.trim().is_empty() || self.access_key.trim().is_empty() || self.secret.is_empty() {
            return Err(SqlError::bad("S3 needs a bucket, an access key and a secret key."));
        }
        Endpoint::parse(if self.endpoint.trim().is_empty() { "https://s3.amazonaws.com" } else { &self.endpoint })
    }
    /// The object key of a file name (under the prefix).
    pub fn key(&self, name: &str) -> String {
        let p = self.prefix.trim().trim_matches('/');
        if p.is_empty() { name.to_string() } else { format!("{p}/{name}") }
    }
    /// Host and path of a key.
    fn place(&self, ep: &Endpoint, key: &str) -> (String, String) {
        let key = uri_encode(key, false);
        if self.path_style {
            (ep.host.clone(), format!("/{}/{key}", uri_encode(self.bucket.trim(), true)))
        } else {
            (format!("{}.{}", self.bucket.trim(), ep.host), format!("/{key}"))
        }
    }
}

// ---------- Signature Version 4 ----------

/// RFC 3986 encoding as SigV4 wants it; slash: encode "/" too (query values, bucket names).
pub fn uri_encode(s: &str, slash: bool) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b'/' if !slash => out.push('/'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut m = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(key).expect("any key size");
    m.update(data);
    m.finalize().into_bytes().to_vec()
}

pub fn sha256_hex(data: &[u8]) -> String {
    super::stream::hex(&Sha256::digest(data))
}

pub const EMPTY_SHA: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// What is signed: the parts of a request.
pub struct Signing<'a> {
    pub method: &'a str,
    /// the path, already URI-encoded
    pub path: &'a str,
    /// query parameters, not encoded
    pub query: &'a [(String, String)],
    /// headers to sign (host included), any case
    pub headers: &'a [(String, String)],
    pub payload_sha: &'a str,
    /// 20150830T123600Z
    pub amz_date: &'a str,
    pub region: &'a str,
    pub service: &'a str,
    pub access_key: &'a str,
    pub secret: &'a str,
}

pub fn canonical_query(query: &[(String, String)]) -> String {
    let mut q: Vec<(String, String)> = query.iter().map(|(k, v)| (uri_encode(k, true), uri_encode(v, true))).collect();
    q.sort();
    q.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&")
}

/// The canonical request and the signed header names.
pub fn canonical_request(s: &Signing) -> (String, String) {
    let mut hs: Vec<(String, String)> = s.headers.iter().map(|(k, v)| (k.to_ascii_lowercase(), v.split_whitespace().collect::<Vec<_>>().join(" "))).collect();
    hs.sort_by(|a, b| a.0.cmp(&b.0));
    // a header given twice becomes one with its values joined by commas
    let mut merged: Vec<(String, String)> = Vec::new();
    for (k, v) in hs {
        match merged.last_mut() {
            Some((lk, lv)) if *lk == k => {
                lv.push(',');
                lv.push_str(&v);
            }
            _ => merged.push((k, v)),
        }
    }
    let signed = merged.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>().join(";");
    let headers: String = merged.iter().map(|(k, v)| format!("{k}:{v}\n")).collect();
    (format!("{}\n{}\n{}\n{headers}\n{signed}\n{}", s.method, s.path, canonical_query(s.query), s.payload_sha), signed)
}

/// The Authorization header of a request.
pub fn authorization(s: &Signing) -> String {
    let (canonical, signed) = canonical_request(s);
    let date = &s.amz_date[..8.min(s.amz_date.len())];
    let scope = format!("{date}/{}/{}/aws4_request", s.region, s.service);
    let to_sign = format!("AWS4-HMAC-SHA256\n{}\n{scope}\n{}", s.amz_date, sha256_hex(canonical.as_bytes()));
    let k_date = hmac(format!("AWS4{}", s.secret).as_bytes(), date.as_bytes());
    let k_region = hmac(&k_date, s.region.as_bytes());
    let k_service = hmac(&k_region, s.service.as_bytes());
    let k_signing = hmac(&k_service, b"aws4_request");
    let signature = super::stream::hex(&hmac(&k_signing, to_sign.as_bytes()));
    format!("AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed}, Signature={signature}", s.access_key)
}

/// 20150830T123600Z, now (UTC).
fn amz_now() -> String {
    let iso = super::records::now_iso(); // 2026-01-02T03:04:05.678Z
    format!("{}{}{}T{}{}{}Z", &iso[0..4], &iso[5..7], &iso[8..10], &iso[11..13], &iso[14..16], &iso[17..19])
}

// ---------- requests ----------

impl S3 {
    fn send(&self, method: &str, key: &str, query: &[(String, String)], extra: &[(String, String)], body: &[u8]) -> Res<web::Response> {
        let ep = self.check()?;
        let (host, path) = self.place(&ep, key);
        let payload = if body.is_empty() { EMPTY_SHA.to_string() } else { sha256_hex(body) };
        let date = amz_now();
        let mut headers = vec![("host".to_string(), ep.host_header(&host)), ("x-amz-date".to_string(), date.clone()), ("x-amz-content-sha256".to_string(), payload.clone())];
        headers.extend(extra.iter().cloned());
        let auth = authorization(&Signing { method, path: &path, query, headers: &headers, payload_sha: &payload, amz_date: &date, region: self.region(), service: "s3", access_key: self.access_key.trim(), secret: &self.secret });
        headers.push(("Authorization".to_string(), auth));
        let q = canonical_query(query);
        let pq = if q.is_empty() { path.clone() } else { format!("{path}?{q}") };
        let resp = web::request(&ep, &host, method, &pq, &headers, if body.is_empty() { Body::Empty } else { Body::Bytes(body) })?;
        if resp.status >= 300 {
            let status = resp.status;
            let text = resp.text().unwrap_or_default();
            let tag = |t: &str| text.split(&format!("<{t}>")).nth(1).and_then(|r| r.split(&format!("</{t}>")).next()).map(String::from);
            let msg = match (tag("Code"), tag("Message")) {
                (Some(c), Some(m)) => format!("{c}: {m}"),
                (Some(c), None) => c,
                _ => format!("HTTP {status}"),
            };
            return Err(SqlError::new(if status == 403 || status == 401 { 401 } else { 502 }, format!("S3 {method} {key}: {msg}")));
        }
        Ok(resp)
    }

    /// Uploads a file (multipart above 16 MiB), reporting the bytes sent.
    pub fn put_file(&self, name: &str, file: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(u64, u64)) -> Res<String> {
        const PART: usize = 16 * 1024 * 1024;
        let key = self.key(name);
        let size = crate::os::fs::metadata(file).map_err(|e| SqlError::bad(format!("Cannot read {}: {e}", file.display())))?.len();
        let mut f = crate::os::fs::File::open(file).map_err(|e| SqlError::bad(format!("Cannot read {}: {e}", file.display())))?;
        let read_part = |f: &mut crate::os::fs::File, buf: &mut Vec<u8>| -> Res<usize> {
            buf.resize(PART, 0);
            let mut got = 0;
            while got < PART {
                let n = f.read(&mut buf[got..]).map_err(|e| SqlError::bad(e.to_string()))?;
                if n == 0 {
                    break;
                }
                got += n;
            }
            buf.truncate(got);
            Ok(got)
        };
        let mut buf = Vec::new();
        if size as usize <= PART {
            read_part(&mut f, &mut buf)?;
            self.send("PUT", &key, &[], &[("content-type".into(), "application/octet-stream".into())], &buf)?;
            progress(size, size);
            return Ok(key);
        }
        let up = self.send("POST", &key, &[("uploads".into(), String::new())], &[], &[])?.text()?;
        let upload_id = up.split("<UploadId>").nth(1).and_then(|r| r.split("</UploadId>").next()).map(String::from).ok_or_else(|| SqlError::new(502, "S3 did not start the multipart upload."))?;
        let mut parts: Vec<(usize, String)> = Vec::new();
        let mut sent = 0u64;
        let result = (|| -> Res<()> {
            loop {
                if cancel.load(Ordering::SeqCst) {
                    return Err(SqlError::new(499, "Cancelled."));
                }
                let n = read_part(&mut f, &mut buf)?;
                if n == 0 {
                    break;
                }
                let number = parts.len() + 1;
                let r = self.send("PUT", &key, &[("partNumber".into(), number.to_string()), ("uploadId".into(), upload_id.clone())], &[], &buf)?;
                let etag = r.header("etag").unwrap_or("").to_string();
                parts.push((number, etag));
                sent += n as u64;
                progress(sent, size);
            }
            let mut xml = String::from("<CompleteMultipartUpload>");
            for (n, e) in &parts {
                xml.push_str(&format!("<Part><PartNumber>{n}</PartNumber><ETag>{}</ETag></Part>", e.replace('&', "&amp;").replace('<', "&lt;")));
            }
            xml.push_str("</CompleteMultipartUpload>");
            let done = self.send("POST", &key, &[("uploadId".into(), upload_id.clone())], &[("content-type".into(), "application/xml".into())], xml.as_bytes())?.text()?;
            if done.contains("<Error>") {
                return Err(SqlError::new(502, format!("S3 could not complete the upload: {}", done.chars().take(300).collect::<String>())));
            }
            Ok(())
        })();
        if let Err(e) = result {
            let _ = self.send("DELETE", &key, &[("uploadId".into(), upload_id)], &[], &[]);
            return Err(e);
        }
        Ok(key)
    }

    /// Downloads an object to a file.
    pub fn get_file(&self, name: &str, to: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(u64, u64)) -> Res<u64> {
        let key = self.key(name);
        let r = self.send("GET", &key, &[], &[], &[])?;
        let total: u64 = r.header("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
        let mut body = r.into_reader();
        let mut out = std::io::BufWriter::new(crate::os::fs::File::create(to).map_err(|e| SqlError::bad(format!("Cannot write {}: {e}", to.display())))?);
        let mut buf = vec![0u8; 256 * 1024];
        let mut got = 0u64;
        loop {
            if cancel.load(Ordering::SeqCst) {
                return Err(SqlError::new(499, "Cancelled."));
            }
            let n = body.read(&mut buf).map_err(|e| SqlError::new(502, format!("Download of {key} failed: {e}")))?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n]).map_err(|e| SqlError::bad(e.to_string()))?;
            got += n as u64;
            progress(got, total);
        }
        out.flush().map_err(|e| SqlError::bad(e.to_string()))?;
        if total > 0 && got != total {
            return Err(SqlError::new(502, format!("The download of {key} was cut off.")));
        }
        Ok(got)
    }

    /// The objects under the prefix (names relative to it) with their sizes.
    pub fn list(&self, under: &str) -> Res<Vec<(String, u64)>> {
        let base = self.key("");
        let full = format!("{base}{}{under}", if base.is_empty() || base.ends_with('/') { "" } else { "/" });
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let mut q = vec![("list-type".to_string(), "2".to_string()), ("prefix".to_string(), full.clone())];
            if let Some(t) = &token {
                q.push(("continuation-token".into(), t.clone()));
            }
            let text = self.send("GET", "", &q, &[], &[])?.text()?;
            for item in text.split("<Contents>").skip(1) {
                let tag = |t: &str| item.split(&format!("<{t}>")).nth(1).and_then(|r| r.split(&format!("</{t}>")).next()).unwrap_or("").to_string();
                let key = xml_unescape(&tag("Key"));
                let rel = key.strip_prefix(&format!("{base}{}", if base.is_empty() || base.ends_with('/') { "" } else { "/" })).unwrap_or(&key).to_string();
                out.push((rel, tag("Size").parse().unwrap_or(0)));
            }
            let truncated = text.contains("<IsTruncated>true</IsTruncated>");
            token = text.split("<NextContinuationToken>").nth(1).and_then(|r| r.split("</NextContinuationToken>").next()).map(xml_unescape);
            if !truncated || token.is_none() {
                break;
            }
        }
        Ok(out)
    }

    pub fn delete(&self, name: &str) -> Res<()> {
        self.send("DELETE", &self.key(name), &[], &[], &[])?;
        Ok(())
    }

    /// Lists the bucket once: the settings work.
    pub fn test(&self) -> Res<usize> {
        Ok(self.list("")?.len())
    }
}

fn xml_unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(k: &str, v: &str) -> (String, String) {
        (k.to_string(), v.to_string())
    }

    const AK: &str = "AKIDEXAMPLE";
    const SK: &str = "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY";

    /// AWS's Signature Version 4 test suite (aws-sig-v4-test-suite): get-vanilla and get-vanilla-query-order-key-case.
    #[test]
    fn sql_backup_sigv4_test_suite() {
        let headers = [h("Host", "example.amazonaws.com"), h("X-Amz-Date", "20150830T123600Z")];
        let s = Signing { method: "GET", path: "/", query: &[], headers: &headers, payload_sha: EMPTY_SHA, amz_date: "20150830T123600Z", region: "us-east-1", service: "service", access_key: AK, secret: SK };
        let (canonical, _) = canonical_request(&s);
        assert_eq!(canonical, "GET\n/\n\nhost:example.amazonaws.com\nx-amz-date:20150830T123600Z\n\nhost;x-amz-date\ne3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(
            authorization(&s),
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/service/aws4_request, SignedHeaders=host;x-amz-date, Signature=5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31"
        );
        let q = [h("Param2", "value2"), h("Param1", "value1")];
        let s = Signing { query: &q, ..s };
        assert!(authorization(&s).ends_with("Signature=b97d918cfa904a5beff61c982a1b6f458b799221646efd99d3219ec94cdf2500"));
    }

    /// The examples of the S3 documentation ("Authenticating Requests: Using the Authorization Header").
    #[test]
    fn sql_backup_sigv4_s3_examples() {
        let ak = "AKIAIOSFODNN7EXAMPLE";
        let sk = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY";
        let date = "20130524T000000Z";
        // GET Object with a Range header
        let headers = [h("Host", "examplebucket.s3.amazonaws.com"), h("Range", "bytes=0-9"), h("x-amz-content-sha256", EMPTY_SHA), h("x-amz-date", date)];
        let s = Signing { method: "GET", path: "/test.txt", query: &[], headers: &headers, payload_sha: EMPTY_SHA, amz_date: date, region: "us-east-1", service: "s3", access_key: ak, secret: sk };
        assert!(authorization(&s).ends_with("SignedHeaders=host;range;x-amz-content-sha256;x-amz-date, Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"));
        // PUT Object
        let body = sha256_hex(b"Welcome to Amazon S3.");
        let headers = [h("Host", "examplebucket.s3.amazonaws.com"), h("Date", "Fri, 24 May 2013 00:00:00 GMT"), h("x-amz-date", date), h("x-amz-storage-class", "REDUCED_REDUNDANCY"), h("x-amz-content-sha256", &body)];
        let path = format!("/{}", uri_encode("test$file.text", false));
        let s = Signing { method: "PUT", path: &path, headers: &headers, payload_sha: &body, ..s };
        assert!(authorization(&s).ends_with("Signature=98ad721746da40c64f1a55b78f14c238d841ea1380cd77a1b5971af0ece108bd"));
        // GET Bucket (list objects)
        let headers = [h("Host", "examplebucket.s3.amazonaws.com"), h("x-amz-content-sha256", EMPTY_SHA), h("x-amz-date", date)];
        let q = [h("max-keys", "2"), h("prefix", "J")];
        let s = Signing { method: "GET", path: "/", query: &q, headers: &headers, payload_sha: EMPTY_SHA, ..s };
        assert!(authorization(&s).ends_with("Signature=34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7"));
    }

    #[test]
    fn sql_backup_s3_places() {
        let ep = Endpoint::parse("http://127.0.0.1:9000").unwrap();
        let s = S3 { bucket: "bk".into(), prefix: "/nightly/".into(), path_style: true, ..Default::default() };
        assert_eq!(s.key("a b.sql"), "nightly/a b.sql");
        assert_eq!(s.place(&ep, &s.key("a b.sql")), ("127.0.0.1".to_string(), "/bk/nightly/a%20b.sql".to_string()));
        assert_eq!(s.place(&ep, ""), ("127.0.0.1".to_string(), "/bk/".to_string()));
        let aws = S3 { bucket: "bk".into(), ..Default::default() };
        let ep = Endpoint::parse("https://s3.eu-west-1.amazonaws.com").unwrap();
        assert_eq!(aws.place(&ep, "x.sql"), ("bk.s3.eu-west-1.amazonaws.com".to_string(), "/x.sql".to_string()));
    }
}
