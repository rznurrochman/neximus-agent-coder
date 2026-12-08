// The Android app's native part (see scripts/build-mobile.sh): android_main and the glue in C, and ui/ packed for
// src/android.rs. Raven itself is the static libraven.a that RAVEN_LIB_DIR points to (raven-gui's build.rs).
use std::io::Write;
use std::path::{Path, PathBuf};

/// The actions of buttons that only make sense on a PC (the user's choice: hidden on the phone): their buttons are
/// left out of the phone's copy of ui/.
const PC_ONLY: &[&str] = &["aw.popout", "aw.vscode", "aw.folder", "ssh.popout", "vms.v.popout", "tools.folder", "code.folder", "qual.folder", "ad.browse"];

/// An XML file without the PC-only buttons (`<Button ... OnClicked="X" ... />`, one element on one line).
fn phone_xml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let mut l = line.to_string();
        for a in PC_ONLY {
            let needle = format!("OnClicked=\"{a}\"");
            while let Some(i) = l.find(&needle) {
                let Some(start) = l[..i].rfind("<Button") else { break };
                let Some(end) = l[i..].find("/>").map(|e| i + e + 2) else { break };
                l.replace_range(start..end, "");
            }
        }
        out.push_str(&l);
    }
    out
}

fn pack(dir: &Path, base: &Path, out: &mut Vec<u8>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir).map(|r| r.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            pack(&p, base, out);
        } else if let Ok(mut bytes) = std::fs::read(&p) {
            if p.extension().is_some_and(|e| e == "xml") {
                bytes = phone_xml(&String::from_utf8_lossy(&bytes)).into_bytes();
            }
            let rel = p.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
            out.extend((rel.len() as u32).to_le_bytes());
            out.extend(rel.as_bytes());
            out.extend((bytes.len() as u64).to_le_bytes());
            out.extend(bytes);
        }
    }
}

fn main() {
    let here = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let root = std::env::var("NEXIMUS_ROOT").map(PathBuf::from).unwrap_or_else(|_| here.join(".."));
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    println!("cargo:rerun-if-changed={}", root.join("ui").display());
    println!("cargo:rerun-if-env-changed=ANDROID_NDK");
    let ndk = std::env::var("ANDROID_NDK").expect("ANDROID_NDK: the NDK folder");
    let glue = Path::new(&ndk).join("sources/android/native_app_glue");
    cc::Build::new()
        .file(root.join("mobile/android_entry.c"))
        .file(glue.join("android_native_app_glue.c"))
        .include(&glue)
        // (a cdylib exports only Rust's own symbols: the glue's entry is renamed, src/android.rs exports a
        // ANativeActivity_onCreate that calls it)
        .define("ANativeActivity_onCreate", "nx_glue_on_create")
        .compile("nxentry");
    println!("cargo:rustc-cdylib-link-arg=-Wl,-z,max-page-size=16384");
    for lib in ["android", "log", "m", "dl"] {
        println!("cargo:rustc-link-lib={lib}");
    }
    println!("cargo:rustc-cfg=nx_mobile");
    let mut buf = Vec::new();
    pack(&root.join("ui"), &root.join("ui"), &mut buf);
    std::fs::write(out.join("ui.pack"), &buf).unwrap();
    let stamp = format!("{}-{}", std::env::var("CARGO_PKG_VERSION").unwrap_or_default(), buf.len() as u64 ^ buf.iter().fold(0u64, |h, b| h.wrapping_mul(1099511628211).wrapping_add(*b as u64)));
    std::fs::File::create(out.join("ui.stamp")).unwrap().write_all(stamp.as_bytes()).unwrap();
}
