//! Parsing of kubectl / helm output (fixtures in testdata/) and the exact command lines of each action, run against
//! a fake kubectl and helm (testdata/fake-kube.sh) that record their arguments.
use super::cli::{self, Chart, Cli, LogOpts, Source, Target};
use super::model::{self, Metrics, Res, Tone};
use serde_json::Value;
use std::path::PathBuf;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/k8s/testdata")
}

fn fixture(name: &str) -> String {
    crate::os::fs::read_to_string(dir().join(name)).unwrap()
}

fn json(name: &str) -> Value {
    serde_json::from_str(&fixture(name)).unwrap()
}

fn sv(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// "now" of the fixtures: 2026-11-15 10:00:00 UTC
const NOW: i64 = 1_794_736_800;

#[test]
fn time_and_ages() {
    assert_eq!(model::parse_time("2026-11-15T10:00:00Z"), Some(NOW));
    assert_eq!(model::parse_time("2026-11-15T10:00:00.123456Z"), Some(NOW));
    assert_eq!(model::parse_time("2026-11-15T12:00:00+02:00"), Some(NOW));
    assert_eq!(model::parse_time("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(model::parse_time("nope"), None);
    assert_eq!(model::human(45), "45s");
    assert_eq!(model::human(200), "3m20s");
    assert_eq!(model::human(25 * 60), "25m");
    assert_eq!(model::human(5 * 3600 + 12 * 60), "5h12m");
    assert_eq!(model::human(20 * 3600), "20h");
    assert_eq!(model::human(3 * 86400 + 4 * 3600), "3d4h");
    assert_eq!(model::human(120 * 86400), "120d");
    assert_eq!(model::human(3 * 365 * 86400 + 20 * 86400), "3y20d");
    assert_eq!(model::age("2026-11-15T08:00:00Z", NOW), "120m");
}

#[test]
fn pods_table() {
    let res = Res::builtin("pods").unwrap();
    let mut m = Metrics::default();
    m.pods = model::parse_top_pods(&fixture("top-pods.txt"), false, "shop");
    let rows = model::rows(&res, &json("pods.json"), false, &m, NOW);
    let cols = model::columns(&res, false);
    assert_eq!(cols.iter().map(|c| c.0).collect::<Vec<_>>(), ["Name", "Ready", "Status", "Restarts", "CPU", "Memory", "Node", "IP", "Age"]);
    assert_eq!(rows.len(), 9);
    for r in &rows {
        assert_eq!(r.cells.len(), cols.len(), "{}", r.name);
    }
    let by = |n: &str| rows.iter().find(|r| r.name == n).unwrap();
    let web = by("web-7d4b9c8f6-x2k4p");
    assert_eq!(&web.cells[1..4], &["2/2", "Running", "0"]);
    assert_eq!(web.tone(2), Some(Tone::Good));
    assert!(web.cells[4].ends_with("12m"), "{}", web.cells[4]);
    assert!(web.cells[5].ends_with("64Mi"));
    assert_eq!(web.cells[8], "120m");
    let api = by("api-5f6c7d8e9-abcde");
    assert_eq!(api.cells[1], "0/1");
    assert_eq!(api.cells[2], "CrashLoopBackOff");
    assert_eq!(api.cells[3], "7 (10m ago)");
    assert_eq!(api.tone(2), Some(Tone::Bad));
    assert_eq!(api.tone(3), Some(Tone::Bad));
    assert_eq!(by("worker-6b5d4c3b2-zzz11").cells[2], "ImagePullBackOff");
    assert_eq!(by("worker-6b5d4c3b2-zzz11").cells[7], "<none>");
    assert_eq!(by("migrate-29k3l").cells[2], "Completed");
    assert_eq!(by("migrate-29k3l").tone(2), Some(Tone::Muted));
    assert_eq!(by("cache-0").cells[2], "Pending");
    assert_eq!(by("cache-0").tone(2), Some(Tone::Warn));
    assert_eq!(by("setup-xyz").cells[2], "Init:1/2");
    assert_eq!(by("old-abc").cells[2], "Terminating");
    assert_eq!(by("db-0").tone(3), Some(Tone::Warn));
    // the busiest pod has a full bar
    assert!(by("db-0").cells[4].starts_with("█████"));
    // all namespaces: a Namespace column after the name
    let rows = model::rows(&res, &json("pods.json"), true, &Metrics::default(), NOW);
    assert_eq!(rows[0].cells[1], "shop");
    assert_eq!(rows[0].cells.len(), model::columns(&res, true).len());
    let info = model::pod_info(&json("pods.json")["items"][0]);
    assert_eq!(info.containers, ["web", "sidecar"]);
    assert_eq!(info.ports, [("web".to_string(), 8080, "http".to_string())]);
}

#[test]
fn workload_tables() {
    let now = NOW;
    let m = Metrics::default();
    let d = model::rows(&Res::builtin("deployments").unwrap(), &json("deployments.json"), false, &m, now);
    assert_eq!(&d[0].cells[..4], &["web", "2/2", "2", "2"]);
    assert_eq!(d[0].tone(1), Some(Tone::Good));
    assert_eq!(d[1].cells[1], "0/1");
    assert_eq!(d[1].tone(1), Some(Tone::Bad));
    assert_eq!(d[2].tone(1), Some(Tone::Warn));
    assert_eq!(d[0].cells[4], "ghcr.io/acme/web:1.4");
    let s = model::rows(&Res::builtin("statefulsets").unwrap(), &json("statefulsets.json"), false, &m, now);
    assert_eq!(s[1].cells[1], "0/1");
    let ds = model::rows(&Res::builtin("daemonsets").unwrap(), &json("daemonsets.json"), false, &m, now);
    assert_eq!(&ds[0].cells[1..6], &["3", "3", "3", "3", "3"]);
    let rs = model::rows(&Res::builtin("replicasets").unwrap(), &json("replicasets.json"), false, &m, now);
    assert_eq!(rs[0].cells[4], "deployment/web");
    let j = model::rows(&Res::builtin("jobs").unwrap(), &json("jobs.json"), false, &m, now);
    assert_eq!(&j[0].cells[1..4], &["Complete", "1/1", "42s"]);
    assert_eq!(j[1].cells[1], "Failed");
    assert_eq!(j[1].tone(1), Some(Tone::Bad));
    let cj = model::rows(&Res::builtin("cronjobs").unwrap(), &json("cronjobs.json"), false, &m, now);
    assert_eq!(&cj[0].cells[1..5], &["0 * * * *", "False", "0", "60m"]);
    assert_eq!(cj[1].cells[2], "True");
    assert_eq!(cj[1].cells[4], "<none>");
}

#[test]
fn network_config_storage_tables() {
    let m = Metrics::default();
    let s = model::rows(&Res::builtin("services").unwrap(), &json("services.json"), false, &m, NOW);
    assert_eq!(&s[0].cells[1..5], &["ClusterIP", "10.96.12.4", "<none>", "80/TCP"]);
    assert_eq!(s[1].cells[4], "8080:30080/TCP");
    assert_eq!(s[2].cells[3], "<pending>");
    let i = model::rows(&Res::builtin("ingresses").unwrap(), &json("ingresses.json"), false, &m, NOW);
    assert_eq!(&i[0].cells[1..5], &["nginx", "shop.example.com,api.example.com", "172.18.0.10", "80, 443"]);
    let c = model::rows(&Res::builtin("configmaps").unwrap(), &json("configmaps.json"), false, &m, NOW);
    assert_eq!(c[0].cells[1], "2");
    let sec = model::rows(&Res::builtin("secrets").unwrap(), &json("secrets.json"), false, &m, NOW);
    assert_eq!(&sec[0].cells[1..3], &["Opaque", "3"]);
    let pvc = model::rows(&Res::builtin("persistentvolumeclaims").unwrap(), &json("persistentvolumeclaims.json"), false, &m, NOW);
    assert_eq!(&pvc[0].cells[1..6], &["Bound", "pvc-1a2b3c", "10Gi", "RWO", "standard"]);
    assert_eq!(pvc[1].tone(1), Some(Tone::Warn));
    let pv = model::rows(&Res::builtin("persistentvolumes").unwrap(), &json("persistentvolumes.json"), true, &m, NOW);
    // cluster-scoped: no Namespace column even for all namespaces
    assert_eq!(&pv[0].cells[1..6], &["10Gi", "RWO", "Delete", "Bound", "shop/data-db-0"]);
}

#[test]
fn nodes_events_crds() {
    let mut m = Metrics::default();
    m.nodes = model::parse_top_nodes(&fixture("top-nodes.txt"));
    assert_eq!(m.nodes["kind-worker"], model::NodeUse { cpu_m: 1850, cpu_pct: 92, mem: 2900 * 1048576, mem_pct: 76 });
    let n = model::rows(&Res::builtin("nodes").unwrap(), &json("nodes.json"), false, &m, NOW);
    assert_eq!(&n[0].cells[1..3], &["Ready", "control-plane"]);
    assert_eq!(n[0].tone(1), Some(Tone::Good));
    assert_eq!(n[1].cells[2], "<none>");
    assert!(n[1].cells[3].ends_with("92%"));
    assert_eq!(n[1].tone(3), Some(Tone::Bad));
    assert_eq!(n[1].tone(4), Some(Tone::Warn));
    assert_eq!(n[2].cells[1], "Ready,SchedulingDisabled");
    assert_eq!(n[2].tone(1), Some(Tone::Warn));
    assert_eq!(n[3].cells[1], "NotReady");
    assert_eq!(n[3].tone(1), Some(Tone::Bad));
    assert_eq!(n[3].cells[3], "");
    assert_eq!(&n[0].cells[5..7], &["v1.31.2", "172.18.0.2"]);
    let e = model::rows(&Res::builtin("events").unwrap(), &json("events.json"), false, &Metrics::default(), NOW);
    // newest first
    assert_eq!(e[0].cells[2], "BackOff");
    assert_eq!(&e[0].cells[1..], &["Warning", "BackOff", "pod/api-5f6c7d8e9-abcde", "Back-off restarting failed container api in pod api-5f6c7d8e9-abcde", "42", "5m"]);
    assert_eq!(e[0].tone(1), Some(Tone::Warn));
    let text = model::events_text(&json("events.json"), NOW);
    assert!(text.starts_with("TYPE"));
    assert!(text.lines().nth(1).unwrap().contains("ScalingReplicaSet"));
    assert!(text.lines().last().unwrap().contains("BackOff"));
    assert_eq!(model::events_text(&serde_json::json!({"items": []}), NOW), "No events for this object (events are kept about an hour).");
    let c = model::rows(&Res::builtin("customresourcedefinitions").unwrap(), &json("customresourcedefinitions.json"), false, &Metrics::default(), NOW);
    assert_eq!(&c[0].cells[..5], &["certificates.cert-manager.io", "cert-manager.io", "Certificate", "Namespaced", "v1"]);
    let custom = Res { resource: "certificates.cert-manager.io".into(), kind: "Certificate".into(), label: "Certificate".into(), namespaced: true };
    assert!(custom.custom());
    let cr = model::rows(&custom, &json("certificates.cert-manager.io.json"), false, &Metrics::default(), NOW);
    assert_eq!(cr[0].cells[1], "Ready=True (Ready)");
    assert_eq!(cr[1].tone(1), Some(Tone::Bad));
    let ns = model::rows(&Res::builtin("namespaces").unwrap(), &json("namespaces.json"), false, &Metrics::default(), NOW);
    assert_eq!(ns[4].tone(1), Some(Tone::Warn));
    assert_eq!(model::namespace_names(&json("namespaces.json")), ["default", "kube-system", "monitoring", "old-team", "shop"]);
}

#[test]
fn every_kind_has_matching_columns() {
    for k in model::KINDS {
        let res = Res::builtin(k.0).unwrap();
        let file = format!("{}.json", k.0);
        let rows = model::rows(&res, &json(&file), true, &Metrics::default(), NOW);
        assert!(!rows.is_empty(), "{file}");
        for r in rows {
            assert_eq!(r.cells.len(), model::columns(&res, true).len(), "{} {}", k.0, r.name);
        }
    }
}

#[test]
fn top_output() {
    assert_eq!(model::parse_cpu("250m"), 250);
    assert_eq!(model::parse_cpu("2"), 2000);
    assert_eq!(model::parse_cpu("1500000n"), 1);
    assert_eq!(model::parse_mem("245Mi"), 245 * 1048576);
    assert_eq!(model::parse_mem("1Gi"), 1073741824);
    assert_eq!(model::parse_mem("1000k"), 1_000_000);
    let all = model::parse_top_pods(&fixture("top-pods-all.txt"), true, "");
    assert_eq!(all[&("kube-system".to_string(), "coredns-5d78c9869d-abcd1".to_string())], (3, 18 * 1048576));
    let one = model::parse_top_pods(&fixture("top-pods.txt"), false, "shop");
    assert_eq!(one.len(), 5);
    assert_eq!(one[&("shop".to_string(), "db-0".to_string())], (250, 512 * 1048576));
    assert_eq!(model::fmt_cpu(250), "250m");
    assert_eq!(model::fmt_cpu(1850), "1.85");
    assert_eq!(model::fmt_cpu(2000), "2");
    assert_eq!(model::fmt_bytes(512 * 1048576), "512Mi");
    assert_eq!(model::fmt_bytes(1536 * 1048576), "1.5Gi");
    assert_eq!(model::bar(0.5, 4), "██░░");
    assert_eq!(model::bar(2.0, 3), "███");
    assert!(cli::friendly_error("error: Metrics API not available").contains("metrics-server"));
}

#[test]
fn contexts_secrets_yaml() {
    let (ctx, cur) = model::contexts(&json("config.json"));
    assert_eq!(cur, "kind-dev");
    assert_eq!(ctx.len(), 2);
    assert_eq!(ctx[0], model::Context { name: "kind-dev".into(), cluster: "kind-dev".into(), user: "kind-dev".into(), namespace: "shop".into() });
    assert_eq!(ctx[1].namespace, "");
    let sec = &json("secrets.json")["items"][0];
    assert_eq!(model::secret_values(sec), [("password".to_string(), "s3cr3t-pass".to_string()), ("url".to_string(), "postgres://app:s3cr3t@db:5432/shop".to_string()), ("username".to_string(), "app".to_string())]);
    let hidden = model::secret_text(sec, false);
    assert!(!hidden.contains("s3cr3t"));
    assert!(hidden.contains("password: •••••••• (11 bytes)"));
    assert!(model::secret_text(sec, true).contains("password: s3cr3t-pass"));
    let cm = model::configmap_text(&json("configmaps.json")["items"][0]);
    assert!(cm.contains("LOG_LEVEL: info"));
    assert!(cm.contains("nginx.conf:\n    server {"));
    let y = model::strip_managed_fields(&fixture("pod.yaml"));
    assert!(!y.contains("managedFields") && !y.contains("fieldsV1") && !y.contains("kube-controller-manager"));
    assert!(y.contains("  labels:\n    app: web\n  name: web-7d4b9c8f6-x2k4p\n  namespace: shop\nspec:"));
    assert_eq!(model::check_yaml(&y), Ok(1));
    assert_eq!(model::check_yaml("a: 1\n---\nb: 2\n"), Ok(2));
    assert!(model::check_yaml("a: [1\n").is_err());
}

#[test]
fn forward_targets_and_ports() {
    let t = model::forward_targets(&json("pods,services.json"));
    // services first, then the running pods
    assert_eq!(t[0].kind, "service");
    assert!(t.iter().all(|x| x.kind != "pod" || !x.name.starts_with("cache")));
    let web = t.iter().find(|x| x.kind == "service" && x.name == "web").unwrap();
    assert_eq!(web.ports, [80]);
    assert_eq!(web.label(false), "service web  (80)");
    let pod = t.iter().find(|x| x.name == "web-7d4b9c8f6-x2k4p").unwrap();
    assert_eq!(pod.ports, [8080]);
    assert_eq!(pod.label(true), "pod shop/web-7d4b9c8f6-x2k4p  (8080)");
    assert_eq!(model::default_local_port(80), 8080);
    assert_eq!(model::default_local_port(5432), 5432);
    assert_eq!(model::forwarding_port("Forwarding from 127.0.0.1:8080 -> 80"), Some(8080));
    assert_eq!(model::forwarding_port("Handling connection for 8080"), None);
}

#[test]
fn helm_parsing() {
    let r = model::parse_releases(&fixture("helm-list.json")).unwrap();
    assert_eq!(r.len(), 4);
    assert_eq!(r[0], model::Release { name: "shop".into(), namespace: "shop".into(), revision: 4, updated: "2026-11-14 18:22".into(), status: "deployed".into(), chart: "shop-1.4.2".into(), app_version: "1.4".into() });
    assert_eq!(r[0].chart_name(), "shop");
    assert_eq!(r[1].chart_name(), "ingress-nginx");
    assert_eq!(r[3].chart_name(), "cert-manager-v1.16.1");
    assert_eq!(r[2].tone(), Tone::Bad);
    assert_eq!(r[3].tone(), Tone::Warn);
    assert_eq!(model::parse_releases("[]").unwrap(), vec![]);
    assert!(model::parse_releases("Error: boom").is_err());
    let h = model::parse_history(&fixture("helm-history.json")).unwrap();
    assert_eq!(h.len(), 4);
    assert_eq!(h[0].revision, 1);
    assert_eq!(h[0].updated, "2026-11-01 10:00");
    assert_eq!(h[3].status, "deployed");
    assert!(model::history_text(&h).lines().nth(4).unwrap().contains("Upgrade complete"));
    assert_eq!(model::parse_repos(&fixture("helm-repos.json"))[1], ("jetstack".to_string(), "https://charts.jetstack.io".to_string()));
    assert!(model::parse_repos("Error: no repositories to show").is_empty());
    assert_eq!(model::parse_search(&fixture("helm-search.json"))[0].0, "bitnami/nginx");
    assert!(model::valid_name("my-app.v2"));
    assert!(!model::valid_name("My_App"));
    assert!(!model::valid_name("-x"));
}

#[test]
fn command_lines() {
    let t = Target { kubeconfig: Some("/k/c.yaml".into()), context: Some("prod".into()) };
    assert_eq!(t.kubectl(), ["--kubeconfig=/k/c.yaml", "--context=prod"]);
    assert_eq!(t.helm(), ["--kubeconfig=/k/c.yaml", "--kube-context=prod"]);
    assert!(Target::default().kubectl().is_empty());
    assert_eq!(cli::get_list("pods", "shop", true), sv(&["get", "pods", "-o", "json", "--request-timeout=20s", "--namespace=shop"]));
    assert_eq!(cli::get_list("pods", "", true), sv(&["get", "pods", "-o", "json", "--request-timeout=20s", "--all-namespaces"]));
    assert_eq!(cli::get_list("nodes", "shop", false), sv(&["get", "nodes", "-o", "json", "--request-timeout=20s"]));
    assert_eq!(cli::describe("deployments", "web", "shop"), sv(&["describe", "deployments", "web", "--request-timeout=20s", "--namespace=shop"]));
    assert_eq!(cli::describe("nodes", "n1", ""), sv(&["describe", "nodes", "n1", "--request-timeout=20s"]));
    assert_eq!(cli::object_events("Pod", "web-1", "shop"), sv(&["get", "events", "-o", "json", "--request-timeout=20s", "--field-selector=involvedObject.name=web-1,involvedObject.kind=Pod", "--namespace=shop"]));
    assert_eq!(cli::get_yaml("pods", "web-1", "shop"), sv(&["get", "pods", "web-1", "-o", "yaml", "--show-managed-fields=false", "--request-timeout=20s", "--namespace=shop"]));
    let o = LogOpts { container: "web".into(), follow: true, previous: false, timestamps: true, tail: Some(500) };
    assert_eq!(cli::logs("web-1", "shop", &o), sv(&["logs", "web-1", "--namespace=shop", "--container=web", "--follow", "--timestamps", "--tail=500"]));
    let o = LogOpts { container: String::new(), follow: true, previous: true, timestamps: false, tail: None };
    assert_eq!(cli::logs("web-1", "shop", &o), sv(&["logs", "web-1", "--namespace=shop", "--previous"]));
    assert_eq!(cli::exec("web-1", "shop", "web", ""), sv(&["exec", "-i", "-t", "--namespace=shop", "web-1", "--container=web", "--", "sh", "-c", cli::AUTO_SHELL]));
    assert_eq!(cli::exec("web-1", "shop", "", "ls /"), sv(&["exec", "-i", "-t", "--namespace=shop", "web-1", "--", "sh", "-c", "ls /"]));
    assert_eq!(cli::delete("pods", "web-1", "shop"), sv(&["delete", "pods", "web-1", "--wait=false", "--namespace=shop"]));
    assert_eq!(cli::delete("persistentvolumes", "pv1", ""), sv(&["delete", "persistentvolumes", "pv1", "--wait=false"]));
    assert_eq!(cli::scale("deployments", "web", "shop", 3), sv(&["scale", "deployments/web", "--replicas=3", "--namespace=shop"]));
    assert_eq!(cli::rollout("restart", "deployments", "web", "shop", 0), sv(&["rollout", "restart", "deployments/web", "--namespace=shop"]));
    assert_eq!(cli::rollout("status", "statefulsets", "db", "shop", 0), sv(&["rollout", "status", "statefulsets/db", "--namespace=shop", "--watch=false"]));
    assert_eq!(cli::rollout("history", "deployments", "web", "shop", 0), sv(&["rollout", "history", "deployments/web", "--namespace=shop"]));
    assert_eq!(cli::rollout("undo", "deployments", "web", "shop", 2), sv(&["rollout", "undo", "deployments/web", "--namespace=shop", "--to-revision=2"]));
    assert_eq!(cli::rollout("undo", "deployments", "web", "shop", 0), sv(&["rollout", "undo", "deployments/web", "--namespace=shop"]));
    assert_eq!(cli::diff(&Source::File("/t/e.yaml".into())), sv(&["diff", "-f", "/t/e.yaml"]));
    assert_eq!(cli::apply(&Source::File("/t/e.yaml".into()), true), sv(&["apply", "-f", "/t/e.yaml", "--dry-run=server"]));
    assert_eq!(cli::apply(&Source::Dir { path: "/m".into(), recursive: true }, false), sv(&["apply", "-f", "/m", "-R"]));
    assert_eq!(cli::apply(&Source::Kustomize("/k".into()), false), sv(&["apply", "-k", "/k"]));
    assert_eq!(cli::diff(&Source::Kustomize("/k".into())), sv(&["diff", "-k", "/k"]));
    assert_eq!(cli::top_pods(""), sv(&["top", "pods", "--no-headers", "--request-timeout=20s", "--all-namespaces"]));
    assert_eq!(cli::top_nodes(), sv(&["top", "nodes", "--no-headers", "--request-timeout=20s"]));
    assert_eq!(cli::port_forward("service/web", "shop", 8080, 80), sv(&["port-forward", "--namespace=shop", "service/web", "8080:80", "--address=127.0.0.1"]));
    assert_eq!(cli::forward_targets("shop"), sv(&["get", "pods,services", "-o", "json", "--request-timeout=20s", "--namespace=shop"]));
    // helm
    assert_eq!(cli::helm_list(""), sv(&["list", "--output", "json", "--all-namespaces", "--all"]));
    assert_eq!(cli::helm_list("shop"), sv(&["list", "--output", "json", "--namespace=shop", "--all"]));
    assert_eq!(cli::helm_status("shop", "shop"), sv(&["status", "shop", "--namespace=shop"]));
    assert_eq!(cli::helm_values("shop", "shop", true), sv(&["get", "values", "shop", "--namespace=shop", "--output", "yaml", "--all"]));
    assert_eq!(cli::helm_history("shop", "shop"), sv(&["history", "shop", "--namespace=shop", "--output", "json", "--max=50"]));
    assert_eq!(cli::helm_rollback("shop", "shop", 3), sv(&["rollback", "shop", "3", "--namespace=shop", "--wait=false"]));
    assert_eq!(cli::helm_uninstall("shop", "shop"), sv(&["uninstall", "shop", "--namespace=shop"]));
    let c = Chart { release: "shop".into(), chart: "acme/shop".into(), namespace: "shop".into(), version: " 1.5.0 ".into(), values: vec!["/t/v.yaml".into(), "/t/inline.yaml".into()], reuse_values: true, create_namespace: false };
    assert_eq!(cli::helm_upgrade(&c), sv(&["upgrade", "shop", "acme/shop", "--namespace=shop", "--version=1.5.0", "--reuse-values", "--values", "/t/v.yaml", "--values", "/t/inline.yaml"]));
    let c = Chart { release: "web".into(), chart: "bitnami/nginx".into(), namespace: "web".into(), create_namespace: true, ..Default::default() };
    assert_eq!(cli::helm_install(&c), sv(&["install", "web", "bitnami/nginx", "--namespace=web", "--create-namespace"]));
    assert_eq!(cli::helm_repo_add("bitnami", "https://charts.bitnami.com/bitnami"), sv(&["repo", "add", "bitnami", "https://charts.bitnami.com/bitnami"]));
    assert_eq!(cli::helm_repo_update(), sv(&["repo", "update"]));
    assert_eq!(cli::helm_repo_remove("bitnami"), sv(&["repo", "remove", "bitnami"]));
    assert_eq!(cli::helm_search("nginx"), sv(&["search", "repo", "nginx", "--output", "json"]));
    // the target flags go before the subcommand (never after the -- of an exec)
    let k = Cli { program: "kubectl".into(), globals: t.kubectl() };
    assert_eq!(k.argv(&cli::exec("p", "ns", "", "")), sv(&["kubectl", "--kubeconfig=/k/c.yaml", "--context=prod", "exec", "-i", "-t", "--namespace=ns", "p", "--", "sh", "-c", cli::AUTO_SHELL]));
    assert_eq!(cli::shell_line(&sv(&["kubectl", "exec", "--", "sh", "-c", "it's"])), r#"kubectl exec -- sh -c 'it'\''s'"#);
}

/// A folder with `kubectl` and `helm` wrappers around testdata/fake-kube.sh, logging to calls.log. (The script runs
/// through bash: a checkout on NTFS / exFAT keeps no execute bit.)
fn fake_bin() -> (PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let d = std::env::temp_dir().join(format!("nxk8s-test-{}-{}", std::process::id(), crate::agents::uuid()));
    crate::os::fs::create_dir_all(&d).unwrap();
    let log = d.join("calls.log");
    for tool in ["kubectl", "helm"] {
        let p = d.join(tool);
        crate::os::fs::write(&p, format!("#!/bin/sh\nFAKE_K8S_DIR='{}' FAKE_K8S_LOG='{}' exec /bin/bash '{}/fake-kube.sh' {tool} \"$@\"\n", dir().display(), log.display(), dir().display())).unwrap();
        crate::os::fs::set_permissions(&p, crate::os::fs::Permissions::from_mode(0o755)).unwrap();
    }
    (d, log)
}

#[test]
fn fake_cli_round_trip() {
    let (d, log) = fake_bin();
    let t = Target { kubeconfig: None, context: Some("kind-dev".into()) };
    let k = Cli { program: d.join("kubectl").to_string_lossy().into_owned(), globals: t.kubectl() };
    let h = Cli { program: d.join("helm").to_string_lossy().into_owned(), globals: t.helm() };
    let cfg: Value = serde_json::from_str(&k.text(&cli::config_view()).unwrap()).unwrap();
    assert_eq!(model::contexts(&cfg).1, "kind-dev");
    let pods: Value = serde_json::from_str(&k.text(&cli::get_list("pods", "shop", true)).unwrap()).unwrap();
    assert_eq!(model::rows(&Res::builtin("pods").unwrap(), &pods, false, &Metrics::default(), NOW).len(), 9);
    let err = k.text(&cli::get_list("widgets.example.com", "shop", true)).unwrap_err();
    assert!(err.contains("CRD that is not installed"), "{err}");
    let diff = k.run(&cli::diff(&Source::File("/x.yaml".into()))).unwrap();
    assert_eq!(diff.code, 1);
    assert!(diff.stdout.contains("+  replicas: 3"));
    assert_eq!(k.text(&cli::scale("deployments", "web", "shop", 3)).unwrap().trim(), "deployments/web scaled");
    let rel = model::parse_releases(&h.text(&cli::helm_list("")).unwrap()).unwrap();
    assert_eq!(rel.len(), 4);
    assert!(h.text(&cli::helm_rollback("shop", "shop", 2)).unwrap().contains("success"));
    // a streamed command: lines arrive as they are printed
    let mut child = k.spawn(&cli::port_forward("pod/web-1", "shop", 18080, 8080)).unwrap();
    let out = child.stdout.take().unwrap();
    let mut first = String::new();
    cli::read_lines(std::io::Read::take(out, 40), |l| {
        if first.is_empty() {
            first = l.to_string()
        }
    });
    assert_eq!(model::forwarding_port(&first), Some(18080));
    let _ = child.kill();
    let _ = child.wait();
    let calls = crate::os::fs::read_to_string(&log).unwrap();
    let lines: Vec<&str> = calls.lines().collect();
    assert_eq!(lines[0], "kubectl --context=kind-dev config view -o json");
    assert_eq!(lines[1], "kubectl --context=kind-dev get pods -o json --request-timeout=20s --namespace=shop");
    assert!(lines.contains(&"kubectl --context=kind-dev scale deployments/web --replicas=3 --namespace=shop"));
    assert!(lines.contains(&"helm --kube-context=kind-dev list --output json --all-namespaces --all"));
    assert!(lines.contains(&"helm --kube-context=kind-dev rollback shop 2 --namespace=shop --wait=false"));
    assert!(lines.contains(&"kubectl --context=kind-dev port-forward --namespace=shop pod/web-1 18080:8080 --address=127.0.0.1"));
    let _ = crate::os::fs::remove_dir_all(&d);
}

#[test]
fn phone_columns_and_sorting() {
    use super::browser::{narrow_cols, sort_key};
    let pods = model::columns(&Res::builtin("pods").unwrap(), true);
    let keep: Vec<&str> = narrow_cols(&pods).iter().map(|i| pods[*i].0).collect();
    assert_eq!(keep, ["Name", "Status", "Age"]);
    let cm = model::columns(&Res::builtin("configmaps").unwrap(), true);
    assert_eq!(narrow_cols(&cm).iter().map(|i| cm[*i].0).collect::<Vec<_>>(), ["Name", "Data", "Age"]);
    // ages sort by duration, counts by number, the rest by text
    assert!(sort_key("45s") < sort_key("3m20s"));
    assert!(sort_key("3m20s") < sort_key("2h"));
    assert!(sort_key("23h") < sort_key("3d4h"));
    assert!(sort_key("7 (10m ago)") > sort_key("1 (24h ago)"));
    assert!(sort_key("██░░░ 250m") > sort_key("█░░░░ 48m"));
    assert!(sort_key("10") > sort_key("9"));
    assert!(sort_key("█ 1.5Gi") > sort_key("█ 512Mi"));
    assert!(sort_key("1850m") > sort_key("250m"));
    assert!(sort_key("api") < sort_key("Web"));
    // headers keep their room
    let d = model::columns(&Res::builtin("daemonsets").unwrap(), false);
    assert!(d.iter().all(|c| c.1 >= c.0.len() as f32 * 8.5 + 30.0));
}
