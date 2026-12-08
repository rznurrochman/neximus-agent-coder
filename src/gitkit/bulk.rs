//! What the bulk actions of the Git menu need from git (docs/bulk-actions/BRIEF.md, menu 10), the same for the
//! desktop (gitkit/manage.rs) and the web API (`POST /api/git/r/<repo>/bulk`): which branches are merged, the
//! default branch, and one id of a bulk action run with the very functions the single actions use.
use super::*;

/// The actions a bulk run knows (the web API refuses others).
pub const ACTIONS: [&str; 5] = ["branch.delete", "branch.delete-merged", "remote-branch.delete", "tag.delete", "stash.drop"];

/// Which local branches are merged, for the warnings of a branch delete and for "Delete merged branches".
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MergeInfo {
    /// the branch the repository's work goes into (origin/HEAD, else main / master / trunk / develop, else the current)
    pub default: Option<String>,
    /// local branches whose commits are all in HEAD
    pub merged_head: Vec<String>,
    /// local branches whose commits are all in the default branch
    pub merged_default: Vec<String>,
}

fn merged_into(t: &Target, rev: &str) -> R<Vec<String>> {
    let p = run0(t, &["for-each-ref", &format!("--merged={rev}"), "--format=%(refname:short)", "refs/heads"])?;
    if p.code != 0 {
        return Ok(Vec::new());
    }
    Ok(p.stdout.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect())
}

/// The default branch: the one the default remote's HEAD names, else a usual name that exists here, else the
/// current branch.
pub fn default_branch(t: &Target, st: &State) -> Option<String> {
    let local = |n: &str| st.branches.iter().any(|b| b.name == n);
    if let Some(remote) = st.default_remote() {
        if let Ok(p) = run0(t, &["symbolic-ref", "-q", "--short", &format!("refs/remotes/{remote}/HEAD")]) {
            let name = p.stdout.trim().strip_prefix(&format!("{remote}/")).unwrap_or("").to_string();
            if p.code == 0 && local(&name) {
                return Some(name);
            }
        }
    }
    if let Ok(p) = run0(t, &["config", "init.defaultBranch"]) {
        let name = p.stdout.trim().to_string();
        if !name.is_empty() && local(&name) {
            return Some(name);
        }
    }
    ["main", "master", "trunk", "develop"].iter().find(|n| local(n)).map(|n| n.to_string()).or_else(|| st.status.branch.clone())
}

pub fn merge_info(t: &Target, st: &State) -> R<MergeInfo> {
    let default = default_branch(t, st);
    let merged_head = if st.head_sha.is_some() { merged_into(t, "HEAD")? } else { Vec::new() };
    let merged_default = match &default {
        Some(d) => merged_into(t, &format!("refs/heads/{d}"))?,
        None => Vec::new(),
    };
    Ok(MergeInfo { default, merged_head, merged_default })
}

/// Whether `git branch -d` takes it: its commits are all in its upstream (when it has one that still exists),
/// else all in HEAD.
pub fn safe_delete(b: &Branch, info: &MergeInfo) -> bool {
    match &b.upstream {
        Some(_) if !b.gone => b.ahead == 0,
        _ => info.merged_head.contains(&b.name),
    }
}

/// The branches "Delete merged branches" offers: merged into the default branch, not the current or the default.
pub fn merged_branches(st: &State, info: &MergeInfo) -> Vec<String> {
    let Some(default) = &info.default else { return Vec::new() };
    st.branches.iter().filter(|b| !b.current && &b.name != default && info.merged_default.contains(&b.name)).map(|b| b.name.clone()).collect()
}

/// The stashes now: (stash@{n}, sha), newest first.
pub fn stash_list(t: &Target) -> R<Vec<(String, String)>> {
    let p = run0(t, &["stash", "list", "--format=%gd%x00%H"])?;
    Ok(p.stdout.lines().filter_map(|l| l.split_once('\0')).map(|(r, s)| (r.to_string(), s.to_string())).collect())
}

/// The index of a stash ref ("stash@{3}" -> 3).
fn stash_index(r: &str) -> usize {
    r.trim_start_matches("stash@{").trim_end_matches('}').parse().unwrap_or(usize::MAX)
}

/// Stash ids (their commit SHAs) in the order to drop them: the highest index first, so the indexes of the ones
/// still to come do not shift. Unknown SHAs go last (they fail on their own).
pub fn stash_order(ids: &[String], list: &[(String, String)]) -> Vec<String> {
    let mut v: Vec<(usize, String)> = ids.iter().map(|id| (list.iter().find(|(_, s)| s == id).map(|(r, _)| stash_index(r)).unwrap_or(usize::MAX), id.clone())).collect();
    v.sort_by(|a, b| match (a.0 == usize::MAX, b.0 == usize::MAX) {
        (false, false) => b.0.cmp(&a.0),
        (x, y) => x.cmp(&y),
    });
    v.into_iter().map(|x| x.1).collect()
}

/// Drops the stash whose commit is `sha`, wherever it is in the list now (dropping one shifts the others).
pub fn drop_stash(t: &Target, sha: &str) -> R<String> {
    let sha = sha_of(sha)?;
    let list = stash_list(t)?;
    let Some((r, _)) = list.iter().find(|(_, s)| *s == sha) else { return Err("This stash is gone.".into()) };
    Ok(stash(t, "drop", r)?.output)
}

/// The options of a bulk run.
#[derive(Clone, Debug, Default)]
pub struct BulkOpts {
    /// branch.delete: `-D` instead of `-d`
    pub force: bool,
    /// tag.delete: delete the tag here
    pub local: bool,
    /// tag.delete: also delete it on this remote
    pub remote: Option<String>,
    /// branch.delete-merged: the branch they must be merged into
    pub default: Option<String>,
}

fn not_on_remote(e: &Fail) -> bool {
    let m = e.to_string().to_lowercase();
    m.contains("remote ref does not exist") || m.contains("unable to delete")
}

/// A push --delete of a ref the remote does not have: some remotes refuse it, a local one only warns.
fn was_missing(out: &str) -> bool {
    out.to_lowercase().contains("non-existent ref")
}

/// One id of a bulk action, through the functions the single actions use. Ok: a detail for the summary.
pub fn bulk_one(t: &Target, action: &str, id: &str, o: &BulkOpts) -> R<String> {
    match action {
        "branch.delete" => delete_branch(t, id, o.force).map(|_| String::new()),
        "branch.delete-merged" => {
            // merged into the default branch: nothing is lost with -D (checked again here, things change)
            let Some(d) = o.default.as_deref() else { return Err("Which default branch?".into()) };
            let (name, base) = (ref_name(id, "branch")?, ref_name(d, "branch")?);
            if name == base {
                return Err(format!("{name} is the default branch.").into());
            }
            let p = run0(t, &["merge-base", "--is-ancestor", &format!("refs/heads/{name}"), &format!("refs/heads/{base}")])?;
            if p.code != 0 {
                return Err(format!("not merged into {base} (any more)").into());
            }
            delete_branch(t, &name, true).map(|_| String::new())
        }
        "remote-branch.delete" => delete_remote_branch(t, id).map(|out| if was_missing(&out) { "it was already gone on the remote".into() } else { String::new() }),
        "tag.delete" => {
            let mut notes = Vec::new();
            if o.local {
                delete_tag(t, id)?;
            }
            if let Some(r) = &o.remote {
                match delete_remote_tag(t, id, r) {
                    Ok(out) if was_missing(&out) => notes.push(format!("was not on {r}")),
                    Ok(_) => notes.push(format!("deleted on {r}")),
                    // a tag that was never pushed: there is nothing to delete there
                    Err(e) if o.local && not_on_remote(&e) => notes.push(format!("was not on {r}")),
                    Err(e) => {
                        return Err(if o.local { format!("Deleted here, but not on {r}: {e}").into() } else { e });
                    }
                }
            }
            if !o.local && o.remote.is_none() {
                return Err("Nothing to do: delete it here, on the remote, or both.".into());
            }
            Ok(notes.join("; "))
        }
        "stash.drop" => drop_stash(t, id).map(|_| String::new()),
        _ => Err(format!("Unknown action \"{action}\".").into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn stashes_go_from_the_highest_index_down() {
        let list = vec![("stash@{0}".to_string(), "a".to_string()), ("stash@{1}".into(), "b".into()), ("stash@{2}".into(), "c".into()), ("stash@{10}".into(), "k".into())];
        assert_eq!(stash_order(&s(&["a", "c", "x", "k", "b"]), &list), s(&["k", "c", "b", "a", "x"]));
        assert_eq!(stash_index("stash@{12}"), 12);
    }

    #[test]
    fn safe_delete_follows_git_branch_d() {
        let info = MergeInfo { default: Some("main".into()), merged_head: s(&["main", "done"]), merged_default: s(&["main", "done"]) };
        let b = |name: &str, up: Option<&str>, ahead: u32, gone: bool| Branch { name: name.into(), upstream: up.map(String::from), ahead, gone, ..Default::default() };
        assert!(safe_delete(&b("done", None, 0, false), &info));
        assert!(!safe_delete(&b("wip", None, 0, false), &info));
        // pushed and up to date: -d takes it even when HEAD does not have it
        assert!(safe_delete(&b("pushed", Some("origin/pushed"), 0, false), &info));
        assert!(!safe_delete(&b("pushed", Some("origin/pushed"), 2, false), &info));
        // its upstream is gone: HEAD decides
        assert!(!safe_delete(&b("old", Some("origin/old"), 0, true), &info));
    }

    fn git(dir: &std::path::Path, args: &[&str]) {
        let t = Target { folder: dir.to_string_lossy().into_owned(), run_as: String::new() };
        ok0(&t, args).unwrap_or_else(|e| panic!("git {args:?}: {e}"));
    }

    #[test]
    fn real_repository_bulk() {
        if find_git().is_none() {
            return;
        }
        let base = std::env::temp_dir().join(format!("nx-gitbulk-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&base);
        let (dir, remote) = (base.join("work"), base.join("remote.git"));
        crate::os::fs::create_dir_all(&dir).unwrap();
        crate::os::fs::create_dir_all(&remote).unwrap();
        git(&remote, &["init", "-q", "--bare", "-b", "main"]);
        let t = Target { folder: dir.to_string_lossy().into_owned(), run_as: String::new() };
        let commit = |file: &str, msg: &str| {
            crate::os::fs::write(dir.join(file), msg).unwrap();
            git(&dir, &["add", "-A"]);
            git(&dir, &["commit", "-q", "-m", msg]);
        };
        git(&dir, &["init", "-q", "-b", "main"]);
        git(&dir, &["config", "user.name", "Test"]);
        git(&dir, &["config", "user.email", "t@example.com"]);
        commit("a.txt", "first");
        git(&dir, &["remote", "add", "origin", &remote.to_string_lossy()]);
        // done: merged into main; wip: one commit of its own; dev: the current branch, one commit ahead of main
        git(&dir, &["branch", "done"]);
        git(&dir, &["checkout", "-q", "-b", "wip"]);
        commit("w.txt", "wip");
        git(&dir, &["checkout", "-q", "main"]);
        git(&dir, &["push", "-q", "origin", "main", "wip", "done"]);
        git(&dir, &["remote", "set-head", "origin", "main"]);
        git(&dir, &["checkout", "-q", "-b", "dev"]);
        commit("d.txt", "dev");
        let st = state(&t).unwrap();
        let info = merge_info(&t, &st).unwrap();
        assert_eq!(info.default.as_deref(), Some("main"));
        assert!(info.merged_default.contains(&"done".to_string()) && !info.merged_default.contains(&"wip".to_string()));
        // neither the current (dev) nor the default (main)
        assert_eq!(merged_branches(&st, &info), s(&["done"]));
        let o = BulkOpts { default: info.default.clone(), ..Default::default() };
        assert!(bulk_one(&t, "branch.delete-merged", "wip", &o).is_err());
        assert!(bulk_one(&t, "branch.delete-merged", "main", &o).is_err());
        bulk_one(&t, "branch.delete-merged", "done", &o).unwrap();
        // not merged: -d refuses, -D deletes
        assert!(bulk_one(&t, "branch.delete", "wip", &BulkOpts::default()).is_err());
        bulk_one(&t, "branch.delete", "wip", &BulkOpts { force: true, ..Default::default() }).unwrap();
        bulk_one(&t, "remote-branch.delete", "origin/wip", &BulkOpts::default()).unwrap();
        // (a local remote only warns about a branch it does not have; a server refuses: either is reported)
        match bulk_one(&t, "remote-branch.delete", "origin/nope", &BulkOpts::default()) {
            Ok(d) => assert_eq!(d, "it was already gone on the remote"),
            Err(e) => assert!(not_on_remote(&e), "{e}"),
        }
        // tags: a pushed one goes on both sides, a local-only one says it was not there
        git(&dir, &["tag", "v1"]);
        git(&dir, &["tag", "v2"]);
        git(&dir, &["push", "-q", "origin", "v1"]);
        let both = BulkOpts { local: true, remote: Some("origin".into()), ..Default::default() };
        assert_eq!(bulk_one(&t, "tag.delete", "v1", &both).unwrap(), "deleted on origin");
        assert_eq!(bulk_one(&t, "tag.delete", "v2", &both).unwrap(), "was not on origin");
        let remote_tags = ok0(&Target { folder: remote.to_string_lossy().into_owned(), run_as: String::new() }, &["tag"]).unwrap();
        assert!(remote_tags.is_empty());
        // stashes: dropped by SHA from the highest index down, the others keep theirs
        for n in 0..4 {
            crate::os::fs::write(dir.join("a.txt"), format!("change {n}")).unwrap();
            stash_save(&t, &format!("s{n}"), false, false).unwrap();
        }
        let list = stash_list(&t).unwrap();
        assert_eq!(list.len(), 4);
        let pick = s(&[&list[0].1, &list[2].1, &list[3].1]);
        for sha in stash_order(&pick, &list) {
            bulk_one(&t, "stash.drop", &sha, &BulkOpts::default()).unwrap();
        }
        let left = stash_list(&t).unwrap();
        assert_eq!(left, vec![("stash@{0}".to_string(), list[1].1.clone())]);
        assert!(bulk_one(&t, "stash.drop", &list[0].1, &BulkOpts::default()).is_err());
        let _ = crate::os::fs::remove_dir_all(&base);
    }
}
