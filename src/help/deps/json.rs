//! The catalog and the statuses as JSON, for the desktop and web Dependencies pages.
use super::super::distro::{self, Distro, Family};
use super::{install_cmd, plan, Dep, State, Status, DEPS, GROUPS, PRESETS};
use serde_json::{json, Value};
use std::collections::HashMap;

fn li(lang: &str) -> usize {
    usize::from(lang == "id")
}

fn family_key(f: Family) -> &'static str {
    match f {
        Family::Arch => "arch",
        Family::Debian => "debian",
        Family::Fedora => "fedora",
        Family::Suse => "suse",
        Family::Unknown => "unknown",
    }
}

/// The command shown for an item on a distro, and whether it needs sudo; null when it cannot be installed there.
fn preview(d: &Dep, distro: &Distro) -> Value {
    let Some(c) = install_cmd(d, distro) else { return Value::Null };
    let opts = d.options.map(super::Options::defaults).unwrap_or_default();
    let sudo = plan::step_body(d, distro, &opts).is_some_and(|b| plan::needs_sudo(&b));
    json!({ "shown": c.shown, "needs_sudo": sudo })
}

/// Groups, presets, this machine's distro and every item (texts in `lang`, "en" or "id") with its install preview
/// per family and for this machine.
pub fn catalog_json(lang: &str) -> Value {
    let i = li(lang);
    let here = distro::detect();
    let families = [Family::Arch, Family::Debian, Family::Fedora, Family::Suse, Family::Unknown];
    let items: Vec<Value> = DEPS
        .iter()
        .map(|d| {
            let mut install = serde_json::Map::new();
            for f in families {
                install.insert(family_key(f).into(), preview(d, &Distro::of(f)));
            }
            json!({
                "key": d.key,
                "group": d.group,
                "label": d.label,
                "uses": d.uses[i],
                "post": d.post[i],
                "lts": d.lts[i],
                "menus": d.menus,
                "requires": d.requires,
                "presets": d.presets,
                "options": d.options.map(|o| json!({
                    "key": o.key,
                    "label": o.label[i],
                    "items": o.items.iter().map(|(k, l, on)| json!({ "key": k, "label": l, "default": on })).collect::<Vec<_>>(),
                })),
                "service": matches!(d.check, super::Check::Service(_) | super::Check::Group(_) | super::Check::Kvm),
                "install": install,
                "here": preview(d, &here),
            })
        })
        .collect();
    json!({
        "lang": if i == 1 { "id" } else { "en" },
        "groups": GROUPS.iter().map(|(k, en, id)| json!({ "key": k, "label": if i == 1 { id } else { en } })).collect::<Vec<_>>(),
        "presets": PRESETS.iter().map(|(k, en, id)| json!({
            "key": k,
            "label": if i == 1 { id } else { en },
            "keys": super::preset_keys(k),
            "dynamic": *k == "missing",
        })).collect::<Vec<_>>(),
        "distro": {
            "pretty": here.pretty,
            "family": family_key(here.family),
            "family_label": here.family.label(),
            "manager": here.family.manager(),
            "aur_helper": here.aur_helper,
        },
        "items": items,
    })
}

fn state_counts(statuses: &HashMap<String, Status>) -> Value {
    let n = |s: State| statuses.values().filter(|x| x.state == s).count();
    json!({ "ok": n(State::Ok), "warn": n(State::Warn), "missing": n(State::Missing), "unknown": n(State::Unknown) })
}

/// `{"items": {KEY: {state, version, note, policy}}, "summary": {ok, warn, missing, unknown}}`; policy is null or
/// `{code, want, text: [English, Indonesian]}`.
pub fn status_json(statuses: &HashMap<String, Status>) -> Value {
    let mut items = serde_json::Map::new();
    for (k, s) in statuses {
        items.insert(
            k.clone(),
            json!({
                "state": s.state.key(),
                "version": s.version,
                "note": s.note,
                "policy": s.policy.as_ref().map(|p| json!({ "code": p.code, "want": p.want, "text": p.text() })),
            }),
        );
    }
    json!({ "items": items, "summary": state_counts(statuses) })
}
