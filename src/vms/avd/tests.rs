//! Tests of the AVD backend: parsers on recorded fixtures (fixtures/), file operations on made-up AVD folders, and an
//! integration test against a fake SDK (shell-script sdkmanager/avdmanager/emulator/adb in a temp folder). Nothing
//! here reads the host's ~/Android/Sdk or ~/.android: every SdkInfo comes from `detect_with(Env::fake(…))`.
//! The live test with a real emulator is scripts/test/avd-live.sh (`neximus --avd …` in a container).
use crate::os::posix::libc;
#[allow(unused_imports)]
use crate::os::NxPath;
use super::adb::{self, LogcatFilter};
use super::avds::{self, AvdHw, AvdSpec};
use super::emu::{self, Kind, StartOpts};
use super::images::{self, Progress};
use super::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex as StdMutex;
use std::time::Duration;

const DEVICES: &str = include_str!("fixtures/avdmanager_list_device.txt");
const SDK_LIST: &str = include_str!("fixtures/sdkmanager_list.txt");
const CONFIG: &str = include_str!("fixtures/config.ini");
const AVD_INI: &str = include_str!("fixtures/avd.ini");
const ADB_DEVICES: &str = include_str!("fixtures/adb_devices_l.txt");
const LOGCAT: &str = include_str!("fixtures/logcat.txt");
const SNAPSHOTS: &str = include_str!("fixtures/snapshot_list.txt");

/// A fresh, empty temp folder for one test.
fn temp(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let p = std::env::temp_dir().join(format!("nx-avd-test-{}-{}-{tag}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    let _ = crate::os::fs::remove_dir_all(&p);
    crate::os::fs::create_dir_all(&p).unwrap();
    p
}

fn write_exec(p: &Path, text: &str) {
    use crate::os::posix::fs::PermissionsExt;
    crate::os::fs::create_dir_all(p.parent().unwrap()).unwrap();
    crate::os::fs::write(p, text).unwrap();
    crate::os::fs::set_permissions(p, crate::os::fs::Permissions::from_mode(0o755)).unwrap();
}

/// An Env of test folders only: HOME, the SDK, the AVD home and XDG folders under `t`.
fn env_in(t: &Path) -> Env {
    let s = |p: PathBuf| p.to_string_lossy().into_owned();
    let mut e = Env::fake(&[]);
    for (k, v) in [
        ("HOME", s(t.join("home"))),
        ("ANDROID_HOME", s(t.join("sdk"))),
        ("ANDROID_AVD_HOME", s(t.join("home/.android/avd"))),
        ("XDG_CACHE_HOME", s(t.join("cache"))),
        ("XDG_STATE_HOME", s(t.join("state"))),
        ("ANDROID_ADB_SERVER_PORT", "5137".into()),
        ("PATH", s(t.join("nobin"))),
    ] {
        e.vars.insert(k.into(), v);
    }
    e
}

#[test]
fn validators() {
    assert!(valid_avd_name("Pixel_7_API-36.1"));
    assert!(!valid_avd_name("bad name") && !valid_avd_name("") && !valid_avd_name("..") && !valid_avd_name("a/b") && !valid_avd_name(&"x".repeat(65)));
    assert!(valid_serial("emulator-5554") && valid_serial("192.168.1.20:5555") && valid_serial("R58M123ABC"));
    assert!(!valid_serial("a b") && !valid_serial("x;rm"));
    assert!(valid_pkg("system-images;android-36;google_apis;x86_64"));
    assert!(valid_pkg("system-images;android-37.2-beta1;google_apis_playstore;arm64-v8a"));
    assert!(valid_pkg("system-images;android-canary-20260909;google_apis;x86_64"));
    assert!(!valid_pkg("system-images;android-36;Google;x86_64"));
    assert!(!valid_pkg("platforms;android-36"));
    assert!(!valid_pkg("system-images;android-36;google_apis;x86_64;extra"));
    assert!(!valid_pkg("system-images;android-36;google apis;x86_64"));
}

#[test]
fn sizes() {
    assert_eq!(parse_size_mb("2048", b'M'), Some(2048));
    assert_eq!(parse_size_mb("2048M", b'M'), Some(2048));
    assert_eq!(parse_size_mb("2G", b'M'), Some(2048));
    assert_eq!(parse_size_mb("1.5G", b'M'), Some(1536));
    assert_eq!(parse_size_mb("512 MB", b'M'), Some(512));
    assert_eq!(parse_size_mb("66MB", b'M'), Some(66));
    assert_eq!(parse_size_mb("6442450944", b'B'), Some(6144));
    assert_eq!(parse_size_mb("10G", b'B'), Some(10240));
    assert_eq!(parse_size_mb("2GiB", b'M'), Some(2048));
    assert_eq!(parse_size_mb("lots", b'M'), None);
    assert_eq!(parse_size_mb("12X", b'M'), None);
}

#[test]
fn ini_edit_keeps_other_lines() {
    let text = "a=1\n# note\nhw.ramSize=2G\nb=2\nhw.ramSize=1G\n";
    let out = set_ini_keys(text, &[("hw.ramSize", "4096M".into()), ("new.key", "yes".into())]);
    assert_eq!(out, "a=1\n# note\nhw.ramSize=4096M\nb=2\nnew.key=yes\n");
    let kv = parse_ini(CONFIG);
    assert_eq!(ini_get(&kv, "hw.device.name"), Some("pixel_7"));
    assert!(ini_get(&kv, "garbage line without equals").is_none());
}

#[test]
fn device_profiles() {
    let d = avds::parse_devices(DEVICES);
    assert_eq!(d.len(), 66);
    let get = |id: &str| d.iter().find(|x| x.id == id).unwrap_or_else(|| panic!("{id}"));
    assert_eq!(get("pixel_7").name, "Pixel 7");
    assert_eq!(get("pixel_7").oem, "Google");
    assert_eq!(get("pixel_7").category, "phone");
    assert_eq!(get("pixel_7").screen, "6.3\"");
    assert_eq!(get("7.6in Foldable").category, "foldable");
    assert_eq!(get("7.6in Foldable").screen, "7.6\"");
    assert_eq!(get("7.4in Rollable").category, "foldable");
    assert_eq!(get("Nexus 10").category, "tablet");
    assert_eq!(get("pixel_tablet").category, "tablet");
    assert_eq!(get("medium_tablet").category, "tablet");
    assert_eq!(get("10.1in WXGA (Tablet)").category, "tablet");
    assert_eq!(get("13.5in Freeform").category, "tablet");
    assert_eq!(get("tv_4k").category, "tv");
    assert_eq!(get("wearos_small_round").category, "wear");
    assert_eq!(get("automotive_1024p_landscape").category, "automotive");
    assert_eq!(get("desktop_large").category, "desktop");
    assert_eq!(get("resizable").category, "phone");
    assert_eq!(get("Galaxy Nexus").category, "phone");
    assert_eq!(get("3.7 FWVGA slider").screen, "3.7\"");
    assert_eq!(get("Nexus 7 2013").name, "Nexus 7");
    // every category is a known one
    assert!(d.iter().all(|x| avds::CATEGORIES.iter().any(|(c, _)| *c == x.category)));
    // junk and a block without a name
    let odd = avds::parse_devices("garbage\nid: 0 or \"x1\"\n---------\nid: 1 or \"x2\"\n    Name: X Two\n");
    assert_eq!(odd.len(), 2);
    assert_eq!(odd[0].name, "x1");
    assert_eq!(odd[1].name, "X Two");
}

#[test]
fn sdkmanager_list() {
    let v = images::parse_list(SDK_LIST, "x86_64");
    assert!(v.iter().all(|i| i.pkg.starts_with("system-images;")));
    let mut pkgs: Vec<&str> = v.iter().map(|i| i.pkg.as_str()).collect();
    let n = pkgs.len();
    pkgs.sort();
    pkgs.dedup();
    assert_eq!(n, pkgs.len(), "no duplicates");
    let get = |p: &str| v.iter().find(|i| i.pkg == p).unwrap_or_else(|| panic!("{p}"));
    let inst = get("system-images;android-36;default;x86_64");
    assert!(inst.installed);
    assert_eq!(inst.tag_label, "AOSP (default)");
    assert_eq!(inst.tag_group, "AOSP");
    assert!(!inst.recommended);
    let play = get("system-images;android-36;google_apis_playstore;x86_64");
    assert!(play.recommended && !play.installed);
    assert_eq!(play.android_name, "Android 16");
    assert_eq!(play.tag_group, "Google Play");
    assert!(play.description.contains("Google Play"));
    assert!(!get("system-images;android-36;google_apis_playstore;arm64-v8a").recommended);
    let qpr = get("system-images;android-36.1;google_apis;x86_64");
    assert_eq!((qpr.api.as_str(), qpr.api_level, qpr.android_name.as_str()), ("36.1", 36, "Android 16"));
    assert_eq!(get("system-images;android-37.2-beta1;google_apis_ps16k;x86_64").android_name, "Android 17 (beta)");
    assert_eq!(get("system-images;android-33-ext4;google_apis_playstore;x86_64").api_level, 33);
    assert!(get("system-images;android-CANARY;google_apis_ps16k;x86_64").android_name.contains("Canary"));
    assert_eq!(get("system-images;android-36;android-wear-signed;x86_64").tag_group, "Wear");
    assert_eq!(get("system-images;android-36;android-tv;x86_64").tag_group, "TV");
    assert_eq!(get("system-images;android-36;aosp_atd;x86_64").tag_group, "ATD");
    let old = get("system-images;android-19;google_apis;x86");
    assert!(old.obsolete);
    assert_eq!(old.android_name, "Android 4.4");
    // newest first; on an arm64 host the arm images are the recommended ones
    assert!(v[0].api_level >= v[v.len() - 1].api_level);
    assert!(images::parse_list(SDK_LIST, "arm64-v8a").iter().find(|i| i.pkg == "system-images;android-36;google_apis;arm64-v8a").unwrap().recommended);
    assert!(images::parse_list("nonsense\n | | \n", "x86_64").is_empty());
}

#[test]
fn android_names() {
    for (api, name) in [("21", "Android 5.0"), ("28", "Android 9"), ("32", "Android 12L"), ("34", "Android 14"), ("35", "Android 15"), ("36", "Android 16"), ("37.0", "Android 17"), ("40", "Android 20"), ("", "")] {
        assert_eq!(images::android_name(api), name, "{api}");
    }
    assert_eq!(images::android_name("canary-20260909"), "Android Canary (preview)");
    assert_eq!(images::pkg_from_sysdir("system-images/android-36/google_apis/x86_64/").as_deref(), Some("system-images;android-36;google_apis;x86_64"));
    assert_eq!(images::pkg_from_sysdir("weird/path"), None);
}

#[test]
fn progress_lines() {
    let p = images::parse_progress("[=========                              ] 25% Downloading x86_64-36_r07.zip...").unwrap();
    assert_eq!(p.percent, Some(25));
    assert_eq!(p.text, "Downloading x86_64-36_r07.zip");
    let p = images::parse_progress("[=======================================] 100% Unzipping... x86_64/system.img").unwrap();
    assert_eq!((p.percent, p.text.as_str()), (Some(100), "Unzipping... x86_64/system.img"));
    let p = images::parse_progress("[=====    ] 100% Computing updates...").unwrap();
    assert_eq!(p.text, "Computing updates");
    assert!(images::parse_progress("License android-sdk-license:").is_none());
    assert!(images::parse_progress("[x] 5% nope").is_none());
    // \r-separated redraws come apart
    let mut lines = Vec::new();
    images::split_lines("a\r[==  ] 10% x\r[==== ] 20% x\nb\n".as_bytes(), |l| {
        lines.push(l);
        true
    });
    assert_eq!(lines, vec!["a", "[==  ] 10% x", "[==== ] 20% x", "b"]);
}

#[test]
fn avd_from_config() {
    let ini = parse_ini(AVD_INI);
    let cfg = parse_ini(CONFIG);
    let t = temp("cfg");
    let a = avds::from_config("kargo36", &ini, &cfg, &t);
    assert_eq!(a.api, "36");
    assert_eq!(a.android_name, "Android 16");
    assert_eq!(a.tag, "google_apis");
    assert_eq!(a.tag_label, "Google APIs");
    assert_eq!(a.abi, "x86_64");
    assert_eq!(a.image_pkg, "system-images;android-36;google_apis;x86_64");
    assert_eq!(a.device_id, "pixel_7");
    assert_eq!(a.ram_mb, 2048);
    assert_eq!(a.storage_mb, 10240);
    assert_eq!(a.sdcard_mb, 512);
    assert_eq!(a.gpu, "off"); // hw.gpu.enabled=no
    assert!(!a.keyboard && a.frame);
    assert_eq!(a.display_name, "kargo36");
    assert!(a.broken.as_deref().unwrap().contains("not installed"));
    crate::os::fs::create_dir_all(t.join("system-images/android-36/google_apis/x86_64")).unwrap();
    assert_eq!(avds::from_config("kargo36", &ini, &cfg, &t).broken, None);
    // an empty config: no panic, a reason
    let e = avds::from_config("x", &[], &[], &t);
    assert!(e.broken.is_some() && e.ram_mb == 0);
    let _ = crate::os::fs::remove_dir_all(&t);
}

#[test]
fn adb_devices_list() {
    let v = emu::parse_devices_l(ADB_DEVICES);
    assert_eq!(v.len(), 5);
    assert_eq!(v[0].0, "emulator-5554");
    assert_eq!(v[0].1, "device");
    assert_eq!(v[0].2.get("model").map(String::as_str), Some("sdk_gphone64_x86_64"));
    assert_eq!(v[1].1, "offline");
    assert_eq!(v[2].1, "unauthorized");
    assert!(v[3].1.starts_with("no permissions"));
    assert_eq!(v[3].2.get("usb").map(String::as_str), Some("1-1"));
    assert_eq!(v[4].0, "192.168.1.20:5555");
    assert_eq!(v[4].2.get("model").map(String::as_str), Some("Pixel_7"));
}

#[test]
fn logcat_lines() {
    let lines: Vec<adb::LogLine> = LOGCAT.lines().map(adb::parse_threadtime).collect();
    assert_eq!(lines[0].level, "");
    assert_eq!(lines[0].msg, "--------- beginning of main");
    let l = &lines[1];
    assert_eq!((l.time.as_str(), l.pid, l.tid, l.level.as_str(), l.tag.as_str()), ("11-28 13:16:01.123", 1234, 5678, "I", "ActivityManager"));
    assert!(l.msg.starts_with("Start proc 4321"));
    assert_eq!(lines[2].tag, "Zygote");
    assert_eq!(lines[3].tag, "Some Tag With Spaces");
    assert_eq!(lines[3].msg, "careful: colons inside: the message");
    assert_eq!(lines[3].pid, 987);
    assert_eq!(lines[5].tag, "chatty");
    assert_eq!(lines[5].msg, "");
    assert_eq!(lines[6].level, "F");
    let f = LogcatFilter { level: "W".into(), ..Default::default() };
    let shown: Vec<&str> = lines.iter().filter(|l| f.matches(l)).map(|l| l.level.as_str()).collect();
    assert_eq!(shown, vec!["", "W", "E", "F", ""]);
    let f = LogcatFilter { tag: "zyg".into(), ..Default::default() };
    assert_eq!(lines.iter().filter(|l| f.matches(l)).count(), 1);
    let f = LogcatFilter { text: "FATAL".into(), ..Default::default() };
    assert_eq!(lines.iter().filter(|l| f.matches(l)).count(), 2);
    assert_eq!(adb::parse_threadtime("random text").msg, "random text");
}

#[test]
fn snapshot_table() {
    let s = adb::parse_snapshot_list(SNAPSHOTS);
    assert_eq!(s.len(), 2);
    assert_eq!(s[0].name, "default_boot");
    assert_eq!(s[0].size, "264M");
    assert_eq!(s[1].date, "2026-11-28 11:30:05");
    assert!(adb::parse_snapshot_list("There is no snapshot available.\nOK\n").is_empty());
}

#[test]
fn input_text_quoting() {
    assert_eq!(adb::input_text_arg("hello world").unwrap(), "hello%sworld");
    assert_eq!(adb::input_text_arg("it's").unwrap(), r"'it'\''s'");
    assert_eq!(adb::input_text_arg("a;b&&c").unwrap(), "'a;b&&c'");
    assert_eq!(adb::input_text_arg("$(reboot)").unwrap(), "'$(reboot)'");
    assert!(adb::input_text_arg("héllo").is_err());
    assert!(adb::input_text_arg("").is_err());
}

#[test]
fn emulator_cmdlines() {
    let c = |a: &[&str]| a.join("\0").into_bytes();
    assert_eq!(emu::avd_of_cmdline(&c(&["/sdk/emulator/emulator", "-avd", "Pixel_7", "-port", "5554"])).as_deref(), Some("Pixel_7"));
    assert_eq!(emu::avd_of_cmdline(&c(&["/sdk/emulator/qemu/linux-x86_64/qemu-system-x86_64-headless", "-netdelay", "none", "-avd", "p7"])).as_deref(), Some("p7"));
    assert_eq!(emu::avd_of_cmdline(&c(&["emulator", "@p7"])).as_deref(), Some("p7"));
    assert_eq!(emu::avd_of_cmdline(&c(&["/bin/sh", "/tmp/sdk/emulator/emulator", "-avd", "fake1"])).as_deref(), Some("fake1"));
    assert_eq!(emu::avd_of_cmdline(&c(&["grep", "-avd", "p7"])), None);
    assert_eq!(emu::avd_of_cmdline(&c(&["neximus", "--avd", "start", "p7"])), None);
    assert_eq!(emu::avd_of_cmdline(&c(&["emulator", "-avd", "bad name"])), None);
}

#[test]
fn detection() {
    let t = temp("detect");
    let mut env = env_in(&t);
    // nothing there
    let s = detect_with(&env);
    assert!(!s.root_exists);
    assert_eq!(s.missing, vec!["sdk", "cmdline-tools", "emulator", "platform-tools", "java", "kvm"]);
    assert!(s.ok_for.list && !s.ok_for.create && !s.ok_for.run && !s.ok_for.images);
    assert_eq!(s.avd_home, t.join("home/.android/avd"));
    assert_eq!(s.state_dir, t.join("state/neximus/avd"));
    assert_eq!(s.cache_dir, t.join("cache/neximus/avd"));
    // a versioned cmdline-tools folder (the newest wins), a legacy avdmanager, emulator, adb, JDK, KVM
    let sdk = t.join("sdk");
    write_exec(&sdk.join("cmdline-tools/9.0/bin/sdkmanager"), "#!/bin/sh\n");
    write_exec(&sdk.join("cmdline-tools/11.0/bin/sdkmanager"), "#!/bin/sh\n");
    write_exec(&sdk.join("tools/bin/avdmanager"), "#!/bin/sh\n");
    write_exec(&sdk.join("emulator/emulator"), "#!/bin/sh\n");
    write_exec(&sdk.join("platform-tools/adb"), "#!/bin/sh\n");
    write_exec(&t.join("jdk/bin/java"), "#!/bin/sh\n");
    crate::os::fs::write(t.join("kvm"), "").unwrap();
    env.vars.insert("JAVA_HOME".into(), t.join("jdk").to_string_lossy().into());
    env.kvm_dev = t.join("kvm");
    let s = detect_with(&env);
    assert_eq!(s.sdkmanager.as_deref(), Some(sdk.join("cmdline-tools/11.0/bin/sdkmanager").as_path()));
    assert_eq!(s.avdmanager.as_deref(), Some(sdk.join("tools/bin/avdmanager").as_path()));
    assert_eq!(s.java_home.as_deref(), Some(t.join("jdk").as_path()));
    assert!(s.kvm.present && s.kvm.access && s.kvm.hint.is_empty());
    assert!(s.missing.is_empty(), "{:?}", s.missing);
    assert!(s.ok_for.create && s.ok_for.run && s.ok_for.images);
    // latest beats versioned folders
    write_exec(&sdk.join("cmdline-tools/latest/bin/sdkmanager"), "#!/bin/sh\n");
    assert_eq!(detect_with(&env).sdkmanager.as_deref(), Some(sdk.join("cmdline-tools/latest/bin/sdkmanager").as_path()));
    // ANDROID_SDK_ROOT when ANDROID_HOME is not set; ANDROID_USER_HOME/avd when ANDROID_AVD_HOME is not set
    env.vars.remove("ANDROID_HOME");
    env.vars.remove("ANDROID_AVD_HOME");
    env.vars.insert("ANDROID_SDK_ROOT".into(), sdk.to_string_lossy().into());
    env.vars.insert("ANDROID_USER_HOME".into(), t.join("uh").to_string_lossy().into());
    env.vars.insert("DISPLAY".into(), ":0".into());
    env.arch = "aarch64".into();
    let s = detect_with(&env);
    assert_eq!(s.root, sdk);
    assert_eq!(s.avd_home, t.join("uh/avd"));
    assert_eq!(s.host_abi, "arm64-v8a");
    assert!(s.display);
    let te = sdk::tool_env(&s);
    let get = |k: &str| te.iter().find(|(kk, _)| kk == k).map(|(_, v)| v.clone());
    assert_eq!(get("ANDROID_ADB_SERVER_PORT").as_deref(), Some("5137"));
    assert_eq!(get("ANDROID_AVD_HOME"), Some(t.join("uh/avd").to_string_lossy().into_owned()));
    assert_eq!(get("ANDROID_USER_HOME"), Some(t.join("uh").to_string_lossy().into_owned()));
    assert_eq!(get("JAVA_HOME"), Some(t.join("jdk").to_string_lossy().into_owned()));
    assert_eq!(get("ANDROID_HOME"), get("ANDROID_SDK_ROOT"));
    // no access to /dev/kvm: a hint about the group
    use crate::os::posix::fs::PermissionsExt;
    crate::os::fs::set_permissions(t.join("kvm"), crate::os::fs::Permissions::from_mode(0o000)).unwrap();
    let s = detect_with(&env);
    if unsafe { libc::geteuid() } != 0 {
        assert!(s.kvm.present && !s.kvm.access && s.kvm.hint.contains("kvm group"));
        assert!(!s.ok_for.run && s.missing.contains(&"kvm"));
    }
    let _ = crate::os::fs::remove_dir_all(&t);
}

#[test]
fn start_arguments() {
    let t = temp("args");
    let s = detect_with(&env_in(&t));
    let o = StartOpts { headless: true, cold: true, wipe: true, no_boot_anim: true, gpu: "auto".into(), port: None };
    let a = emu::start_args(&s, "p7", &o, 5560).unwrap();
    assert_eq!(a.join(" "), "-avd p7 -port 5560 -gpu swiftshader_indirect -no-snapshot-load -wipe-data -no-window -no-audio -no-boot-anim");
    let a = emu::start_args(&s, "p7", &StartOpts::default(), 5554).unwrap();
    assert_eq!(a.join(" "), "-avd p7 -port 5554");
    assert!(emu::start_args(&s, "p7", &StartOpts { gpu: "evil;rm".into(), ..Default::default() }, 5554).is_err());
    assert!(emu::start_args(&s, "bad name", &StartOpts::default(), 5554).is_err());
    let _ = crate::os::fs::remove_dir_all(&t);
}

/// A made-up AVD as avdmanager would leave it (with user data and a snapshot).
fn make_avd(s: &SdkInfo, name: &str) {
    let dir = s.avd_home.join(format!("{name}.avd"));
    crate::os::fs::create_dir_all(dir.join("snapshots/default_boot")).unwrap();
    crate::os::fs::write(s.avd_home.join(format!("{name}.ini")), format!("avd.ini.encoding=UTF-8\npath={}\npath.rel=avd/{name}.avd\ntarget=android-36\n", dir.display())).unwrap();
    crate::os::fs::write(dir.join("config.ini"), format!("AvdId={name}\navd.ini.displayname={}\n{CONFIG}", name.replace('_', " "))).unwrap();
    // userdata with a 4 MB hole in the middle
    let mut data = vec![7u8; 1 << 20];
    data.extend(vec![0u8; 4 << 20]);
    data.extend(vec![9u8; 1 << 20]);
    crate::os::fs::write(dir.join("userdata-qemu.img"), &data).unwrap();
    crate::os::fs::write(dir.join("cache.img.qcow2"), "c").unwrap();
    crate::os::fs::write(dir.join("hardware-qemu.ini"), "x").unwrap();
    crate::os::fs::write(dir.join("multiinstance.lock"), "").unwrap();
    crate::os::fs::write(dir.join("snapshots/default_boot/snapshot.pb"), "s").unwrap();
}

#[test]
fn avd_files() {
    let t = temp("files");
    let s = detect_with(&env_in(&t));
    crate::os::fs::create_dir_all(&s.avd_home).unwrap();
    crate::os::fs::create_dir_all(s.root.join("system-images/android-36/google_apis/x86_64")).unwrap();
    make_avd(&s, "nxt_files_a");
    // a stray .ini without a folder: listed as broken, no panic
    crate::os::fs::write(s.avd_home.join("nxt_ghost.ini"), "path=/nonexistent/nxt_ghost.avd\n").unwrap();
    let l = avds::list(&s);
    assert_eq!(l.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), vec!["nxt_files_a", "nxt_ghost"]);
    let a = &l[0];
    assert_eq!(a.broken, None);
    assert_eq!(a.display_name, "nxt files a");
    assert_eq!(a.snapshots, vec!["default_boot"]);
    assert!(a.size_on_disk_mb >= 2);
    assert!(l[1].broken.as_deref().unwrap().contains("folder is missing"));
    assert!(avds::get(&s, "nope").is_err());

    // edit (same SD card size: no mksdcard needed)
    let hw = AvdHw { ram_mb: 3072, storage_mb: 8192, sdcard_mb: 512, gpu: "host".into(), keyboard: true, frame: false };
    let e = avds::edit(&s, "nxt_files_a", &hw).unwrap();
    assert_eq!((e.ram_mb, e.storage_mb, e.sdcard_mb, e.gpu.as_str(), e.keyboard, e.frame), (3072, 8192, 512, "host", true, false));
    let cfg = crate::os::fs::read_to_string(s.avd_home.join("nxt_files_a.avd/config.ini")).unwrap();
    assert!(cfg.contains("hw.ramSize=3072M\n") && cfg.contains("hw.gpu.enabled=yes\n") && cfg.contains("garbage line without equals"));
    assert!(avds::edit(&s, "nxt_files_a", &AvdHw { ram_mb: 10, ..hw.clone() }).is_err());
    assert!(avds::edit(&s, "nxt_files_a", &AvdHw { gpu: "x".into(), ..hw.clone() }).is_err());
    // an SD card change without mksdcard fails before anything changes
    assert!(avds::edit(&s, "nxt_files_a", &AvdHw { sdcard_mb: 1024, ..hw.clone() }).unwrap_err().contains("mksdcard"));

    // duplicate: user data copied sparse, snapshots and run files not
    let d = avds::duplicate(&s, "nxt_files_a", "nxt_files_b").unwrap();
    let bdir = s.avd_home.join("nxt_files_b.avd");
    assert_eq!(d.path, bdir.to_string_lossy());
    assert_eq!(d.display_name, "nxt files b");
    assert!(d.snapshots.is_empty());
    assert!(!bdir.join("hardware-qemu.ini").nx_exists() && !bdir.join("multiinstance.lock").nx_exists());
    let orig = crate::os::fs::read(s.avd_home.join("nxt_files_a.avd/userdata-qemu.img")).unwrap();
    assert_eq!(crate::os::fs::read(bdir.join("userdata-qemu.img")).unwrap(), orig);
    let ini_b = crate::os::fs::read_to_string(s.avd_home.join("nxt_files_b.ini")).unwrap();
    assert!(ini_b.contains(&format!("path={}", bdir.display())) && ini_b.contains("path.rel=avd/nxt_files_b.avd") && ini_b.contains("target=android-36"));
    assert!(crate::os::fs::read_to_string(bdir.join("config.ini")).unwrap().contains("AvdId=nxt_files_b"));
    assert!(avds::duplicate(&s, "nxt_files_a", "nxt_files_b").is_err());

    // rename
    let r = avds::rename(&s, "nxt_files_b", "nxt_files_c").unwrap();
    assert_eq!(r.name, "nxt_files_c");
    assert!(!s.avd_home.join("nxt_files_b.ini").nx_exists() && !bdir.nx_exists());
    assert!(s.avd_home.join("nxt_files_c.avd/userdata-qemu.img").nx_exists());
    assert!(avds::rename(&s, "nxt_files_c", "nxt_files_a").is_err());
    assert!(avds::rename(&s, "nxt_files_c", "bad/name").is_err());

    // wipe: user data, cache and snapshots go, the definition stays
    avds::wipe(&s, "nxt_files_a").unwrap();
    let adir = s.avd_home.join("nxt_files_a.avd");
    assert!(!adir.join("userdata-qemu.img").nx_exists() && !adir.join("cache.img.qcow2").nx_exists() && !adir.join("snapshots").nx_exists());
    assert!(adir.join("config.ini").nx_exists());

    // delete; a folder that is not *.avd is refused
    avds::delete(&s, "nxt_files_c").unwrap();
    assert!(!s.avd_home.join("nxt_files_c.ini").nx_exists() && !s.avd_home.join("nxt_files_c.avd").nx_exists());
    crate::os::fs::create_dir_all(t.join("precious")).unwrap();
    crate::os::fs::write(s.avd_home.join("nxt_odd.ini"), format!("path={}\n", t.join("precious").display())).unwrap();
    assert!(avds::delete(&s, "nxt_odd").unwrap_err().contains("not an AVD folder"));
    assert!(t.join("precious").nx_exists());
    assert!(avds::delete(&s, "nxt_never").is_err());
    assert_eq!(avds::using_image(&s, "system-images;android-36;google_apis;x86_64"), vec!["nxt_files_a".to_string()]);
    let _ = crate::os::fs::remove_dir_all(&t);
}

#[test]
fn sparse_copy_keeps_holes() {
    use crate::os::posix::fs::MetadataExt;
    let t = temp("sparse");
    let src = t.join("a.img");
    let f = crate::os::fs::File::create(&src).unwrap();
    f.set_len(64 << 20).unwrap();
    drop(f);
    avds::copy_sparse(&src, &t.join("b.img")).unwrap();
    let m = crate::os::fs::metadata(t.join("b.img")).unwrap();
    assert_eq!(m.len(), 64 << 20);
    assert!(m.blocks() * 512 < 8 << 20, "the copy stays sparse");
    let _ = crate::os::fs::remove_dir_all(&t);
}

// ---------- the fake SDK ----------

const FAKE_SDKMANAGER: &str = r#"#!/bin/sh
# fake sdkmanager (tests): --list prints the recorded listing, --install asks for the licence and makes the folder
st="{T}/fake-state"; mkdir -p "$st"
echo "$@" >> "$st/sdkmanager.calls"
root=""; op=""; pkg=""; pkgs=""
for a in "$@"; do
  case "$a" in
    --sdk_root=*) root=${a#--sdk_root=} ;;
    --list) op=list ;;
    --install) op=install ;;
    --uninstall) op=uninstall ;;
    --licenses) op=licenses ;;
    --update) op=update ;;
    --include_obsolete|--channel=*|--proxy=*|--proxy_host=*|--proxy_port=*|--no_https) ;;
    *) pkg=$a; pkgs="$pkgs $a" ;;
  esac
done
case $op in
  list) printf 'Loading package information...\r[=====    ] 50%% Computing updates...\r'; cat "{T}/sdkmanager_list.txt" ;;
  install)
    echo "$$" > "$st/sdkmanager.pid"
    case "$pkg" in *android-34*) sleep 30 ;; esac
    echo "License android-sdk-license:"
    echo "---------------------------------------"
    echo "Terms and Conditions"
    echo "---------------------------------------"
    printf 'Accept? (y/N): '
    read ans
    if [ "$ans" != y ]; then echo "Skipping following packages as the license is not accepted:"; exit 1; fi
    printf '[=====              ] 25%% Downloading x.zip...\r[==========         ] 50%% Downloading x.zip...\r[===================] 100%% Unzipping... system.img\r'
    for p in $pkgs; do
      dir="$root/$(echo "$p" | tr ';' '/')"
      mkdir -p "$dir"
      printf 'Pkg.Revision=1\nPkg.Desc=Fake image\n' > "$dir/source.properties"
      printf '<ns2:repository xmlns:ns2="x"><localPackage path="%s"><revision><major>1</major></revision><display-name>Fake %s</display-name></localPackage></ns2:repository>' "$p" "$p" > "$dir/package.xml"
    done
    echo ;;
  uninstall) for p in $pkgs; do rm -rf "$root/$(echo "$p" | tr ';' '/')"; done ;;
  licenses)
    printf 'Review licenses that have not been accepted (y/N)? '
    read ans
    [ "$ans" = y ] || exit 1
    mkdir -p "$root/licenses"; echo abc > "$root/licenses/android-sdk-license"
    echo "All SDK package licenses accepted." ;;
  update) echo "No updates available" ;;
esac
"#;

const FAKE_AVDMANAGER: &str = r#"#!/bin/sh
# fake avdmanager (tests)
case "$1 $2" in
  "list device") cat "{T}/devices.txt" ;;
  "create avd")
    shift 2; n=""; k=""; dev=""; c=""
    while [ $# -gt 0 ]; do
      case "$1" in -n) n=$2; shift ;; -k) k=$2; shift ;; -d) dev=$2; shift ;; -c) c=$2; shift ;; esac
      shift
    done
    printf 'Do you wish to create a custom hardware profile? [no] '
    read ans
    home="${ANDROID_AVD_HOME:?}"
    mkdir -p "$home/$n.avd"
    api=$(echo "$k" | cut -d';' -f2); tag=$(echo "$k" | cut -d';' -f3); abi=$(echo "$k" | cut -d';' -f4)
    printf 'avd.ini.encoding=UTF-8\npath=%s\npath.rel=avd/%s.avd\ntarget=%s\n' "$home/$n.avd" "$n" "$api" > "$home/$n.ini"
    printf 'AvdId=%s\nabi.type=%s\nhw.device.name=%s\nhw.ramSize=1536M\nimage.sysdir.1=system-images/%s/%s/%s/\ntag.id=%s\nnx.answer=%s\nsdcard.size=%s\n' "$n" "$abi" "$dev" "$api" "$tag" "$abi" "$tag" "$ans" "$c" > "$home/$n.avd/config.ini"
    if [ -n "$c" ]; then : > "$home/$n.avd/sdcard.img"; fi ;;
  *) echo "unknown" >&2; exit 1 ;;
esac
"#;

const FAKE_EMULATOR: &str = r#"#!/bin/sh
# fake emulator (tests): writes "pid avd" for the fake adb and runs until it is told to stop
st="{T}/fake-state"; mkdir -p "$st"
port=5554; name=""; prev=""
for a in "$@"; do
  [ "$prev" = "-port" ] && port=$a
  [ "$prev" = "-avd" ] && name=$a
  prev=$a
done
echo "$$ $name" > "$st/emu-$port"
echo "$@" > "$st/args-$port"
echo "fake emulator for $name on $port"
trap 'rm -f "$st/emu-$port"; exit 0' TERM INT
while :; do sleep 0.2; done
"#;

const FAKE_ADB: &str = r#"#!/bin/sh
# fake adb (tests): devices from the fake emulators' files, console and shell commands answered
st="{T}/fake-state"; mkdir -p "$st"
echo "$@" >> "$st/adb.calls"
serial=""
if [ "$1" = "-s" ]; then serial=$2; shift 2; fi
case "$1" in
  devices)
    echo "List of devices attached"
    for f in "$st"/emu-*; do
      [ -f "$f" ] || continue
      pid=$(cut -d' ' -f1 "$f")
      kill -0 "$pid" 2>/dev/null || continue
      echo "emulator-${f##*/emu-}          device product:sdk_gphone64_x86_64 model:sdk_gphone64_x86_64 device:emu64xa transport_id:1"
    done
    echo "R58M123ABC             unauthorized usb:1-2 transport_id:7"
    echo "emulator-5680          offline transport_id:9"
    echo ;;
  emu)
    f="$st/emu-${serial#emulator-}"
    if [ ! -f "$f" ]; then echo "error: could not connect to TCP port"; exit 1; fi
    shift
    case "$*" in
      "avd name") cut -d' ' -f2 "$f"; echo OK ;;
      kill) kill "$(cut -d' ' -f1 "$f")"; echo OK ;;
      "avd snapshot list")
        echo "List of snapshots present on all disks:"
        echo "ID        TAG                 VM SIZE                DATE       VM CLOCK"
        for s in "$st"/snap-*; do [ -e "$s" ] && echo "--        ${s##*/snap-}         264M 2026-11-28 10:00:00   00:00:41.123"; done
        echo OK ;;
      "avd snapshot save "*) : > "$st/snap-$4"; echo OK ;;
      "avd snapshot load "*) if [ -e "$st/snap-$4" ]; then echo OK; else echo "KO: snapshot $4 not found"; fi ;;
      "avd snapshot delete "*) rm -f "$st/snap-$4"; echo OK ;;
    esac ;;
  shell)
    shift
    case "$1" in
      getprop) echo 1 ;;
      input) echo "$*" >> "$st/input.log" ;;
    esac ;;
  exec-out) printf '\211PNG\r\n\032\nfakepng' ;;
  install) echo "Performing Streamed Install"; echo "Success" ;;
  logcat)
    case "$*" in *-c*) exit 0 ;; esac
    cat "{T}/logcat.txt"
    exec sleep 30 ;;
esac
"#;

/// A fake SDK in `t`: the four tools as shell scripts, a fake JDK and KVM device, one installed system image.
fn fake_sdk(t: &Path) -> SdkInfo {
    let sub = |s: &str| s.replace("{T}", &t.to_string_lossy());
    let sdk = t.join("sdk");
    write_exec(&sdk.join("cmdline-tools/latest/bin/sdkmanager"), &sub(FAKE_SDKMANAGER));
    write_exec(&sdk.join("cmdline-tools/latest/bin/avdmanager"), &sub(FAKE_AVDMANAGER));
    write_exec(&sdk.join("emulator/emulator"), &sub(FAKE_EMULATOR));
    write_exec(&sdk.join("emulator/mksdcard"), "#!/bin/sh\nprintf sd > \"$2\"\n");
    write_exec(&sdk.join("platform-tools/adb"), &sub(FAKE_ADB));
    write_exec(&t.join("jdk/bin/java"), "#!/bin/sh\necho fake java\n");
    crate::os::fs::write(t.join("sdkmanager_list.txt"), SDK_LIST).unwrap();
    crate::os::fs::write(t.join("devices.txt"), DEVICES).unwrap();
    crate::os::fs::write(t.join("logcat.txt"), LOGCAT).unwrap();
    let img = sdk.join("system-images/android-36/google_apis/x86_64");
    crate::os::fs::create_dir_all(&img).unwrap();
    crate::os::fs::write(img.join("source.properties"), "Pkg.Desc=System Image x86_64 with Google APIs.\nPkg.Revision=7\nSystemImage.TagDisplay=Google APIs\n").unwrap();
    crate::os::fs::write(img.join("package.xml"), "<x><license id=\"android-sdk-license\" type=\"text\">Terms &amp; Conditions\nfake</license></x>").unwrap();
    crate::os::fs::write(t.join("kvm"), "").unwrap();
    let mut env = env_in(t);
    env.vars.insert("JAVA_HOME".into(), t.join("jdk").to_string_lossy().into());
    env.kvm_dev = t.join("kvm");
    detect_with(&env)
}

fn calls(t: &Path, tool: &str) -> String {
    crate::os::fs::read_to_string(t.join(format!("fake-state/{tool}.calls"))).unwrap_or_default()
}

/// Only one test drives fake emulators at a time (ports, /proc scans).
static FAKE_EMU: StdMutex<()> = StdMutex::new(());

#[test]
fn fake_sdk_images() {
    let t = temp("fimg");
    let s = fake_sdk(&t);
    assert!(s.missing.is_empty(), "{:?}", s.missing);
    let inst = images::installed(&s);
    assert_eq!(inst.len(), 1);
    assert_eq!(inst[0].pkg, "system-images;android-36;google_apis;x86_64");
    assert_eq!(inst[0].revision, "7");
    assert!(inst[0].recommended && inst[0].installed && inst[0].size_mb.is_some());
    assert_eq!(images::licence_text(&s, "android-sdk-license").as_deref(), Some("Terms & Conditions\nfake"));

    // available: sdkmanager once, then the cache
    let av = images::available(&s, false).unwrap();
    assert!(av.len() > 50);
    assert!(av.iter().find(|i| i.pkg == "system-images;android-36;google_apis;x86_64").unwrap().installed);
    assert!(!av.iter().find(|i| i.pkg == "system-images;android-36;default;x86_64").unwrap().installed, "installed comes from the disk, not the listing");
    assert!(s.cache_dir.join("available.json").nx_exists());
    let _ = images::available(&s, false).unwrap();
    assert_eq!(calls(&t, "sdkmanager").matches("--list").count(), 1);
    let _ = images::available(&s, true).unwrap();
    assert_eq!(calls(&t, "sdkmanager").matches("--list").count(), 2);
    assert!(calls(&t, "sdkmanager").contains(&format!("--sdk_root={}", s.root.display())));

    // install with progress (the licence answered), then uninstall
    let seen: StdMutex<Vec<Progress>> = StdMutex::new(Vec::new());
    let pkg = "system-images;android-35;google_apis;x86_64";
    images::install(&s, pkg, &|p| seen.lock().unwrap().push(p), &AtomicBool::new(false)).unwrap();
    let seen = seen.into_inner().unwrap();
    let pcts: Vec<u8> = seen.iter().filter_map(|p| p.percent).collect();
    assert!(pcts.contains(&25) && pcts.contains(&50) && pcts.contains(&100), "{seen:?}");
    assert!(seen.iter().any(|p| p.text.contains("Accepting the License android-sdk-license")));
    assert!(images::installed(&s).iter().any(|i| i.pkg == pkg));
    assert!(crate::os::fs::read_to_string(s.state_dir.join("sdkmanager.log")).unwrap().contains("Terms and Conditions"));
    images::uninstall(&s, pkg, &|_| {}, &AtomicBool::new(false)).unwrap();
    assert!(!images::installed(&s).iter().any(|i| i.pkg == pkg));
    assert!(images::install(&s, "system-images;android-35;google apis;x86_64", &|_| {}, &AtomicBool::new(false)).is_err());

    // cancel: the process group goes
    let cancel = std::sync::Arc::new(AtomicBool::new(false));
    let c2 = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(700));
        c2.store(true, Ordering::Relaxed);
    });
    let started = std::time::Instant::now();
    let r = images::install(&s, "system-images;android-34;google_apis;x86_64", &|_| {}, &cancel);
    assert_eq!(r.unwrap_err(), "Cancelled.");
    assert!(started.elapsed() < Duration::from_secs(10));
    let pid: u32 = crate::os::fs::read_to_string(t.join("fake-state/sdkmanager.pid")).unwrap().trim().parse().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(!pid_alive(pid), "the cancelled sdkmanager is gone");

    // the same through a job
    let id = jobs::install_image(&s, pkg).unwrap();
    assert!(jobs::install_image(&s, pkg).is_err() || jobs::get(&id).unwrap().done, "one job per package");
    let until = std::time::Instant::now() + Duration::from_secs(20);
    while !jobs::get(&id).unwrap().done && std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
    }
    let j = jobs::get(&id).unwrap();
    assert!(j.ok && j.percent == Some(100) && j.error.is_none(), "{j:?}");
    assert_eq!(j.kind, "image-install");
    assert!(jobs::list().iter().any(|x| x.id == id));
    assert!(!jobs::cancel(&id));
    assert!(jobs::close(&id));
    assert!(jobs::get(&id).is_none());
    let _ = crate::os::fs::remove_dir_all(&t);
}

#[test]
fn fake_sdk_avds_and_emulator() {
    let _g = FAKE_EMU.lock().unwrap_or_else(|e| e.into_inner());
    let t = temp("femu");
    let s = fake_sdk(&t);
    let tag = std::process::id();
    let name = format!("nxfake_{tag}");

    // device profiles through avdmanager, cached
    let d = avds::devices(&s).unwrap();
    assert_eq!(d.len(), 66);
    assert_eq!(avds::device_name("pixel_7"), "Pixel 7");

    // create: the "no" answer, then the hardware keys
    let spec = AvdSpec {
        name: name.clone(),
        display_name: "My test phone".into(),
        device_id: "pixel_7".into(),
        image_pkg: "system-images;android-36;google_apis;x86_64".into(),
        hw: AvdHw { ram_mb: 3072, storage_mb: 4096, sdcard_mb: 256, gpu: "swiftshader_indirect".into(), keyboard: true, frame: false },
    };
    let a = avds::create(&s, &spec).unwrap();
    assert_eq!((a.ram_mb, a.storage_mb, a.sdcard_mb, a.gpu.as_str(), a.keyboard, a.frame), (3072, 4096, 256, "swiftshader_indirect", true, false));
    assert_eq!(a.display_name, "My test phone");
    assert_eq!(a.device_name, "Pixel 7");
    assert_eq!(a.broken, None);
    let cfg = crate::os::fs::read_to_string(s.avd_home.join(format!("{name}.avd/config.ini"))).unwrap();
    assert!(cfg.contains("nx.answer=no\n") && cfg.contains("hw.ramSize=3072M\n") && !cfg.contains("hw.ramSize=1536M"));
    assert!(calls(&t, "adb").is_empty());
    assert!(avds::create(&s, &spec).unwrap_err().contains("already exists"));
    assert!(avds::create(&s, &AvdSpec { name: "other1".into(), image_pkg: "system-images;android-30;google_apis;x86_64".into(), ..spec.clone() }).unwrap_err().contains("not installed"));
    assert!(avds::create(&s, &AvdSpec { name: "other2".into(), device_id: "x\"; rm".into(), ..spec.clone() }).is_err());

    // edit with a new SD card size: mksdcard
    let e = avds::edit(&s, &name, &AvdHw { sdcard_mb: 128, ..spec.hw.clone() }).unwrap();
    assert_eq!(e.sdcard_mb, 128);
    assert_eq!(crate::os::fs::read_to_string(s.avd_home.join(format!("{name}.avd/sdcard.img"))).unwrap(), "sd");

    // start headless (no display in this env); a window is refused
    assert!(emu::start(&s, &name, &StartOpts::default()).unwrap_err().contains("headless"));
    let r = emu::start(&s, &name, &StartOpts { headless: true, ..Default::default() }).unwrap();
    assert_eq!(r.avd.as_deref(), Some(name.as_str()));
    assert_eq!(r.state, "starting");
    let port = r.port.unwrap();
    assert!(port % 2 == 0 && (5554..=5682).contains(&port));
    let serial = r.serial.clone();
    assert_eq!(serial, format!("emulator-{port}"));
    let args = crate::os::fs::read_to_string(t.join(format!("fake-state/args-{port}"))).unwrap();
    assert!(args.contains(&format!("-avd {name} -port {port}")) && args.contains("-no-window -no-audio"), "{args}");
    assert!(emu::log_tail(&s, &name, 5).contains("fake emulator for"));
    assert_eq!(emu::avd_pid(&name), r.pid);
    assert!(emu::start(&s, &name, &StartOpts { headless: true, ..Default::default() }).unwrap_err().contains("already running"));

    // what runs: our emulator (AVD from the console, booted) and the unauthorized phone
    let run = emu::running(&s);
    let me = run.iter().find(|x| x.serial == serial).unwrap_or_else(|| panic!("{run:?}"));
    assert_eq!(me.avd.as_deref(), Some(name.as_str()));
    assert!(me.booted && me.kind == Kind::Emulator && me.state == "device" && me.headless == Some(true));
    assert_eq!(me.model, "sdk gphone64 x86 64");
    assert!(run.iter().any(|x| x.serial == "R58M123ABC" && x.kind == Kind::Device && x.state == "unauthorized" && !x.booted));
    assert!(!run.iter().any(|x| x.serial == "emulator-5680"), "a stopped emulator adb still lists as offline is left out");
    let mut list = avds::list(&s);
    avds::attach_running(&mut list, &run);
    assert_eq!(list.iter().find(|a| a.name == name).unwrap().running_serial.as_deref(), Some(serial.as_str()));
    emu::wait_boot(&s, &serial, Duration::from_secs(5), &AtomicBool::new(false)).unwrap();
    let ov = json::overview(&s);
    assert_eq!(ov["avds"][0]["running_serial"], serial.as_str());
    assert!(ov["sdk"]["ok_for"]["run"].as_bool().unwrap());

    // no changes while it runs
    for err in [avds::wipe(&s, &name).unwrap_err(), avds::delete(&s, &name).unwrap_err(), avds::rename(&s, &name, "x2").unwrap_err()] {
        assert!(err.contains("running"), "{err}");
    }

    // device tools
    assert!(adb::screenshot(&s, &serial).unwrap().starts_with(b"\x89PNG"));
    adb::tap(&s, &serial, 10, 20).unwrap();
    adb::key(&s, &serial, adb::KEY_HOME).unwrap();
    adb::text(&s, &serial, "hi there\nok").unwrap();
    assert!(adb::key(&s, &serial, "rm -rf").is_err());
    let input = crate::os::fs::read_to_string(t.join("fake-state/input.log")).unwrap();
    assert_eq!(input, "input tap 10 20\ninput keyevent KEYCODE_HOME\ninput text hi%sthere\ninput keyevent KEYCODE_ENTER\ninput text ok\n");
    let apk = t.join("app.apk");
    crate::os::fs::write(&apk, "PK").unwrap();
    assert_eq!(adb::install_apk(&s, &serial, &apk, &|_| {}).unwrap(), "Success");
    assert!(adb::install_apk(&s, &serial, &t.join("none.apk"), &|_| {}).is_err());
    let argv = adb::shell_command(&s, &serial).unwrap();
    assert_eq!(argv[1..], ["-s".to_string(), serial.clone(), "shell".into()]);
    {
        let mut lc = adb::logcat(&s, &serial, &LogcatFilter { level: "E".into(), ..Default::default() }).unwrap();
        let mut got = Vec::new();
        while let Some(l) = lc.recv_timeout(Duration::from_secs(3)) {
            got.push(l);
            if got.len() == 4 {
                break;
            }
        }
        let levels: Vec<&str> = got.iter().map(|l| l.level.as_str()).collect();
        assert_eq!(levels, vec!["", "E", "F", ""], "{got:?}");
        assert!(lc.alive());
        lc.stop();
        assert!(!lc.alive());
    }
    assert!(calls(&t, "adb").contains(&format!("-s {serial} logcat -v threadtime -T 500 *:E")));
    adb::logcat_clear(&s, &serial).unwrap();
    adb::snapshot_save(&s, &serial, "snap1").unwrap();
    assert_eq!(adb::snapshot_list(&s, &serial).unwrap().iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), vec!["snap1"]);
    adb::snapshot_load(&s, &serial, "snap1").unwrap();
    assert!(adb::snapshot_load(&s, &serial, "nope").unwrap_err().contains("not found"));
    adb::snapshot_delete(&s, &serial, "snap1").unwrap();
    assert!(adb::snapshot_list(&s, &serial).unwrap().is_empty());
    assert!(adb::snapshot_save(&s, "R58M123ABC", "x").is_err());
    assert!(adb::snapshot_save(&s, &serial, "bad name").is_err());
    let jid = jobs::install_apk(&s, &serial, &apk, true).unwrap();
    let until = std::time::Instant::now() + Duration::from_secs(10);
    while !jobs::get(&jid).unwrap().done && std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(jobs::get(&jid).unwrap().ok);
    assert!(!apk.nx_exists(), "the uploaded file is removed after");

    // stop: the console's kill ends it
    assert!(emu::stop(&s, "R58M123ABC").is_err());
    emu::stop(&s, &serial).unwrap();
    assert_eq!(emu::avd_pid(&name), None);
    assert!(!emu::running(&s).iter().any(|x| x.serial == serial));
    assert!(calls(&t, "adb").contains(&format!("-s {serial} emu kill")));

    // after it stopped: rename, duplicate, wipe, delete
    let new = format!("nxfake_{tag}_r");
    avds::rename(&s, &name, &new).unwrap();
    let dup = format!("nxfake_{tag}_d");
    avds::duplicate(&s, &new, &dup).unwrap();
    avds::wipe(&s, &dup).unwrap();
    avds::delete(&s, &dup).unwrap();
    avds::delete(&s, &new).unwrap();
    assert!(avds::list(&s).is_empty());
    let _ = crate::os::fs::remove_dir_all(&t);
}

/// `cargo test --release -j3 --bin neximus vmcore::avd::tests::dump -- --ignored --nocapture`: prints what this
/// environment's SDK looks like (point ANDROID_HOME, ANDROID_AVD_HOME and HOME at test folders first).
#[test]
#[ignore]
fn dump() {
    let s = detect();
    println!("{}", serde_json::to_string_pretty(&json::overview(&s)).unwrap());
}

// ---------- the SDK Manager (pkgs.rs) ----------

const REPO_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<sdk:sdk-repository xmlns:sdk="http://schemas.android.com/sdk/android/repo/repository2/03" xmlns:xsi="x">
  <license id="android-sdk-license" type="text">Terms &amp; Conditions
of the SDK</license>
  <license id="android-sdk-preview-license" type="text">Preview terms</license>
  <channel id="channel-0">stable</channel>
  <channel id="channel-1">beta</channel>
  <remotePackage path="build-tools;36.1.0">
    <revision><major>36</major><minor>1</minor><micro>0</micro></revision>
    <display-name>Android SDK Build-Tools 36.1</display-name>
    <uses-license ref="android-sdk-license"/>
    <dependencies><dependency path="tools"><min-revision><major>2</major></min-revision></dependency></dependencies>
    <channelRef ref="channel-0"/>
    <archives>
      <archive><complete><size>70000000</size><url>bt_linux.zip</url></complete><host-os>linux</host-os></archive>
      <archive><complete><size>60000000</size><url>bt_windows.zip</url></complete><host-os>windows</host-os></archive>
    </archives>
  </remotePackage>
  <remotePackage path="build-tools;36.1.0-rc1">
    <revision><major>36</major><minor>1</minor><micro>0</micro><preview>1</preview></revision>
    <display-name>Android SDK Build-Tools 36.1-rc1</display-name>
    <uses-license ref="android-sdk-preview-license"/>
    <channelRef ref="channel-1"/>
    <archives><archive><complete><size>69000000</size></complete><host-os>linux</host-os></archive></archives>
  </remotePackage>
  <remotePackage path="emulator">
    <revision><major>37</major><minor>3</minor><micro>10</micro></revision>
    <display-name>Android Emulator</display-name>
    <uses-license ref="android-sdk-license"/>
    <dependencies><dependency path="patcher;v4"/></dependencies>
    <channelRef ref="channel-0"/>
    <archives>
      <archive><complete><size>300000000</size></complete><host-os>linux</host-os><host-arch>x64</host-arch></archive>
      <archive><complete><size>290000000</size></complete><host-os>linux</host-os><host-arch>aarch64</host-arch></archive>
    </archives>
  </remotePackage>
  <remotePackage path="patcher;v4">
    <revision><major>1</major></revision>
    <display-name>SDK Patch Applier v4</display-name>
    <uses-license ref="android-sdk-license"/>
    <channelRef ref="channel-0"/>
    <archives><archive><complete><size>1800000</size></complete></archive></archives>
  </remotePackage>
  <remotePackage path="platforms;android-36">
    <revision><major>2</major></revision>
    <display-name>Android SDK Platform 36</display-name>
    <uses-license ref="android-sdk-license"/>
    <channelRef ref="channel-0"/>
    <archives><archive><complete><size>65000000</size></complete></archive></archives>
  </remotePackage>
</sdk:sdk-repository>
"#;

fn local_pkg(dir: &Path, path: &str, rev: &str, name: &str) {
    crate::os::fs::create_dir_all(dir).unwrap();
    let mut r = String::new();
    for (i, part) in rev.split('.').enumerate() {
        r += &format!("<{t}>{part}</{t}>", t = ["major", "minor", "micro"][i]);
    }
    crate::os::fs::write(dir.join("package.xml"), format!("<ns2:repository xmlns:ns2=\"x\"><license id=\"android-sdk-license\" type=\"text\">Terms</license><localPackage path=\"{path}\" obsolete=\"false\"><type-details/><revision>{r}</revision><display-name>{name}</display-name><uses-license ref=\"android-sdk-license\"/></localPackage></ns2:repository>")).unwrap();
    crate::os::fs::write(dir.join("payload.bin"), vec![0u8; 1000]).unwrap();
}

#[test]
fn sdk_repository_xml() {
    use super::pkgs::*;
    let (pkgs, lic) = parse_packages(REPO_XML);
    assert_eq!(pkgs.len(), 5);
    assert_eq!(lic.get("android-sdk-license").map(String::as_str), Some("Terms & Conditions\nof the SDK"));
    let bt = &pkgs[0];
    assert_eq!((bt.path.as_str(), bt.revision.as_str(), bt.size, bt.licence.as_str(), bt.channel), ("build-tools;36.1.0", "36.1.0", Some(70_000_000), "android-sdk-license", 0));
    assert_eq!(bt.deps, vec!["tools".to_string()]);
    assert_eq!(bt.name, "Android SDK Build-Tools 36.1");
    let rc = &pkgs[1];
    assert_eq!((rc.revision.as_str(), rc.channel), ("36.1.0 rc1", 1));
    let emu = &pkgs[2];
    let want = if std::env::consts::ARCH == "aarch64" { 290_000_000 } else { 300_000_000 };
    assert_eq!(emu.size, Some(want), "the archive of this host's OS and CPU");
    assert_eq!(pkgs[3].size, Some(1_800_000), "an archive for every host");
}

#[test]
fn sdk_revisions_and_paths() {
    use super::pkgs::*;
    assert!(newer("36.1.0", "36.1.0 rc1"));
    assert!(newer("36.1.0 rc2", "36.1.0 rc1"));
    assert!(newer("36.1.0 rc1", "36.0.0"));
    assert!(newer("3", "2"));
    assert!(!newer("36.0", "36.0.0"), "trailing zeros are the same revision");
    assert!(!newer("", "1"));
    assert_eq!(classify("platforms;android-36"), ("platform", "platforms", "36".to_string()));
    assert_eq!(classify("system-images;android-37.2;google_apis;x86_64"), ("system-image", "platforms", "37.2".to_string()));
    assert_eq!(classify("ndk;28.2.13676358").0, "ndk");
    assert_eq!(classify("cmdline-tools;latest").0, "cmdline-tools");
    assert!(valid_path("system-images;android-36;google_apis_playstore;x86_64"));
    for bad in ["", "--licenses", "a b", "x;$(id)", "../etc", "a\nb"] {
        assert!(!valid_path(bad), "{bad:?}");
    }
    let rows = parse_list(SDK_LIST);
    assert!(rows.iter().any(|(s, _, c)| s == "installed" && c[0] == "build-tools;36.0.0" && c[3] == "build-tools/36.0.0"));
    assert!(rows.iter().any(|(s, o, c)| s == "available" && !o && c[0] == "emulator" && c[1] == "37.3.10"));
    assert!(rows.iter().any(|(s, o, c)| s == "available" && *o && c[0] == "add-ons;addon-google_apis-google-10"));
    assert!(!rows.iter().any(|(_, _, c)| c[0] == "Path" || c[0].starts_with("---")));
}

#[test]
fn sdk_settings_and_flags() {
    use super::pkgs::*;
    let mut s = Settings::default();
    assert_eq!(flags(&s), vec!["--channel=0"]);
    s.channel = 3;
    s.proxy = "http".into();
    s.proxy_host = "proxy.lan".into();
    s.proxy_port = 3128;
    s.no_https = true;
    assert!(check_settings(&s).is_ok());
    assert_eq!(flags(&s), vec!["--channel=3", "--proxy=http", "--proxy_host=proxy.lan", "--proxy_port=3128", "--no_https"]);
    s.proxy_host = "bad host;rm".into();
    assert!(check_settings(&s).is_err());
    s.proxy = "none".into();
    s.sdk_path = "relative/sdk".into();
    assert!(check_settings(&s).is_err());
    s.sdk_path = "/opt/android-sdk".into();
    s.channel = 4;
    assert!(check_settings(&s).is_err());
}

#[test]
fn fake_sdk_manager() {
    use super::pkgs::*;
    let t = temp("sdkman");
    let s = fake_sdk(&t);
    // installed: build-tools 36.0.0 and platform 36 (package.xml), the repository files in ~/.android/cache
    local_pkg(&s.root.join("build-tools/36.0.0"), "build-tools;36.0.0", "36.0.0", "Android SDK Build-Tools 36");
    local_pkg(&s.root.join("platforms/android-36"), "platforms;android-36", "1", "Android SDK Platform 36");
    let cache = s.home.join(".android/cache");
    crate::os::fs::create_dir_all(&cache).unwrap();
    crate::os::fs::write(cache.join("sdkbin-1_abc-repository2-3_xml"), REPO_XML).unwrap();
    crate::os::fs::write(cache.join("sdkinf-1_abc-repository2-3_xml"), "not xml").unwrap();
    let l = list(&s, false);
    assert!(l.can_manage, "{}", l.note);
    assert!(l.listed_at > 0, "{}", l.note);
    let get = |p: &str| l.packages.iter().find(|x| x.path == p).cloned().unwrap_or_else(|| panic!("{p} missing"));
    let bt = get("build-tools;36.0.0");
    assert_eq!((bt.installed.as_str(), bt.location.as_str(), bt.tab.as_str()), ("36.0.0", "build-tools/36.0.0", "tools"));
    assert!(bt.disk.unwrap() >= 1000);
    let p36 = get("platforms;android-36");
    assert_eq!((p36.installed.as_str(), p36.available.as_str()), ("1", "2"));
    assert!(p36.update, "revision 2 is offered");
    assert_eq!(p36.download, Some(65_000_000));
    assert_eq!(p36.android_name, "Android 16");
    let emu = get("emulator");
    assert_eq!((emu.installed.as_str(), emu.name.as_str()), ("", "Android Emulator"));
    assert_eq!(emu.deps, vec!["patcher;v4".to_string()]);
    assert!(get("add-ons;addon-google_apis-google-10").obsolete);
    assert_eq!(l.licences.iter().find(|x| x.id == "android-sdk-license").map(|x| x.accepted), Some(false));
    // the list comes from the cache the second time
    let _ = list(&s, false);
    assert_eq!(calls(&t, "sdkmanager").matches("--list").count(), 1);
    assert!(calls(&t, "sdkmanager").contains("--channel=0"));

    // the plan: the dependency is added, the sizes summed, the licence asked for, removals warned
    let using = |p: &str| if p.starts_with("system-images;android-36;") { vec!["Pixel_36".to_string()] } else { Vec::new() };
    let mut l2 = l.clone();
    l2.packages.push(Package { path: "patcher;v4".into(), available: "1".into(), download: Some(1_800_000), licence: "android-sdk-license".into(), ..Default::default() });
    let p = plan(&l2, &["emulator".into()], &["system-images;android-36;google_apis;x86_64".into()], &using);
    // (the image is installed by fake_sdk without a package.xml: it is not a known package here)
    assert!(p.is_err());
    let p = plan(&l2, &["emulator".into()], &["build-tools;36.0.0".into()], &using).unwrap();
    let emu_size = if std::env::consts::ARCH == "aarch64" { 290_000_000 } else { 300_000_000 };
    assert_eq!(p.also, vec!["patcher;v4".to_string()]);
    assert_eq!(p.download, emu_size + 1_800_000);
    assert_eq!(p.licences.len(), 1);
    assert!(p.frees >= 1000);
    assert!(plan(&l2, &["emulator".into()], &["emulator".into()], &using).is_err());
    assert!(plan(&l2, &["--licenses".into()], &[], &using).is_err());
    assert!(plan(&l2, &[], &[], &using).is_err());

    // apply: without accepting, the licence question is answered no and the job fails
    let wait = |id: &str| {
        for _ in 0..200 {
            let j = jobs::get(id).unwrap();
            if j.done {
                return j;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("job did not end");
    };
    let id = apply(&s, vec!["emulator".into(), "patcher;v4".into()], Vec::new(), false).unwrap();
    let j = wait(&id);
    assert!(!j.ok, "refused licence");
    assert!(!s.root.join("emulator/package.xml").nx_exists());
    let id = apply(&s, vec!["platforms;android-35".into(), "patcher;v4".into()], vec!["build-tools;36.0.0".into()], true).unwrap();
    let j = wait(&id);
    assert!(j.ok, "{:?}", j.error);
    assert_eq!(j.kind, "sdk-apply");
    assert!(s.root.join("platforms/android-35/package.xml").nx_is_file());
    assert!(s.root.join("patcher/v4").nx_is_dir());
    assert!(!s.root.join("build-tools/36.0.0").nx_exists());
    let c = calls(&t, "sdkmanager");
    assert!(c.contains("--install platforms;android-35 patcher;v4 --channel=0"), "{c}");
    assert!(c.contains("--uninstall build-tools;36.0.0"), "{c}");
    let l3 = list(&s, false);
    assert_eq!(l3.packages.iter().find(|x| x.path == "patcher;v4").map(|x| x.installed.clone()), Some("1".into()));
    assert!(super::pkgs::jobs().iter().any(|j| j.id == id));
    // licences
    let id = accept_licences(&s).unwrap();
    assert!(wait(&id).ok);
    assert!(list(&s, false).licences.iter().find(|x| x.id == "android-sdk-license").unwrap().accepted);
    assert!(apply(&s, vec!["a b".into()], Vec::new(), true).is_err());
    let _ = crate::os::fs::remove_dir_all(&t);
}
