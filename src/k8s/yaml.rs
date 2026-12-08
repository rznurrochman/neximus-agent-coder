//! The YAML tab: a resource as YAML (managed fields stripped) in an editor, `kubectl diff` before applying, apply or
//! a server-side dry run; a manifest file, a folder or a kustomization from disk.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::cli::{self, Source};
use super::model;
use super::state::{self, w};
use crate::app;
use crate::rt;
use crate::ui;
use std::cell::RefCell;

/// Where the text of the editor came from.
#[derive(Clone, Debug, PartialEq)]
enum Origin {
    New,
    Resource { resource: String, kind: String, name: String, ns: String },
    File(String),
}

thread_local! {
    static ORIGIN: RefCell<Origin> = const { RefCell::new(Origin::New) };
}

const TEMPLATE: &str = "# A manifest to apply (kubectl apply -f). Several documents can be separated by ---\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: example\n  namespace: default\ndata:\n  hello: world\n";

pub fn build() {
    state::use_yaml(w("y-editor"));
    state::set_editor(w("y-editor"), TEMPLATE, false);
    rt::on_arg("k8s.y", |a, _| act(a));
    // a folder with a kustomization file is applied with -k
    ui::on_text_committed(w("y-path"), |p| guess_kustomize(&p));
}

fn guess_kustomize(path: &str) {
    let p = std::path::Path::new(path.trim());
    if p.nx_is_dir() {
        let k = ["kustomization.yaml", "kustomization.yml", "Kustomization"].iter().any(|f| p.join(f).nx_is_file());
        crate::views::services::linux::widgets::set_checked(w("y-kustomize"), k);
    } else {
        crate::views::services::linux::widgets::set_checked(w("y-kustomize"), false);
    }
}

fn set_title(t: &str) {
    ui::set_text(w("y-title"), t);
}

fn output(title: &str, text: &str) {
    ui::set_text(w("y-outtitle"), title);
    state::set_editor(w("y-out"), text, false);
}

pub fn new_manifest() {
    ORIGIN.with(|o| *o.borrow_mut() = Origin::New);
    set_title("New manifest");
    state::set_editor(w("y-editor"), TEMPLATE, false);
    output("Output", "");
}

/// Loads an object as YAML into the editor.
pub fn load_resource(resource: &str, kind: &str, name: &str, ns: &str) {
    let origin = Origin::Resource { resource: resource.into(), kind: kind.into(), name: name.into(), ns: ns.into() };
    ORIGIN.with(|o| *o.borrow_mut() = origin);
    let title = if ns.is_empty() { format!("{kind} {name}") } else { format!("{kind} {ns}/{name}") };
    set_title(&format!("{title} (loading…)"));
    state::run_kubectl(cli::get_yaml(resource, name, ns), move |r| match r {
        Ok(y) => {
            set_title(&title);
            state::set_editor(w("y-editor"), &model::strip_managed_fields(&y), false);
            output("Output", "Edit the YAML, then Diff to see what changes, Dry run to let the API server check it, Apply to save it.");
        }
        Err(e) => {
            set_title(&title);
            output("Error", &e);
        }
    });
}

fn editor_source() -> Option<Source> {
    let text = ui::editor_text(w("y-editor"));
    if text.trim().is_empty() {
        crate::views::toast_error("The editor is empty.");
        return None;
    }
    if let Err(e) = model::check_yaml(&text) {
        output("YAML error", &format!("The YAML does not parse: {e}"));
        return None;
    }
    match state::write_temp("edit.yaml", &text) {
        Ok(p) => Some(Source::File(p)),
        Err(e) => {
            crate::views::toast_error(&e);
            None
        }
    }
}

fn disk_source() -> Option<Source> {
    let path = ui::input_text(w("y-path")).trim().to_string();
    if path.is_empty() {
        crate::views::toast_error("Type or pick a file or a folder first.");
        return None;
    }
    let p = std::path::Path::new(&path);
    if !p.nx_exists() {
        crate::views::toast_error(&format!("{path} does not exist."));
        return None;
    }
    Some(if state::checked(w("y-kustomize")) {
        if !p.nx_is_dir() {
            crate::views::toast_error("Kustomize needs a folder with a kustomization.yaml.");
            return None;
        }
        Source::Kustomize(path)
    } else if p.nx_is_dir() {
        Source::Dir { path, recursive: state::checked(w("y-recursive")) }
    } else {
        Source::File(path)
    })
}

fn describe(src: &Source) -> String {
    match src {
        Source::File(p) if p.starts_with(&state::temp_dir().to_string_lossy().to_string()) => "the editor".into(),
        Source::File(p) => p.clone(),
        Source::Dir { path, recursive } => format!("{path}{}", if *recursive { " (with subfolders)" } else { "" }),
        Source::Kustomize(p) => format!("{p} (kustomize)"),
    }
}

fn diff(src: Source) {
    let Some(k) = state::kubectl() else { return };
    output("Diff", "running kubectl diff…");
    let what = describe(&src);
    state::job(move || k.run(&cli::diff(&src)), move |r| match r {
        // kubectl diff: 0 no differences, 1 differences, more: an error
        Ok(o) if o.code == 0 => output("Diff", &format!("No differences: the cluster already matches {what}.")),
        Ok(o) if o.code == 1 => output(&format!("Diff of {what} (- in the cluster, + after apply)"), &o.stdout),
        Ok(o) => output("Diff failed", &cli::friendly_error(&o.message())),
        Err(e) => output("Diff failed", &e),
    });
}

fn apply(src: Source, dry: bool) {
    let what = describe(&src);
    let Some(k) = state::kubectl() else { return };
    let ctx = state::st(|s| s.context.clone());
    if !dry && !ui::confirm(app::window(), "Apply", &format!("Apply {what} to the cluster of context {ctx}?")) {
        return;
    }
    output(if dry { "Dry run" } else { "Apply" }, "running…");
    state::job(move || k.run(&cli::apply(&src, dry)), move |r| {
        let title = if dry { "Dry run (server): nothing was saved" } else { "Apply" };
        match r {
            Ok(o) if o.ok() => {
                output(title, &format!("{}{}", o.stdout, o.stderr));
                if !dry {
                    crate::views::toast("Applied");
                    super::browser::refresh();
                }
            }
            Ok(o) => output(&format!("{title}: failed"), &cli::friendly_error(&o.message())),
            Err(e) => output(&format!("{title}: failed"), &e),
        }
    });
}

fn act(a: &str) {
    match a {
        "reload" => match ORIGIN.with(|o| o.borrow().clone()) {
            Origin::Resource { resource, kind, name, ns } => load_resource(&resource, &kind, &name, &ns),
            Origin::File(p) => open_file(&p),
            Origin::New => crate::views::toast("This manifest is not in the cluster yet."),
        },
        "diff" => {
            if let Some(s) = editor_source() {
                diff(s)
            }
        }
        "dry" => {
            if let Some(s) = editor_source() {
                apply(s, true)
            }
        }
        "apply" => {
            if let Some(s) = editor_source() {
                apply(s, false)
            }
        }
        "open" => {
            if let Some(p) = state::pick_file("Open a manifest", None) {
                open_file(&p);
            }
        }
        "save" => {
            let name = match ORIGIN.with(|o| o.borrow().clone()) {
                Origin::Resource { kind, name, .. } => format!("{}-{name}.yaml", kind.to_lowercase()),
                Origin::File(p) => std::path::Path::new(&p).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default(),
                Origin::New => "manifest.yaml".into(),
            };
            if let Some(p) = state::pick_file("Save the manifest", Some(&name)) {
                match crate::os::fs::write(&p, ui::editor_text(w("y-editor"))) {
                    Ok(()) => crate::views::toast(&format!("Saved {p}")),
                    Err(e) => crate::views::toast_error(&format!("Cannot save {p}: {e}")),
                }
            }
        }
        "new" => new_manifest(),
        "pickfile" => {
            if let Some(p) = state::pick_file("A manifest to apply", None) {
                ui::set_input_text(w("y-path"), &p);
                guess_kustomize(&p);
            }
        }
        "pickdir" => {
            if let Some(p) = crate::views::pick_folder("A folder of manifests or a kustomization", &crate::store::home().to_string_lossy()) {
                ui::set_input_text(w("y-path"), &p);
                guess_kustomize(&p);
            }
        }
        "pdiff" => {
            if let Some(s) = disk_source() {
                diff(s)
            }
        }
        "pdry" => {
            if let Some(s) = disk_source() {
                apply(s, true)
            }
        }
        "papply" => {
            if let Some(s) = disk_source() {
                apply(s, false)
            }
        }
        _ => {}
    }
}

/// Opens a manifest file in the editor (Open… or a file dropped on the menu).
pub fn open_file(p: &str) {
    match crate::os::fs::read_to_string(p) {
        Ok(t) => {
            ORIGIN.with(|o| *o.borrow_mut() = Origin::File(p.to_string()));
            set_title(p);
            state::set_editor(w("y-editor"), &t, false);
            output("Output", "");
        }
        Err(e) => crate::views::toast_error(&format!("Cannot read {p}: {e}")),
    }
}
