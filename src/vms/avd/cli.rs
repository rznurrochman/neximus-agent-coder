//! `neximus --avd <command> …`: the AVD backend without a UI, printing JSON (for development, the UI work and the
//! live test). It acts on the SDK and AVDs of its environment: set ANDROID_HOME, ANDROID_AVD_HOME, HOME… to test
//! folders to keep away from real ones.
use super::{adb, avds, emu, images, json, SdkInfo, R};
use serde_json::{json, Value};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

const USAGE: &str = "neximus --avd COMMAND
  detect | overview | list | devices | images | available [--refresh] | running | licence [ID]
  create '{\"name\":…,\"device_id\":…,\"image_pkg\":…,\"hw\":{…}}' | edit NAME '{hw}' | rename OLD NEW
  duplicate NAME NEW | delete NAME | wipe NAME | install PKG | uninstall PKG
  start NAME ['{opts}'] | stop SERIAL | wait-boot SERIAL [SECONDS] | log NAME [LINES]
  screenshot SERIAL FILE.png | tap SERIAL X Y | key SERIAL KEYCODE | text SERIAL TEXT | apk SERIAL FILE.apk
  logcat SERIAL [SECONDS] [LEVEL] | shell-argv SERIAL
  snapshots SERIAL | snapshot-save|snapshot-load|snapshot-delete SERIAL NAME";

pub fn run(argv: &[String]) -> i32 {
    let sdk = super::detect();
    match command(&sdk, argv) {
        Ok(v) => {
            println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
            0
        }
        Err(e) => {
            eprintln!("{e}");
            println!("{}", json!({ "error": e }));
            1
        }
    }
}

fn arg(a: &[String], i: usize) -> R<&str> {
    a.get(i).map(String::as_str).ok_or_else(|| format!("Missing argument.\n{USAGE}"))
}

fn parse<T: serde::de::DeserializeOwned + Default>(s: Option<&String>) -> R<T> {
    match s {
        None => Ok(T::default()),
        Some(s) => serde_json::from_str(s).map_err(|e| format!("Bad JSON: {e}")),
    }
}

fn ok() -> Value {
    json!({ "ok": true })
}

fn command(sdk: &SdkInfo, a: &[String]) -> R<Value> {
    let cmd = a.first().map(String::as_str).unwrap_or("");
    let progress = |p: images::Progress| eprintln!("{:>4} {}", p.percent.map(|p| format!("{p}%")).unwrap_or_default(), p.text);
    let never = AtomicBool::new(false);
    Ok(match cmd {
        "detect" => json::sdk(sdk),
        "overview" => json::overview(sdk),
        "list" => json::to_json(&avds::list(sdk)),
        "devices" => json::to_json(&avds::devices(sdk)?),
        "images" => json::to_json(&images::installed(sdk)),
        "available" => json::to_json(&images::available(sdk, a.iter().any(|x| x == "--refresh"))?),
        "running" => json::to_json(&emu::running(sdk)),
        "licence" => {
            let id = a.get(1).map(String::as_str).unwrap_or("android-sdk-license");
            json!({ "id": id, "text": images::licence_text(sdk, id), "accepted": images::accepted_licences(sdk), "note": images::LICENCE_NOTE })
        }
        "create" => json::to_json(&avds::create(sdk, &parse(a.get(1))?)?),
        "edit" => json::to_json(&avds::edit(sdk, arg(a, 1)?, &parse(a.get(2))?)?),
        "rename" => json::to_json(&avds::rename(sdk, arg(a, 1)?, arg(a, 2)?)?),
        "duplicate" => json::to_json(&avds::duplicate(sdk, arg(a, 1)?, arg(a, 2)?)?),
        "delete" => avds::delete(sdk, arg(a, 1)?).map(|_| ok())?,
        "wipe" => avds::wipe(sdk, arg(a, 1)?).map(|_| ok())?,
        "install" => images::install(sdk, arg(a, 1)?, &progress, &never).map(|_| ok())?,
        "uninstall" => images::uninstall(sdk, arg(a, 1)?, &progress, &never).map(|_| ok())?,
        "start" => json::to_json(&emu::start(sdk, arg(a, 1)?, &parse(a.get(2))?)?),
        "stop" => emu::stop(sdk, arg(a, 1)?).map(|_| ok())?,
        "wait-boot" => {
            let secs = a.get(2).and_then(|s| s.parse().ok()).unwrap_or(300);
            emu::wait_boot(sdk, arg(a, 1)?, Duration::from_secs(secs), &never).map(|_| ok())?
        }
        "log" => json!({ "log": emu::log_tail(sdk, arg(a, 1)?, a.get(2).and_then(|s| s.parse().ok()).unwrap_or(40)) }),
        "screenshot" => {
            let png = adb::screenshot(sdk, arg(a, 1)?)?;
            let out = arg(a, 2)?;
            crate::os::fs::write(out, &png).map_err(|e| format!("{out}: {e}"))?;
            json!({ "ok": true, "bytes": png.len(), "file": out })
        }
        "tap" => {
            let n = |i| arg(a, i).and_then(|s| s.parse::<u32>().map_err(|e| e.to_string()));
            adb::tap(sdk, arg(a, 1)?, n(2)?, n(3)?).map(|_| ok())?
        }
        "key" => adb::key(sdk, arg(a, 1)?, arg(a, 2)?).map(|_| ok())?,
        "text" => adb::text(sdk, arg(a, 1)?, arg(a, 2)?).map(|_| ok())?,
        "apk" => json!({ "result": adb::install_apk(sdk, arg(a, 1)?, std::path::Path::new(arg(a, 2)?), &progress)? }),
        "logcat" => {
            let secs: u64 = a.get(2).and_then(|s| s.parse().ok()).unwrap_or(3);
            let f = adb::LogcatFilter { level: a.get(3).cloned().unwrap_or_default(), backlog: 50, ..Default::default() };
            let s = adb::logcat(sdk, arg(a, 1)?, &f)?;
            let until = std::time::Instant::now() + Duration::from_secs(secs);
            let mut lines = Vec::new();
            while std::time::Instant::now() < until && lines.len() < 200 {
                if let Some(l) = s.recv_timeout(Duration::from_millis(200)) {
                    lines.push(l);
                }
            }
            json::to_json(&lines)
        }
        "shell-argv" => json!(adb::shell_command(sdk, arg(a, 1)?)?),
        "snapshots" => json::to_json(&adb::snapshot_list(sdk, arg(a, 1)?)?),
        "snapshot-save" => adb::snapshot_save(sdk, arg(a, 1)?, arg(a, 2)?).map(|_| ok())?,
        "snapshot-load" => adb::snapshot_load(sdk, arg(a, 1)?, arg(a, 2)?).map(|_| ok())?,
        "snapshot-delete" => adb::snapshot_delete(sdk, arg(a, 1)?, arg(a, 2)?).map(|_| ok())?,
        _ => return Err(USAGE.to_string()),
    })
}
