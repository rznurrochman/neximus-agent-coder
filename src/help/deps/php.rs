//! PHP: the extension checklist, the package of each extension per distro family / repository, the install body
//! per family and the extensions `php -m` reports.
use super::super::distro::{Distro, Family};
use super::Options;
use std::collections::HashMap;

/// The checklist: (key, label, ticked by default). The default is the common Laravel / WordPress set.
pub const PHP_EXT: &[(&str, &str, bool)] = &[
    ("mbstring", "mbstring", true),
    ("xml", "xml (dom, simplexml, xmlreader)", true),
    ("curl", "curl", true),
    ("zip", "zip", true),
    ("intl", "intl", true),
    ("gd", "gd", true),
    ("bcmath", "bcmath", true),
    ("opcache", "OPcache", true),
    ("mysql", "MySQL / MariaDB (mysqlnd, pdo_mysql)", true),
    ("pgsql", "PostgreSQL (pgsql, pdo_pgsql)", false),
    ("sqlite3", "SQLite (sqlite3, pdo_sqlite)", true),
    ("redis", "redis", false),
    ("imagick", "imagick", false),
    ("xdebug", "Xdebug", false),
    ("soap", "soap", false),
    ("ldap", "ldap", false),
    ("gmp", "gmp", false),
    ("exif", "exif", true),
];

pub static PHP_OPTIONS: Options = Options { key: "php-ext", label: ["Extensions", "Ekstensi"], items: PHP_EXT };

/// Where an extension comes from: the `php -m` names (any of them, lower case, spaces removed), the packages per
/// family (`{V}` = the PHP version on Debian / Ubuntu, "" = built into the main package) and, on Arch, the modules
/// to enable (Arch ships them commented out in php.ini).
pub struct ExtMap {
    pub modules: &'static str,
    pub arch: &'static str,
    pub arch_enable: &'static str,
    pub debian: &'static str,
    pub fedora: &'static str,
    pub suse: &'static str,
}

const fn m(modules: &'static str, arch: &'static str, arch_enable: &'static str, debian: &'static str, fedora: &'static str, suse: &'static str) -> ExtMap {
    ExtMap { modules, arch, arch_enable, debian, fedora, suse }
}

pub fn ext_map(key: &str) -> Option<ExtMap> {
    Some(match key {
        "mbstring" => m("mbstring", "", "mbstring", "php{V}-mbstring", "php-mbstring", "php8-mbstring"),
        "xml" => m("xml,dom", "", "xml dom simplexml xmlreader xmlwriter", "php{V}-xml", "php-xml", "php8-dom php8-xmlreader php8-xmlwriter"),
        "curl" => m("curl", "", "curl", "php{V}-curl", "php-common", "php8-curl"),
        "zip" => m("zip", "", "zip", "php{V}-zip", "php-pecl-zip", "php8-zip"),
        "intl" => m("intl", "php-intl", "intl", "php{V}-intl", "php-intl", "php8-intl"),
        "gd" => m("gd", "php-gd", "gd", "php{V}-gd", "php-gd", "php8-gd"),
        "bcmath" => m("bcmath", "", "bcmath", "php{V}-bcmath", "php-bcmath", "php8-bcmath"),
        "opcache" => m("zendopcache,opcache", "", "opcache", "php{V}-opcache", "php-opcache", "php8-opcache"),
        "mysql" => m("mysqlnd,pdo_mysql,mysqli", "", "mysqli pdo_mysql", "php{V}-mysql", "php-mysqlnd", "php8-mysql"),
        "pgsql" => m("pgsql,pdo_pgsql", "php-pgsql", "pgsql pdo_pgsql", "php{V}-pgsql", "php-pgsql", "php8-pgsql"),
        "sqlite3" => m("sqlite3,pdo_sqlite", "php-sqlite", "sqlite3 pdo_sqlite", "php{V}-sqlite3", "php-pdo", "php8-sqlite"),
        "redis" => m("redis", "php-redis", "igbinary redis", "php{V}-redis", "php-pecl-redis6", "php8-redis"),
        "imagick" => m("imagick", "php-imagick", "imagick", "php{V}-imagick", "php-pecl-imagick-im7", "php8-imagick"),
        "xdebug" => m("xdebug", "xdebug", "xdebug", "php{V}-xdebug", "php-pecl-xdebug3", "php8-xdebug"),
        "soap" => m("soap", "", "soap", "php{V}-soap", "php-soap", "php8-soap"),
        "ldap" => m("ldap", "", "ldap", "php{V}-ldap", "php-ldap", "php8-ldap"),
        "gmp" => m("gmp", "", "gmp", "php{V}-gmp", "php-gmp", "php8-gmp"),
        "exif" => m("exif", "", "exif", "php{V}-common", "php-common", "php8-exif"),
        _ => return None,
    })
}

/// The selected extensions that exist, in checklist order; none selected = the defaults.
fn selected(opts: &[String]) -> Vec<&'static str> {
    let pick: Vec<&str> = if opts.is_empty() { PHP_EXT.iter().filter(|e| e.2).map(|e| e.0).collect() } else { opts.iter().map(String::as_str).collect() };
    PHP_EXT.iter().map(|e| e.0).filter(|k| pick.contains(k)).collect()
}

/// The packages of the selected extensions on a family ("$v" stands for the version on Debian / Ubuntu), without
/// repeats.
pub fn ext_packages(family: Family, opts: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for k in selected(opts) {
        let Some(x) = ext_map(k) else { continue };
        let pkgs = match family {
            Family::Arch => x.arch,
            Family::Debian => x.debian,
            Family::Fedora => x.fedora,
            Family::Suse => x.suse,
            Family::Unknown => "",
        };
        for p in pkgs.split_whitespace() {
            let p = p.replace("{V}", "$v");
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// The `key:module,module` arguments of nx_php_check for the selected extensions.
fn check_specs(opts: &[String]) -> String {
    selected(opts).iter().filter_map(|k| ext_map(k).map(|x| format!("{k}:{}", x.modules))).collect::<Vec<_>>().join(" ")
}

/// The install body for a family (it runs with the helpers of scripts::PRELUDE), or None where there is no
/// repository for it.
pub fn body(distro: &Distro, opts: &[String]) -> Option<(String, String)> {
    let fam = distro.family;
    let pkgs = ext_packages(fam, opts).join(" ");
    let specs = check_specs(opts);
    let (shown, body) = match fam {
        Family::Debian => (
            "PHP (latest stable) from packages.sury.org (Debian) or ppa:ondrej/php (Ubuntu), CLI + FPM + the ticked extensions".to_string(),
            format!(
                r#"if [ -r /etc/os-release ]; then . /etc/os-release; fi
nx_apt_update
nx_run sudo DEBIAN_FRONTEND=noninteractive apt-get install -y ca-certificates curl
case " ${{ID:-}} ${{ID_LIKE:-}} " in
  *" ubuntu "*)
    if ! grep -rqs 'ondrej/php' /etc/apt/sources.list /etc/apt/sources.list.d/; then
      nx_run sudo DEBIAN_FRONTEND=noninteractive apt-get install -y software-properties-common
      nx_run sudo add-apt-repository -y ppa:ondrej/php
      rm -f "$NX_TMP/apt-updated"
    fi
    ;;
  *)
    if ! grep -rqs 'packages.sury.org/php' /etc/apt/sources.list /etc/apt/sources.list.d/; then
      nx_fetch https://packages.sury.org/debsuryorg-archive-keyring.deb "$NX_TMP/debsuryorg-archive-keyring.deb"
      nx_run sudo dpkg -i "$NX_TMP/debsuryorg-archive-keyring.deb"
      nx_run sudo sh -c "echo 'deb [signed-by=/usr/share/keyrings/debsuryorg-archive-keyring.gpg] https://packages.sury.org/php/ ${{VERSION_CODENAME:-bookworm}} main' > /etc/apt/sources.list.d/php.list"
      rm -f "$NX_TMP/apt-updated"
    fi
    ;;
esac
nx_apt_update
v=$(nx_php_latest)
if [ -z "$NX_DRY" ] && {{ [ -z "$v" ] || ! apt-cache show "php$v-cli" >/dev/null 2>&1; }}; then
  v=$(apt-cache pkgnames php 2>/dev/null | grep -E '^php[0-9]+\.[0-9]+-cli$' | sed 's/^php//; s/-cli$//' | sort -V | tail -n 1 || true)
fi
if [ -z "$v" ]; then echo "Could not find a PHP version to install."; return 1; fi
echo "PHP $v"
pkgs=""
for p in php$v-cli php$v-fpm php$v-common {pkgs}; do
  if [ -n "$NX_DRY" ] || apt-cache show "$p" >/dev/null 2>&1; then pkgs="$pkgs $p"; else echo "Not in the repository, skipped: $p"; fi
done
# shellcheck disable=SC2086
nx_run sudo DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends $pkgs
nx_php_check "php$v" {specs}"#
            ),
        ),
        Family::Fedora => (
            "PHP (latest stable) from Remi's repository (EPEL too on RHEL), CLI + FPM + the ticked extensions".to_string(),
            format!(
                r#"if [ -r /etc/os-release ]; then . /etc/os-release; fi
if ! rpm -q remi-release >/dev/null 2>&1; then
  if [ "${{ID:-}}" = fedora ]; then
    nx_run sudo dnf install -y "https://rpms.remirepo.net/fedora/remi-release-$(rpm -E %fedora).rpm"
  else
    el=$(rpm -E %rhel)
    nx_run sudo dnf install -y "https://dl.fedoraproject.org/pub/epel/epel-release-latest-$el.noarch.rpm" "https://rpms.remirepo.net/enterprise/remi-release-$el.rpm"
  fi
fi
v=$(nx_php_latest)
if [ -z "$v" ]; then echo "Could not read the latest PHP version from php.net."; return 1; fi
echo "PHP $v (Remi)"
pre=php-
extra=""
if [ -n "$NX_DRY" ]; then
  nx_show "sudo dnf module reset -y php && sudo dnf module enable -y php:remi-$v"
elif sudo dnf module reset -y php >/dev/null 2>&1 && sudo dnf module enable -y "php:remi-$v"; then
  :
else
  vv=$(printf '%s' "$v" | tr -d .)
  echo "dnf modules are not available here: using Remi's parallel packages php$vv-* (php$vv-syspaths provides php)."
  pre="php$vv-php-"
  extra="php$vv-syspaths"
fi
case "$(dnf --version 2>/dev/null)" in *dnf5*) skip=--skip-unavailable ;; *) skip=--setopt=strict=0 ;; esac
pkgs="$extra"
for p in php-cli php-fpm php-common {pkgs}; do pkgs="$pkgs $pre${{p#php-}}"; done
# shellcheck disable=SC2086
nx_run sudo dnf install -y "$skip" $pkgs
nx_php_check php {specs}"#
            ),
        ),
        Family::Arch => (
            "PHP from the Arch repositories (current), CLI + FPM + the ticked extensions, enabled in /etc/php/conf.d".to_string(),
            format!(
                r#"pkgs=""
for p in php php-fpm {pkgs}; do
  if [ -n "$NX_DRY" ] || pacman -Si "$p" >/dev/null 2>&1; then pkgs="$pkgs $p"; else echo "Not in the repositories, skipped: $p"; fi
done
# shellcheck disable=SC2086
nx_run sudo pacman -S --needed --noconfirm $pkgs
nx_php_enable {enable}
nx_php_check php {specs}"#,
                enable = arch_enable(opts)
            ),
        ),
        Family::Suse => (
            "PHP 8 from the openSUSE repositories (current on Tumbleweed), CLI + FPM + the ticked extensions".to_string(),
            format!(
                r#"if [ -r /etc/os-release ]; then . /etc/os-release; fi
case "${{ID:-}}" in opensuse-leap*) echo "Note: Leap's php8 can be older than the latest stable (Tumbleweed is current)." ;; esac
pkgs=""
for p in php8 php8-cli php8-fpm {pkgs}; do
  if [ -n "$NX_DRY" ] || zypper --non-interactive --quiet search --match-exact "$p" >/dev/null 2>&1; then pkgs="$pkgs $p"; else echo "Not in the repositories, skipped: $p"; fi
done
# shellcheck disable=SC2086
nx_run sudo zypper --non-interactive install $pkgs
nx_php_check php {specs}"#
            ),
        ),
        Family::Unknown => return None,
    };
    Some((shown, body))
}

/// The Arch modules to enable for the selected extensions, without repeats.
fn arch_enable(opts: &[String]) -> String {
    let mut v: Vec<&str> = Vec::new();
    for k in selected(opts) {
        for m in ext_map(k).map(|x| x.arch_enable).unwrap_or("").split_whitespace() {
            if !v.contains(&m) {
                v.push(m);
            }
        }
    }
    v.join(" ")
}

/// Which checklist extensions a `php -m` output has.
pub fn ext_status_from(php_m: &str) -> HashMap<String, bool> {
    let mods: Vec<String> = php_m.lines().map(|l| l.trim().to_lowercase().replace(' ', "")).filter(|l| !l.is_empty() && !l.starts_with('[')).collect();
    PHP_EXT
        .iter()
        .map(|(k, _, _)| {
            let have = ext_map(k).is_some_and(|x| x.modules.split(',').any(|m| mods.iter().any(|x| x == m)));
            (k.to_string(), have)
        })
        .collect()
}

/// Which checklist extensions the PHP on PATH has (`php -m`); empty when there is no PHP. Blocks briefly.
pub fn php_ext_status() -> HashMap<String, bool> {
    let php = crate::agents::which("php").or_else(|| crate::views::settings::local::clis::login_shell_paths(&["php"]).remove("php"));
    match php.and_then(|p| super::run(&p, &["-m"], 8)) {
        Some(out) => ext_status_from(&out),
        None => HashMap::new(),
    }
}
