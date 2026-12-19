//! How much a folder takes: the space allocated to its files (st_blocks × 512, the file's length when it has no
//! blocks) and how many files, as bersihkan-build.py's dir_usage: symlinks are counted as the link itself and never
//! followed, folders themselves are not counted, unreadable folders are left out.
use super::Item;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

/// The space of one entry, from its own (not followed) metadata.
pub fn allocated(m: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    let b = m.blocks() * 512;
    if b > 0 {
        b
    } else {
        m.len()
    }
}

/// (bytes, files) under `path`. Stops early (with what it has) when `cancel` is set.
pub fn dir_usage(path: &Path, cancel: &AtomicBool) -> (u64, u64) {
    let (mut total, mut count) = (0u64, 0u64);
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            let p = e.path();
            if ft.is_dir() {
                stack.push(p);
                continue;
            }
            // os.walk lists a symlink to a folder among the folders (not entered, not counted)
            if ft.is_symlink() && p.is_dir() {
                continue;
            }
            if let Ok(m) = std::fs::symlink_metadata(&p) {
                total += allocated(&m);
                count += 1;
            }
        }
    }
    (total, count)
}

/// Measures every folder item (project folders and caches); `progress(done, total)` after each.
pub fn measure_all(items: &mut [Item], cancel: &AtomicBool, progress: &mut dyn FnMut(usize, usize)) {
    let n = items.len();
    for (i, it) in items.iter_mut().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if matches!(it.section, Some(super::Section::Project) | Some(super::Section::Cache)) {
            let (b, f) = dir_usage(Path::new(&it.path), cancel);
            it.size = b;
            it.files = f;
        }
        progress(i + 1, n);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleaner_dir_usage_counts_files_not_links() {
        let d = std::env::temp_dir().join(format!("nx-clean-size-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("a/b")).unwrap();
        std::fs::write(d.join("a/one"), vec![1u8; 10_000]).unwrap();
        std::fs::write(d.join("a/b/two"), b"x").unwrap();
        // a big folder outside, linked from inside: never followed
        let outside = d.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("big"), vec![1u8; 200_000]).unwrap();
        std::os::unix::fs::symlink(&outside, d.join("a/link-dir")).unwrap();
        std::os::unix::fs::symlink(outside.join("big"), d.join("a/link-file")).unwrap();
        let cancel = AtomicBool::new(false);
        let (bytes, files) = dir_usage(&d.join("a"), &cancel);
        // one, two and the file link (its own length); the folder link is not counted
        assert_eq!(files, 3);
        assert!(bytes >= 10_000 && bytes < 100_000, "{bytes}");
        let _ = std::fs::remove_dir_all(&d);
    }
}
