//! Review what an agent changed before committing: every hunk of `git diff`, with Accept (stage it), Reject (undo it
//! in the working tree) and Skip; then commit what was accepted. Also parallel agents: a new agent in a git worktree
//! (its own branch and folder) of an agent's repository, so several agents work on one repo without stepping on
//! each other.
#[allow(unused_imports)]
use crate::os::NxPath;
use crate::app;
use crate::ui::{self, find};
use crate::views::git::git;
use raven::*;
use std::cell::RefCell;
use std::path::Path;

/// One hunk of a file's diff, as a patch `git apply` takes.
#[derive(Clone, Debug)]
pub struct Hunk {
    pub file: String,
    pub header: String,
    pub patch: String,
    pub body: String,
}

/// Splits `git diff` output into hunks, each a complete patch (file header + one @@ section).
pub fn parse_hunks(diff: &str) -> Vec<Hunk> {
    let mut out = Vec::new();
    let mut file_header = String::new();
    let mut file = String::new();
    let mut cur: Option<(String, String)> = None; // (@@ line, body)
    let flush = |out: &mut Vec<Hunk>, file_header: &str, file: &str, cur: &mut Option<(String, String)>| {
        if let Some((h, b)) = cur.take() {
            out.push(Hunk { file: file.to_string(), header: h.clone(), patch: format!("{file_header}{h}\n{b}"), body: b });
        }
    };
    // split on "\n" only: the "\r" of a file with CRLF line ends is part of the line, and a patch without it
    // does not apply
    for line in diff.strip_suffix('\n').unwrap_or(diff).split('\n') {
        if line.starts_with("diff --git ") {
            flush(&mut out, &file_header, &file, &mut cur);
            file_header = format!("{line}\n");
            file = line.rsplit(" b/").next().unwrap_or("").to_string();
        } else if cur.is_none() && (line.starts_with("index ") || line.starts_with("--- ") || line.starts_with("+++ ") || line.starts_with("new file") || line.starts_with("deleted file") || line.starts_with("old mode") || line.starts_with("new mode")) {
            file_header.push_str(line);
            file_header.push('\n');
        } else if line.starts_with("@@") {
            flush(&mut out, &file_header, &file, &mut cur);
            cur = Some((line.to_string(), String::new()));
        } else if let Some((_, b)) = cur.as_mut() {
            b.push_str(line);
            b.push('\n');
        }
    }
    flush(&mut out, &file_header, &file, &mut cur);
    out
}

pub fn apply(folder: &str, patch: &str, args: &[&str]) -> Result<(), String> {
    use std::io::Write;
    let mut child = crate::os::process::Command::new("git").envs(crate::agents::git_trust_env())
        .arg("apply")
        .args(args)
        .arg("-")
        .current_dir(folder)
        .stdin(crate::os::process::Stdio::piped())
        .stderr(crate::os::process::Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    child.stdin.take().unwrap().write_all(patch.as_bytes()).map_err(|e| e.to_string())?;
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&out.stderr).trim().to_string()) }
}

thread_local! {
    static REVIEW: RefCell<(String, Vec<Hunk>, usize, usize)> = const { RefCell::new((String::new(), Vec::new(), 0, 0)) };
}

fn show_hunk(content: Rid) {
    let (_, hunks, i, accepted) = REVIEW.with(|r| r.borrow().clone());
    let total = hunks.len();
    let label = find(content, "rv.pos");
    let editor = find(content, "rv.diff");
    if i >= total {
        ui::set_text(label, &format!("Done: {accepted} of {total} hunks accepted (staged). Commit them below."));
        unsafe { Rtext_editor_set_text(editor, cstr("").as_ptr()) };
        ui::set_text(find(content, "rv.file"), "");
        return;
    }
    let h = &hunks[i];
    ui::set_text(label, &format!("Hunk {} of {total}", i + 1));
    ui::set_text(find(content, "rv.file"), &format!("{}   {}", h.file, h.header));
    unsafe { Rtext_editor_set_text(editor, cstr(&h.body).as_ptr()) };
}

/// Opens the review of the folder's uncommitted changes: the dialog shows at once, with placeholders while
/// `git diff` runs in the background.
pub fn open(folder: &str) {
    REVIEW.with(|r| *r.borrow_mut() = (folder.to_string(), Vec::new(), 0, 0));
    let xml = r#"<Border Class="dialog panel" Padding="14" Width="980" Height="660">
  <VBox Spacing="8">
    <HBox Spacing="8"><Label Text="Review the changes" TextSize="16" Slot.VAlign="Center"/><Label Name="rv.pos" Class="dim" Text="Reading the changes…" Slot.VAlign="Center"/></HBox>
    <Label Name="rv.file" Class="mono" Text=""/>
    <Overlay Slot.Fill="1">
      <TextEditor Name="rv.diff" ReadOnly="true" Language="None" LineNumbers="false" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12"/>
      <VBox Name="rv.skel" Spacing="0"/>
    </Overlay>
    <WrapBox Spacing="8">
      <Button Name="rv.accept-b" Text="Accept (stage)" Style="Primary" Tooltip="Stage this hunk (A)" OnClicked="rv.accept"/>
      <Button Name="rv.reject-b" Text="Reject (undo in the file)" Class="danger" Tooltip="Undo this change in the file (R)" OnClicked="rv.reject"/>
      <Button Name="rv.skip-b" Text="Skip" Tooltip="Leave it as it is (S)" OnClicked="rv.skip"/>
      <Spacer Slot.Fill="1"/>
      <TextInput Name="rv.msg" Placeholder="Commit message" Width="280"/>
      <Button Name="rv.commit-b" Text="Commit accepted" Tooltip="Commit the accepted hunks (Enter in the message)" OnClicked="rv.commit"/>
      <Button Text="Close" Tooltip="Close (Esc)" OnClicked="dialog.cancel"/>
    </WrapBox>
  </VBox>
</Border>"#;
    let content = widget_from_xml(xml);
    ui::add_xml(find(content, "rv.skel"), &crate::views::motion::skeleton_xml(6));
    for b in ["rv.accept-b", "rv.reject-b", "rv.skip-b"] {
        unsafe { Rwidget_set_enabled(find(content, b), 0) };
    }
    let f = folder.to_string();
    std::thread::spawn(move || {
        // at the top of the repository: from a sub-folder `git diff` still lists every change, but `git apply`
        // silently skips the files outside that folder (and reports success)
        let top = git(&f, &["rev-parse", "--show-toplevel"]).map(|t| t.trim().to_string()).ok().filter(|t| !t.is_empty()).unwrap_or(f);
        let diff = git(&top, &["diff", "--no-color", "--no-ext-diff", "-U3"]);
        crate::rt::post(move || {
            if unsafe { Rwidget_is_valid(content) } == 0 {
                return;
            }
            REVIEW.with(|r| r.borrow_mut().0 = top);
            let hunks = match diff {
                Ok(d) => parse_hunks(&d),
                Err(e) => {
                    crate::views::close_dialog(0);
                    return ui::alert(app::window(), "Review", &e);
                }
            };
            if hunks.is_empty() {
                crate::views::close_dialog(0);
                return crate::views::toast("Nothing to review: no unstaged changes.");
            }
            REVIEW.with(|r| r.borrow_mut().1 = hunks);
            ui::visible(find(content, "rv.skel"), false);
            for b in ["rv.accept-b", "rv.reject-b", "rv.skip-b"] {
                unsafe { Rwidget_set_enabled(find(content, b), 1) };
            }
            show_hunk(content);
        });
    });
    let step = move |accept: Option<bool>| {
        let (folder, hunks, i, _) = REVIEW.with(|r| r.borrow().clone());
        if let Some(h) = hunks.get(i) {
            let r = match accept {
                Some(true) => apply(&folder, &h.patch, &["--cached"]),
                Some(false) => apply(&folder, &h.patch, &["-R"]),
                None => Ok(()),
            };
            if let Err(e) = r {
                crate::views::toast_error(&e);
                return;
            }
            REVIEW.with(|r| {
                let mut r = r.borrow_mut();
                r.2 += 1;
                if accept == Some(true) {
                    r.3 += 1;
                }
            });
        }
        show_hunk(content);
    };
    let reject = move || {
        if ui::confirm(app::window(), "Reject", "Undo this change in the file? It cannot be brought back.") {
            step(Some(false))
        }
    };
    let commit = move || {
        let (folder, _, _, accepted) = REVIEW.with(|r| r.borrow().clone());
        let msg = ui::input_text(find(content, "rv.msg")).trim().to_string();
        if accepted == 0 {
            return crate::views::toast("Accept at least one hunk first");
        }
        if msg.is_empty() {
            return crate::views::toast("Write a commit message");
        }
        // (git commit runs hooks: in the background, the button turning meanwhile)
        let b = crate::views::motion::busy(find(content, "rv.commit-b"), "Committing…");
        std::thread::spawn(move || {
            let r = git(&folder, &["commit", "-m", &msg]);
            crate::rt::post(move || {
                b.done(r.is_ok());
                match r {
                    Ok(_) => {
                        crate::views::motion::toast_ok("Committed the accepted changes");
                        crate::views::close_dialog(1);
                    }
                    Err(e) => crate::views::toast_error(&e),
                }
            });
        });
    };
    crate::rt::on("rv.accept", move || step(Some(true)));
    crate::rt::on("rv.reject", reject);
    crate::rt::on("rv.skip", move || step(None));
    crate::rt::on("rv.commit", commit);
    ui::on_text_committed(find(content, "rv.msg"), move |_| commit());
    // A, R, S: accept, reject, skip (not while the message is typed)
    crate::views::workspace::lively::on_event(content, move |e| {
        if e.type_ != R_EVENT_KEY_DOWN || e.modifiers != 0 || crate::views::settings::local::widgets::is_text_field(unsafe { Rwindow_get_focused_widget(app::window()) }) {
            return false;
        }
        let ready = REVIEW.with(|r| r.borrow().2 < r.borrow().1.len());
        match e.key {
            R_KEY_A if ready => crate::rt::later(0.0, move || step(Some(true))),
            R_KEY_R if ready => crate::rt::later(0.0, reject),
            R_KEY_S if ready => crate::rt::later(0.0, move || step(None)),
            _ => return false,
        };
        true
    });
    crate::views::run_dialog_widget(content);
}

/// A new agent working in a git worktree of `agent_id`'s repository, on a new branch.
pub fn new_parallel_agent(agent_id: &str) {
    let Some(agent) = app::with(|a| a.agent(agent_id)) else { return };
    let folder = agent.folder();
    let top = match git(&folder, &["rev-parse", "--show-toplevel"]) {
        Ok(t) => t.trim().to_string(),
        Err(_) => return ui::alert(app::window(), "Parallel agent", &format!("{} is not in a git repository.", agent.name())),
    };
    let Some(branch) = crate::views::prompt("Parallel agent", &format!("A new branch and worktree of {}: the new agent works there, beside {}.", top, agent.name()), "agent/task-1") else { return };
    let branch = branch.trim().replace(' ', "-");
    if branch.is_empty() {
        return;
    }
    // `git worktree add` checks out the whole repository: on a thread, the window stays alive meanwhile
    crate::views::toast(&format!("Making the worktree of {branch}…"));
    let (agent_id, agent_name, mut data) = (agent_id.to_string(), agent.name(), agent.0.clone());
    std::thread::spawn(move || {
        let made = add_worktree(&top, &branch);
        crate::rt::post(move || {
            let dir = match made {
                Ok(d) => d,
                Err(e) => return ui::alert(app::window(), "Parallel agent", &e),
            };
            let dir_s = dir.to_string_lossy().into_owned();
            // the same CLI and settings, in the worktree (the sub-folder of the repo the agent was in, when it was one)
            let sub = Path::new(&folder).strip_prefix(&top).map(|p| p.to_path_buf()).unwrap_or_default();
            data["id"] = serde_json::json!(crate::agents::uuid());
            data["name"] = serde_json::json!(format!("{agent_name} · {branch}"));
            data["folder"] = serde_json::json!(dir.join(sub).to_string_lossy());
            data["worktreeOf"] = serde_json::json!(agent_id);
            data["branch"] = serde_json::json!(branch);
            data["autoStart"] = serde_json::json!(false);
            data["createdAt"] = serde_json::json!(crate::agents::chrono_now());
            let id = data["id"].as_str().unwrap_or("").to_string();
            app::with(|a| {
                a.store.put("agents", &id, &data);
                a.reload_agents();
            });
            crate::views::workspace::render_list();
            crate::views::toast(&format!("New agent on branch {branch} in {dir_s}"));
            crate::views::workspace::open(&id, 0);
        });
    });
}

/// A new branch `branch` and its worktree beside the repository `top` (<repo>-worktrees/<branch>).
pub fn add_worktree(top: &str, branch: &str) -> Result<std::path::PathBuf, String> {
    let repo = Path::new(top).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "repo".into());
    let dir = Path::new(top).parent().unwrap_or(Path::new("/")).join(format!("{repo}-worktrees")).join(branch.replace('/', "-"));
    git(top, &["worktree", "add", "-b", branch, &dir.to_string_lossy()])?;
    Ok(dir)
}

/// Merges `branch` into the branch checked out in `top`, then removes the worktree `wt` and the branch. Stops at
/// the first step that fails, saying which (the worktree and the agent stay, so nothing is lost).
pub fn merge_worktree(top: &str, wt: &str, branch: &str) -> Result<(), String> {
    git(top, &["merge", "--no-ff", "-m", &format!("Merge {branch}"), branch]).map_err(|e| format!("The merge stopped: {e}"))?;
    git(top, &["worktree", "remove", wt]).map_err(|e| format!("Merged, but the worktree {wt} could not be removed: {e}"))?;
    git(top, &["branch", "-d", branch]).map_err(|e| format!("Merged and removed the worktree, but not the branch {branch}: {e}"))?;
    Ok(())
}

/// Merges a worktree agent's branch back into the branch its parent is on, and removes the worktree.
pub fn finish_parallel_agent(agent_id: &str) {
    let Some(agent) = app::with(|a| a.agent(agent_id)) else { return };
    let Some(parent) = agent.0["worktreeOf"].as_str().and_then(|p| app::with(|a| a.agent(p))) else {
        return ui::alert(app::window(), "Merge", "This agent is not a parallel agent (no worktree).");
    };
    let branch = agent.0["branch"].as_str().unwrap_or("").to_string();
    if !ui::confirm(app::window(), "Merge and remove", &format!("Merge {branch} into {}'s branch, remove the worktree and this agent?", parent.name())) {
        return;
    }
    if let Ok(s) = git(&agent.folder(), &["status", "--porcelain"]) {
        if !s.trim().is_empty() {
            return ui::alert(app::window(), "Merge", "The worktree has uncommitted changes: review and commit them first.");
        }
    }
    let top = git(&parent.folder(), &["rev-parse", "--show-toplevel"]).map(|t| t.trim().to_string()).unwrap_or(parent.folder());
    let wt = git(&agent.folder(), &["rev-parse", "--show-toplevel"]).map(|t| t.trim().to_string()).unwrap_or(agent.folder());
    // the CLI leaves the worktree before it is removed (it ran inside the folder being deleted)
    app::with(|a| a.manager.stop(agent_id));
    crate::views::workspace::stop_shells(agent_id);
    // the merge (it runs the repository's hooks) and the removal of the worktree: on a thread
    crate::views::toast(&format!("Merging {branch}…"));
    let (agent_id, parent_name) = (agent_id.to_string(), parent.name());
    std::thread::spawn(move || {
        let merged = merge_worktree(&top, &wt, &branch);
        crate::rt::post(move || {
            if let Err(e) = merged {
                return ui::alert(app::window(), "Merge", &format!("{e}\nResolve it in {parent_name}."));
            }
            app::with(|a| {
                a.store.delete("agents", &agent_id);
                a.reload_agents();
            });
            crate::views::workspace::close();
            crate::views::workspace::render_list();
            crate::views::toast(&format!("Merged {branch}"));
        });
    });
}

#[cfg(test)]
mod tests {
    /// Parallel agents: a worktree on a new branch, a commit there, merged back and removed.
    #[test]
    fn worktree_add_merge_remove() {
        use super::{add_worktree, git, merge_worktree};
        let base = std::env::temp_dir().join(format!("nx-wt-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&base);
        let top = base.join("repo");
        crate::os::fs::create_dir_all(&top).unwrap();
        let t = top.to_string_lossy().into_owned();
        for a in [&["init", "-q", "-b", "main"][..], &["config", "user.email", "t@t"], &["config", "user.name", "T"], &["config", "commit.gpgsign", "false"]] {
            git(&t, a).unwrap();
        }
        crate::os::fs::write(top.join("a.txt"), "one\n").unwrap();
        git(&t, &["add", "."]).unwrap();
        git(&t, &["commit", "-qm", "init"]).unwrap();
        let wt = add_worktree(&t, "agent/task-1").unwrap();
        assert_eq!(wt, base.join("repo-worktrees").join("agent-task-1"));
        let w = wt.to_string_lossy().into_owned();
        assert_eq!(git(&w, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap().trim(), "agent/task-1");
        crate::os::fs::write(wt.join("b.txt"), "two\n").unwrap();
        git(&w, &["add", "."]).unwrap();
        git(&w, &["commit", "-qm", "work"]).unwrap();
        // the same branch twice is refused
        assert!(add_worktree(&t, "agent/task-1").is_err());
        merge_worktree(&t, &w, "agent/task-1").unwrap();
        assert!(top.join("b.txt").exists());
        assert!(!wt.exists());
        assert!(git(&t, &["branch", "--list", "agent/task-1"]).unwrap().trim().is_empty());
        let _ = crate::os::fs::remove_dir_all(&base);
    }

    #[test]
    fn accept_stages_and_reject_undoes() {
        let dir = std::env::temp_dir().join(format!("nx-review-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&dir);
        crate::os::fs::create_dir_all(&dir).unwrap();
        let d = dir.to_string_lossy().to_string();
        let g = |args: &[&str]| crate::views::git::git(&d, args).unwrap();
        g(&["init", "-q"]);
        g(&["config", "user.email", "t@t"]);
        g(&["config", "user.name", "t"]);
        let original: String = (1..=30).map(|i| format!("line {i}\n")).collect();
        crate::os::fs::write(dir.join("f.txt"), &original).unwrap();
        g(&["add", "."]);
        g(&["commit", "-qm", "init"]);
        let changed = original.replace("line 2\n", "LINE TWO\n").replace("line 28\n", "LINE 28\n");
        crate::os::fs::write(dir.join("f.txt"), &changed).unwrap();
        let hunks = super::parse_hunks(&g(&["diff", "--no-color", "-U3"]));
        assert_eq!(hunks.len(), 2);
        super::apply(&d, &hunks[0].patch, &["--cached"]).unwrap();
        super::apply(&d, &hunks[1].patch, &["-R"]).unwrap();
        assert!(g(&["diff", "--cached"]).contains("+LINE TWO"));
        let now = crate::os::fs::read_to_string(dir.join("f.txt")).unwrap();
        assert!(now.contains("LINE TWO") && now.contains("line 28") && !now.contains("LINE 28"));
        // a file with CRLF line ends, reviewed from a sub-folder of the repository
        g(&["commit", "-qam", "two"]);
        crate::os::fs::create_dir_all(dir.join("sub")).unwrap();
        crate::os::fs::write(dir.join("win.txt"), "one\r\ntwo\r\nthree\r\n").unwrap();
        g(&["add", "."]);
        g(&["commit", "-qm", "crlf"]);
        crate::os::fs::write(dir.join("win.txt"), "one\r\nTWO\r\nthree\r\n").unwrap();
        let top = g(&["rev-parse", "--show-toplevel"]).trim().to_string();
        let hunks = super::parse_hunks(&g(&["diff", "--no-color", "-U3"]));
        assert_eq!(hunks.len(), 1);
        super::apply(&top, &hunks[0].patch, &["--cached"]).unwrap();
        assert!(g(&["diff", "--cached"]).contains("+TWO"));
        let _ = crate::os::fs::remove_dir_all(&dir);
    }

    #[test]
    fn splits_hunks() {
        let d = "diff --git a/x.txt b/x.txt\nindex 1..2 100644\n--- a/x.txt\n+++ b/x.txt\n@@ -1,2 +1,2 @@\n-a\n+b\n c\n@@ -10 +10 @@\n-y\n+z\n";
        let h = super::parse_hunks(d);
        assert_eq!(h.len(), 2);
        assert_eq!(h[0].file, "x.txt");
        assert!(h[1].patch.starts_with("diff --git a/x.txt b/x.txt\nindex 1..2 100644\n--- a/x.txt\n+++ b/x.txt\n@@ -10 +10 @@\n"));
    }
}
