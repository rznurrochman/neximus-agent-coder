//! Branches, remote branches, tags and stashes as lists with checkboxes and bulk actions (docs/bulk-actions/BRIEF.md,
//! menu 10; the shared component is src/views/bulk.rs), over the graph of a repository view. The tree on the left
//! stays for browsing; here several are deleted at once, and the tree's own "Delete" items open the same dialog for
//! one. The lists are `git.<view>.b` (local branches), `.r` (remote branches), `.t` (tags), `.s` (stashes: their
//! ids are the stash commits, so a drop never hits the wrong one when the indexes shift).
use super::bulk::{self as gb, BulkOpts};
use super::overlay::Overlay;
use super::view::{self, bg_v, defer, parse_arg, target, w, with};
use super::*;
use crate::remote::lively::{self, CardHooks};
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::bulk::{self, on, Action, List, Opts, Worker};
use crate::views::{toast, toast_error};
use raven::*;

/// The open list of the overlay and its filter.
pub struct ManageO {
    pub tab: char,
    pub filter: String,
}

const TABS: [(char, &str); 4] = [('b', "Local"), ('r', "Remote"), ('t', "Tags"), ('s', "Stashes")];

/// The bulk key of a list of a view: "git.3.b".
pub fn lk(id: u32, tab: char) -> String {
    format!("git.{id}.{tab}")
}

fn worker(id: u32, action: &'static str, o: BulkOpts) -> Result<Worker, String> {
    let t = target(id).ok_or("The repository is not open any more.")?;
    Ok(Box::new(move |sid: &str, _: &Opts| gb::bulk_one(&t, action, sid, &o).map_err(|e| e.to_string())))
}

fn plural(n: u32, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

fn branch(id: u32, n: &str) -> Option<Branch> {
    with(id, |v| v.state.as_ref().and_then(|s| s.branches.iter().find(|b| b.name == n).cloned())).flatten()
}

fn merge(id: u32) -> Option<gb::MergeInfo> {
    with(id, |v| v.merge.clone()).flatten()
}

/// Why `git branch -d` would refuse it.
fn not_merged(id: u32, b: &Branch) -> String {
    match &b.upstream {
        Some(up) if !b.gone => format!("{} not on {up}", plural(b.ahead, "commit")),
        _ => format!("not merged into {}", view::with(id, |v| v.state.as_ref().and_then(|s| s.status.branch.clone())).flatten().unwrap_or_else(|| "HEAD".into())),
    }
}

/// Registers the four lists of a view (again when its default remote may have changed: the selection stays).
pub fn register(id: u32) {
    let after = move |s: &bulk::Summary| {
        // a dropped stash that was the selected commit: nothing to show any more
        let gone: Vec<String> = s.outcomes.iter().filter(|o| o.ok).map(|o| o.id.clone()).collect();
        with(id, |v| {
            if v.selected.as_ref().is_some_and(|x| gone.contains(x)) {
                v.selected = None;
            }
        });
        view::refresh(id, true, true);
        load_merge(id, None);
    };
    // ----- local branches -----
    let delete = Action::new("delete", "Delete")
        .danger()
        .verb("Deleting")
        .subtitle("Deleted branches can only be found again through the reflog. Their remote branches stay.")
        .option("force", "Force: also unmerged ones (-D)", false, "Without it, branches with commits that are on no other branch are skipped")
        .applies(move |n, o| {
            let Some(b) = branch(id, n) else { return Err("gone".into()) };
            if b.current {
                return Err("checked out: switch to another branch first".into());
            }
            match merge(id) {
                Some(m) if !gb::safe_delete(&b, &m) && !on(o, "force") => Err(format!("{}: tick Force to delete it anyway", not_merged(id, &b))),
                _ => Ok(()),
            }
        })
        .warn(move |n, o| {
            let (b, m) = (branch(id, n)?, merge(id)?);
            let mut w = Vec::new();
            if !gb::safe_delete(&b, &m) && on(o, "force") {
                w.push(format!("{}: its own commits are lost", not_merged(id, &b)));
            } else if let Some(d) = m.default.as_ref().filter(|d| **d != b.name && !m.merged_default.contains(&b.name)) {
                w.push(format!("not merged into {d}"));
            }
            if m.default.as_deref() == Some(n) {
                w.push("the default branch".into());
            }
            (!w.is_empty()).then(|| w.join("; "))
        })
        .detail(move |n, _| branch(id, n).map(|b| b.upstream.map(|u| format!("→ {u}")).unwrap_or_else(|| "local only".into())))
        .run(move |o| worker(id, "branch.delete", BulkOpts { force: on(o, "force"), ..Default::default() }));
    // "Delete merged branches": merged into the default branch, so -D loses nothing
    let merged = Action::new("delete-merged", "Delete")
        .danger()
        .hidden()
        .verb("Deleting")
        .subtitle("Local branches whose commits are all in the default branch: nothing is lost. The current and the default branch are never in this list.")
        .applies(move |n, _| {
            let list = with(id, |v| match (&v.state, &v.merge) {
                (Some(s), Some(m)) => Some(gb::merged_branches(s, m)),
                _ => None,
            })
            .flatten()
            .unwrap_or_default();
            if list.iter().any(|x| x == n) {
                Ok(())
            } else {
                Err(format!("not merged into {}, or the current branch", merge(id).and_then(|m| m.default).unwrap_or_else(|| "the default branch".into())))
            }
        })
        .detail(move |n, _| {
            let b = branch(id, n)?;
            let into = merge(id).and_then(|m| m.default).map(|d| format!("in {d} · ")).unwrap_or_default();
            Some(format!("{into}{}", b.upstream.map(|u| format!("{u} stays")).unwrap_or_else(|| "local only".into())))
        })
        .run(move |_| {
            let d = merge(id).and_then(|m| m.default).ok_or("There is no default branch to compare with.")?;
            worker(id, "branch.delete-merged", BulkOpts { default: Some(d), ..Default::default() })
        });
    bulk::register(&lk(id, 'b'), List::new("branch", "branches").action(delete).action(merged).redraw(move || draw_list(id)).done(after));

    // ----- remote branches -----
    let rb = move |n: &str| with(id, |v| v.state.as_ref().and_then(|s| s.remote_branches.iter().find(|b| b.name == n).cloned())).flatten();
    let delete = Action::new("delete", "Delete")
        .danger()
        .verb("Deleting")
        .subtitle("Deletes the branches on the remote for everyone (git push --delete). Local branches stay.")
        .applies(move |n, _| rb(n).map(|_| ()).ok_or_else(|| "gone".to_string()))
        .warn(move |n, _| {
            let b = rb(n)?;
            let mut w = Vec::new();
            if merge(id).and_then(|m| m.default).as_deref() == Some(b.branch.as_str()) {
                w.push("the repository's default branch".to_string());
            }
            let followers: Vec<String> = with(id, |v| v.state.as_ref().map(|s| s.branches.iter().filter(|x| x.upstream.as_deref() == Some(n)).map(|x| x.name.clone()).collect())).flatten().unwrap_or_default();
            if !followers.is_empty() {
                w.push(format!("followed by local {}", followers.join(", ")));
            }
            (!w.is_empty()).then(|| w.join("; "))
        })
        .detail(move |n, _| rb(n).map(|b| ago(b.date)).filter(|s| !s.is_empty()))
        .notes(move |ids, _| {
            let mut remotes: Vec<String> = ids.iter().filter_map(|i| i.split_once('/').map(|x| x.0.to_string())).collect();
            remotes.dedup();
            if remotes.is_empty() {
                return Vec::new();
            }
            vec![format!("Each one is a push to {}: it needs the network and your login there.", remotes.join(", "))]
        })
        .run(move |_| worker(id, "remote-branch.delete", BulkOpts::default()));
    bulk::register(&lk(id, 'r'), List::new("remote branch", "remote branches").action(delete).redraw(move || draw_list(id)).done(after));

    // ----- tags -----
    let remote = view::default_remote(id);
    let tag = move |n: &str| with(id, |v| v.state.as_ref().and_then(|s| s.tags.iter().find(|t| t.name == n).cloned())).flatten();
    let mut delete = Action::new("delete", "Delete").danger().verb("Deleting").subtitle("Tags pushed to a remote stay there unless that option is ticked.").option("local", "Delete them here", true, "git tag -d");
    if let Some(r) = &remote {
        delete = delete.option("remote", &format!("Also delete them on {r}"), false, "git push --delete: for everyone who fetches from there");
    }
    let r2 = remote.clone();
    let delete = delete
        .applies(move |n, o| {
            if tag(n).is_none() {
                return Err("gone".into());
            }
            if !on(o, "local") && !on(o, "remote") {
                return Err("tick where to delete it: here, on the remote, or both".into());
            }
            Ok(())
        })
        .detail(move |n, _| tag(n).map(|t| format!("{}{}", short(&t.sha), if t.annotated { " · annotated" } else { "" })))
        .notes(move |_, o| {
            if !on(o, "remote") {
                return Vec::new();
            }
            let rest = if on(o, "local") { "one that was never pushed is just deleted here" } else { "the tags here stay" };
            vec![format!("Deleting on {} is a push for each tag; {rest}.", r2.clone().unwrap_or_default())]
        })
        .run(move |o| worker(id, "tag.delete", BulkOpts { local: on(o, "local"), remote: if on(o, "remote") { remote.clone() } else { None }, ..Default::default() }));
    bulk::register(&lk(id, 't'), List::new("tag", "tags").action(delete).redraw(move || draw_list(id)).done(after));

    // ----- stashes -----
    let stash = move |sha: &str| with(id, |v| v.state.as_ref().and_then(|s| s.stashes.iter().find(|x| x.sha == sha).cloned())).flatten();
    let delete = Action::new("delete", "Delete")
        .danger()
        .verb("Deleting")
        .subtitle("The stashed changes are deleted. This cannot be undone here.")
        .applies(move |sha, _| stash(sha).map(|_| ()).ok_or_else(|| "gone".to_string()))
        .detail(move |sha, _| stash(sha).map(|x| ago(x.date)).filter(|s| !s.is_empty()))
        .run(move |_| worker(id, "stash.drop", BulkOpts::default()));
    bulk::register(&lk(id, 's'), List::new("stash", "stashes").action(delete).redraw(move || draw_list(id)).done(after));
}

/// Every row of a list (id, label) and the ids the filter shows. Stashes: the shown ids run from the highest index
/// down (the order a bulk drop takes), the rows are drawn newest first.
fn rows_of(st: &State, tab: char, filter: &str) -> (Vec<(String, String)>, Vec<String>) {
    let f = filter.trim().to_lowercase();
    let hit = |s: &str| f.is_empty() || s.to_lowercase().contains(&f);
    let pick = |all: Vec<(String, String)>| {
        let shown = all.iter().filter(|(_, l)| hit(l)).map(|(i, _)| i.clone()).collect();
        (all, shown)
    };
    match tab {
        'b' => pick(st.branches.iter().map(|b| (b.name.clone(), b.name.clone())).collect()),
        'r' => pick(st.remote_branches.iter().map(|b| (b.name.clone(), b.name.clone())).collect()),
        't' => pick(st.tags.iter().map(|t| (t.name.clone(), t.name.clone())).collect()),
        _ => {
            let (all, mut shown) = pick(st.stashes.iter().map(|x| (x.sha.clone(), format!("{}: {}", x.r#ref, view::strip_stash_prefix(&x.message)))).collect());
            shown.reverse();
            (all, shown)
        }
    }
}

/// The open tab and filter of the overlay, when it is this one.
fn open_tab(id: u32) -> Option<(char, String)> {
    with(id, |v| match &v.overlay {
        Overlay::Manage(m) => Some((m.tab, m.filter.clone())),
        _ => None,
    })
    .flatten()
}

/// Gives every list its rows (the labels a dialog shows, also for a row's own Delete with the overlay closed).
fn update_all(id: u32) {
    let Some(st) = with(id, |v| v.state.clone()).flatten() else { return };
    let open = open_tab(id);
    for (tab, _) in TABS {
        let filter = open.as_ref().filter(|o| o.0 == tab).map(|o| o.1.clone()).unwrap_or_default();
        let (all, shown) = rows_of(&st, tab, &filter);
        bulk::update(&lk(id, tab), all, shown);
    }
}

/// The tree on the left was drawn again (the state changed): the lists follow.
pub fn side_changed(id: u32) {
    // the tags' "also on the remote" option names the default remote, which may have changed
    register(id);
    if open_tab(id).is_some() {
        draw_list(id);
    } else {
        update_all(id);
    }
}

/// New branches or commits: what is merged may have changed.
pub fn state_changed(id: u32) {
    if open_tab(id).is_some_and(|o| o.0 == 'b' || o.0 == 'r') {
        load_merge(id, None);
    }
}

/// Finds which branches are merged (a few git calls, off the UI thread), then `then`.
pub fn load_merge(id: u32, then: Option<Box<dyn FnOnce()>>) {
    let Some(t) = target(id) else { return };
    bg_v(
        id,
        move || {
            let st = state(&t)?;
            gb::merge_info(&t, &st)
        },
        move |r| {
            match r {
                Ok(m) => {
                    with(id, |v| v.merge = Some(m));
                }
                Err(e) => toast_error(&e.to_string()),
            }
            if open_tab(id).is_some() {
                draw_list(id);
            }
            if let Some(f) = then {
                f();
            }
        },
    );
}

/// Opens the lists over the graph on a tab.
pub fn open(id: u32, tab: char) {
    let filter = open_tab(id).filter(|o| o.0 == tab).map(|o| o.1).unwrap_or_default();
    let mobile = with(id, |v| v.mobile.is_some()).unwrap_or(false);
    super::overlay::close(id);
    with(id, |v| v.overlay = Overlay::Manage(Box::new(ManageO { tab, filter: filter.clone() })));
    ui::visible(w(id, "gv.overlay"), true);
    ui::visible(w(id, "gv.selbar"), false);
    ui::set_text(w(id, "gv.o-title"), "Branches, tags and stashes");
    ui::set_text(w(id, "gv.o-sub"), "Tick several to delete them at once");
    if mobile {
        view::set_mobile(id, "graph");
    }
    let body = w(id, "gv.o-body");
    ui::clear(body);
    let merged = if tab == 'b' { format!(r#"<Button Text="Delete merged branches…" Tooltip="Selects the local branches merged into the default branch (not the current or the default one)" OnClicked="gitk.manage:{id}|merged"/>"#) } else { String::new() };
    let sec = ui::add_xml(
        body,
        &format!(
            r#"<VBox Name="gm.sec" Spacing="6" Slot.Fill="1" Slot.Padding="10,0,6,8">
  <WrapBox Spacing="6"><TextInput Name="gm.filter" Placeholder="&#xf002; Filter" Width="200"/>{merged}</WrapBox>
  <VBox Name="gm.bulk"/>
  <ScrollBox Slot.Fill="1"><VBox Name="gm.list" Spacing="4" Slot.Padding="0,0,10,0"/></ScrollBox>
</VBox>"#
        ),
    );
    let input = find(sec, "gm.filter");
    ui::set_input_text(input, &filter);
    ui::on_text_changed(input, move |t| {
        with(id, |v| {
            if let Overlay::Manage(m) = &mut v.overlay {
                m.filter = t.clone();
            }
        });
        draw_list(id);
    });
    bulk::keys(&lk(id, tab), sec);
    draw_list(id);
    // (the default branch: remote branches warn about it too)
    load_merge(id, None);
}

fn tab_buttons(id: u32, st: &State, open: char) {
    let host = w(id, "gv.o-btns");
    ui::clear(host);
    let mut x = String::new();
    for (tab, label) in TABS {
        let n = match tab {
            'b' => st.branches.len(),
            'r' => st.remote_branches.len(),
            't' => st.tags.len(),
            _ => st.stashes.len(),
        };
        x.push_str(&format!(r#"<Button Text="{}" Style="{}" OnClicked="gitk.manage:{id}|{tab}"/>"#, esc(&format!("{label} {n}")), if tab == open { "Primary" } else { "Default" }));
    }
    ui::add_xml(host, &format!(r#"<WrapBox Spacing="4">{x}</WrapBox>"#));
}

/// Draws the open list again: its bar, its rows (outside any borrow of the view: the actions read it).
pub fn draw_list(id: u32) {
    let Some((tab, filter)) = open_tab(id) else { return update_all(id) };
    let Some((st, merge)) = with(id, |v| (v.state.clone(), v.merge.clone())) else { return };
    let Some(st) = st else { return };
    update_all(id);
    let k = lk(id, tab);
    tab_buttons(id, &st, tab);
    bulk::draw_bar(&k, w(id, "gm.bulk"));
    let (_, shown) = rows_of(&st, tab, &filter);
    // the rows in the list's own order (stashes newest first)
    let order: Vec<String> = match tab {
        's' => shown.iter().rev().cloned().collect(),
        _ => shown.clone(),
    };
    let mut x = String::new();
    let muted = |t: &str| if t.is_empty() { String::new() } else { format!(r#"<Label Class="muted" Text="{}"/>"#, esc(t)) };
    for (n, rid) in order.iter().enumerate() {
        let (icon, name, extra) = match tab {
            'b' => {
                let Some(b) = st.branches.iter().find(|b| &b.name == rid) else { continue };
                let mut e = String::new();
                if b.current {
                    e.push_str(r#"<Label Class="good" Text="checked out"/>"#);
                }
                if let Some(m) = &merge {
                    if m.default.as_deref() == Some(b.name.as_str()) {
                        e.push_str(r#"<Label Class="dim" Text="default"/>"#);
                    } else if m.merged_default.contains(&b.name) {
                        e.push_str(&muted("merged"));
                    } else if m.default.is_some() {
                        e.push_str(r#"<Label Class="warn" Text="not merged"/>"#);
                    }
                }
                let mut track = b.upstream.clone().map(|u| format!("→ {u}")).unwrap_or_else(|| "local only".into());
                if b.ahead > 0 {
                    track += &format!(" ↑{}", b.ahead);
                }
                if b.behind > 0 {
                    track += &format!(" ↓{}", b.behind);
                }
                if b.gone {
                    track += " (gone)";
                }
                let when = ago(b.date);
                e.push_str(&muted(&if when.is_empty() { track } else { format!("{track} · {when}") }));
                (if b.current { "\u{f00c}" } else { "\u{f126}" }, b.name.clone(), e)
            }
            'r' => {
                let Some(b) = st.remote_branches.iter().find(|b| &b.name == rid) else { continue };
                ("\u{f0c2}", b.name.clone(), muted(&ago(b.date)))
            }
            't' => {
                let Some(t) = st.tags.iter().find(|t| &t.name == rid) else { continue };
                ("\u{f02b}", t.name.clone(), muted(&format!("{}{}", short(&t.sha), if t.annotated { " · annotated" } else { "" })))
            }
            _ => {
                let Some(s) = st.stashes.iter().find(|s| &s.sha == rid) else { continue };
                ("\u{f187}", view::strip_stash_prefix(&s.message), muted(&format!("{} · {}", s.r#ref, ago(s.date))))
            }
        };
        x.push_str(&format!(
            r#"<Border Name="gm.row:{n}" Class="{cls}" Padding="8" Tooltip="Right-click for its actions"><WrapBox Spacing="8">{check}<Label Text="{icon}"/><Label Text="{name}" Tooltip="{name}"/>{extra}</WrapBox></Border>"#,
            cls = bulk::card_class(&k, rid),
            check = bulk::check_xml(&k, rid),
            name = esc(&name),
        ));
    }
    if order.is_empty() {
        let what = match tab {
            'b' => "branches",
            'r' => "remote branches",
            't' => "tags",
            _ => "stashes",
        };
        x = format!(r#"<Label Class="muted" Wrap="true" Text="{}"/>"#, esc(&if filter.trim().is_empty() { format!("No {what}.") } else { format!("No {what} match.") }));
    }
    let host = w(id, "gm.list");
    ui::clear(host);
    let list = ui::add_xml(host, &format!(r#"<VBox Spacing="4">{x}</VBox>"#));
    for (n, rid) in order.iter().enumerate() {
        let card = find(list, &format!("gm.row:{n}"));
        if card == R_INVALID_ID {
            continue;
        }
        let r2 = rid.clone();
        lively::card(
            card,
            CardHooks::new().click(bulk::card_click(&k, rid)).menu(move |x, y| match tab {
                'b' => view::branch_menu(id, x, y, &r2),
                'r' => view::remote_branch_menu(id, x, y, &r2),
                't' => view::tag_menu(id, x, y, &r2),
                _ => {
                    if let Some(r) = with(id, |v| v.state.as_ref().and_then(|s| s.stashes.iter().find(|s| s.sha == r2).map(|s| s.r#ref.clone()))).flatten() {
                        view::stash_menu(id, x, y, &r);
                    }
                }
            }),
        );
    }
}

/// "Delete merged branches": the dialog for every local branch merged into the default branch.
pub fn merged(id: u32) {
    load_merge(
        id,
        Some(Box::new(move || {
            let Some((list, default)) = with(id, |v| match (&v.state, &v.merge) {
                (Some(s), Some(m)) => Some((gb::merged_branches(s, m), m.default.clone())),
                _ => None,
            })
            .flatten() else {
                return;
            };
            if list.is_empty() {
                return toast(&format!("No merged branches to delete: none is merged into {} besides the current one.", default.unwrap_or_else(|| "the default branch".into())));
            }
            update_all(id);
            bulk::open(&lk(id, 'b'), "delete-merged", list, None);
        })),
    );
}

/// A row's own Delete (the tree's right-click menu, the commit panel of a stash): the same dialog for one id.
/// Branches: what is merged (and the default branch) is looked up first, for the dialog's warnings.
pub fn delete(id: u32, tab: char, rid: String, preset: &'static [(&'static str, bool)]) {
    update_all(id);
    if tab == 'b' || tab == 'r' {
        return load_merge(
            id,
            Some(Box::new(move || {
                update_all(id);
                bulk::open_with(&lk(id, tab), "delete", vec![rid], None, preset);
            })),
        );
    }
    bulk::open_with(&lk(id, tab), "delete", vec![rid], None, preset);
}

pub fn wire() {
    rt::on_arg("gitk.manage", |arg, _| {
        let Some((id, a)) = parse_arg(arg) else { return };
        let what = a.first().cloned().unwrap_or_default();
        defer(move || match what.as_str() {
            "merged" => merged(id),
            t => open(id, t.chars().next().filter(|c| "brts".contains(*c)).unwrap_or('b')),
        });
    });
}
