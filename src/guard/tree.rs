//! Build trees: a process named by a pausable rule whose ancestors up to the agent's shell are not, with all its
//! descendants (a whole `cargo build`, or `make` with its shells and compilers). The youngest tree is paused first;
//! a tree that holds a protected app or an agent's CLI is never touched.
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, Default)]
pub struct Node {
    pub pid: u32,
    pub ppid: u32,
    pub start: u64,
    /// the guard's own user
    pub own: bool,
    /// named by a rule that allows pausing
    pub pausable: bool,
    /// a protected app, an agent's CLI or the session root of a terminal: never paused
    pub keep: bool,
    pub rss: u64,
}

pub type Table = HashMap<u32, Node>;

pub fn children(table: &Table) -> HashMap<u32, Vec<u32>> {
    let mut map: HashMap<u32, Vec<u32>> = HashMap::new();
    for n in table.values() {
        map.entry(n.ppid).or_default().push(n.pid);
    }
    for v in map.values_mut() {
        v.sort_unstable();
    }
    map
}

/// `root` and everything below it.
pub fn descendants(kids: &HashMap<u32, Vec<u32>>, root: u32) -> Vec<u32> {
    let mut out = vec![root];
    let mut i = 0;
    let mut seen = HashSet::from([root]);
    while i < out.len() {
        if let Some(k) = kids.get(&out[i]) {
            for c in k {
                if seen.insert(*c) {
                    out.push(*c);
                }
            }
        }
        i += 1;
    }
    out
}

/// The roots of the build trees: pausable processes of the user with no pausable ancestor (looking up until a
/// process kept, of another user, or pid 1).
pub fn roots(table: &Table) -> Vec<u32> {
    let mut out = Vec::new();
    for n in table.values() {
        if !n.pausable || !n.own || n.keep {
            continue;
        }
        let mut top = true;
        let mut p = n.ppid;
        let mut hops = 0;
        while let Some(a) = table.get(&p) {
            hops += 1;
            if a.keep || !a.own || a.pid <= 1 || hops > 64 {
                break;
            }
            if a.pausable {
                top = false;
                break;
            }
            p = a.ppid;
        }
        if top {
            out.push(n.pid);
        }
    }
    out.sort_unstable();
    out
}

/// A tree that may be paused: none of it kept, all of it the user's.
pub fn tree_ok(table: &Table, members: &[u32]) -> bool {
    members.iter().all(|p| table.get(p).is_some_and(|n| n.own && !n.keep))
}

/// The youngest tree that is not paused yet (by the start of its root), with its members.
pub fn youngest(table: &Table, paused_roots: &HashSet<(u32, u64)>) -> Option<(u32, Vec<u32>)> {
    let kids = children(table);
    let mut best: Option<(u64, u32, Vec<u32>)> = None;
    for root in roots(table) {
        let n = &table[&root];
        if paused_roots.contains(&(root, n.start)) {
            continue;
        }
        let members = descendants(&kids, root);
        if !tree_ok(table, &members) {
            continue;
        }
        if best.as_ref().is_none_or(|b| (n.start, root) > (b.0, b.1)) {
            best = Some((n.start, root, members));
        }
    }
    best.map(|b| (b.1, b.2))
}

/// The memory a tree holds.
pub fn tree_rss(table: &Table, members: &[u32]) -> u64 {
    members.iter().filter_map(|p| table.get(p)).map(|n| n.rss).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(pid: u32, ppid: u32, start: u64, pausable: bool, keep: bool) -> Node {
        Node { pid, ppid, start, own: true, pausable, keep, rss: 100 }
    }

    /// kitty(10, kept) > bash(11) > claude(12, kept) > bash(13) > cargo(14) > rustc(15) > cc(16) > ld(17)
    /// daemon shell(20, kept) > bash(21) > make(22) > sh(23) > gcc(24)
    /// another user's cargo (30), a cargo started later in the same shell (40 > 41 rustc)
    fn table() -> Table {
        let mut t = Table::new();
        for n in [
            node(1, 0, 0, false, false),
            node(10, 1, 10, false, true),
            node(11, 10, 11, false, false),
            node(12, 11, 12, false, true),
            node(13, 12, 13, false, false),
            node(14, 13, 100, true, false),
            node(15, 14, 101, true, false),
            node(16, 15, 102, true, false),
            node(17, 16, 103, true, false),
            node(20, 1, 20, false, true),
            node(21, 20, 21, false, false),
            node(22, 21, 200, true, false),
            node(23, 22, 201, false, false),
            node(24, 23, 202, true, false),
            Node { own: false, ..node(30, 1, 300, true, false) },
            node(40, 13, 150, true, false),
            node(41, 40, 151, true, false),
        ] {
            t.insert(n.pid, n);
        }
        t
    }

    #[test]
    fn roots_are_the_top_builds() {
        assert_eq!(roots(&table()), vec![14, 22, 40]);
    }

    #[test]
    fn youngest_first_and_whole_tree() {
        let t = table();
        let (root, members) = youngest(&t, &HashSet::new()).unwrap();
        assert_eq!(root, 22, "make started last");
        assert_eq!(members, vec![22, 23, 24], "the unnamed shell in between is part of the tree");
        let paused = HashSet::from([(22, 200)]);
        let (root, members) = youngest(&t, &paused).unwrap();
        assert_eq!((root, members), (40, vec![40, 41]));
        let paused = HashSet::from([(22, 200), (40, 150)]);
        let (root, members) = youngest(&t, &paused).unwrap();
        assert_eq!((root, members), (14, vec![14, 15, 16, 17]));
        let paused = HashSet::from([(22, 200), (40, 150), (14, 100)]);
        assert!(youngest(&t, &paused).is_none());
        // a pid used again (another start) is not the paused one
        let paused = HashSet::from([(22, 999)]);
        assert_eq!(youngest(&t, &paused).unwrap().0, 22);
    }

    #[test]
    fn never_trees_with_kept_or_foreign_members() {
        let mut t = table();
        // an agent CLI started below the make tree (odd, but then the tree is left alone)
        t.insert(25, node(25, 24, 203, false, true));
        let (root, _) = youngest(&t, &HashSet::new()).unwrap();
        assert_eq!(root, 40);
        // another user's process below the cargo tree
        t.insert(42, Node { own: false, ..node(42, 41, 152, false, false) });
        let (root, _) = youngest(&t, &HashSet::new()).unwrap();
        assert_eq!(root, 14);
        assert_eq!(tree_rss(&t, &[14, 15]), 200);
    }

    #[test]
    fn nothing_matched_nothing_paused() {
        let mut t = table();
        for n in t.values_mut() {
            n.pausable = false;
        }
        assert!(youngest(&t, &HashSet::new()).is_none());
    }

    #[test]
    fn cycles_do_not_hang() {
        let mut t = Table::new();
        t.insert(5, node(5, 6, 1, true, false));
        t.insert(6, node(6, 5, 2, false, false));
        let _ = roots(&t);
        let kids = children(&t);
        assert_eq!(descendants(&kids, 5), vec![5, 6]);
    }
}
