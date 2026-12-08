//! The three-way decision per item: the base (the hash this machine last agreed on with the bundle), this machine's
//! hash now and the bundle's hash now. `None` is "not there" (never made, or deleted: the bundle keeps a tombstone).
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// the same on both sides
    Same,
    /// changed or made here only: upload
    Push,
    /// changed or made in the bundle only: take it
    Pull,
    /// deleted in the bundle, unchanged here: delete here
    DeleteLocal,
    /// deleted here, unchanged in the bundle: delete in the bundle
    DeleteRemote,
    /// changed on both sides (or changed on one and deleted on the other)
    Conflict,
}

/// What the user picked for a conflict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    /// this machine's version wins (it is uploaded; a deletion here deletes it in the bundle)
    Local,
    /// the bundle's version wins
    Remote,
    /// both stay: the bundle's version comes in as a copy (items of collections), this machine's is uploaded
    Both,
}

impl Choice {
    pub fn parse(s: &str) -> Option<Choice> {
        match s {
            "local" => Some(Choice::Local),
            "remote" => Some(Choice::Remote),
            "both" => Some(Choice::Both),
            _ => None,
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            Choice::Local => "local",
            Choice::Remote => "remote",
            Choice::Both => "both",
        }
    }
}

pub fn decide(base: Option<&str>, local: Option<&str>, remote: Option<&str>) -> Act {
    if local == remote {
        return Act::Same;
    }
    if base == local {
        // only the bundle changed
        return if remote.is_none() { Act::DeleteLocal } else { Act::Pull };
    }
    if base == remote {
        // only this machine changed
        return if local.is_none() { Act::DeleteRemote } else { Act::Push };
    }
    Act::Conflict
}

/// What a conflict becomes with the user's choice.
pub fn resolve(local: Option<&str>, remote: Option<&str>, choice: Choice) -> Act {
    match choice {
        Choice::Local => {
            if local.is_some() {
                Act::Push
            } else {
                Act::DeleteRemote
            }
        }
        Choice::Remote => {
            if remote.is_some() {
                Act::Pull
            } else {
                Act::DeleteLocal
            }
        }
        // "both" needs both versions; with one side deleted it keeps the one that is there on both sides
        Choice::Both => match (local.is_some(), remote.is_some()) {
            (true, true) => Act::Conflict,
            (true, false) => Act::Push,
            _ => Act::Pull,
        },
    }
}

/// The decision for every key of the three maps (sorted by key). Keys that are on neither side (a deletion both
/// sides already agree on) come out as `Same`: the caller drops them from the base.
pub fn plan(base: &BTreeMap<String, String>, local: &BTreeMap<String, String>, remote: &BTreeMap<String, Option<String>>) -> Vec<(String, Act)> {
    let keys: BTreeSet<&String> = base.keys().chain(local.keys()).chain(remote.keys()).collect();
    keys.into_iter()
        .map(|k| {
            let b = base.get(k).map(String::as_str);
            let l = local.get(k).map(String::as_str);
            let r = remote.get(k).and_then(|h| h.as_deref());
            let act = decide(b, l, r);
            // deleted here only when the bundle says so (it keeps a tombstone for what was deleted). An item the
            // bundle does not know at all is a bundle that was emptied, replaced or written by a machine that lost a
            // race: this machine's copy goes back into it instead of being deleted
            let act = if act == Act::DeleteLocal && !remote.contains_key(k) { Act::Push } else { act };
            (k.clone(), act)
        })
        .collect()
}
