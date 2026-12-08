//! A selection of items → ONE bash script: the missing requirements added, everything in requirement order, sudo
//! asked once up front (and kept alive) only when a step needs it, each step a function with a banner whose failure
//! skips the steps that need it but not the others, and a summary at the end.
use super::super::distro::{Distro, Family};
use super::{dep, npm_script, scripts, terminal_pkg, vulkan_pkgs, Dep, Install, Status, DEPS};
use crate::views::settings::local::env::shq;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug)]
pub struct Step {
    pub key: String,
    pub label: String,
    /// the body of the step's function (it runs with the helpers of scripts::prelude)
    pub script: String,
    pub needs_sudo: bool,
    /// not selected: a requirement of a selected item
    pub added_by_requirement: bool,
    /// the requirements inside this plan (steps or unavailable items): when one fails, this step is skipped
    pub requires: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub steps: Vec<Step>,
    pub needs_sudo: bool,
    /// the whole run, for one terminal
    pub script: String,
    /// asked for but already installed (installed requirements are not listed)
    pub skipped: Vec<String>,
    /// no install command on this distro (their dependents are skipped when the script runs)
    pub unavailable: Vec<String>,
    /// keys that are not in the catalog
    pub unknown: Vec<String>,
}

impl Plan {
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "steps": self.steps.iter().map(|s| serde_json::json!({
                "key": s.key,
                "label": s.label,
                "needs_sudo": s.needs_sudo,
                "added_by_requirement": s.added_by_requirement,
                "requires": s.requires,
            })).collect::<Vec<_>>(),
            "needs_sudo": self.needs_sudo,
            "skipped": self.skipped,
            "unavailable": self.unavailable,
            "unknown": self.unknown,
            "script": self.script,
        })
    }
}

/// Whether a step body asks for root (sudo itself, or an AUR helper / makepkg that calls it).
pub fn needs_sudo(body: &str) -> bool {
    let re = regex::Regex::new(r"(^|[\s;&|(`])(sudo\s|makepkg\s+-si|paru\s+-S|yay\s+-S)").unwrap();
    re.is_match(body)
}

/// A command run as it is (a dry run prints it).
fn raw(cmd: &str) -> String {
    format!("if [ -n \"$NX_DRY\" ]; then nx_show {}; return 0; fi\n{cmd}", shq(cmd))
}

/// Packages installed without questions (the terminal still shows everything).
fn pkg_body(family: Family, pkgs: &str, aur_helper: Option<&str>) -> Option<String> {
    Some(match family {
        Family::Arch => match pkgs.strip_prefix("aur:") {
            Some(aur) => match aur_helper {
                Some(h) => format!("nx_run {h} -S --needed --noconfirm {aur}"),
                None => {
                    let first = aur.split_whitespace().next().unwrap_or(aur);
                    raw(&format!("rm -rf \"$NX_TMP/{first}\" && git clone https://aur.archlinux.org/{first}.git \"$NX_TMP/{first}\" && cd \"$NX_TMP/{first}\" && makepkg -si --noconfirm"))
                }
            },
            None => format!("nx_run sudo pacman -S --needed --noconfirm {pkgs}"),
        },
        Family::Debian => format!("nx_apt_update\nnx_run sudo DEBIAN_FRONTEND=noninteractive apt-get install -y {pkgs}"),
        Family::Fedora => format!("nx_run sudo dnf install -y {pkgs}"),
        Family::Suse => format!("nx_run sudo zypper --non-interactive install {pkgs}"),
        Family::Unknown => return None,
    })
}

/// The body of an item's step on a distro, with the selected options; None when it cannot be installed there.
pub fn step_body(d: &Dep, distro: &Distro, opts: &[String]) -> Option<String> {
    let fam = distro.family;
    let helper = distro.aur_helper.as_deref();
    match &d.install {
        Install::Script(f) => f(distro, opts).map(|(_, body)| body),
        Install::Cmd(c) => Some(raw(c)),
        Install::Npm(pkgs) => Some(raw(&npm_script(pkgs))),
        Install::Agent(key) => crate::views::settings::local::clis::agent_cli(key).map(|c| raw(&c.script())),
        Install::VulkanDriver => {
            let pkgs = vulkan_pkgs(fam, &distro.gpus);
            if pkgs.is_empty() {
                None
            } else {
                pkg_body(fam, &pkgs, helper)
            }
        }
        Install::Terminal => pkg_body(fam, terminal_pkg(&distro.desktop), helper),
        Install::Pkg(p) => {
            let s = match fam {
                Family::Arch => p.arch,
                Family::Debian => p.debian,
                Family::Fedora => p.fedora,
                Family::Suse => p.suse,
                Family::Unknown => "",
            };
            if let Some(cmd) = s.strip_prefix("$ ") {
                return Some(raw(cmd));
            }
            if !s.is_empty() {
                return pkg_body(fam, s, helper);
            }
            (!p.other.is_empty()).then(|| raw(p.other))
        }
    }
}

fn index(key: &str) -> usize {
    DEPS.iter().position(|d| d.key == key).unwrap_or(usize::MAX)
}

/// The plan for `keys`. `options` maps an item key to its ticked options (the PHP extensions; none = the defaults)
/// and "_force" to the keys to install even when installed. Installed items (Ok, or Warn = log out and in pending)
/// are skipped, their requirements are not followed.
pub fn plan(keys: &[&str], options: &HashMap<String, Vec<String>>, distro: &Distro, statuses: &HashMap<String, Status>) -> Plan {
    let force: Vec<&str> = options.get("_force").map(|v| v.iter().map(String::as_str).collect()).unwrap_or_default();
    let installed = |k: &str| !force.contains(&k) && statuses.get(k).is_some_and(|s| s.state.installed());
    let mut out = Plan::default();
    // the closure: requested keys first, then what they need
    let mut chosen: Vec<(&'static Dep, bool)> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut stack: Vec<(String, bool)> = keys.iter().rev().map(|k| (k.to_string(), false)).collect();
    let requested: HashSet<&str> = keys.iter().copied().collect();
    while let Some((k, added)) = stack.pop() {
        let Some(d) = dep(&k) else {
            if !out.unknown.contains(&k) {
                out.unknown.push(k);
            }
            continue;
        };
        if !seen.insert(d.key) {
            continue;
        }
        if installed(d.key) {
            if requested.contains(d.key) {
                out.skipped.push(d.key.to_string());
            }
            continue;
        }
        chosen.push((d, added && !requested.contains(d.key)));
        for r in d.requires.iter().rev() {
            stack.push((r.to_string(), true));
        }
    }
    // requirement order, ties in catalog order
    let in_plan: HashSet<&str> = chosen.iter().map(|c| c.0.key).collect();
    let mut left: Vec<(&'static Dep, bool)> = chosen;
    left.sort_by_key(|c| index(c.0.key));
    let mut ordered: Vec<(&'static Dep, bool)> = Vec::new();
    let mut done: HashSet<&str> = HashSet::new();
    while !left.is_empty() {
        let pos = left.iter().position(|(d, _)| d.requires.iter().all(|r| !in_plan.contains(r) || done.contains(r))).unwrap_or(0);
        let c = left.remove(pos);
        done.insert(c.0.key);
        ordered.push(c);
    }
    // the steps
    for (d, added) in ordered {
        let opts = options.get(d.key).filter(|v| !v.is_empty()).cloned().or_else(|| d.options.map(|o| o.defaults())).unwrap_or_default();
        match step_body(d, distro, &opts) {
            Some(body) => {
                out.steps.push(Step {
                    key: d.key.to_string(),
                    label: d.label.to_string(),
                    needs_sudo: needs_sudo(&body),
                    script: body,
                    added_by_requirement: added,
                    requires: d.requires.iter().filter(|r| in_plan.contains(*r)).map(|r| r.to_string()).collect(),
                });
            }
            None => out.unavailable.push(d.key.to_string()),
        }
    }
    out.needs_sudo = out.steps.iter().any(|s| s.needs_sudo);
    out.script = script(&out, distro);
    out
}

/// The script of a plan.
fn script(p: &Plan, distro: &Distro) -> String {
    let mut s = String::new();
    s += "#!/usr/bin/env bash\n";
    s += &format!(
        "# Neximus (Help > Dependencies): {} step(s) on {} ({}).\n# NEXIMUS_DEPS_DRY_RUN=1 prints what each step would download and run.\n",
        p.steps.len(),
        if distro.pretty.is_empty() { "Linux" } else { &distro.pretty },
        distro.family.label()
    );
    s += &scripts::prelude();
    s += "\n";
    if p.needs_sudo {
        s += r#"if [ -z "$NX_DRY" ]; then
  echo "Some steps need root: sudo asks for your password once."
  if ! sudo -v; then echo "sudo did not succeed: nothing was installed."; exit 1; fi
  ( while kill -0 "$$" 2>/dev/null; do sudo -n -v 2>/dev/null; sleep 50; done ) &
  NX_BG=$!
else
  nx_show "sudo -v (asked once, kept alive while the steps run)"
fi
"#;
    }
    s += &format!("declare -A NX_STATE=() NX_WHY=() NX_LABEL=()\nNX_ORDER=()\nNX_N={}\nNX_I=0\n", p.steps.len());
    for k in &p.unavailable {
        let label = dep(k).map(|d| d.label).unwrap_or(k);
        s += &format!("NX_ORDER+=({k}); NX_LABEL[{k}]={}; NX_STATE[{k}]=unavailable; NX_WHY[{k}]='no installer for this distro'\n", shq(label), k = shq(k));
    }
    s += r#"# KEY LABEL "REQUIRES" FUNCTION: runs a step unless one of its requirements did not succeed
nx_step() {
  local key=$1 label=$2 r rc
  NX_I=$((NX_I + 1))
  NX_ORDER+=("$key")
  NX_LABEL[$key]=$label
  for r in $3; do
    if [ "${NX_STATE[$r]:-ok}" != ok ]; then
      NX_STATE[$key]=skipped
      NX_WHY[$key]="needs ${NX_LABEL[$r]:-$r} (${NX_STATE[$r]})"
      printf '\n\033[1;33m━━ [%s/%s] %s: skipped, %s\033[0m\n' "$NX_I" "$NX_N" "$label" "${NX_WHY[$key]}"
      return 0
    fi
  done
  printf '\n\033[1;36m━━ [%s/%s] %s\033[0m\n' "$NX_I" "$NX_N" "$label"
  ( set -e; nx_env; "$4" )
  rc=$?
  if [ "$rc" -eq 0 ]; then
    NX_STATE[$key]=ok
    printf '\033[32m✓ %s\033[0m\n' "$label"
  else
    NX_STATE[$key]=failed
    NX_WHY[$key]="exit $rc"
    printf '\033[31m✗ %s failed (exit %s)\033[0m\n' "$label" "$rc"
  fi
}
nx_summary() {
  local k st ok=0 failed=0 other=0
  printf '\n\033[1m━━ Summary\033[0m\n'
  for k in "${NX_ORDER[@]}"; do
    st=${NX_STATE[$k]:-skipped}
    case $st in
      ok) ok=$((ok + 1)); printf '  \033[32m✓ %-11s\033[0m %s\n' ok "${NX_LABEL[$k]}" ;;
      failed) failed=$((failed + 1)); printf '  \033[31m✗ %-11s\033[0m %s (%s)\n' failed "${NX_LABEL[$k]}" "${NX_WHY[$k]}" ;;
      *) other=$((other + 1)); printf '  \033[33m- %-11s\033[0m %s (%s)\n' "$st" "${NX_LABEL[$k]}" "${NX_WHY[$k]:-}" ;;
    esac
  done
  printf '\n%s ok, %s failed, %s skipped\n' "$ok" "$failed" "$other"
  if [ -e "$NX_TMP/profile-changed" ]; then
    echo "PATH and the SDK variables are in your shell profile now: open a new login shell (or log out and in) to use them."
  fi
  [ "$failed" -eq 0 ] && [ "$other" -eq 0 ]
}
"#;
    for (i, st) in p.steps.iter().enumerate() {
        s += &format!("nx_step_{}() {{\n{}\n}}\n", i + 1, st.script);
    }
    for (i, st) in p.steps.iter().enumerate() {
        s += &format!("nx_step {} {} {} nx_step_{}\n", shq(&st.key), shq(&st.label), shq(&st.requires.join(" ")), i + 1);
    }
    s += "nx_summary\nexit $?\n";
    s
}
