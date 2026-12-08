//! The JSON both UIs read: every type serializes with its field names as they are in Rust (snake_case), paths as
//! strings, missing values as null. `overview` is the whole AVD tab in one object (`GET /api/avd`).
use super::{avds, emu, images, jobs, SdkInfo};
use serde::Serialize;
use serde_json::{json, Value};

pub fn to_json<T: Serialize + ?Sized>(v: &T) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

pub fn sdk(s: &SdkInfo) -> Value {
    to_json(s)
}

/// `{sdk, avds, running, images, jobs, licence_note, categories, gpu_modes}`: the AVDs with their running serial,
/// what adb sees, the installed system images and the jobs. Blocks for the adb calls (about a second per emulator).
pub fn overview(s: &SdkInfo) -> Value {
    let running = emu::running(s);
    let mut list = avds::list(s);
    avds::attach_running(&mut list, &running);
    json!({
        "sdk": sdk(s),
        "avds": to_json(&list),
        "running": to_json(&running),
        "images": to_json(&images::installed(s)),
        "jobs": to_json(&jobs::list()),
        "licence_note": images::LICENCE_NOTE,
        "categories": avds::CATEGORIES.iter().map(|(id, label)| json!({"id": id, "label": label})).collect::<Vec<_>>(),
        "gpu_modes": avds::GPU_MODES,
    })
}
