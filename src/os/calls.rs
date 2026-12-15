//! Functions of this program that the Android app has its server run (`call` of src/server/os_api.rs): the server is
//! the same program at the same version, so a module whose work needs the machine (its SQLite file, a walk over a
//! project, a CLI) offers a function here and calls it with `call`, which runs it here on the desktop and on the
//! server for the phone.
//!
//! Each entry takes and returns JSON. Keep them coarse: one call per thing the user does, not one per file.
use crate::os::posix::libc;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

/// Runs `name` here (the server's side, or the desktop).
pub fn run(name: &str, args: &Value) -> Result<Value, String> {
    match name {
        "ping" => Ok(json!({ "pong": args.clone(), "version": env!("CARGO_PKG_VERSION") })),
        // the walks over a project (the phone has no copy of it)
        "code.search" => {
            let q: crate::views::code::codecore::search::Query = serde_json::from_value(args["q"].clone()).map_err(|e| e.to_string())?;
            let root = PathBuf::from(args["root"].as_str().unwrap_or(""));
            let out = crate::views::code::codecore::search::search(&root, &q, args["limit"].as_u64().unwrap_or(2000) as usize, &AtomicBool::new(false))?;
            serde_json::to_value(out).map_err(|e| e.to_string())
        }
        "quality.scan" => {
            let root = PathBuf::from(args["root"].as_str().unwrap_or(""));
            serde_json::to_value(crate::views::quality::qcore::secrets::scan_tree(&root, &AtomicBool::new(false), &|_| {})).map_err(|e| e.to_string())
        }
        "textdiff.tree" => {
            let root = PathBuf::from(args["root"].as_str().unwrap_or(""));
            serde_json::to_value(crate::views::code::codecore::textdiff::tree(&root, &AtomicBool::new(false))).map_err(|e| e.to_string())
        }
        "linux.local_fast" => Ok(json!(crate::views::services::linux::collect::local_fast(args["gpu"].as_bool().unwrap_or(false)))),
        "linux.local_procs" => Ok(json!(crate::views::services::linux::collect::local_procs())),
        "ports.scan" => serde_json::to_value(crate::views::tools::tools_core::ports::scan()).map_err(|e| e.to_string()),
        "procs.raw" => {
            let known: Vec<u32> = serde_json::from_value(args["known"].clone()).unwrap_or_default();
            Ok(crate::tasks::procs::raw_for_phone(&known))
        }
        "fs.first_file" => {
            let paths: Vec<PathBuf> = serde_json::from_value(args["paths"].clone()).unwrap_or_default();
            if args["any"].as_bool() == Some(true) {
                return Ok(json!(super::first_existing_here(&paths)));
            }
            Ok(json!(super::first_file_here(&paths, args["exec"].as_bool().unwrap_or(false))))
        }
        "procs.own" => serde_json::to_value(super::own_processes_here()).map_err(|e| e.to_string()),
        "os.kill" => {
            let (pid, sig) = (args["pid"].as_i64().unwrap_or(0) as libc::pid_t, args["sig"].as_i64().unwrap_or(0) as libc::c_int);
            if pid == 0 || pid == -1 {
                return Err("refused: a signal to every process".into());
            }
            Ok(json!(unsafe { libc::kill(pid, sig) }))
        }
        "procs.children" => serde_json::to_value(crate::tasks::sources::services::children_of_me()).map_err(|e| e.to_string()),
        "sync.listing" => {
            let dir = PathBuf::from(args["dir"].as_str().unwrap_or(""));
            let m = crate::sync::files::matcher(&dir, args["ignore"].as_str().unwrap_or(""));
            serde_json::to_value(crate::sync::files::local_listing(&dir, &m)).map_err(|e| e.to_string())
        }
        other => Err(format!("this server has no function {other}: update Neximus on the server")),
    }
}

/// Calls `name`: on the paired server in the Android app, here otherwise.
pub fn call(name: &str, args: Value) -> Result<Value, String> {
    match super::link::get() {
        Some(link) => link.request(json!({ "op": "call", "name": name, "args": args })),
        None => run(name, &args),
    }
}
