//! The node types of the Publish flows (legacy/server/publish-nodes.js): the fields their settings panel shows, their
//! output ports, and the small pure helpers the deploy nodes use. How each type runs is in engine.rs.
use regex::Regex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

pub const MACHINE: &str = "this machine";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Text,
    Textarea,
    Code,
    Number,
    Checkbox,
    Select,
    Server,
    Folder,
    RemoteFolder,
    RemoteFile,
    Tree,
    Cron,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Text => "text",
            Kind::Textarea => "textarea",
            Kind::Code => "code",
            Kind::Number => "number",
            Kind::Checkbox => "checkbox",
            Kind::Select => "select",
            Kind::Server => "server",
            Kind::Folder => "folder",
            Kind::RemoteFolder => "remote-folder",
            Kind::RemoteFile => "remote-file",
            Kind::Tree => "tree",
            Kind::Cron => "cron",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Field {
    pub key: &'static str,
    pub label: String,
    pub kind: Kind,
    /// a JSON default (string, number or bool), Null for none
    pub default: Value,
    pub options: Vec<(String, String)>,
    pub required: bool,
    /// shown only when every (key, allowed values) matches
    pub show_if: Vec<(&'static str, Vec<&'static str>)>,
    pub help: String,
    pub placeholder: String,
    /// expanded by the node itself (ctx.expand), not before it runs
    pub late: bool,
    /// tree fields: the field holding the folder, and the one holding the "Leave out" patterns
    pub tree_folder: &'static str,
    pub tree_patterns: &'static str,
}

fn f(key: &'static str, label: &str, kind: Kind) -> Field {
    Field {
        key,
        label: label.to_string(),
        kind,
        default: Value::Null,
        options: Vec::new(),
        required: false,
        show_if: Vec::new(),
        help: String::new(),
        placeholder: String::new(),
        late: false,
        tree_folder: "",
        tree_patterns: "",
    }
}

impl Field {
    fn def(mut self, v: impl Into<Value>) -> Self {
        self.default = v.into();
        self
    }
    fn req(mut self) -> Self {
        self.required = true;
        self
    }
    fn help(mut self, h: &str) -> Self {
        self.help = h.to_string();
        self
    }
    fn ph(mut self, p: &str) -> Self {
        self.placeholder = p.to_string();
        self
    }
    fn show(mut self, key: &'static str, values: &[&'static str]) -> Self {
        self.show_if.push((key, values.to_vec()));
        self
    }
    fn opts(mut self, o: &[(&str, &str)]) -> Self {
        self.options = o.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        self
    }
    fn late(mut self) -> Self {
        self.late = true;
        self
    }
    fn tree(mut self, folder: &'static str, patterns: &'static str) -> Self {
        self.tree_folder = folder;
        self.tree_patterns = patterns;
        self
    }

    /// The default as text (what an empty field shows).
    pub fn default_text(&self) -> String {
        match &self.default {
            Value::Null => String::new(),
            Value::String(s) => s.clone(),
            v => v.to_string(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct NodeType {
    pub key: &'static str,
    pub label: String,
    pub group: &'static str,
    pub icon: &'static str,
    pub color: &'static str,
    pub description: String,
    pub outputs: Vec<&'static str>,
    pub fields: Vec<Field>,
}

impl NodeType {
    pub fn field(&self, key: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.key == key)
    }
    pub fn is_trigger(&self) -> bool {
        self.group == "trigger"
    }
}

pub const GROUPS: &[(&str, &str)] = &[("trigger", "Triggers"), ("deploy", "Deploy"), ("action", "Actions"), ("logic", "Logic")];

fn release_fields() -> Vec<Field> {
    vec![
        f("strategy", "Strategy", Kind::Select)
            .def("releases")
            .opts(&[("releases", "Releases + symlink (target/releases/<time>, target/current)"), ("direct", "Directly into the target folder")]),
        f("keep", "Keep releases", Kind::Number).def(5).show("strategy", &["releases"]).help("Older releases are deleted; the live one is always kept."),
        f("activate", "Switch \"current\" to the new release right away", Kind::Checkbox)
            .def(true)
            .show("strategy", &["releases"])
            .help("Turn off to build in {{release.path}} first and switch later with a \"Switch release\" node."),
    ]
}

/// How Upload folder (and Git deploy on this machine) sends the files: a stream, or one archive uploaded and then
/// extracted on the server.
fn transfer() -> Field {
    f("transfer", "How to send", Kind::Select)
        .def("stream")
        .opts(&[
            ("stream", "Stream: pack and unpack on the fly (tar over SSH, or rsync)"),
            ("archive", "Archive first: one file here, upload it, then extract on the server"),
        ])
        .help(
            "Archive first packs the files (only the changed ones with \"Skip same files\") into one .tar.zst / .tar.gz here, uploads it to ~/.cache/neximus-upload on the server, \
             resumes it after a dropped connection (also at the next run), checks it with sha256 and only then extracts it. The archive is deleted on both sides afterwards.",
        )
}

fn server() -> Field {
    f("server", "Server", Kind::Server).req().help("A saved SSH server (SSH menu).")
}
fn timeout() -> Field {
    f("timeout", "Timeout (minutes)", Kind::Number).def(30)
}

struct Engine {
    cli: &'static str,
    label: &'static str,
    key: &'static str,
    icon: &'static str,
    color: &'static str,
    restart: &'static str,
    image_help: &'static str,
    boot: bool,
}

const DOCKER: Engine = Engine { cli: "docker", label: "Docker", key: "deploy.docker", icon: "🐳", color: "#2496ed", restart: "unless-stopped", image_help: "", boot: false };
const PODMAN: Engine = Engine {
    cli: "podman",
    label: "Podman",
    key: "deploy.podman",
    icon: "🦭",
    color: "#892ca0",
    restart: "always",
    image_help: "Use the full name (docker.io/library/nginx:latest) unless the server has unqualified-search registries.",
    boot: true,
};

pub fn find_compose(cli: &str) -> &'static str {
    if cli == "podman" {
        "if podman compose version >/dev/null 2>&1; then DC=\"podman compose\"\nelif command -v podman-compose >/dev/null 2>&1; then DC=\"podman-compose\"\nelse echo \"Neither podman compose nor podman-compose is installed on the server.\" >&2; exit 1; fi"
    } else {
        "if docker compose version >/dev/null 2>&1; then DC=\"docker compose\"; else DC=\"docker-compose\"; fi"
    }
}

fn container_node(e: &Engine) -> NodeType {
    let cli = e.cli;
    let mut image = f("image", "Image", Kind::Text).ph("myapp:latest").show("mode", &["build", "run"]).req();
    if !e.image_help.is_empty() {
        image = image.help(e.image_help);
    }
    let mut fields = vec![
        server(),
        f("mode", "Action", Kind::Select)
            .def("compose")
            .opts(&[("compose", &format!("{cli} compose up -d")), ("build", &format!("{cli} build")), ("run", &format!("{cli} run (replace a container)"))]),
        f("dir", "Folder on the server", Kind::RemoteFolder).ph("{{release.path}} or /srv/app").show("mode", &["compose", "build"]).req(),
        f("composeFile", "Compose file", Kind::Text).def("docker-compose.yml").show("mode", &["compose"]),
        f("envFile", "Env file (optional)", Kind::RemoteFile)
            .ph(".env.production or /srv/app/.env")
            .show("mode", &["compose", "run"])
            .help("Passed as --env-file. A relative path starts at the folder above (compose) or the SSH home folder (run)."),
        f("pull", "Pull newer images first", Kind::Checkbox).def(true).show("mode", &["compose", "run"]),
        f("build", "Build images (--build)", Kind::Checkbox).def(true).show("mode", &["compose"]),
        image,
        f("name", "Container name", Kind::Text).show("mode", &["run"]).req(),
        f("ports", "Ports", Kind::Text).ph("80:3000, 127.0.0.1:5432:5432").show("mode", &["run"]),
        f("env", "Environment (KEY=value per line)", Kind::Textarea).show("mode", &["run"]),
        f("volumes", "Volumes (one per line)", Kind::Textarea).show("mode", &["run"]),
        f("restart", "Restart policy", Kind::Select)
            .def(e.restart)
            .show("mode", &["run"])
            .opts(&[("unless-stopped", "unless-stopped"), ("always", "always"), ("on-failure", "on-failure"), ("no", "no")]),
    ];
    if e.boot {
        fields.push(
            f("boot", "Start again after a server reboot", Kind::Checkbox)
                .def(true)
                .show("mode", &["run"])
                .help("Enables podman-restart.service (and lingering for a rootless user); it starts containers whose restart policy is \"always\"."),
        );
    }
    fields.push(f("extra", "Extra arguments", Kind::Text).ph("--network web").show("mode", &["build", "run"]));
    NodeType {
        key: e.key,
        label: e.label.to_string(),
        group: "deploy",
        icon: e.icon,
        color: e.color,
        description: format!("{cli} compose up, {cli} build or {cli} run on the server."),
        outputs: vec!["success", "error"],
        fields,
    }
}

fn build_types() -> Vec<NodeType> {
    let ok_err = || vec!["success", "error"];
    let mut shells: Vec<(String, String)> = vec![("default".into(), "Default shell (Settings)".into())];
    shells.extend(crate::agents::SHELLS.iter().map(|s| (s.key.to_string(), s.label.to_string())));
    let skip_same = || {
        f("skipSame", "Skip files that are the same on the server (time and size, or content)", Kind::Checkbox).def(false).help(
            "Lists the files on the server first; a file with another time but the same content (sha256 or xxh128 on both sides) is not sent either. With rsync on both sides, only the changed parts of files are sent. Into the target folder: unchanged files are left as they are. Releases: they are copied on the server from the live release. Files deleted here stay on the server.",
        )
    };
    let mut local_shell = f("shell", "Shell", Kind::Select).def("default");
    local_shell.options = shells;
    let mut list = vec![
        NodeType {
            key: "trigger.manual",
            label: "Manual".into(),
            group: "trigger",
            icon: "▶",
            color: "#f97316",
            description: "Starts the flow when you click Run.".into(),
            outputs: vec!["success"],
            fields: vec![],
        },
        NodeType {
            key: "trigger.schedule",
            label: "Schedule".into(),
            group: "trigger",
            icon: "⏱",
            color: "#f97316",
            description: "Starts the flow on a cron schedule while the flow is active.".into(),
            outputs: vec!["success"],
            fields: vec![f("cron", "Cron expression", Kind::Cron).def("0 2 * * *").req().help(
                "minute hour day month weekday, in this machine's time zone. E.g. \"0 2 * * *\" = every day at 02:00, \"*/15 * * * *\" = every 15 minutes.",
            )],
        },
        NodeType {
            key: "trigger.watch",
            label: "File change".into(),
            group: "trigger",
            icon: "👁",
            color: "#f97316",
            description: "Starts the flow when files in a folder on this machine change, while the flow is active.".into(),
            outputs: vec!["success"],
            fields: vec![
                f("folder", "Folder on this machine", Kind::Folder).req(),
                f("include", "Only these files (optional)", Kind::Textarea).ph("src/**\n*.php").help("One pattern per line. Empty = every file."),
                f("exclude", "Ignore", Kind::Textarea)
                    .def("node_modules\n.git\ndist\nbuild")
                    .help("One pattern per line. Ignore the folders your build writes to, or every build starts the flow again."),
                f("untick", "Files and folders to watch", Kind::Tree).tree("folder", "exclude").help("Untick a file or folder to ignore its changes. Click ▸ to open a folder."),
                f("debounce", "Wait for quiet (seconds)", Kind::Number).def(5).help("Starts once no file changed for this long."),
            ],
        },
        NodeType {
            key: "local.command",
            label: "Local command".into(),
            group: "action",
            icon: ">_",
            color: "#a78bfa",
            description: "Runs a command on this machine, e.g. tests or a build.".into(),
            outputs: ok_err(),
            fields: vec![
                f("folder", "Folder", Kind::Folder).req(),
                f("command", "Command", Kind::Code).req().ph("npm ci\nnpm run build").help("Fails when the command exits with a non-zero code."),
                local_shell,
                timeout(),
            ],
        },
        NodeType {
            key: "deploy.upload",
            label: "Upload folder".into(),
            group: "deploy",
            icon: "⇪",
            color: "#22d3ee",
            description: "Copies a folder of this machine to the server as one tar stream over SSH (needs tar there), compressed with zstd (or gzip) as the link needs; rsync sends only the changes when it can. Or archive first: one file uploaded (resumable, sha256-checked), then extracted on the server.".into(),
            outputs: ok_err(),
            fields: {
                let mut v = vec![
                    f("folder", "Folder on this machine", Kind::Folder).req().help("E.g. the build output, or the whole project."),
                    server(),
                    f("target", "Target folder on the server", Kind::RemoteFolder).req().ph("/var/www/my-app"),
                ];
                v.extend(release_fields());
                v.push(f("exclude", "Leave out", Kind::Textarea).def("node_modules\n.git\n.env").help("One pattern per line, e.g. node_modules, *.log, /tmp."));
                v.push(f("untick", "Files and folders to upload", Kind::Tree).tree("folder", "exclude").help("Untick a file or folder to leave it out. Click ▸ to open a folder."));
                v.push(skip_same());
                v.push(transfer());
                v
            },
        },
        NodeType {
            key: "deploy.git",
            label: "Git deploy".into(),
            group: "deploy",
            icon: "⎇",
            color: "#f472b6",
            description: "Clones or pulls a git repository on the server, or on this machine and then uploads it to the server (as a stream, or as one archive extracted there).".into(),
            outputs: ok_err(),
            fields: {
                let mut v = vec![
                    f("via", "Clone", Kind::Select)
                        .def("server")
                        .opts(&[("server", "On the server (git clone / pull there)"), ("local", "On this machine, then upload to the server")])
                        .help("On this machine: git runs here with your own git login, so the server needs neither git nor access to the repository (only tar)."),
                    server(),
                    f("repo", "Repository URL", Kind::Text)
                        .req()
                        .ph("git@github.com:me/app.git")
                        .help("Whoever clones needs access to it: the server (a deploy key, or a token in the URL), or this machine."),
                    f("branch", "Branch", Kind::Text).def("main").req(),
                    f("localFolder", "Clone folder on this machine (optional)", Kind::Folder).show("via", &["local"]).help(
                        "Cloned once, then pulled on every run. Empty = a folder Neximus keeps for this node. A folder you pick must be empty or a clone without uncommitted changes.",
                    ),
                    f("build", "Command before upload (optional)", Kind::Code).late().show("via", &["local"]).ph("npm ci\nnpm run build").help(
                        "Runs in the clone folder with the default shell (Settings), after the clone, so {{git.commit}} is the new commit. The upload is skipped when it fails.",
                    ),
                    f("subfolder", "Upload only this subfolder (optional)", Kind::Text).show("via", &["local"]).ph("dist").help("Relative to the clone folder. Empty = the whole clone."),
                    f("target", "Target folder on the server", Kind::RemoteFolder).req().ph("/var/www/my-app"),
                ];
                v.extend(release_fields());
                v.push(f("exclude", "Leave out", Kind::Textarea).def(".git\nnode_modules\n.env").show("via", &["local"]).help("One pattern per line, e.g. node_modules, *.log, /tmp."));
                v.push(skip_same().show("via", &["local"]));
                v.push(transfer().show("via", &["local"]));
                v
            },
        },
        container_node(&DOCKER),
        container_node(&PODMAN),
        NodeType {
            key: "ssh.command",
            label: "SSH command".into(),
            group: "action",
            icon: "$",
            color: "#4ade80",
            description: "Runs commands on the server: install, migrate, restart a service, ...".into(),
            outputs: ok_err(),
            fields: vec![
                server(),
                f("cwd", "Folder on the server (optional)", Kind::Text).ph("{{release.path}}"),
                f("script", "Commands", Kind::Code).req().ph("npm ci --omit=dev\npm2 reload my-app"),
                f("setE", "Stop at the first failing command (set -e)", Kind::Checkbox).def(true),
                f("login", "Login shell (loads ~/.profile, e.g. for nvm)", Kind::Checkbox).def(true),
                timeout(),
            ],
        },
        NodeType {
            key: "http.check",
            label: "Health check".into(),
            group: "logic",
            icon: "♥",
            color: "#f87171",
            description: "Checks that a URL answers as expected, retrying for a while.".into(),
            outputs: ok_err(),
            fields: vec![
                f("url", "URL", Kind::Text).req().ph("https://example.com/health"),
                f("method", "Method", Kind::Select).def("GET").opts(&[("GET", "GET"), ("HEAD", "HEAD"), ("POST", "POST")]),
                f("expect", "Expected status", Kind::Text).def("200-399").help("A code, a range or a list: 200, 200-299, 200,204."),
                f("contains", "Body must contain (optional)", Kind::Text),
                f("retries", "Attempts", Kind::Number).def(10),
                f("interval", "Seconds between attempts", Kind::Number).def(3),
                f("requestTimeout", "Request timeout (seconds)", Kind::Number).def(10),
            ],
        },
        NodeType {
            key: "notify.desktop",
            label: "Notify".into(),
            group: "action",
            icon: "\u{f0f3}",
            color: "#fbbf24",
            description: "Shows a desktop notification on this machine, e.g. that the publish worked or failed.".into(),
            outputs: vec!["success"],
            fields: vec![
                f("title", "Title", Kind::Text).def("{{flow.name}}"),
                f("message", "Message", Kind::Textarea).def("Published {{release.name}}").help("Templates work here, e.g. {{nodes.Build.status}} or {{nodes[\"Health check\"].error}}."),
            ],
        },
        NodeType {
            key: "logic.if",
            label: "If".into(),
            group: "logic",
            icon: "?",
            color: "#facc15",
            description: "Takes the true or the false path, e.g. on an earlier node's output.".into(),
            outputs: vec!["true", "false"],
            fields: vec![
                f("left", "Value", Kind::Text)
                    .req()
                    .ph("{{nodes.Build.output}}")
                    .help("Usually a template, e.g. {{trigger.type}}, {{git.message}}, {{nodes.Tests.exitCode}}."),
                f("op", "Condition", Kind::Select).def("contains").opts(&[
                    ("equals", "equals"),
                    ("notEquals", "does not equal"),
                    ("contains", "contains"),
                    ("notContains", "does not contain"),
                    ("matches", "matches regex"),
                    ("empty", "is empty"),
                    ("notEmpty", "is not empty"),
                    ("gt", "is greater than (number)"),
                    ("lt", "is less than (number)"),
                ]),
                f("right", "Compare with", Kind::Text).show("op", &["equals", "notEquals", "contains", "notContains", "matches", "gt", "lt"]),
            ],
        },
        NodeType {
            key: "deploy.switch",
            label: "Switch release".into(),
            group: "deploy",
            icon: "⇄",
            color: "#34d399",
            description: "Points target/current at a release, e.g. the one this run built.".into(),
            outputs: ok_err(),
            fields: vec![
                server(),
                f("base", "Target folder (holds releases/ and current)", Kind::RemoteFolder).req().def("{{release.base}}"),
                f("release", "Release", Kind::Text).def("{{release.name}}").req(),
                f("keep", "Keep releases", Kind::Number).def(5),
            ],
        },
        NodeType {
            key: "deploy.rollback",
            label: "Rollback".into(),
            group: "deploy",
            icon: "↶",
            color: "#fb923c",
            description: "Goes back to the previous release and/or runs your own rollback commands.".into(),
            outputs: ok_err(),
            fields: vec![
                server(),
                f("mode", "How", Kind::Select).def("previous").opts(&[
                    ("previous", "Switch \"current\" back to the previous release"),
                    ("command", "Run my rollback commands"),
                    ("both", "Both: switch back, then run my commands"),
                ]),
                f("base", "Target folder (holds releases/ and current)", Kind::RemoteFolder).def("{{release.base}}").show("mode", &["previous", "both"]).req(),
                f("removeFailed", "Delete the failed release", Kind::Checkbox).def(true).show("mode", &["previous", "both"]),
                f("script", "Rollback commands", Kind::Code).ph("git checkout v1.2.3\ndocker compose up -d").show("mode", &["command", "both"]).req(),
                f("cwd", "Folder for the commands (optional)", Kind::Text).show("mode", &["command", "both"]),
            ],
        },
        NodeType {
            key: "deploy.site",
            label: "Deploy site".into(),
            group: "deploy",
            icon: "🌐",
            color: "#34d399",
            description: "Deploys a site of the Sites menu (Nginx Manager) on its server: a new release, shared folders, composer / build / Laravel steps, then the switch. Rollback is one click in the Sites menu.".into(),
            outputs: ok_err(),
            fields: vec![
                server(),
                f("site", "Site", Kind::Text).req().ph("my-site").help("The site name (or one of its domains) as shown in the Sites menu."),
                f("source", "Deploy from", Kind::Select).def("configured").opts(&[
                    ("configured", "The site's own setting (Sites menu > site > Deploy)"),
                    ("local", "A folder on this machine"),
                    ("git", "Its git repository (cloned on the server)"),
                ]),
                f("folder", "Folder on this machine (optional)", Kind::Folder)
                    .show("source", &["configured", "local"])
                    .help("Empty = the folder saved in the site. The site's build folder (e.g. dist) and leave-out patterns apply."),
            ],
        },
    ];
    // keep the order of legacy NODE_TYPES (Object.keys order)
    list.shrink_to_fit();
    list
}

pub fn types() -> &'static [NodeType] {
    static TYPES: OnceLock<Vec<NodeType>> = OnceLock::new();
    TYPES.get_or_init(build_types)
}

pub fn node_type(key: &str) -> Option<&'static NodeType> {
    types().iter().find(|t| t.key == key)
}

/// "error" -> "✗" and so on, for pins and the inspector.
pub fn port_label(port: &str) -> &'static str {
    match port {
        "success" => "✓",
        "error" => "✗",
        "true" => "true",
        "false" => "false",
        _ => "",
    }
}

pub fn port_color(port: &str) -> &'static str {
    match port {
        "success" | "true" => "#4ade80",
        "error" => "#f87171",
        "false" => "#facc15",
        _ => "#94a3b8",
    }
}

// ---------- the value of a field ----------

/// A field's value in a config: null and "" mean "the default".
pub fn raw_value<'a>(cfg: &'a Value, key: &str) -> Option<&'a Value> {
    cfg.get(key).filter(|v| !v.is_null() && v.as_str() != Some(""))
}

/// The value a field has for `showIf` checks: its own, else its default, as text.
pub fn value_or_default(t: &NodeType, cfg: &Value, key: &str) -> String {
    match raw_value(cfg, key) {
        Some(Value::String(s)) => s.clone(),
        Some(v) => v.to_string(),
        None => t.field(key).map(|f| f.default_text()).unwrap_or_default(),
    }
}

pub fn field_visible(field: &Field, cfg: &Value, t: &NodeType) -> bool {
    field.show_if.iter().all(|(k, want)| {
        let v = value_or_default(t, cfg, k);
        want.iter().any(|w| *w == v)
    })
}

// ---------- helpers of the deploy nodes ----------

/// Single-quoted for a POSIX shell.
pub fn shq(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub fn lines(text: &str) -> Vec<String> {
    text.split('\n').map(|l| l.trim_end_matches('\r').trim().to_string()).filter(|l| !l.is_empty()).collect()
}

/// "node_modules", "*.log", "dist/**", "/build" -> one regex that tests a relative posix path (case-insensitive).
pub fn glob_matcher(patterns: &str) -> Option<Regex> {
    let list: Vec<String> = lines(patterns).iter().flat_map(|l| l.split(',').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect::<Vec<_>>()).collect();
    if list.is_empty() {
        return None;
    }
    let parts: Vec<String> = list
        .iter()
        .map(|pattern| {
            let anchored = pattern.starts_with('/');
            let p = pattern.trim_start_matches('/').trim_end_matches('/');
            let mut body = String::new();
            let chars: Vec<char> = p.chars().collect();
            let mut i = 0;
            while i < chars.len() {
                let c = chars[i];
                if c == '*' && chars.get(i + 1) == Some(&'*') {
                    body.push_str(".*");
                    i += 2;
                    if chars.get(i) == Some(&'/') {
                        i += 1;
                    }
                    continue;
                }
                match c {
                    '*' => body.push_str("[^/]*"),
                    '?' => body.push_str("[^/]"),
                    _ => body.push_str(&regex::escape(&c.to_string())),
                }
                i += 1;
            }
            if anchored || p.contains('/') {
                format!("^{body}(?:/.*)?$")
            } else {
                format!("(?:^|/){body}(?:/.*)?$")
            }
        })
        .collect();
    Regex::new(&format!("(?i){}", parts.join("|"))).ok()
}

/// The paths unticked in a "tree" field (one relative path per line).
pub fn unticked_set(text: &str) -> HashSet<String> {
    lines(text).iter().map(|l| l.replace('\\', "/").trim_matches('/').to_string()).filter(|l| !l.is_empty()).collect()
}

/// Whether `rel` is one of the unticked paths or inside one.
pub fn is_unticked(rel: &str, set: &HashSet<String>) -> bool {
    let mut p = rel;
    while !p.is_empty() {
        if set.contains(p) {
            return true;
        }
        p = match p.rfind('/') {
            Some(i) => &p[..i],
            None => "",
        };
    }
    false
}

/// "200", "200-299", "200,204,301-302"
pub fn status_tester(spec: &str) -> impl Fn(u32) -> bool {
    let ranges: Vec<(u32, u32)> = spec
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .filter_map(|s| {
            let mut it = s.splitn(2, '-');
            let a: u32 = it.next()?.trim().parse().ok()?;
            let b = it.next().and_then(|b| b.trim().parse().ok()).unwrap_or(a);
            Some((a, b))
        })
        .collect();
    move |code| ranges.iter().any(|(a, b)| code >= *a && code <= *b)
}

/// The server's file list ("rel|size|mtime" lines) as rel -> (size, whole seconds).
pub fn parse_remote_list(text: &str) -> HashMap<String, (u64, i64)> {
    let mut files = HashMap::new();
    for line in text.split('\n') {
        let Some(b) = line.rfind('|') else { continue };
        let Some(a) = line[..b].rfind('|') else { continue };
        if a == 0 {
            continue;
        }
        let rel = line[..a].trim_start_matches("./").to_string();
        let size: Option<u64> = line[a + 1..b].parse().ok();
        let mtime: Option<f64> = line[b + 1..].trim().parse().ok();
        if let (false, Some(size), Some(mtime)) = (rel.is_empty(), size, mtime) {
            files.insert(rel, (size, mtime.floor() as i64));
        }
    }
    files
}

pub fn switch_script(base: &str, release: &str) -> String {
    [
        format!("B={}", shq(base)),
        format!("R={}", shq(release)),
        "[ -d \"$B/releases/$R\" ] || { echo \"No release $R in $B/releases\" >&2; exit 1; }".into(),
        "ln -sfn \"$B/releases/$R\" \"$B/current\"".into(),
        "echo \"current -> releases/$R\"".into(),
    ]
    .join("\n")
}

pub fn prune_script(base: &str, keep: f64) -> String {
    let keep = if keep >= 1.0 { keep as i64 } else { 5 };
    [
        format!("B={}", shq(base)),
        format!("KEEP={keep}"),
        "CUR=$(basename \"$(readlink \"$B/current\" 2>/dev/null)\" 2>/dev/null)".into(),
        "ls -1 \"$B/releases\" | sort -r | tail -n +$((KEEP + 1)) | while IFS= read -r d; do".into(),
        "  [ \"$d\" = \"$CUR\" ] && continue".into(),
        "  rm -rf -- \"$B/releases/$d\" && echo \"removed old release $d\"".into(),
        "done".into(),
    ]
    .join("\n")
}

pub fn remote_list_script(dir: &str) -> String {
    [
        format!("cd {} 2>/dev/null || exit 3", shq(dir)),
        "if find . -maxdepth 0 -printf '' >/dev/null 2>&1; then find . -type f -printf '%P|%s|%T@\\n'".into(),
        "else find . -type f -exec stat -c '%n|%s|%Y' {} +; fi".into(),
    ]
    .join("\n")
}

pub const BOOT_SCRIPT: &str = "if [ \"$(id -u)\" = 0 ]; then systemctl enable podman-restart.service >/dev/null 2>&1\nelse systemctl --user enable podman-restart.service >/dev/null 2>&1 && { loginctl enable-linger \"$(id -un)\" >/dev/null 2>&1 || true; }\nfi && echo 'podman-restart.service enabled' || echo 'Could not enable podman-restart.service: the container will not start again after a reboot.' >&2";

pub fn format_size(n: u64) -> String {
    if n >= 1_048_576 {
        format!("{:.1} MB", n as f64 / 1_048_576.0)
    } else if n >= 1024 {
        format!("{:.0} KB", n as f64 / 1024.0)
    } else {
        format!("{n} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs() {
        let m = glob_matcher("node_modules\n*.log, /build\ndist/**").unwrap();
        assert!(m.is_match("node_modules"));
        assert!(m.is_match("a/node_modules/x.js"));
        assert!(m.is_match("x/err.LOG"));
        assert!(m.is_match("build/a"));
        assert!(!m.is_match("src/build/a"));
        assert!(m.is_match("dist/a/b"));
        assert!(!m.is_match("src/main.rs"));
        assert!(glob_matcher("  \n").is_none());
    }

    #[test]
    fn unticked() {
        let set = unticked_set("a/b\n/c/\n");
        assert!(is_unticked("a/b", &set));
        assert!(is_unticked("a/b/c.txt", &set));
        assert!(is_unticked("c", &set));
        assert!(!is_unticked("a", &set));
    }

    #[test]
    fn statuses() {
        let t = status_tester("200,301-302");
        assert!(t(200) && t(302) && !t(404) && !t(201));
        let r = status_tester("200-399");
        assert!(r(204) && !r(500));
    }

    #[test]
    fn remote_list() {
        let m = parse_remote_list("a.txt|10|1700000000.5\n./b/c|0|12\nbad\n|1|2");
        assert_eq!(m.get("a.txt"), Some(&(10, 1700000000)));
        assert_eq!(m.get("b/c"), Some(&(0, 12)));
        assert_eq!(m.len(), 2);
    }

    #[test]
    fn every_type_is_there() {
        for k in ["trigger.manual", "trigger.schedule", "trigger.watch", "local.command", "deploy.upload", "deploy.git", "deploy.docker", "deploy.podman", "ssh.command", "http.check", "logic.if", "deploy.switch", "deploy.rollback", "deploy.site", "notify.desktop"] {
            assert!(node_type(k).is_some(), "{k}");
        }
        assert_eq!(shq("it's"), "'it'\\''s'");
    }
}
