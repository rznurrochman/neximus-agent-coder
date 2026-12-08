//! Code for a request, with the variables filled in: curl, JavaScript fetch, axios, Python requests, Go net/http and
//! PHP curl. Multipart bodies are written with each language's own form helpers; other bodies as text.
use super::model::Req;

pub const LANGS: &[(&str, &str)] = &[("curl", "curl"), ("fetch", "JavaScript fetch"), ("axios", "JavaScript axios"), ("python", "Python requests"), ("go", "Go net/http"), ("php", "PHP curl")];

/// What the generators need: the final URL, headers, and the body as text or as form fields.
#[derive(Clone, Debug, Default)]
pub struct Spec {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
    /// multipart fields: (name, value, is a file path)
    pub form: Vec<(String, String, bool)>,
    pub follow: bool,
    pub insecure: bool,
}

/// The spec of a request already resolved by exec::build (its multipart body is described by fields instead).
pub fn spec(req: &Req, http: &super::client::HttpReq, r: &dyn Fn(&str) -> String) -> Spec {
    let multipart = req.body.mode == "formdata";
    Spec {
        method: http.method.clone(),
        url: http.url.clone(),
        headers: http.headers.iter().filter(|(k, v)| !(multipart && k.eq_ignore_ascii_case("content-type") && v.starts_with("multipart/"))).cloned().collect(),
        body: if multipart { String::new() } else { String::from_utf8_lossy(&http.body).into_owned() },
        form: if multipart { req.body.formdata.iter().filter(|k| k.enabled && !k.key.is_empty()).map(|k| (r(&k.key), r(&k.value), k.file)).collect() } else { vec![] },
        follow: http.follow,
        insecure: !http.verify,
    }
}

fn sq(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// A string literal for JS, Python, Go and PHP double quotes.
fn dq(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '$' => out.push_str("\\$"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A JS / Python string: no `$` escaping.
fn js(s: &str) -> String {
    dq(s).replace("\\$", "$")
}

pub fn generate(lang: &str, s: &Spec) -> String {
    match lang {
        "fetch" => fetch(s),
        "axios" => axios(s),
        "python" => python(s),
        "go" => go(s),
        "php" => php(s),
        _ => curl(s),
    }
}

fn curl(s: &Spec) -> String {
    let mut p = vec!["curl".to_string()];
    if s.method == "HEAD" {
        p.push("-I".into());
    } else if s.method != "GET" || !s.body.is_empty() || !s.form.is_empty() {
        p.push(format!("-X {}", s.method));
    }
    if s.follow {
        p.push("-L".into());
    }
    if s.insecure {
        p.push("-k".into());
    }
    p.push(sq(&s.url));
    for (k, v) in &s.headers {
        p.push(format!("-H {}", sq(&format!("{k}: {v}"))));
    }
    for (k, v, file) in &s.form {
        p.push(format!("-F {}", sq(&format!("{k}={}{v}", if *file { "@" } else { "" }))));
    }
    if !s.body.is_empty() {
        p.push(format!("--data-raw {}", sq(&s.body)));
    }
    p.join(" \\\n  ")
}

fn fetch(s: &Spec) -> String {
    let mut out = String::new();
    if !s.form.is_empty() {
        out.push_str("const form = new FormData();\n");
        for (k, v, file) in &s.form {
            if *file {
                out.push_str(&format!("form.append({}, fileInput.files[0], {}); // {}\n", js(k), js(v.rsplit('/').next().unwrap_or(v)), v));
            } else {
                out.push_str(&format!("form.append({}, {});\n", js(k), js(v)));
            }
        }
        out.push('\n');
    }
    out.push_str(&format!("const response = await fetch({}, {{\n  method: {},\n", js(&s.url), js(&s.method)));
    if !s.headers.is_empty() {
        out.push_str("  headers: {\n");
        for (k, v) in &s.headers {
            out.push_str(&format!("    {}: {},\n", js(k), js(v)));
        }
        out.push_str("  },\n");
    }
    if !s.form.is_empty() {
        out.push_str("  body: form,\n");
    } else if !s.body.is_empty() {
        out.push_str(&format!("  body: {},\n", js(&s.body)));
    }
    if !s.follow {
        out.push_str("  redirect: \"manual\",\n");
    }
    out.push_str("});\nconsole.log(response.status, await response.text());\n");
    out
}

fn axios(s: &Spec) -> String {
    let mut out = String::from("import axios from \"axios\";\n");
    if !s.form.is_empty() {
        out.push_str("import FormData from \"form-data\";\nimport fs from \"node:fs\";\n\nconst form = new FormData();\n");
        for (k, v, file) in &s.form {
            if *file {
                out.push_str(&format!("form.append({}, fs.createReadStream({}));\n", js(k), js(v)));
            } else {
                out.push_str(&format!("form.append({}, {});\n", js(k), js(v)));
            }
        }
    }
    out.push_str(&format!("\nconst response = await axios({{\n  method: {},\n  url: {},\n", js(&s.method.to_lowercase()), js(&s.url)));
    if !s.headers.is_empty() || !s.form.is_empty() {
        out.push_str("  headers: {\n");
        for (k, v) in &s.headers {
            out.push_str(&format!("    {}: {},\n", js(k), js(v)));
        }
        if !s.form.is_empty() {
            out.push_str("    ...form.getHeaders(),\n");
        }
        out.push_str("  },\n");
    }
    if !s.form.is_empty() {
        out.push_str("  data: form,\n");
    } else if !s.body.is_empty() {
        out.push_str(&format!("  data: {},\n", js(&s.body)));
    }
    if !s.follow {
        out.push_str("  maxRedirects: 0,\n");
    }
    out.push_str("  validateStatus: () => true,\n});\nconsole.log(response.status, response.data);\n");
    out
}

fn python(s: &Spec) -> String {
    let mut out = String::from("import requests\n\n");
    out.push_str(&format!("url = {}\n", js(&s.url)));
    if !s.headers.is_empty() {
        out.push_str("headers = {\n");
        for (k, v) in &s.headers {
            out.push_str(&format!("    {}: {},\n", js(k), js(v)));
        }
        out.push_str("}\n");
    }
    let mut args = vec!["url".to_string()];
    if !s.headers.is_empty() {
        args.push("headers=headers".into());
    }
    if !s.form.is_empty() {
        let data: Vec<_> = s.form.iter().filter(|f| !f.2).collect();
        let files: Vec<_> = s.form.iter().filter(|f| f.2).collect();
        if !data.is_empty() {
            out.push_str("data = {\n");
            for (k, v, _) in data {
                out.push_str(&format!("    {}: {},\n", js(k), js(v)));
            }
            out.push_str("}\n");
            args.push("data=data".into());
        }
        if !files.is_empty() {
            out.push_str("files = {\n");
            for (k, v, _) in files {
                out.push_str(&format!("    {}: open({}, \"rb\"),\n", js(k), js(v)));
            }
            out.push_str("}\n");
            args.push("files=files".into());
        }
    } else if !s.body.is_empty() {
        out.push_str(&format!("payload = {}\n", js(&s.body)));
        args.push("data=payload.encode(\"utf-8\")".into());
    }
    if !s.follow {
        args.push("allow_redirects=False".into());
    }
    if s.insecure {
        args.push("verify=False".into());
    }
    out.push_str(&format!("\nresponse = requests.request({}, {})\nprint(response.status_code)\nprint(response.text)\n", js(&s.method), args.join(", ")));
    out
}

fn go(s: &Spec) -> String {
    let mut imports = vec!["\"fmt\"", "\"io\"", "\"net/http\""];
    let mut body_setup = String::new();
    let body_arg;
    if !s.form.is_empty() {
        imports.extend(["\"bytes\"", "\"mime/multipart\"", "\"os\"", "\"path/filepath\""]);
        body_setup.push_str("\tbody := &bytes.Buffer{}\n\tw := multipart.NewWriter(body)\n");
        for (k, v, file) in &s.form {
            if *file {
                body_setup.push_str(&format!("\tif f, err := os.Open({}); err == nil {{\n\t\tpart, _ := w.CreateFormFile({}, filepath.Base({}))\n\t\tio.Copy(part, f)\n\t\tf.Close()\n\t}}\n", dq(v), dq(k), dq(v)));
            } else {
                body_setup.push_str(&format!("\tw.WriteField({}, {})\n", dq(k), dq(v)));
            }
        }
        body_setup.push_str("\tw.Close()\n");
        body_arg = "body";
    } else if !s.body.is_empty() {
        imports.push("\"strings\"");
        body_setup.push_str(&format!("\tbody := strings.NewReader({})\n", dq(&s.body).replace("\\$", "$")));
        body_arg = "body";
    } else {
        body_arg = "nil";
    }
    if s.insecure {
        imports.push("\"crypto/tls\"");
    }
    imports.sort();
    let mut out = format!("package main\n\nimport (\n{}\n)\n\nfunc main() {{\n", imports.iter().map(|i| format!("\t{i}")).collect::<Vec<_>>().join("\n"));
    out.push_str(&body_setup);
    out.push_str(&format!("\treq, err := http.NewRequest({}, {}, {body_arg})\n\tif err != nil {{\n\t\tpanic(err)\n\t}}\n", dq(&s.method), dq(&s.url).replace("\\$", "$")));
    for (k, v) in &s.headers {
        out.push_str(&format!("\treq.Header.Set({}, {})\n", dq(k), dq(v).replace("\\$", "$")));
    }
    if !s.form.is_empty() {
        out.push_str("\treq.Header.Set(\"Content-Type\", w.FormDataContentType())\n");
    }
    out.push_str("\tclient := &http.Client{");
    let mut opts = vec![];
    if s.insecure {
        opts.push("Transport: &http.Transport{TLSClientConfig: &tls.Config{InsecureSkipVerify: true}}".to_string());
    }
    if !s.follow {
        opts.push("CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }".to_string());
    }
    out.push_str(&opts.join(", "));
    out.push_str("}\n\tres, err := client.Do(req)\n\tif err != nil {\n\t\tpanic(err)\n\t}\n\tdefer res.Body.Close()\n\tdata, _ := io.ReadAll(res.Body)\n\tfmt.Println(res.StatusCode, string(data))\n}\n");
    out
}

fn php(s: &Spec) -> String {
    let lit = |x: &str| format!("'{}'", x.replace('\\', "\\\\").replace('\'', "\\'"));
    let mut out = String::from("<?php\n$curl = curl_init();\n\ncurl_setopt_array($curl, [\n");
    out.push_str(&format!("  CURLOPT_URL => {},\n  CURLOPT_RETURNTRANSFER => true,\n  CURLOPT_CUSTOMREQUEST => {},\n", lit(&s.url), lit(&s.method)));
    if s.follow {
        out.push_str("  CURLOPT_FOLLOWLOCATION => true,\n");
    }
    if s.insecure {
        out.push_str("  CURLOPT_SSL_VERIFYPEER => false,\n  CURLOPT_SSL_VERIFYHOST => 0,\n");
    }
    if !s.form.is_empty() {
        out.push_str("  CURLOPT_POSTFIELDS => [\n");
        for (k, v, file) in &s.form {
            if *file {
                out.push_str(&format!("    {} => new CURLFile({}),\n", lit(k), lit(v)));
            } else {
                out.push_str(&format!("    {} => {},\n", lit(k), lit(v)));
            }
        }
        out.push_str("  ],\n");
    } else if !s.body.is_empty() {
        out.push_str(&format!("  CURLOPT_POSTFIELDS => {},\n", lit(&s.body)));
    }
    if !s.headers.is_empty() {
        out.push_str("  CURLOPT_HTTPHEADER => [\n");
        for (k, v) in &s.headers {
            out.push_str(&format!("    {},\n", lit(&format!("{k}: {v}"))));
        }
        out.push_str("  ],\n");
    }
    out.push_str("]);\n\n$response = curl_exec($curl);\n$status = curl_getinfo($curl, CURLINFO_HTTP_CODE);\ncurl_close($curl);\necho $status . \"\\n\" . $response;\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> Spec {
        Spec { method: "POST".into(), url: "https://api.x/v1/items?a=1".into(), headers: vec![("Content-Type".into(), "application/json".into())], body: "{\"name\":\"it's \\\"q\\\"\"}".into(), follow: true, ..Default::default() }
    }

    #[test]
    fn languages() {
        let s = spec();
        assert_eq!(generate("curl", &s), "curl \\\n  -X POST \\\n  -L \\\n  'https://api.x/v1/items?a=1' \\\n  -H 'Content-Type: application/json' \\\n  --data-raw '{\"name\":\"it'\\''s \\\"q\\\"\"}'");
        let f = generate("fetch", &s);
        assert!(f.contains("await fetch(\"https://api.x/v1/items?a=1\", {\n  method: \"POST\",\n  headers: {\n    \"Content-Type\": \"application/json\",\n  },\n  body: \"{\\\"name\\\":\\\"it's \\\\\\\"q\\\\\\\"\\\"}\",\n"), "{f}");
        let p = generate("python", &s);
        assert!(p.contains("response = requests.request(\"POST\", url, headers=headers, data=payload.encode(\"utf-8\"))"), "{p}");
        let g = generate("go", &s);
        assert!(g.contains("req, err := http.NewRequest(\"POST\", \"https://api.x/v1/items?a=1\", body)") && g.contains("\"strings\""), "{g}");
        let php = generate("php", &s);
        assert!(php.contains("CURLOPT_POSTFIELDS => '{\"name\":\"it\\'s \\\\\"q\\\\\"\"}',"), "{php}");
        assert!(generate("axios", &s).contains("method: \"post\","));
        let mut m = Spec { method: "POST".into(), url: "http://h/up".into(), form: vec![("f".into(), "/tmp/a.png".into(), true), ("n".into(), "x".into(), false)], ..Default::default() };
        m.insecure = true;
        assert!(generate("curl", &m).contains("-F 'f=@/tmp/a.png' \\\n  -F 'n=x'"));
        assert!(generate("python", &m).contains("files = {\n    \"f\": open(\"/tmp/a.png\", \"rb\"),\n}"));
        assert!(generate("go", &m).contains("w.CreateFormFile(\"f\", filepath.Base(\"/tmp/a.png\"))"));
        assert!(generate("php", &m).contains("'f' => new CURLFile('/tmp/a.png'),"));
    }
}
