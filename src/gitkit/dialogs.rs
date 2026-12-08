//! The dialogs of a repository view (legacy gitk/view.js): new branch, tag, stash, remote, rename, upstream, new
//! pull request, interactive rebase, and connecting GitHub.
use super::view::{self, act, act_s, bg, defer, done, with, ActOpts, Pulls, Work};
use super::*;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::{toast, toast_error};
use raven::*;
use std::cell::RefCell;
use std::sync::Arc;

/// The width of a dialog: 460, or the window less its margins on a phone.
fn dialog_width() -> i32 {
    let (mut w, mut h) = (0, 0);
    unsafe { Rwindow_get_size(crate::app::window(), &mut w, &mut h) };
    if w > 0 { (w - 32).clamp(300, 460) } else { 460 }
}

fn shell(title: &str, body: &str, ok: &str, ok_action: &str, cancel_action: &str) -> String {
    format!(
        r#"<Border Class="dialog panel" Padding="18" Width="{}"><VBox Spacing="10"><Label Text="{}" TextSize="16" Wrap="true"/>{body}<HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Cancel" OnClicked="{cancel_action}"/><Button Text="{}" Style="Primary" OnClicked="{ok_action}"/></HBox></VBox></Border>"#,
        dialog_width(),
        esc(title),
        esc(ok)
    )
}

/// A dialog with OK / Cancel: its content when OK was pressed.
pub fn dialog(title: &str, body: &str, ok: &str) -> Option<Rid> {
    let (r, content) = crate::views::run_dialog(&shell(title, body, ok, "dialog.ok", "dialog.cancel"));
    (r == 1).then_some(content)
}

fn input(c: Rid, name: &str) -> String {
    ui::input_text(find(c, name)).trim().to_string()
}

fn checked(c: Rid, name: &str) -> bool {
    unsafe { Rcheckbox_is_checked(find(c, name)) != 0 }
}

fn combo(c: Rid, name: &str) -> i32 {
    unsafe { Rcombo_box_get_selected(find(c, name)) }
}

fn items(list: &[String]) -> String {
    esc(&list.iter().map(|s| s.replace('|', "/")).collect::<Vec<_>>().join("|"))
}

pub fn branch(id: u32, start: &str) {
    let title = if start.is_empty() { "New branch".to_string() } else { format!("New branch at {}", short(start)) };
    let body = r#"<Label Class="dim" Text="Name"/><TextInput Name="dlg.name" Placeholder="feature/my-change"/><Checkbox Name="dlg.checkout" Text="Check it out" Checked="true"/>"#;
    let Some(c) = dialog(&title, body, "Create branch") else { return };
    let (name, co) = (input(c, "dlg.name"), checked(c, "dlg.checkout"));
    let start = start.to_string();
    act_s(id, done(&format!("Branch {name} created")), move |t| create_branch(t, &name, Some(&start).filter(|s| !s.is_empty()).map(|s| s.as_str()), co));
}

pub fn tag(id: u32, at_: &str) {
    let remote = view::default_remote(id);
    let title = format!("New tag at {}", if at_.is_empty() { "HEAD".to_string() } else { short(at_).to_string() });
    let body = format!(
        r#"<Label Class="dim" Text="Name"/><TextInput Name="dlg.name" Placeholder="v1.0.0"/><Label Class="dim" Text="Message (makes an annotated tag; empty: lightweight)" Wrap="true"/><TextEditor Name="dlg.msg" Height="70" LineNumbers="false" Wrap="true"/><Checkbox Name="dlg.push" Text="Push it to {}"/>"#,
        esc(remote.as_deref().unwrap_or("the remote"))
    );
    let Some(c) = dialog(&title, &body, "Create tag") else { return };
    let (name, msg, push) = (input(c, "dlg.name"), ui::editor_text(find(c, "dlg.msg")), checked(c, "dlg.push"));
    let at_ = at_.to_string();
    act_s(id, done(&format!("Tag {name} created")), move |t| {
        let out = create_tag(t, &name, Some(&at_).filter(|s| !s.is_empty()).map(|s| s.as_str()), &msg)?;
        if push {
            if let Some(r) = &remote {
                push_tag(t, &name, r)?;
            }
        }
        Ok(out)
    });
}

pub fn stash(id: u32) {
    let body = r#"<Label Class="dim" Text="Message (optional)"/><TextInput Name="dlg.msg"/><Checkbox Name="dlg.untracked" Text="Include new (untracked) files" Checked="true"/><Checkbox Name="dlg.keep" Text="Keep the staged changes in place"/>"#;
    let Some(c) = dialog("Stash changes", body, "Stash") else { return };
    let (msg, untracked, keep) = (input(c, "dlg.msg"), checked(c, "dlg.untracked"), checked(c, "dlg.keep"));
    with(id, |v| v.selected = None);
    act_s(id, done("Changes stashed"), move |t| stash_save(t, &msg, untracked, keep));
}

pub fn remote(id: u32) {
    let none = with(id, |v| v.state.as_ref().map(|s| s.remotes.is_empty()).unwrap_or(true)).unwrap_or(true);
    let body = format!(r#"<Label Class="dim" Text="Name"/><TextInput Name="dlg.name" Text="{}"/><Label Class="dim" Text="URL"/><TextInput Name="dlg.url" Placeholder="https://github.com/me/repo.git or git@github.com:me/repo.git"/>"#, if none { "origin" } else { "" });
    let Some(c) = dialog("Add a remote", &body, "Add remote") else { return };
    let (name, url) = (input(c, "dlg.name"), input(c, "dlg.url"));
    with(id, |v| v.pulls = None);
    act_s(id, done(&format!("Remote {name} added")), move |t| {
        let out = add_remote(t, &name, &url)?;
        let _ = fetch(t, Some(&name));
        Ok(out)
    });
}

pub fn rename(id: u32, name: &str) {
    let body = format!(r#"<Label Class="dim" Text="New name"/><TextInput Name="dlg.to" Text="{}"/>"#, esc(name));
    let Some(c) = dialog(&format!("Rename {name}"), &body, "Rename") else { return };
    let to = input(c, "dlg.to");
    let name = name.to_string();
    act_s(id, ActOpts::default(), move |t| rename_branch(t, &name, &to));
}

pub fn upstream(id: u32, name: &str) {
    let Some((list, current)) = with(id, |v| {
        let st = v.state.as_ref()?;
        let cur = st.branches.iter().find(|b| b.name == name).and_then(|b| b.upstream.clone()).unwrap_or_default();
        Some((st.remote_branches.iter().map(|r| r.name.clone()).collect::<Vec<_>>(), cur))
    })
    .flatten() else {
        return;
    };
    let mut all = vec!["(none)".to_string()];
    all.extend(list.iter().cloned());
    let sel = list.iter().position(|r| *r == current).map(|i| i + 1).unwrap_or(0);
    let body = format!(r#"<Label Class="dim" Text="Follows"/><ComboBox Name="dlg.up" Items="{}" Selected="{sel}"/>"#, items(&all));
    let Some(c) = dialog(&format!("Upstream of {name}"), &body, "Save") else { return };
    let i = combo(c, "dlg.up");
    let up = if i <= 0 { None } else { list.get(i as usize - 1).cloned() };
    let name = name.to_string();
    act_s(id, ActOpts::default(), move |t| set_upstream(t, &name, up.as_deref()));
}

pub fn new_pull(id: u32, head: &str) {
    let Some((names, cur, subject, upstreams)) = with(id, |v| {
        let st = v.state.as_ref()?;
        let names: Vec<String> = st.branches.iter().map(|b| b.name.clone()).collect();
        let subject = v.commits.iter().find(|c| Some(&c.sha) == st.head_sha.as_ref()).map(|c| c.subject.clone()).unwrap_or_default();
        let ups: Vec<(String, bool)> = st.branches.iter().map(|b| (b.name.clone(), b.upstream.is_some())).collect();
        Some((names, st.status.branch.clone().unwrap_or_default(), subject, ups))
    })
    .flatten() else {
        return;
    };
    let Some((_, owner, repo)) = view::github_remote(id) else { return toast_error("This repository has no GitHub remote.") };
    let head = if head.is_empty() { cur } else { head.to_string() };
    let base = ["main", "master", "develop"].iter().map(|s| s.to_string()).find(|n| names.contains(n) && *n != head).or_else(|| names.iter().find(|n| **n != head).cloned()).unwrap_or_default();
    let hi = names.iter().position(|n| *n == head).unwrap_or(0);
    let bi = names.iter().position(|n| *n == base).unwrap_or(0);
    let pushed = upstreams.iter().any(|(n, up)| *n == head && *up);
    let body = format!(
        r#"<WrapBox Spacing="10"><VBox Spacing="4"><Label Class="dim" Text="Merge this branch"/><ComboBox Name="dlg.head" Items="{its}" Selected="{hi}" Width="190"/></VBox><VBox Spacing="4"><Label Class="dim" Text="into"/><ComboBox Name="dlg.base" Items="{its}" Selected="{bi}" Width="190"/></VBox></WrapBox>
<Label Class="dim" Text="Title"/><TextInput Name="dlg.title" Text="{title}"/><Label Class="dim" Text="Description"/><TextEditor Name="dlg.body" Height="110" LineNumbers="false" Wrap="true" Markdown="true"/><Checkbox Name="dlg.draft" Text="Open as a draft"/>{note}"#,
        its = items(&names),
        title = esc(&subject),
        note = if pushed { "" } else { r#"<Label Class="muted" Text="The branch is pushed first if it is not on GitHub yet." Wrap="true"/>"# }
    );
    let Some(c) = dialog("New pull request", &body, "Create pull request") else { return };
    let h = names.get(combo(c, "dlg.head").max(0) as usize).cloned().unwrap_or_default();
    let b = names.get(combo(c, "dlg.base").max(0) as usize).cloned().unwrap_or_default();
    let (title, text, draft) = (input(c, "dlg.title"), ui::editor_text(find(c, "dlg.body")), checked(c, "dlg.draft"));
    let needs_push = !upstreams.iter().any(|(n, up)| *n == h && *up);
    let Some(t) = view::target(id) else { return };
    view::spin(id, 1);
    view::bg_v(
        id,
        move || -> Result<github::Pull, String> {
            if needs_push {
                push(&t, Some(&h), None, false).map_err(|e| e.to_string())?;
            }
            github::create_pull(&owner, &repo, &title, &h, &b, &text, draft)
        },
        move |r| {
            view::spin(id, -1);
            match r {
                Ok(p) => {
                    toast(&format!("Pull request #{} opened", p.number));
                    with(id, |v| v.pulls = None);
                    view::refresh(id, true, true);
                    super::overlay::open_pull(id, p.number);
                }
                Err(e) => toast_error(&e),
            }
        },
    );
}

/// Connect GitHub (a token), or disconnect it.
pub fn github() {
    let st = github::load();
    if st.connected {
        let who = if st.name.is_empty() { st.login.clone() } else { format!("{} ({})", st.login, st.name) };
        if view::confirm("GitHub", &format!("Connected as {who}.\n\nThe token is kept encrypted on this machine. It is used for pull requests and for push / pull / fetch over HTTPS to github.com.\n\nOK disconnects it.")) {
            crate::app::with(|a| a.store.set_setting(github::SETTING, &serde_json::json!({})));
            github::forget();
            github_changed();
            toast("GitHub disconnected");
        }
        return;
    }
    let body = r#"<Label Wrap="true" Text="Paste a GitHub personal access token. Neximus keeps it encrypted on this machine and uses it for pull requests, and for push / pull / fetch over HTTPS to github.com."/>
<Label Class="dim" Text="Token"/><TextInput Name="dlg.token" Password="true" Placeholder="github_pat_... or ghp_..."/>
<Label Class="muted" Wrap="true" Text="Make one at github.com &gt; Settings &gt; Developer settings &gt; Personal access tokens. A fine-grained token needs, for your repositories: Contents read &amp; write, Pull requests read &amp; write, Commit statuses and Checks read. A classic token needs the repo scope."/>
<Button Text="Open github.com/settings/personal-access-tokens/new" Style="Flat" OnClicked="open:https://github.com/settings/personal-access-tokens/new"/>"#;
    let Some(c) = dialog("Connect GitHub", body, "Connect") else { return };
    let token = ui::input_text(find(c, "dlg.token"));
    ui::set_input_text(find(c, "dlg.token"), "");
    bg(
        move || github::connect(&token),
        move |r| match r {
            Ok(saved) => {
                let login = saved["login"].as_str().unwrap_or("").to_string();
                crate::app::with(|a| a.store.set_setting(github::SETTING, &saved));
                github_changed();
                toast(&format!("GitHub connected as {login}"));
            }
            Err(e) => toast_error(&e),
        },
    );
}

/// The token came or went: every view reads its pull requests again, the menu shows the account.
pub fn github_changed() {
    github::load();
    for id in view::all_ids() {
        with(id, |v| v.pulls = None);
        view::render_side(id);
        view::maybe_load_pulls(id);
    }
    crate::views::gitmenu::render_github();
}

// ---------- interactive rebase ----------

#[derive(Clone)]
struct Step {
    sha: String,
    action: String,
    message: String,
    subject: String,
}

struct Rebase {
    id: u32,
    content: Rid,
    steps: Vec<Step>,
}

thread_local! {
    static REBASE: RefCell<Option<Rebase>> = const { RefCell::new(None) };
}

pub fn interactive_rebase(id: u32, sha: &str) {
    let Some(t) = view::target(id) else { return };
    let s = sha.to_string();
    view::bg_v(
        id,
        move || rebase_list(&t, &s),
        move |r| match r {
            Ok((base, commits, merges)) => rebase_dialog(id, base, commits, merges),
            Err(e) => toast_error(&e.to_string()),
        },
    );
}

fn rows_xml(steps: &[Step]) -> String {
    let mut xml = String::new();
    for (i, st) in steps.iter().enumerate() {
        let subject = if st.action == "reword" {
            format!(r#"<TextInput Name="rb.msg{i}" Text="{}" Slot.Fill="1"/>"#, esc(&st.message))
        } else {
            format!(r#"<Label Text="{}" Class="{}" Slot.Fill="1" Slot.VAlign="Center"/>"#, esc(&st.subject), if st.action == "drop" { "muted" } else { "" })
        };
        xml += &format!(
            r#"<Border Class="card" Padding="4"><HBox Spacing="4"><Button Text="↑" Style="Flat" Tooltip="Move up" OnClicked="gitk.rb:up|{i}"/><Button Text="↓" Style="Flat" Tooltip="Move down" OnClicked="gitk.rb:down|{i}"/><Button Text="{} ▾" Width="86" OnClicked="gitk.rb:menu|{i}"/><Label Class="mono" Text="{}" Slot.VAlign="Center"/>{subject}</HBox></Border>"#,
            esc(&st.action),
            short(&st.sha)
        );
    }
    xml
}

fn rebase_render() {
    let Some((content, steps)) = REBASE.with(|r| r.borrow().as_ref().map(|r| (r.content, r.steps.clone()))) else { return };
    let list = find(content, "rb.list");
    ui::clear(list);
    let row = widget_from_xml(&format!("<VBox Spacing=\"4\">{}</VBox>", rows_xml(&steps)));
    unsafe { Rwidget_add_child(list, row) };
    for (i, st) in steps.iter().enumerate() {
        if st.action == "reword" {
            let input = find(row, &format!("rb.msg{i}"));
            ui::on_text_changed(input, move |t| {
                REBASE.with(|r| {
                    if let Some(r) = r.borrow_mut().as_mut() {
                        if let Some(s) = r.steps.get_mut(i) {
                            s.message = t;
                        }
                    }
                })
            });
        }
    }
}

fn rebase_dialog(id: u32, base: Option<String>, commits: Vec<RebaseCommit>, merges: bool) {
    let steps: Vec<Step> = commits.iter().map(|c| Step { sha: c.sha.clone(), action: "pick".into(), message: c.subject.clone(), subject: c.subject.clone() }).collect();
    let n = steps.len();
    let body = format!(
        r#"<Label Class="muted" Wrap="true" Text="Oldest at the top; they are replayed from top to bottom. Use the arrows to reorder. squash joins a commit into the one above (both messages), fixup too but keeps only the message above, reword changes the message, drop leaves the commit out."/>{}<ScrollBox Height="300"><VBox Name="rb.list" Spacing="4"/></ScrollBox><Label Class="muted" Wrap="true" Text="The commits get new SHAs. If they were pushed, the branch needs a force push afterwards. Uncommitted changes are stashed and put back automatically."/>"#,
        if merges { r#"<Label Class="bad" Wrap="true" Text="There are merge commits in this range: a rebase flattens them (their changes are kept as normal commits)."/>"# } else { "" }
    );
    let xml = shell(&format!("Interactive rebase: {n} commit{}", if n == 1 { "" } else { "s" }), &body, "Start rebase", "gitk.rb:ok|0", "gitk.rb:cancel|0").replace(&format!("Width=\"{}\"", dialog_width()), &format!("Width=\"{}\"", (dialog_width() + 160).min(640)));
    let content = widget_from_xml(&xml);
    REBASE.with(|r| *r.borrow_mut() = Some(Rebase { id, content, steps }));
    rebase_render();
    let result = unsafe { Rdialog_run(crate::app::window(), content) };
    let state = REBASE.with(|r| r.borrow_mut().take());
    let Some(state) = state else { return };
    if result != 1 {
        return;
    }
    let steps: Vec<RebaseStep> = state.steps.iter().map(|s| RebaseStep { sha: s.sha.clone(), action: s.action.clone(), message: if s.action == "reword" { s.message.clone() } else { String::new() } }).collect();
    with(state.id, |v| v.selected = None);
    let work: Work = Arc::new(move |t| rebase_interactive(t, base.as_deref(), &steps));
    act(state.id, done("Rebase done"), work, None);
}

fn rebase_action(what: &str, i: usize) {
    match what {
        "ok" => {
            let (content, all_drop) = REBASE.with(|r| r.borrow().as_ref().map(|r| (r.content, r.steps.iter().all(|s| s.action == "drop")))).unwrap_or((R_INVALID_ID, false));
            if all_drop {
                return toast_error("Keep at least one commit.");
            }
            if content != R_INVALID_ID {
                unsafe { Rdialog_close(content, 1) };
            }
        }
        "cancel" => {
            let content = REBASE.with(|r| r.borrow().as_ref().map(|r| r.content)).unwrap_or(R_INVALID_ID);
            if content != R_INVALID_ID {
                unsafe { Rdialog_close(content, 0) };
            }
        }
        "up" | "down" => {
            REBASE.with(|r| {
                if let Some(r) = r.borrow_mut().as_mut() {
                    let j = if what == "up" { i.checked_sub(1) } else { Some(i + 1).filter(|j| *j < r.steps.len()) };
                    if let Some(j) = j {
                        r.steps.swap(i, j);
                        if matches!(r.steps[0].action.as_str(), "squash" | "fixup") {
                            r.steps[0].action = "pick".into();
                        }
                    }
                }
            });
            rebase_render();
        }
        "menu" => {
            let (x, y) = view::mouse();
            let list: Vec<(&str, String)> = ["pick", "reword", "squash", "fixup", "drop"].iter().map(|a| (*a, format!("gitk.rb:set-{a}|{i}"))).collect();
            ui::context_menu(crate::app::window(), x, y, &list);
        }
        other => {
            if let Some(action) = other.strip_prefix("set-") {
                let bad = REBASE.with(|r| {
                    let mut b = r.borrow_mut();
                    let Some(r) = b.as_mut() else { return false };
                    if i == 0 && (action == "squash" || action == "fixup") {
                        return true;
                    }
                    if let Some(s) = r.steps.get_mut(i) {
                        s.action = action.to_string();
                    }
                    false
                });
                if bad {
                    toast_error("The first commit has nothing above it to join into.");
                }
                rebase_render();
            }
        }
    }
}

pub fn wire() {
    rt::on_arg("gitk.rb", |arg, _| {
        let (what, i) = arg.split_once('|').unwrap_or((arg, "0"));
        let (what, i) = (what.to_string(), i.parse().unwrap_or(0));
        if what == "ok" || what == "cancel" {
            rebase_action(&what, i);
        } else {
            defer(move || rebase_action(&what, i));
        }
    });
    let _ = Pulls::Loading;
}
