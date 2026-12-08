//! Git of a folder: branch, changes, diff, commit, pull and push (the Git tab of the agent window; the Git menu
//! builds on it). Runs the git program of the system, off the UI thread.
use crate::rt;
use crate::ui::{self, esc, find};
use raven::*;
use std::cell::RefCell;
use crate::os::process::Command;

thread_local! {
    static STATE: RefCell<(Rid, String, Vec<String>)> = const { RefCell::new((R_INVALID_ID, String::new(), Vec::new())) };
}

pub fn git(folder: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git").envs(crate::agents::git_trust_env()).args(args).current_dir(folder).env("GIT_TERMINAL_PROMPT", "0").output().map_err(|e| format!("git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// Runs git off the UI thread, then `done` on it.
pub fn git_async(folder: &str, args: Vec<String>, done: impl FnOnce(Result<String, String>) + Send + 'static) {
    let folder = folder.to_string();
    std::thread::spawn(move || {
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let r = git(&folder, &refs);
        rt::post(move || done(r));
    });
}

const XML: &str = r#"<VBox Spacing="8">
  <HBox Spacing="8">
    <Label Name="git.branch" TextSize="15" Text="" Slot.VAlign="Center"/>
    <Label Name="git.sync" Class="dim" Text="" Slot.VAlign="Center"/>
    <Spacer Slot.Fill="1"/>
    <Button Text="⟳ Refresh" Style="Flat" OnClicked="git.refresh"/>
    <Button Text="Review changes" Tooltip="Accept or reject each change before committing" OnClicked="git.review"/>
    <Button Text="Pull" OnClicked="git.pull"/>
    <Button Text="Push" OnClicked="git.push"/>
  </HBox>
  <Splitter MinPaneSize="120" Slot.Fill="1">
    <VBox Spacing="6" Slot.Fill="0.35">
      <Label Class="dim" Text="Changes"/>
      <ListView Name="git.files" Slot.Fill="1"/>
      <TextInput Name="git.message" Placeholder="Commit message"/>
      <HBox Spacing="6"><Button Text="Commit all" Style="Primary" OnClicked="git.commit" Slot.Fill="1"/></HBox>
    </VBox>
    <TextEditor Name="git.diff" ReadOnly="true" LineNumbers="false" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12" Slot.Fill="0.65"/>
  </Splitter>
</VBox>"#;

pub fn show_for(container: Rid, folder: &str) {
    let built = STATE.with(|s| s.borrow().0 != R_INVALID_ID);
    if !built {
        let w = widget_from_xml(XML);
        unsafe { Rwidget_add_child(container, w) };
        STATE.with(|s| s.borrow_mut().0 = w);
        crate::views::on_list_select(find(w, "git.files"), |i| {
            let (w, folder, files) = STATE.with(|s| s.borrow().clone());
            let Some(line) = files.get(i as usize) else { return };
            let path = line.get(3..).unwrap_or("").to_string();
            let path = path.rsplit(" -> ").next().unwrap_or(&path).to_string();
            let untracked = line.starts_with("??");
            let args = if untracked { vec!["diff".into(), "--no-index".into(), "--".into(), "/dev/null".into(), path] } else { vec!["diff".into(), "HEAD".into(), "--".into(), path] };
            git_async(&folder, args, move |r| {
                let text = match r { Ok(t) => t, Err(e) => e };
                unsafe { Rtext_editor_set_text(find(w, "git.diff"), cstr(&text).as_ptr()) };
            });
        });
        rt::on("git.refresh", refresh);
        rt::on("git.review", || {
            let folder = STATE.with(|s| s.borrow().1.clone());
            crate::views::review::open(&folder);
        });
        rt::on("git.pull", || run_op(&["pull", "--ff-only"], "Pulled"));
        rt::on("git.push", || run_op(&["push"], "Pushed"));
        rt::on("git.commit", || {
            let (w, folder, _) = STATE.with(|s| s.borrow().clone());
            let msg = ui::input_text(find(w, "git.message")).trim().to_string();
            if msg.is_empty() {
                return crate::views::toast("Write a commit message first");
            }
            git_async(&folder, vec!["add".into(), "-A".into()], move |r| {
                if let Err(e) = r {
                    return crate::views::toast_error(&e);
                }
                let (_, folder, _) = STATE.with(|s| s.borrow().clone());
                git_async(&folder, vec!["commit".into(), "-m".into(), msg], move |r| match r {
                    Ok(_) => {
                        ui::set_input_text(find(w, "git.message"), "");
                        crate::views::toast("Committed");
                        refresh();
                    }
                    Err(e) => crate::views::toast_error(&e),
                });
            });
        });
    }
    STATE.with(|s| s.borrow_mut().1 = folder.to_string());
    refresh();
}

fn run_op(args: &'static [&'static str], done: &'static str) {
    let (_, folder, _) = STATE.with(|s| s.borrow().clone());
    crate::views::toast(&format!("git {}…", args[0]));
    git_async(&folder, args.iter().map(|s| s.to_string()).collect(), move |r| {
        match r {
            Ok(_) => crate::views::toast(done),
            Err(e) => crate::views::toast_error(&e),
        }
        refresh();
    });
}

pub fn refresh() {
    let (w, folder, _) = STATE.with(|s| s.borrow().clone());
    if w == R_INVALID_ID || folder.is_empty() {
        return;
    }
    git_async(&folder, vec!["status".into(), "--porcelain=v1".into(), "-b".into()], move |r| {
        let list = find(w, "git.files");
        unsafe { Rlist_view_clear_items(list) };
        match r {
            Err(e) => {
                ui::set_text(find(w, "git.branch"), "Not a git repository");
                ui::set_text(find(w, "git.sync"), &esc(&e));
                STATE.with(|s| s.borrow_mut().2.clear());
            }
            Ok(out) => {
                let mut lines = out.lines();
                let head = lines.next().unwrap_or("").trim_start_matches("## ").to_string();
                let (branch, sync) = head.split_once(' ').map(|(b, s)| (b.to_string(), s.to_string())).unwrap_or((head.clone(), String::new()));
                ui::set_text(find(w, "git.branch"), &format!("⎇ {}", branch.split("...").next().unwrap_or(&branch)));
                ui::set_text(find(w, "git.sync"), &sync);
                let files: Vec<String> = lines.map(String::from).collect();
                for f in &files {
                    unsafe { Rlist_view_add_item(list, cstr(f).as_ptr()) };
                }
                if files.is_empty() {
                    unsafe { Rtext_editor_set_text(find(w, "git.diff"), cstr("Nothing changed since the last commit.").as_ptr()) };
                }
                STATE.with(|s| s.borrow_mut().2 = files);
            }
        }
    });
}
