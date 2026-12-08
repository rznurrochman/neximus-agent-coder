//! The built-in templates: Basic hardening, Web stack, Docker host, Dev / agent box. Every step has its command for
//! each family (Debian/Ubuntu: apt, ufw; AlmaLinux/Rocky/RHEL: dnf, firewalld, SELinux, EPEL; Arch/CachyOS: pacman),
//! a check that skips it when it is already done, and a rollback where one makes sense. They run as root.
use super::template::{PerFamily, Step, StepKind, Template, Var, VarKind};

fn var(key: &str, label: &str, kind: VarKind, default: &str) -> Var {
    Var { key: key.into(), label: label.into(), kind, default: default.into(), ..Default::default() }
}

fn checked(mut v: Var, check: &str) -> Var {
    v.check = check.into();
    v
}

fn help(mut v: Var, h: &str) -> Var {
    v.help = h.into();
    v
}

fn when(mut v: Var, w: &str) -> Var {
    v.when = w.into();
    v
}

fn choice(key: &str, label: &str, options: &[&str], default: &str) -> Var {
    Var { key: key.into(), label: label.into(), kind: VarKind::Choice, default: default.into(), options: options.iter().map(|s| s.to_string()).collect(), ..Default::default() }
}

struct S(Step);

fn step(id: &str, order: i32, name: &str) -> S {
    S(Step { id: id.into(), order, name: name.into(), ..Default::default() })
}

impl S {
    fn when(mut self, w: &str) -> S {
        self.0.when = w.into();
        self
    }
    fn foreach(mut self, f: &str) -> S {
        self.0.foreach = f.into();
        self
    }
    fn kind(mut self, k: StepKind) -> S {
        self.0.kind = k;
        self
    }
    fn cmd(mut self, p: PerFamily) -> S {
        self.0.cmd = p;
        self
    }
    fn all(self, c: &str) -> S {
        self.cmd(PerFamily::all(c))
    }
    fn check(mut self, p: PerFamily) -> S {
        self.0.check = p;
        self
    }
    fn check_all(self, c: &str) -> S {
        self.check(PerFamily::all(c))
    }
    fn rollback(mut self, p: PerFamily) -> S {
        self.0.rollback = p;
        self
    }
    fn rollback_all(self, c: &str) -> S {
        self.rollback(PerFamily::all(c))
    }
    fn ports(mut self, p: &str) -> S {
        self.0.ports = p.into();
        self
    }
    fn note(mut self, n: &str) -> S {
        self.0.note = n.into();
        self
    }
    fn ansible(mut self, a: &str) -> S {
        self.0.ansible = a.trim_start_matches('\n').into();
        self
    }
}

fn steps(list: Vec<S>) -> Vec<Step> {
    list.into_iter().map(|s| s.0).collect()
}

/// Reloads sshd after a config change (Ubuntu 22.10+ socket activation included).
pub const SSH_RELOAD: &str = r#"if systemctl is-enabled --quiet ssh.socket 2>/dev/null; then systemctl daemon-reload; systemctl restart ssh.socket; fi
systemctl reload ssh 2>/dev/null || systemctl reload sshd 2>/dev/null || systemctl restart sshd 2>/dev/null || systemctl restart ssh"#;

const SSHD: &str = r#"SSHD=$(command -v sshd || echo /usr/sbin/sshd)"#;

const EPEL: &str = r#"rpm -q epel-release >/dev/null 2>&1 || dnf -y install epel-release || dnf -y install "https://dl.fedoraproject.org/pub/epel/epel-release-latest-$(rpm -E %rhel).noarch.rpm""#;

fn epel(then: &str) -> String {
    format!("{EPEL}\n{then}")
}

/// Allows ports in the firewall when one is active (the web and Docker templates).
fn open_ports(ports: &str) -> PerFamily {
    let ufw = format!("if command -v ufw >/dev/null 2>&1 && ufw status | grep -q 'Status: active'; then\n  for p in {ports}; do ufw allow \"$p\"; done\nelse\n  echo 'ufw is not active: nothing to open.'\nfi");
    let fwd = format!("if systemctl is-active --quiet firewalld; then\n  for p in {ports}; do firewall-cmd --permanent --add-port=\"$p\"; done\n  firewall-cmd --reload\nelse\n  echo 'firewalld is not running: nothing to open.'\nfi");
    PerFamily::of(&ufw, &fwd, &ufw)
}

fn ports_open_check(ports: &str) -> PerFamily {
    let ufw = format!("! ufw status 2>/dev/null | grep -q 'Status: active' || {{ for p in {ports}; do ufw status | grep -q \"^$p \" || exit 1; done; }}");
    let fwd = format!("! systemctl is-active --quiet firewalld || {{ for p in {ports}; do firewall-cmd --query-port=\"$p\" >/dev/null || exit 1; done; }}");
    PerFamily::of(&ufw, &fwd, &ufw)
}

// ---------- Basic hardening ----------

pub fn hardening() -> Template {
    let user_add = PerFamily::of(
        "apt-get install -y sudo\nid -u {{user}} >/dev/null 2>&1 || adduser --disabled-password --gecos \"\" {{user}}\nusermod -aG sudo {{user}}\necho \"{{user}}:{{user_password}}\" | chpasswd",
        "id -u {{user}} >/dev/null 2>&1 || useradd -m -s /bin/bash {{user}}\nusermod -aG wheel {{user}}\necho \"{{user}}:{{user_password}}\" | chpasswd",
        "pacman -S --needed --noconfirm sudo\nid -u {{user}} >/dev/null 2>&1 || useradd -m -s /bin/bash {{user}}\nusermod -aG wheel {{user}}\necho '%wheel ALL=(ALL:ALL) ALL' > /etc/sudoers.d/10-wheel\nchmod 440 /etc/sudoers.d/10-wheel\nvisudo -cf /etc/sudoers.d/10-wheel\necho \"{{user}}:{{user_password}}\" | chpasswd",
    );
    let lock_block = format!(
        r#"F=/etc/ssh/sshd_config
{SSHD}
[ -f "$F.neximus-bak" ] || cp -a "$F" "$F.neximus-bak"
if [ -d /etc/ssh/sshd_config.d ] && [ ! -d /etc/ssh/sshd_config.d.neximus-bak ]; then cp -a /etc/ssh/sshd_config.d /etc/ssh/sshd_config.d.neximus-bak; fi
if [ "{{{{ssh_lockdown}}}}" = true ]; then
  H=$(getent passwd {{{{user}}}} | cut -d: -f6)
  [ -s "$H/.ssh/authorized_keys" ] || {{ echo "{{{{user}}}} has no authorized key: SSH is NOT locked down."; exit 1; }}
fi
sed -i '/^# BEGIN neximus$/,/^# END neximus$/d' "$F"
sed -i -E 's/^([[:space:]]*Port[[:space:]])/#neximus# \1/' "$F" /etc/ssh/sshd_config.d/*.conf 2>/dev/null || true
T=$(mktemp)
{{
  echo '# BEGIN neximus'
  echo 'Port {{{{ssh_port}}}}'
  if [ "{{{{ssh_lockdown}}}}" = true ]; then
    echo 'PermitRootLogin no'
    echo 'PasswordAuthentication no'
    echo 'ChallengeResponseAuthentication no'
    echo 'PubkeyAuthentication yes'
  fi
  echo '# END neximus'
  cat "$F"
}} > "$T"
cat "$T" > "$F"
rm -f "$T"
"$SSHD" -t || {{ cp -a "$F.neximus-bak" "$F"; echo "sshd -t failed: the old config is back."; exit 1; }}
{SSH_RELOAD}"#
    );
    let lock_fw = |old: &str| {
        format!(
            "{lock_block}\nif [ \"{{{{current_ssh_port}}}}\" != \"{{{{ssh_port}}}}\" ]; then\n{old}\nfi"
        )
    };
    let lock = PerFamily::of(
        &lock_fw("  if command -v ufw >/dev/null 2>&1; then ufw delete allow {{current_ssh_port}}/tcp || true; fi"),
        &lock_fw("  if systemctl is-active --quiet firewalld; then firewall-cmd --permanent --remove-port={{current_ssh_port}}/tcp || true; [ \"{{current_ssh_port}}\" != 22 ] || firewall-cmd --permanent --remove-service=ssh || true; firewall-cmd --reload; fi"),
        &lock_fw("  if command -v ufw >/dev/null 2>&1; then ufw delete allow {{current_ssh_port}}/tcp || true; fi"),
    );
    let sshd_restore = format!(
        "cp -a /etc/ssh/sshd_config.neximus-bak /etc/ssh/sshd_config\nif [ -d /etc/ssh/sshd_config.d.neximus-bak ]; then rm -rf /etc/ssh/sshd_config.d; cp -a /etc/ssh/sshd_config.d.neximus-bak /etc/ssh/sshd_config.d; fi\n{SSH_RELOAD}"
    );
    let ufw_setup = "ufw default deny incoming\nufw default allow outgoing\nufw allow {{current_ssh_port}}/tcp\nfor p in {{ssh_port}}/tcp {{extra_ports}}; do ufw allow \"$p\"; done\nufw --force enable";
    Template {
        id: "hardening".into(),
        name: "Basic hardening".into(),
        description: "Updates, a sudo user with your SSH key, key-only SSH (optionally on a new port, tested before it is applied), a firewall that allows only SSH, fail2ban, automatic security updates, swap, timezone, hostname and locale.".into(),
        builtin: true,
        vars: vec![
            var("update", "Update and upgrade all packages first", VarKind::Bool, "true"),
            checked(help(var("user", "New sudo user", VarKind::Text, "deploy"), "Created when missing, added to sudo (Debian/Ubuntu) or wheel."), "user"),
            help(var("user_password", "Password of the new user (sudo asks for it)", VarKind::Secret, ""), "Leave empty to generate one. It is stored encrypted in Neximus and never written to logs."),
            help(var("pubkey", "SSH public key of the new user", VarKind::Key, ""), "Pick one of your keys (~/.ssh, SSH Keys menu) or paste a public key line."),
            var("sudo_nopasswd", "sudo without a password for this user", VarKind::Bool, "false"),
            help(var("ssh_lockdown", "Key-only SSH: PermitRootLogin no, PasswordAuthentication no", VarKind::Bool, "true"), "Applied last, and only after a new login with the new user and key worked."),
            checked(help(var("ssh_port", "SSH port (empty: keep the current one)", VarKind::Number, ""), "Another port is opened in the firewall (and labelled for SELinux on RHEL) before sshd moves to it."), "port"),
            var("firewall", "Firewall: allow only SSH and the ports below (ufw / firewalld)", VarKind::Bool, "true"),
            checked(help(when(var("extra_ports", "Other ports to open", VarKind::Text, ""), "firewall"), "e.g. 80/tcp 443/tcp 51820/udp"), "ports"),
            var("fail2ban", "fail2ban for SSH", VarKind::Bool, "true"),
            help(var("auto_updates", "Automatic security updates", VarKind::Bool, "true"), "unattended-upgrades or dnf-automatic; on Arch only a note (partial upgrades break Arch)."),
            checked(help(var("swap_mb", "Swap file (MB, 0 = none)", VarKind::Number, "2048"), "Skipped when /swapfile is already on."), "number"),
            checked(var("timezone", "Timezone", VarKind::Text, "UTC"), "timezone"),
            checked(help(var("hostname", "Hostname", VarKind::Text, ""), "Empty: unchanged."), "hostname"),
            checked(help(var("locale", "Locale", VarKind::Text, "en_US.UTF-8"), "Empty: unchanged."), "locale"),
        ],
        steps: steps(vec![
            step("update", 10, "Update and upgrade packages").when("update")
                .cmd(PerFamily::of(
                    "apt-get update\napt-get -y -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold upgrade",
                    "dnf -y upgrade --refresh",
                    "pacman -Syu --noconfirm",
                ))
                .ansible(r#"
- name: Update and upgrade packages (apt)
  ansible.builtin.apt: { update_cache: true, upgrade: dist }
  when: ansible_os_family == "Debian"
- name: Update and upgrade packages (dnf)
  ansible.builtin.dnf: { name: "*", state: latest, update_cache: true }
  when: ansible_os_family == "RedHat"
- name: Update and upgrade packages (pacman)
  community.general.pacman: { update_cache: true, upgrade: true }
  when: ansible_os_family == "Archlinux"
"#),
            step("timezone", 12, "Timezone {{timezone}}").when("timezone")
                .all("timedatectl set-timezone {{timezone}}")
                .check_all("[ \"$(timedatectl show -p Timezone --value 2>/dev/null)\" = \"{{timezone}}\" ]")
                .ansible("- name: Timezone {{timezone}}\n  community.general.timezone: { name: \"{{timezone}}\" }\n"),
            step("hostname", 13, "Hostname {{hostname}}").when("hostname")
                .all("hostnamectl set-hostname {{hostname}}\ngrep -qw '{{hostname}}' /etc/hosts || echo '127.0.1.1 {{hostname}}' >> /etc/hosts")
                .check_all("[ \"$(hostname)\" = \"{{hostname}}\" ]")
                .ansible("- name: Hostname {{hostname}}\n  ansible.builtin.hostname: { name: \"{{hostname}}\" }\n"),
            step("locale", 14, "Locale {{locale}}").when("locale")
                .cmd(PerFamily::of(
                    "apt-get install -y locales\nL='{{locale}}'\ngrep -q \"^$L \" /etc/locale.gen || sed -i \"s/^# *$L /$L /\" /etc/locale.gen\ngrep -q \"^$L \" /etc/locale.gen || echo \"$L ${L##*.}\" >> /etc/locale.gen\nlocale-gen\nupdate-locale LANG=$L",
                    "dnf -y install \"glibc-langpack-$(echo '{{locale}}' | cut -d_ -f1)\" || true\nlocalectl set-locale LANG={{locale}}",
                    "L='{{locale}}'\ngrep -q \"^$L \" /etc/locale.gen || sed -i \"s/^#$L /$L /\" /etc/locale.gen\ngrep -q \"^$L \" /etc/locale.gen || echo \"$L ${L##*.}\" >> /etc/locale.gen\nlocale-gen\nlocalectl set-locale LANG=$L",
                ))
                .check_all("localectl status 2>/dev/null | grep -q 'LANG={{locale}}'"),
            step("swap", 16, "Swap file of {{swap_mb}} MB").when("swap_mb")
                .all("if [ \"$(findmnt -n -o FSTYPE /)\" = btrfs ]; then\n  btrfs filesystem mkswapfile --size {{swap_mb}}m /swapfile\nelse\n  fallocate -l {{swap_mb}}M /swapfile || dd if=/dev/zero of=/swapfile bs=1M count={{swap_mb}}\n  chmod 600 /swapfile\n  mkswap /swapfile\nfi\nswapon /swapfile\ngrep -q '^/swapfile ' /etc/fstab || echo '/swapfile none swap defaults 0 0' >> /etc/fstab")
                .check_all("swapon --show=NAME --noheadings | grep -qx /swapfile")
                .rollback_all("swapoff /swapfile\nsed -i '\\|^/swapfile |d' /etc/fstab\nrm -f /swapfile"),
            step("user", 20, "Sudo user {{user}}").when("user")
                .cmd(user_add)
                .check(PerFamily::of("id -nG {{user}} 2>/dev/null | grep -qw sudo", "id -nG {{user}} 2>/dev/null | grep -qw wheel", "id -nG {{user}} 2>/dev/null | grep -qw wheel && [ -f /etc/sudoers.d/10-wheel ]"))
                .rollback_all("userdel -r {{user}}")
                .note("When the user already exists, its password is not changed.")
                .ansible(r#"
- name: sudo is installed
  ansible.builtin.package: { name: sudo, state: present }
- name: Sudo user {{user}}
  ansible.builtin.user:
    name: "{{user}}"
    shell: /bin/bash
    groups: "{{ 'sudo' if ansible_os_family == 'Debian' else 'wheel' }}"
    append: true
    password: "{{ user_password | password_hash('sha512') }}"
    update_password: on_create
- name: wheel may use sudo (Arch)
  ansible.builtin.copy: { dest: /etc/sudoers.d/10-wheel, content: "%wheel ALL=(ALL:ALL) ALL\n", mode: "0440", validate: "visudo -cf %s" }
  when: ansible_os_family == "Archlinux"
"#),
            step("nopasswd", 21, "sudo without a password for {{user}}").when("user && sudo_nopasswd")
                .all("echo '{{user}} ALL=(ALL) NOPASSWD:ALL' > /etc/sudoers.d/90-{{user}}\nchmod 440 /etc/sudoers.d/90-{{user}}\nvisudo -cf /etc/sudoers.d/90-{{user}}")
                .check_all("[ -f /etc/sudoers.d/90-{{user}} ]")
                .rollback_all("rm -f /etc/sudoers.d/90-{{user}}"),
            step("pubkey", 22, "SSH key of {{user}}").when("user && pubkey")
                .all("H=$(getent passwd {{user}} | cut -d: -f6)\nG=$(id -gn {{user}})\ninstall -d -m 700 -o {{user}} -g \"$G\" \"$H/.ssh\"\ntouch \"$H/.ssh/authorized_keys\"\ngrep -qxF '{{pubkey}}' \"$H/.ssh/authorized_keys\" || echo '{{pubkey}}' >> \"$H/.ssh/authorized_keys\"\nchown {{user}}:\"$G\" \"$H/.ssh/authorized_keys\"\nchmod 600 \"$H/.ssh/authorized_keys\"\nrestorecon -R \"$H/.ssh\" 2>/dev/null || true")
                .check_all("grep -qxF '{{pubkey}}' \"$(getent passwd {{user}} | cut -d: -f6)/.ssh/authorized_keys\" 2>/dev/null")
                .ansible("- name: SSH key of {{user}}\n  ansible.posix.authorized_key: { user: \"{{user}}\", key: \"{{pubkey}}\", state: present }\n"),
            step("firewall", 30, "Firewall: only SSH and the chosen ports").when("firewall")
                .cmd(PerFamily::of(
                    &format!("apt-get install -y ufw\n{ufw_setup}"),
                    "dnf -y install firewalld\nsystemctl enable --now firewalld\nfirewall-cmd --permanent --add-port={{current_ssh_port}}/tcp\nfor p in {{ssh_port}}/tcp {{extra_ports}}; do firewall-cmd --permanent --add-port=\"$p\"; done\nfirewall-cmd --permanent --remove-service=cockpit 2>/dev/null || true\nfirewall-cmd --reload",
                    &format!("pacman -S --needed --noconfirm ufw\nsystemctl enable --now ufw\n{ufw_setup}"),
                ))
                .check(PerFamily::of(
                    "ufw status | grep -q 'Status: active' && for p in {{ssh_port}}/tcp {{extra_ports}}; do ufw status | grep -q \"^$p \" || exit 1; done",
                    "systemctl is-active --quiet firewalld && for p in {{ssh_port}}/tcp {{extra_ports}}; do firewall-cmd --query-port=\"$p\" >/dev/null || exit 1; done",
                    "ufw status | grep -q 'Status: active' && for p in {{ssh_port}}/tcp {{extra_ports}}; do ufw status | grep -q \"^$p \" || exit 1; done",
                ))
                .rollback(PerFamily::of("ufw disable", "systemctl disable --now firewalld", "ufw disable"))
                .ports("{{current_ssh_port}}/tcp {{ssh_port}}/tcp {{extra_ports}}")
                .ansible(r#"
- name: ufw is installed (Debian/Arch)
  ansible.builtin.package: { name: ufw, state: present }
  when: ansible_os_family != "RedHat"
- name: ufw allows SSH and the chosen ports
  community.general.ufw: { rule: allow, port: "{{ item.split('/')[0] }}", proto: "{{ (item.split('/') + ['tcp'])[1] }}" }
  loop: "{{ '{{current_ssh_port}}/tcp {{ssh_port}}/tcp {{extra_ports}}'.split() }}"
  when: ansible_os_family != "RedHat"
- name: ufw denies the rest and is on
  community.general.ufw: { state: enabled, policy: deny, direction: incoming }
  when: ansible_os_family != "RedHat"
- name: ufw starts at boot (Arch)
  ansible.builtin.systemd: { name: ufw, enabled: true, state: started }
  when: ansible_os_family == "Archlinux"
- name: firewalld is installed and running
  ansible.builtin.package: { name: firewalld, state: present }
  when: ansible_os_family == "RedHat"
- name: firewalld runs
  ansible.builtin.systemd: { name: firewalld, enabled: true, state: started }
  when: ansible_os_family == "RedHat"
- name: firewalld allows SSH and the chosen ports
  ansible.posix.firewalld: { port: "{{ item }}", permanent: true, immediate: true, state: enabled }
  loop: "{{ '{{current_ssh_port}}/tcp {{ssh_port}}/tcp {{extra_ports}}'.split() }}"
  when: ansible_os_family == "RedHat"
"#),
            step("selinux-port", 32, "SELinux: allow sshd on port {{ssh_port}}").when("ssh_port != 22")
                .cmd(PerFamily::of("", "dnf -y install policycoreutils-python-utils\nif selinuxenabled 2>/dev/null; then\n  semanage port -a -t ssh_port_t -p tcp {{ssh_port}} 2>/dev/null || semanage port -m -t ssh_port_t -p tcp {{ssh_port}}\nfi", ""))
                .check(PerFamily::of("", "! selinuxenabled 2>/dev/null || semanage port -l | grep '^ssh_port_t' | grep -qw {{ssh_port}}", ""))
                .rollback(PerFamily::of("", "semanage port -d -t ssh_port_t -p tcp {{ssh_port}}", "")),
            step("fail2ban", 34, "fail2ban for SSH").when("fail2ban")
                .cmd(PerFamily::of(
                    "apt-get install -y fail2ban python3-systemd\nif command -v ufw >/dev/null 2>&1; then BA=ufw; elif command -v nft >/dev/null 2>&1; then BA=nftables-multiport; else BA=iptables-multiport; fi\nmkdir -p /etc/fail2ban/jail.d\ncat > /etc/fail2ban/jail.d/neximus.local <<EOF\n[sshd]\nenabled = true\nport = {{ssh_ports}}\nbackend = systemd\nbanaction = $BA\nmaxretry = 5\nbantime = 1h\nEOF\nsystemctl enable fail2ban\nsystemctl restart fail2ban",
                    &epel("dnf -y install fail2ban python3-systemd\nmkdir -p /etc/fail2ban/jail.d\ncat > /etc/fail2ban/jail.d/neximus.local <<EOF\n[sshd]\nenabled = true\nport = {{ssh_ports}}\nbackend = systemd\nmaxretry = 5\nbantime = 1h\nEOF\nsystemctl enable fail2ban\nsystemctl restart fail2ban"),
                    "pacman -S --needed --noconfirm fail2ban python-systemd\nif command -v ufw >/dev/null 2>&1; then BA=ufw; elif command -v nft >/dev/null 2>&1; then BA=nftables-multiport; else BA=iptables-multiport; fi\nmkdir -p /etc/fail2ban/jail.d\ncat > /etc/fail2ban/jail.d/neximus.local <<EOF\n[sshd]\nenabled = true\nport = {{ssh_ports}}\nbackend = systemd\nbanaction = $BA\nmaxretry = 5\nbantime = 1h\nEOF\nsystemctl enable fail2ban\nsystemctl restart fail2ban",
                ))
                .check_all("systemctl is-active --quiet fail2ban && grep -qx 'port = {{ssh_ports}}' /etc/fail2ban/jail.d/neximus.local")
                .rollback_all("rm -f /etc/fail2ban/jail.d/neximus.local\nsystemctl disable --now fail2ban")
                .note("On RHEL fail2ban comes from EPEL."),
            step("auto-updates", 36, "Automatic security updates").when("auto_updates")
                .cmd(PerFamily::of(
                    "apt-get install -y unattended-upgrades\nprintf 'APT::Periodic::Update-Package-Lists \"1\";\\nAPT::Periodic::Unattended-Upgrade \"1\";\\n' > /etc/apt/apt.conf.d/20auto-upgrades\nsystemctl enable --now unattended-upgrades",
                    "dnf -y install dnf-automatic\nsed -i -E 's/^upgrade_type *=.*/upgrade_type = security/; s/^apply_updates *=.*/apply_updates = yes/' /etc/dnf/automatic.conf\nsystemctl enable --now dnf-automatic.timer",
                    "echo 'Arch Linux: no automatic upgrades (partial upgrades break Arch). Run pacman -Syu yourself regularly, e.g. weekly.'",
                ))
                .check(PerFamily::of("grep -qs 'Unattended-Upgrade \"1\"' /etc/apt/apt.conf.d/20auto-upgrades", "systemctl is-enabled --quiet dnf-automatic.timer", ""))
                .rollback(PerFamily::of("rm -f /etc/apt/apt.conf.d/20auto-upgrades", "systemctl disable --now dnf-automatic.timer", ""))
                .note("On Arch this step only prints a note."),
            step("ssh-port", 90, "sshd listens on port {{ssh_port}} too (old config backed up)").when("ssh_port != {{current_ssh_port}}")
                .all(&format!(
                    "F=/etc/ssh/sshd_config\n{SSHD}\n[ -f \"$F.neximus-bak\" ] || cp -a \"$F\" \"$F.neximus-bak\"\nif [ -d /etc/ssh/sshd_config.d ] && [ ! -d /etc/ssh/sshd_config.d.neximus-bak ]; then cp -a /etc/ssh/sshd_config.d /etc/ssh/sshd_config.d.neximus-bak; fi\nsed -i '/^# BEGIN neximus$/,/^# END neximus$/d' \"$F\"\nsed -i -E 's/^([[:space:]]*Port[[:space:]])/#neximus# \\1/' \"$F\" /etc/ssh/sshd_config.d/*.conf 2>/dev/null || true\nT=$(mktemp)\n{{ printf '# BEGIN neximus\\nPort %s\\nPort %s\\n# END neximus\\n' {{{{current_ssh_port}}}} {{{{ssh_port}}}}; cat \"$F\"; }} > \"$T\"\ncat \"$T\" > \"$F\"\nrm -f \"$T\"\n\"$SSHD\" -t || {{ cp -a \"$F.neximus-bak\" \"$F\"; echo \"sshd -t failed: the old config is back.\"; exit 1; }}\n{SSH_RELOAD}"
                ))
                .check_all("ss -tln | grep -q \":{{ssh_port}} \"")
                .rollback_all(&sshd_restore)
                .note("The old sshd config is kept as /etc/ssh/sshd_config.neximus-bak."),
            step("test-login", 92, "Test a new SSH login as {{user}} (port {{ssh_port}})").when("ssh_lockdown || ssh_port != {{current_ssh_port}}")
                .kind(StepKind::TestLogin)
                .note("Neximus opens a new connection with the new user and key (and port). The lock-down only runs when it works."),
            step("ssh-lockdown", 94, "Lock down SSH (port {{ssh_port}}, key-only, no root login)").when("ssh_lockdown || ssh_port != {{current_ssh_port}}")
                .kind(StepKind::Lockdown)
                .cmd(lock)
                .check_all(&format!("{SSHD}\ngrep -q '^# BEGIN neximus$' /etc/ssh/sshd_config && [ \"$(\"$SSHD\" -T 2>/dev/null | grep -c '^port ')\" = 1 ] && \"$SSHD\" -T 2>/dev/null | grep -qx 'port {{{{ssh_port}}}}' && {{ [ \"{{{{ssh_lockdown}}}}\" != true ] || \"$SSHD\" -T 2>/dev/null | grep -qx 'passwordauthentication no'; }}"))
                .rollback_all(&sshd_restore)
                .ports("{{ssh_port}}/tcp")
                .note("Rollback restores the backed-up sshd config (/etc/ssh/sshd_config.neximus-bak).")
                .ansible(r##"
- name: The new user has an authorized key
  ansible.builtin.stat: { path: "/home/{{user}}/.ssh/authorized_keys" }
  register: nx_keyfile
- name: Stop before the lock-down when there is no key
  ansible.builtin.assert: { that: ["not {{ssh_lockdown}} or (nx_keyfile.stat.exists and nx_keyfile.stat.size > 0)"], fail_msg: "{{user}} has no authorized key: SSH is NOT locked down." }
- name: Lock down sshd (first lines of sshd_config win)
  ansible.builtin.blockinfile:
    path: /etc/ssh/sshd_config
    insertbefore: BOF
    marker: "# {mark} neximus"
    backup: true
    validate: "sshd -t -f %s"
    block: |
      Port {{ssh_port}}
      {% if {{ssh_lockdown}} %}PermitRootLogin no
      PasswordAuthentication no
      ChallengeResponseAuthentication no
      PubkeyAuthentication yes{% endif %}
  notify: reload sshd
"##),
        ]),
        ..Default::default()
    }
}

// ---------- Web stack ----------

pub fn web() -> Template {
    let nginx_conf_dir = PerFamily::of(
        "C=/etc/nginx/sites-available/{{domain}}\nE=/etc/nginx/sites-enabled/{{domain}}",
        "C=/etc/nginx/conf.d/{{domain}}.conf\nE=",
        "mkdir -p /etc/nginx/conf.d\ngrep -q 'conf.d/\\*.conf' /etc/nginx/nginx.conf || sed -i '/^http {/a \\    include /etc/nginx/conf.d/*.conf;' /etc/nginx/nginx.conf\nC=/etc/nginx/conf.d/{{domain}}.conf\nE=",
    );
    let php_sock = PerFamily::of(
        "PHPV=$(php -r 'echo PHP_MAJOR_VERSION.\".\".PHP_MINOR_VERSION;')\nSOCK=/run/php/php$PHPV-fpm.sock",
        "SOCK=/run/php-fpm/www.sock",
        "SOCK=/run/php-fpm/php-fpm.sock",
    );
    let nginx_site = |f: super::distro::Family| {
        format!(
            r#"{dirs}
if [ "{{{{runtime}}}}" = php ]; then
{sock}
  cat > "$C" <<'EOF'
server {{
    listen 80;
    listen [::]:80;
    server_name {{{{domain}}}};
    root /var/www/{{{{domain}}}}/public;
    index index.php index.html;
    location / {{ try_files $uri $uri/ /index.php?$query_string; }}
    location ~ \.php$ {{
        include fastcgi_params;
        fastcgi_param SCRIPT_FILENAME $document_root$fastcgi_script_name;
        fastcgi_pass unix:__SOCK__;
    }}
}}
EOF
  sed -i "s|__SOCK__|$SOCK|" "$C"
else
  cat > "$C" <<'EOF'
server {{
    listen 80;
    listen [::]:80;
    server_name {{{{domain}}}};
    location / {{
        proxy_pass http://127.0.0.1:{{{{app_port}}}};
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection "upgrade";
    }}
}}
EOF
{selinux}fi
[ -z "$E" ] || ln -sf "$C" "$E"
nginx -t
systemctl reload nginx"#,
            dirs = nginx_conf_dir.get(f),
            sock = php_sock.get(f),
            selinux = if f == super::distro::Family::Rhel { "  if selinuxenabled 2>/dev/null; then setsebool -P httpd_can_network_connect 1; fi\n" } else { "" },
        )
    };
    let caddy_site = |f: super::distro::Family| {
        let acl = match f {
            super::distro::Family::Debian => "id caddy >/dev/null 2>&1 && usermod -aG www-data caddy",
            super::distro::Family::Rhel => "grep -q '^listen.acl_users.*caddy' /etc/php-fpm.d/www.conf || sed -i -E 's/^(listen.acl_users *=.*)$/\\1,caddy/' /etc/php-fpm.d/www.conf\n  systemctl restart php-fpm",
            super::distro::Family::Arch => "id caddy >/dev/null 2>&1 && usermod -aG http caddy",
        };
        format!(
            r#"mkdir -p /etc/caddy/sites
if ! grep -q 'import /etc/caddy/sites' /etc/caddy/Caddyfile 2>/dev/null; then
  [ ! -f /etc/caddy/Caddyfile ] || cp -an /etc/caddy/Caddyfile /etc/caddy/Caddyfile.neximus-bak
  printf '{{\n\temail {{{{le_email}}}}\n}}\n\nimport /etc/caddy/sites/*.caddy\n' > /etc/caddy/Caddyfile
fi
if [ "{{{{runtime}}}}" = php ]; then
{sock}
  {acl}
  printf '{{{{domain}}}} {{\n\troot * /var/www/{{{{domain}}}}/public\n\tencode gzip\n\tphp_fastcgi unix/%s\n\tfile_server\n}}\n' "$SOCK" > /etc/caddy/sites/{{{{domain}}}}.caddy
else
  printf '{{{{domain}}}} {{\n\tencode gzip\n\treverse_proxy 127.0.0.1:{{{{app_port}}}}\n}}\n' > /etc/caddy/sites/{{{{domain}}}}.caddy
fi
caddy validate --adapter caddyfile --config /etc/caddy/Caddyfile
systemctl reload caddy || systemctl restart caddy"#,
            sock = php_sock.get(f),
        )
    };
    let fam = |g: &dyn Fn(super::distro::Family) -> String| PerFamily { debian: g(super::distro::Family::Debian), rhel: g(super::distro::Family::Rhel), arch: g(super::distro::Family::Arch) };
    let node_install = PerFamily::of(
        "if [ \"{{node_source}}\" = nodesource ]; then curl -fsSL https://deb.nodesource.com/setup_lts.x | bash -; apt-get install -y nodejs; else apt-get install -y nodejs npm; fi",
        "if [ \"{{node_source}}\" = nodesource ]; then curl -fsSL https://rpm.nodesource.com/setup_lts.x | bash -; dnf -y install nodejs; else dnf -y install nodejs npm; fi",
        "P=$(pacman -Ssq '^nodejs-lts-' | sort | tail -n 1)\npacman -S --needed --noconfirm \"${P:-nodejs}\" npm",
    );
    let sql_install = PerFamily::of(
        ". /etc/os-release\nif [ \"{{sql_db}}\" = mysql ] && [ \"$ID\" = ubuntu ]; then apt-get install -y mysql-server; S=mysql; else apt-get install -y mariadb-server; S=mariadb; fi\nsystemctl enable --now $S",
        "if [ \"{{sql_db}}\" = mysql ]; then dnf -y install mysql-server; S=mysqld; else dnf -y install mariadb-server; S=mariadb; fi\nsystemctl enable --now $S",
        "[ \"{{sql_db}}\" != mysql ] || echo 'Arch has no MySQL package: MariaDB is installed instead.'\npacman -S --needed --noconfirm mariadb\n[ -d /var/lib/mysql/mysql ] || mariadb-install-db --user=mysql --basedir=/usr --datadir=/var/lib/mysql\nsystemctl enable --now mariadb",
    );
    let sql_db = "mysql <<SQL\nCREATE DATABASE IF NOT EXISTS {{db_name}} CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;\nCREATE USER IF NOT EXISTS '{{db_user}}'@'localhost' IDENTIFIED BY '{{db_password}}';\nALTER USER '{{db_user}}'@'localhost' IDENTIFIED BY '{{db_password}}';\nGRANT ALL PRIVILEGES ON {{db_name}}.* TO '{{db_user}}'@'localhost';\nFLUSH PRIVILEGES;\nSQL";
    let pg_role = "cd /tmp\nrunuser -u postgres -- psql -v ON_ERROR_STOP=1 <<SQL\nDO \\$\\$ BEGIN\n  IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = '{{db_user}}') THEN CREATE ROLE {{db_user}} LOGIN PASSWORD '{{db_password}}';\n  ELSE ALTER ROLE {{db_user}} WITH LOGIN PASSWORD '{{db_password}}'; END IF;\nEND \\$\\$;\nSQL\nrunuser -u postgres -- psql -tAc \"SELECT 1 FROM pg_database WHERE datname = '{{db_name}}'\" | grep -q 1 || runuser -u postgres -- createdb -O {{db_user}} {{db_name}}";
    Template {
        id: "web".into(),
        name: "Web stack".into(),
        description: "Nginx + Certbot or Caddy (automatic HTTPS), a site per domain served by PHP-FPM or proxied to a Node (PM2) or Python (gunicorn/uvicorn) app, and optional MySQL/MariaDB, PostgreSQL and Redis with a database and user.".into(),
        builtin: true,
        vars: vec![
            choice("web_server", "Web server", &["nginx", "caddy"], "nginx"),
            Var { key: "sites".into(), label: "Sites: one per line, \"domain runtime [port]\" (runtime: php, node, python)".into(), kind: VarKind::Lines, default: "example.com php".into(), fields: vec!["domain".into(), "runtime".into(), "app_port".into()], options: Vec::new(), check: "sites".into(), help: "Node and Python apps listen on 127.0.0.1:port (default 3000 / 8000) behind the web server.".into(), when: String::new() },
            checked(help(var("le_email", "Let's Encrypt e-mail", VarKind::Text, ""), "Needed for the certificates (Certbot or Caddy)."), "email"),
            checked(help(var("user", "Owner of the sites and apps", VarKind::Text, "deploy"), "Created when missing."), "user"),
            when(choice("node_source", "Node.js from", &["nodesource", "distro"], "nodesource"), "sites.runtime has node"),
            choice("sql_db", "SQL database", &["none", "mariadb", "mysql", "postgresql"], "none"),
            when(checked(var("db_name", "Database name", VarKind::Text, "app"), "ident"), "sql_db != none"),
            when(checked(var("db_user", "Database user", VarKind::Text, "app"), "ident"), "sql_db != none"),
            when(help(var("db_password", "Database password", VarKind::Secret, ""), "Leave empty to generate one."), "sql_db != none"),
            var("redis", "Redis (bound to localhost)", VarKind::Bool, "false"),
            when(help(var("redis_password", "Redis password", VarKind::Secret, ""), "Leave empty to generate one."), "redis"),
        ],
        steps: steps(vec![
            step("nginx", 50, "Nginx").when("web_server == nginx")
                .cmd(PerFamily::of("apt-get install -y nginx\nsystemctl enable --now nginx", "dnf -y install nginx\nsystemctl enable --now nginx", "pacman -S --needed --noconfirm nginx\nsystemctl enable --now nginx"))
                .check_all("command -v nginx >/dev/null && systemctl is-active --quiet nginx")
                .ansible("- name: Nginx\n  ansible.builtin.package: { name: nginx, state: present }\n- name: Nginx runs\n  ansible.builtin.systemd: { name: nginx, enabled: true, state: started }\n"),
            step("caddy", 50, "Caddy (automatic HTTPS)").when("web_server == caddy")
                .cmd(PerFamily::of(
                    "apt-get install -y debian-keyring debian-archive-keyring apt-transport-https curl gnupg\ncurl -1sLf 'https://dl.cloudsmith.io/public/caddy/stable/gpg.key' | gpg --dearmor --yes -o /usr/share/keyrings/caddy-stable-archive-keyring.gpg\ncurl -1sLf 'https://dl.cloudsmith.io/public/caddy/stable/debian.deb.txt' > /etc/apt/sources.list.d/caddy-stable.list\nchmod o+r /usr/share/keyrings/caddy-stable-archive-keyring.gpg /etc/apt/sources.list.d/caddy-stable.list\napt-get update\napt-get install -y caddy\nsystemctl enable --now caddy",
                    "dnf -y install dnf-plugins-core\ndnf -y copr enable @caddy/caddy\ndnf -y install caddy\nsystemctl enable --now caddy",
                    "pacman -S --needed --noconfirm caddy\nsystemctl enable --now caddy",
                ))
                .check_all("command -v caddy >/dev/null && systemctl is-active --quiet caddy")
                .note("On RHEL Caddy comes from its official COPR repository."),
            step("php", 52, "PHP-FPM").when("sites.runtime has php")
                .cmd(PerFamily::of(
                    "apt-get install -y php-fpm php-cli php-mysql php-pgsql php-curl php-mbstring php-xml php-zip\nPHPV=$(php -r 'echo PHP_MAJOR_VERSION.\".\".PHP_MINOR_VERSION;')\nsystemctl enable --now php$PHPV-fpm",
                    "dnf -y install php-fpm php-cli php-mysqlnd php-pgsql php-mbstring php-xml\nsystemctl enable --now php-fpm",
                    "pacman -S --needed --noconfirm php php-fpm\nsystemctl enable --now php-fpm",
                ))
                .check(PerFamily::of("command -v php >/dev/null && systemctl is-active --quiet \"php$(php -r 'echo PHP_MAJOR_VERSION.\".\".PHP_MINOR_VERSION;')-fpm\"", "systemctl is-active --quiet php-fpm", "systemctl is-active --quiet php-fpm")),
            step("node", 54, "Node.js LTS").when("sites.runtime has node")
                .cmd(node_install.clone())
                .check_all("command -v node >/dev/null && command -v npm >/dev/null"),
            step("pm2", 55, "PM2 (starts the Node apps of {{user}} at boot)").when("sites.runtime has node")
                .all("id -u {{user}} >/dev/null 2>&1 || useradd -m -s /bin/bash {{user}}\nnpm install -g pm2\nH=$(getent passwd {{user}} | cut -d: -f6)\nenv PATH=\"$PATH:/usr/bin:/usr/local/bin\" pm2 startup systemd -u {{user}} --hp \"$H\"")
                .check_all("command -v pm2 >/dev/null && systemctl is-enabled --quiet pm2-{{user}}")
                .rollback_all("pm2 unstartup systemd -u {{user}}"),
            step("python", 56, "Python 3 with venv").when("sites.runtime has python")
                .cmd(PerFamily::of("apt-get install -y python3 python3-venv python3-pip", "dnf -y install python3 python3-pip", "pacman -S --needed --noconfirm python python-pip"))
                .check(PerFamily::of("python3 -c 'import venv, ensurepip' 2>/dev/null", "python3 -c 'import venv' 2>/dev/null", "python3 -c 'import venv' 2>/dev/null")),
            step("site-files", 60, "Site {{domain}}: files ({{runtime}})").foreach("sites")
                .all("id -u {{user}} >/dev/null 2>&1 || useradd -m -s /bin/bash {{user}}\nG=$(id -gn {{user}})\nif [ \"{{runtime}}\" = php ]; then\n  install -d -o {{user}} -g \"$G\" /var/www/{{domain}}/public\n  [ -e /var/www/{{domain}}/public/index.php ] || { echo '<?php echo \"{{domain}} works\";' > /var/www/{{domain}}/public/index.php; chown {{user}}:\"$G\" /var/www/{{domain}}/public/index.php; }\n  restorecon -R /var/www/{{domain}} 2>/dev/null || true\nelse\n  install -d -o {{user}} -g \"$G\" /opt/apps/{{domain}}\nfi")
                .check_all("[ -d /var/www/{{domain}}/public ] || [ -d /opt/apps/{{domain}} ]"),
            step("site-python", 62, "Site {{domain}}: Python app service on port {{app_port}}").foreach("sites").when("runtime == python")
                .all("A=/opt/apps/{{domain}}\nG=$(id -gn {{user}})\n[ -d \"$A/venv\" ] || runuser -u {{user}} -- python3 -m venv \"$A/venv\"\nrunuser -u {{user}} -- \"$A/venv/bin/pip\" install --quiet gunicorn uvicorn\n[ -e \"$A/main.py\" ] || { printf 'async def app(scope, receive, send):\\n    await send({\"type\": \"http.response.start\", \"status\": 200, \"headers\": [(b\"content-type\", b\"text/plain\")]})\\n    await send({\"type\": \"http.response.body\", \"body\": b\"{{domain}} works\"})\\n' > \"$A/main.py\"; chown {{user}}:\"$G\" \"$A/main.py\"; }\ncat > /etc/systemd/system/app-{{domain}}.service <<EOF\n[Unit]\nDescription=App {{domain}} (gunicorn + uvicorn)\nAfter=network.target\n\n[Service]\nUser={{user}}\nWorkingDirectory=$A\nExecStart=$A/venv/bin/gunicorn -k uvicorn.workers.UvicornWorker -b 127.0.0.1:{{app_port}} main:app\nRestart=always\n\n[Install]\nWantedBy=multi-user.target\nEOF\nsystemctl daemon-reload\nsystemctl enable --now app-{{domain}}")
                .check_all("systemctl is-active --quiet app-{{domain}}")
                .rollback_all("systemctl disable --now app-{{domain}}\nrm -f /etc/systemd/system/app-{{domain}}.service\nsystemctl daemon-reload")
                .note("Put your app in /opt/apps/{{domain}} (an ASGI app named app in main.py), then: systemctl restart app-{{domain}}."),
            step("site-node", 62, "Site {{domain}}: Node app folder for PM2 on port {{app_port}}").foreach("sites").when("runtime == node")
                .all("echo 'Deploy the app to /opt/apps/{{domain}} and start it as {{user}}: PORT={{app_port}} pm2 start app.js --name {{domain}} && pm2 save'")
                .note("PM2 restarts the apps you save with pm2 save at boot (unit pm2-{{user}})."),
            step("site-nginx", 64, "Site {{domain}}: Nginx config").foreach("sites").when("web_server == nginx")
                .cmd(fam(&nginx_site))
                .check(PerFamily::of("[ -e /etc/nginx/sites-enabled/{{domain}} ]", "[ -e /etc/nginx/conf.d/{{domain}}.conf ]", "[ -e /etc/nginx/conf.d/{{domain}}.conf ]"))
                .rollback(PerFamily::of("rm -f /etc/nginx/sites-enabled/{{domain}} /etc/nginx/sites-available/{{domain}}\nsystemctl reload nginx", "rm -f /etc/nginx/conf.d/{{domain}}.conf\nsystemctl reload nginx", "rm -f /etc/nginx/conf.d/{{domain}}.conf\nsystemctl reload nginx")),
            step("site-caddy", 64, "Site {{domain}}: Caddy config (HTTPS)").foreach("sites").when("web_server == caddy")
                .cmd(fam(&caddy_site))
                .check_all("[ -e /etc/caddy/sites/{{domain}}.caddy ]")
                .rollback_all("rm -f /etc/caddy/sites/{{domain}}.caddy\nsystemctl reload caddy"),
            step("web-firewall", 66, "Firewall: open HTTP and HTTPS")
                .cmd(open_ports("80/tcp 443/tcp"))
                .check(ports_open_check("80/tcp 443/tcp"))
                .ports("80/tcp 443/tcp"),
            step("certbot", 68, "Certbot (Let's Encrypt for Nginx)").when("web_server == nginx && le_email")
                .cmd(PerFamily::of(
                    "apt-get install -y certbot python3-certbot-nginx",
                    &epel("dnf -y install certbot python3-certbot-nginx\nsystemctl enable --now certbot-renew.timer"),
                    "pacman -S --needed --noconfirm certbot certbot-nginx\nprintf '[Unit]\\nDescription=Renew Let'\"'\"'s Encrypt certificates\\n\\n[Service]\\nType=oneshot\\nExecStart=/usr/bin/certbot renew --quiet --deploy-hook \"systemctl reload nginx\"\\n' > /etc/systemd/system/certbot-renew.service\nprintf '[Unit]\\nDescription=Renew certificates twice a day\\n\\n[Timer]\\nOnCalendar=*-*-* 00,12:00:00\\nRandomizedDelaySec=1h\\nPersistent=true\\n\\n[Install]\\nWantedBy=timers.target\\n' > /etc/systemd/system/certbot-renew.timer\nsystemctl daemon-reload\nsystemctl enable --now certbot-renew.timer",
                ))
                .check_all("command -v certbot >/dev/null")
                .note("On RHEL Certbot comes from EPEL. The DNS of each domain must point to this server first."),
            step("site-cert", 70, "Site {{domain}}: HTTPS certificate").foreach("sites").when("web_server == nginx && le_email")
                .all("certbot --nginx -n --agree-tos -m {{le_email}} -d {{domain}} --redirect")
                .check_all("[ -d /etc/letsencrypt/live/{{domain}} ]")
                .rollback_all("certbot delete -n --cert-name {{domain}}"),
            step("mysql", 72, "{{sql_db}} server").when("sql_db == mariadb || sql_db == mysql")
                .cmd(sql_install)
                .check_all("command -v mysql >/dev/null && { systemctl is-active --quiet mariadb || systemctl is-active --quiet mysql || systemctl is-active --quiet mysqld; }")
                .note("MySQL is installed on Ubuntu and RHEL; Debian and Arch get MariaDB."),
            step("mysql-db", 73, "Database {{db_name}} and user {{db_user}} ({{sql_db}})").when("sql_db == mariadb || sql_db == mysql")
                .all(sql_db)
                .rollback_all("mysql -e \"DROP DATABASE IF EXISTS {{db_name}}; DROP USER IF EXISTS '{{db_user}}'@'localhost';\""),
            step("postgres", 72, "PostgreSQL server").when("sql_db == postgresql")
                .cmd(PerFamily::of(
                    "apt-get install -y postgresql\nsystemctl enable --now postgresql",
                    "dnf -y install postgresql-server\n[ -f /var/lib/pgsql/data/PG_VERSION ] || postgresql-setup --initdb\nsed -i -E 's/^(host[[:space:]]+all[[:space:]]+all[[:space:]]+(127.0.0.1\\/32|::1\\/128)[[:space:]]+)ident/\\1md5/' /var/lib/pgsql/data/pg_hba.conf\nsystemctl enable --now postgresql\nsystemctl reload postgresql",
                    "pacman -S --needed --noconfirm postgresql\n[ -f /var/lib/postgres/data/PG_VERSION ] || runuser -u postgres -- initdb --locale=C.UTF-8 --encoding=UTF8 -D /var/lib/postgres/data\nsystemctl enable --now postgresql",
                ))
                .check_all("systemctl is-active --quiet postgresql")
                .note("RHEL: postgresql-setup --initdb, and password (md5) logins on 127.0.0.1."),
            step("postgres-db", 73, "Database {{db_name}} and user {{db_user}} (PostgreSQL)").when("sql_db == postgresql")
                .all(pg_role)
                .rollback_all("cd /tmp && runuser -u postgres -- dropdb --if-exists {{db_name}} && runuser -u postgres -- dropuser --if-exists {{db_user}}"),
            step("redis", 74, "Redis").when("redis")
                .cmd(PerFamily::of(
                    "apt-get install -y redis-server\nS=redis-server",
                    "dnf -y install redis || dnf -y install valkey\nif systemctl list-unit-files redis.service >/dev/null 2>&1; then S=redis; else S=valkey; fi",
                    "pacman -S --needed --noconfirm valkey\nS=valkey",
                ).map_suffix("\nfor f in /etc/redis/redis.conf /etc/redis.conf /etc/valkey/valkey.conf; do [ -f \"$f\" ] && C=$f && break; done\nsed -i -E '/^#?[[:space:]]*requirepass /d' \"$C\"\necho 'requirepass {{redis_password}}' >> \"$C\"\nsystemctl enable \"$S\"\nsystemctl restart \"$S\""))
                .note("Arch and RHEL 10 ship Valkey, the Redis-compatible fork, instead of Redis."),
        ]),
        ..Default::default()
    }
}

trait Suffix {
    fn map_suffix(self, s: &str) -> PerFamily;
}
impl Suffix for PerFamily {
    fn map_suffix(self, s: &str) -> PerFamily {
        PerFamily { debian: format!("{}{s}", self.debian), rhel: format!("{}{s}", self.rhel), arch: format!("{}{s}", self.arch) }
    }
}

// ---------- Docker host ----------

pub fn docker() -> Template {
    Template {
        id: "docker".into(),
        name: "Docker host".into(),
        description: "Docker Engine + the compose plugin from Docker's official repository (pacman on Arch), your user in the docker group, optional Portainer and Traefik, and a docker-compose file of yours deployed.".into(),
        builtin: true,
        vars: vec![
            checked(help(var("user", "User added to the docker group", VarKind::Text, "deploy"), "The docker group is as powerful as root."), "user"),
            help(var("portainer", "Portainer (web UI on port 9443)", VarKind::Bool, "false"), "Docker publishes its ports past ufw: limit 9443 in your provider's firewall too."),
            var("traefik", "Traefik reverse proxy (ports 80 and 443, Let's Encrypt)", VarKind::Bool, "false"),
            when(checked(var("traefik_email", "Let's Encrypt e-mail for Traefik", VarKind::Text, ""), "email"), "traefik"),
            help(var("compose_file", "docker-compose file to deploy (optional)", VarKind::File, ""), "A file of this computer, sent to the server."),
            when(checked(var("compose_dir", "Folder of the compose project on the server", VarKind::Text, "/opt/stack"), "path"), "compose_file"),
        ],
        steps: steps(vec![
            step("docker", 40, "Docker Engine + compose plugin")
                .cmd(PerFamily::of(
                    "apt-get install -y ca-certificates curl\ninstall -m 0755 -d /etc/apt/keyrings\n. /etc/os-release\nD=$ID\ncase \"$ID\" in ubuntu|debian) ;; *) case \" ${ID_LIKE:-} \" in *\" ubuntu \"*) D=ubuntu ;; *) D=debian ;; esac ;; esac\nC=${UBUNTU_CODENAME:-${DEBIAN_CODENAME:-$VERSION_CODENAME}}\ncurl -fsSL \"https://download.docker.com/linux/$D/gpg\" -o /etc/apt/keyrings/docker.asc\nchmod a+r /etc/apt/keyrings/docker.asc\necho \"deb [arch=$(dpkg --print-architecture) signed-by=/etc/apt/keyrings/docker.asc] https://download.docker.com/linux/$D $C stable\" > /etc/apt/sources.list.d/docker.list\napt-get update\napt-get install -y docker-ce docker-ce-cli containerd.io docker-buildx-plugin docker-compose-plugin\nsystemctl enable --now docker",
                    "dnf -y install dnf-plugins-core\n. /etc/os-release\nR=centos\n[ \"$ID\" != rhel ] || R=rhel\ndnf config-manager --add-repo \"https://download.docker.com/linux/$R/docker-ce.repo\" || dnf config-manager addrepo --from-repofile=\"https://download.docker.com/linux/$R/docker-ce.repo\"\ndnf -y install --allowerasing docker-ce docker-ce-cli containerd.io docker-buildx-plugin docker-compose-plugin\nsystemctl enable --now docker",
                    "pacman -S --needed --noconfirm docker docker-compose docker-buildx\nsystemctl enable --now docker",
                ))
                .check_all("docker compose version >/dev/null 2>&1 && systemctl is-active --quiet docker")
                .note("Docker's published ports bypass ufw/firewalld rules (Docker writes its own iptables rules)."),
            step("docker-group", 41, "{{user}} in the docker group").when("user")
                .all("id -u {{user}} >/dev/null 2>&1 || useradd -m -s /bin/bash {{user}}\nusermod -aG docker {{user}}")
                .check_all("id -nG {{user}} 2>/dev/null | grep -qw docker")
                .rollback_all("gpasswd -d {{user}} docker")
                .ansible("- name: \"{{user}} in the docker group\"\n  ansible.builtin.user: { name: \"{{user}}\", groups: docker, append: true }\n"),
            step("portainer", 42, "Portainer on port 9443").when("portainer")
                .all("docker volume create portainer_data\ndocker run -d -p 9443:9443 --name portainer --restart=always -v /var/run/docker.sock:/var/run/docker.sock -v portainer_data:/data portainer/portainer-ce:lts")
                .check_all("docker ps -a --format '{{.Names}}' | grep -qx portainer")
                .rollback_all("docker rm -f portainer")
                .ports("9443/tcp")
                .note("Open https://SERVER:9443 soon after: Portainer asks for its admin password within minutes of its first start."),
            step("traefik", 43, "Traefik with Let's Encrypt").when("traefik")
                .all("docker network inspect proxy >/dev/null 2>&1 || docker network create proxy\ninstall -d /opt/traefik/letsencrypt\ncat > /opt/traefik/docker-compose.yml <<'EOF'\nservices:\n  traefik:\n    image: traefik:v3\n    restart: always\n    command:\n      - --providers.docker=true\n      - --providers.docker.exposedbydefault=false\n      - --providers.docker.network=proxy\n      - --entrypoints.web.address=:80\n      - --entrypoints.web.http.redirections.entrypoint.to=websecure\n      - --entrypoints.websecure.address=:443\n      - --certificatesresolvers.le.acme.email={{traefik_email}}\n      - --certificatesresolvers.le.acme.storage=/letsencrypt/acme.json\n      - --certificatesresolvers.le.acme.tlschallenge=true\n    ports:\n      - \"80:80\"\n      - \"443:443\"\n    volumes:\n      - /var/run/docker.sock:/var/run/docker.sock:ro\n      - /opt/traefik/letsencrypt:/letsencrypt\n    networks:\n      - proxy\nnetworks:\n  proxy:\n    external: true\nEOF\ndocker compose -f /opt/traefik/docker-compose.yml up -d")
                .check_all("docker ps --format '{{.Names}}' | grep -q traefik")
                .rollback_all("docker compose -f /opt/traefik/docker-compose.yml down")
                .ports("80/tcp 443/tcp")
                .note("Give a container the labels traefik.enable=true and traefik.http.routers.NAME.rule=Host(`example.com`), traefik.http.routers.NAME.tls.certresolver=le, on the network proxy."),
            step("compose", 46, "Deploy the compose file to {{compose_dir}}").when("compose_file")
                .all("install -d {{compose_dir}}\necho '{{compose_file_b64}}' | base64 -d > {{compose_dir}}/docker-compose.yml\ncd {{compose_dir}}\ndocker compose up -d")
                .rollback_all("cd {{compose_dir}} && docker compose down"),
        ]),
        ..Default::default()
    }
}

// ---------- Dev / agent box ----------

pub fn dev() -> Template {
    let npm = |pkg: &str, bin: &str, id: &str, order: i32, name: &str, w: &str| step(id, order, name).when(w).all(&format!("npm install -g {pkg}")).check_all(&format!("command -v {bin} >/dev/null")).rollback_all(&format!("npm uninstall -g {pkg}")).ansible(&format!("- name: {name}\n  community.general.npm: {{ name: \"{pkg}\", global: true }}\n"));
    Template {
        id: "dev".into(),
        name: "Dev / agent box".into(),
        description: "git and build tools, Node.js LTS, the agent CLIs (Claude Code, Codex CLI, Gemini CLI, OpenCode) through npm, tmux and Oh My Posh, so the server can be a remote agent machine.".into(),
        builtin: true,
        vars: vec![
            checked(help(var("user", "User who works on the box", VarKind::Text, "deploy"), "tmux and Oh My Posh are set up for this user (created when missing)."), "user"),
            choice("node_source", "Node.js from", &["nodesource", "distro"], "nodesource"),
            var("agent_claude", "Claude Code", VarKind::Bool, "true"),
            var("agent_codex", "Codex CLI", VarKind::Bool, "true"),
            var("agent_gemini", "Gemini CLI", VarKind::Bool, "true"),
            var("agent_opencode", "OpenCode", VarKind::Bool, "true"),
            var("tmux", "tmux", VarKind::Bool, "true"),
            help(var("ohmyposh", "Oh My Posh prompt", VarKind::Bool, "true"), "Needs a Nerd Font in the terminal that shows the server (Neximus ships one)."),
        ],
        steps: steps(vec![
            step("devtools", 45, "git and build tools")
                .cmd(PerFamily::of("apt-get install -y git build-essential curl wget unzip ca-certificates", "dnf -y install git gcc gcc-c++ make curl wget unzip tar", "pacman -S --needed --noconfirm git base-devel curl wget unzip"))
                .check_all("command -v git >/dev/null && command -v make >/dev/null && command -v unzip >/dev/null")
                .ansible("- name: git and build tools\n  ansible.builtin.package:\n    name: \"{{ ['git', 'curl', 'wget', 'unzip'] + (['build-essential'] if ansible_os_family == 'Debian' else ['gcc', 'gcc-c++', 'make', 'tar'] if ansible_os_family == 'RedHat' else ['base-devel']) }}\"\n    state: present\n"),
            step("node", 54, "Node.js LTS")
                .cmd(PerFamily::of(
                    "if [ \"{{node_source}}\" = nodesource ]; then curl -fsSL https://deb.nodesource.com/setup_lts.x | bash -; apt-get install -y nodejs; else apt-get install -y nodejs npm; fi",
                    "if [ \"{{node_source}}\" = nodesource ]; then curl -fsSL https://rpm.nodesource.com/setup_lts.x | bash -; dnf -y install nodejs; else dnf -y install nodejs npm; fi",
                    "P=$(pacman -Ssq '^nodejs-lts-' | sort | tail -n 1)\npacman -S --needed --noconfirm \"${P:-nodejs}\" npm",
                ))
                .check_all("command -v node >/dev/null && command -v npm >/dev/null")
                .note("Arch: the newest nodejs-lts-* package."),
            npm("@anthropic-ai/claude-code", "claude", "agent-claude", 57, "Claude Code", "agent_claude"),
            npm("@openai/codex", "codex", "agent-codex", 57, "Codex CLI", "agent_codex"),
            npm("@google/gemini-cli", "gemini", "agent-gemini", 57, "Gemini CLI", "agent_gemini"),
            npm("opencode-ai", "opencode", "agent-opencode", 57, "OpenCode", "agent_opencode"),
            step("tmux", 58, "tmux").when("tmux")
                .cmd(PerFamily::of("apt-get install -y tmux", "dnf -y install tmux", "pacman -S --needed --noconfirm tmux"))
                .check_all("command -v tmux >/dev/null")
                .ansible("- name: tmux\n  ansible.builtin.package: { name: tmux, state: present }\n"),
            step("ohmyposh", 59, "Oh My Posh for {{user}}").when("ohmyposh && user")
                .all("command -v unzip >/dev/null || { command -v apt-get >/dev/null && apt-get install -y unzip; } || { command -v dnf >/dev/null && dnf -y install unzip; } || pacman -S --needed --noconfirm unzip\ncommand -v oh-my-posh >/dev/null || curl -fsSL https://ohmyposh.dev/install.sh | bash -s -- -d /usr/local/bin\nid -u {{user}} >/dev/null 2>&1 || useradd -m -s /bin/bash {{user}}\nH=$(getent passwd {{user}} | cut -d: -f6)\ntouch \"$H/.bashrc\"\ngrep -q 'oh-my-posh init' \"$H/.bashrc\" || echo 'eval \"$(oh-my-posh init bash)\"' >> \"$H/.bashrc\"\nchown {{user}}: \"$H/.bashrc\"")
                .check_all("command -v oh-my-posh >/dev/null && grep -q 'oh-my-posh init' \"$(getent passwd {{user}} | cut -d: -f6)/.bashrc\" 2>/dev/null")
                .note("Install a Nerd Font on the computer whose terminal shows the server (e.g. oh-my-posh font install meslo); the Neximus terminal already has one."),
        ]),
        ..Default::default()
    }
}

/// The built-in templates, in the order they are offered.
pub fn all() -> Vec<Template> {
    vec![hardening(), web(), docker(), dev()]
}
