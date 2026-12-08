//! File and folder dialogs, for the shared code: the names and arguments of Raven's (`Rfile_dialog_open`, `_save`,
//! `_select_folder`, `_get_result_count`, `_get_result`), called as `crate::os::dialog::Rfile_dialog_open(&desc)`.
//!
//! On the desktop they are Raven's. In the Android app the files are the server's, which Raven's own browser (it reads
//! the device) cannot show: a dialog of this program lists the server's folders (crate::os::fs) instead.
#![allow(non_snake_case)]
use raven::*;
use std::ffi::{c_char, c_int};

#[cfg(not(target_os = "android"))]
mod imp {
    use super::*;
    pub unsafe fn open(desc: *const RFileDialogDesc) -> *const c_char {
        raven::Rfile_dialog_open(desc)
    }
    pub unsafe fn save(desc: *const RFileDialogDesc) -> *const c_char {
        raven::Rfile_dialog_save(desc)
    }
    pub unsafe fn folder(desc: *const RFileDialogDesc) -> *const c_char {
        raven::Rfile_dialog_select_folder(desc)
    }
    pub unsafe fn count() -> c_int {
        raven::Rfile_dialog_get_result_count()
    }
    pub unsafe fn get(i: c_int) -> *const c_char {
        raven::Rfile_dialog_get_result(i)
    }
}

#[cfg(target_os = "android")]
mod imp {
    use super::*;
    use crate::os::NxPath;
    use std::cell::RefCell;
    use std::ffi::{CStr, CString};
    use std::path::{Path, PathBuf};

    #[derive(Clone, Copy, PartialEq)]
    enum Kind {
        Open,
        Save,
        Folder,
    }

    thread_local! {
        static RESULTS: RefCell<Vec<CString>> = const { RefCell::new(Vec::new()) };
        static ST: RefCell<Option<Picker>> = const { RefCell::new(None) };
    }

    struct Picker {
        kind: Kind,
        multi: bool,
        dir: PathBuf,
        patterns: Vec<String>,
        content: Rid,
        chosen: Vec<String>,
    }

    fn s(p: *const c_char) -> String {
        if p.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
        }
    }

    fn matches(name: &str, patterns: &[String]) -> bool {
        patterns.is_empty()
            || patterns.iter().any(|p| {
                let p = p.trim();
                p == "*" || p == "*.*" || p.strip_prefix("*.").is_some_and(|ext| name.to_lowercase().ends_with(&format!(".{}", ext.to_lowercase())))
            })
    }

    fn w(name: &str) -> Rid {
        ST.with(|s| s.borrow().as_ref().map(|p| p.content)).map(|c| crate::ui::find(c, name)).unwrap_or(R_INVALID_ID)
    }

    /// The folder's entries: folders first, then the files the filters let through.
    fn fill() {
        let Some((dir, kind, patterns, chosen)) = ST.with(|s| s.borrow().as_ref().map(|p| (p.dir.clone(), p.kind, p.patterns.clone(), p.chosen.clone()))) else { return };
        crate::ui::set_text(w("fd.path"), &dir.to_string_lossy());
        let list = w("fd.list");
        crate::ui::clear(list);
        let mut entries: Vec<(String, bool)> = crate::os::fs::read_dir(&dir)
            .map(|r| r.flatten().map(|e| (e.file_name().to_string_lossy().into_owned(), e.file_type().map(|t| t.nx_is_dir()).unwrap_or(false))).collect())
            .unwrap_or_default();
        entries.retain(|(n, d)| !n.starts_with('.') && (*d || (kind != Kind::Folder && matches(n, &patterns))));
        entries.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.to_lowercase().cmp(&b.0.to_lowercase())));
        if dir.parent().is_some() {
            crate::ui::add_xml(list, r#"<Button Style="Flat" Text="&#xf062;  .." OnClicked="fd.up"/>"#);
        }
        for (name, is_dir) in entries.iter().take(2000) {
            let full = dir.join(name).to_string_lossy().into_owned();
            let picked = chosen.contains(&full);
            crate::ui::add_xml(
                list,
                &format!(
                    r#"<Button Style="{}" Text="{} {}" OnClicked="fd.{}:{}"/>"#,
                    if picked { "Primary" } else { "Flat" },
                    if *is_dir { "&#xf07b; " } else { "&#xf15b; " },
                    crate::ui::esc(name),
                    if *is_dir { "into" } else { "pick" },
                    crate::ui::esc(&full)
                ),
            );
        }
    }

    fn run(kind: Kind, desc: *const RFileDialogDesc) -> Vec<String> {
        let d = unsafe { &*desc };
        let start = s(d.directory);
        let dir = if !start.is_empty() && Path::new(&start).nx_is_dir() { PathBuf::from(start) } else { crate::store::home() };
        let mut patterns = Vec::new();
        for i in 0..d.filter_count.max(0) {
            let f = unsafe { &*d.filters.add(i as usize) };
            patterns.extend(s(f.patterns).split(';').map(String::from));
        }
        let title = if s(d.title).is_empty() {
            match kind {
                Kind::Open => "Open".to_string(),
                Kind::Save => "Save as".to_string(),
                Kind::Folder => "Choose a folder".to_string(),
            }
        } else {
            s(d.title)
        };
        let save_row = if kind == Kind::Save { format!(r#"<TextInput Name="fd.name" Text="{}" Placeholder="File name"/>"#, crate::ui::esc(&s(d.file_name))) } else { String::new() };
        let ok = match kind {
            Kind::Open => "Open",
            Kind::Save => "Save",
            Kind::Folder => "Choose this folder",
        };
        let xml = format!(
            r#"<Border Class="dialog panel" Padding="14" Width="460">
  <VBox Spacing="8">
    <Label Text="{}" TextSize="16"/>
    <Label Name="fd.path" Class="mono dim" Wrap="true" Text=""/>
    <ScrollBox Height="340"><VBox Name="fd.list" Spacing="2"/></ScrollBox>
    {save_row}
    <WrapBox Spacing="8"><Button Text="{ok}" Style="Primary" OnClicked="fd.ok"/><Button Text="Cancel" OnClicked="dialog.cancel"/></WrapBox>
  </VBox>
</Border>"#,
            crate::ui::esc(&title)
        );
        let content = widget_from_xml(&xml);
        ST.with(|st| *st.borrow_mut() = Some(Picker { kind, multi: d.flags & R_FILE_DIALOG_MULTIPLE as u32 != 0, dir, patterns, content, chosen: Vec::new() }));
        crate::rt::on("fd.up", || {
            ST.with(|st| {
                if let Some(p) = st.borrow_mut().as_mut() {
                    if let Some(up) = p.dir.parent() {
                        p.dir = up.to_path_buf();
                    }
                }
            });
            fill();
        });
        crate::rt::on_arg("fd.into", |path, _| {
            ST.with(|st| {
                if let Some(p) = st.borrow_mut().as_mut() {
                    p.dir = PathBuf::from(path);
                }
            });
            fill();
        });
        crate::rt::on_arg("fd.pick", |path, _| {
            let close = ST.with(|st| {
                let mut st = st.borrow_mut();
                let Some(p) = st.as_mut() else { return false };
                if p.kind == Kind::Save {
                    let name = Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    crate::ui::set_input_text(crate::ui::find(p.content, "fd.name"), &name);
                    return false;
                }
                if p.multi {
                    if let Some(i) = p.chosen.iter().position(|c| c == path) {
                        p.chosen.remove(i);
                    } else {
                        p.chosen.push(path.to_string());
                    }
                    false
                } else {
                    p.chosen = vec![path.to_string()];
                    true
                }
            });
            if close {
                ST.with(|st| {
                    if let Some(p) = st.borrow().as_ref() {
                        unsafe { Rdialog_close(p.content, 1) };
                    }
                });
            } else {
                fill();
            }
        });
        crate::rt::on("fd.ok", || {
            ST.with(|st| {
                let mut st = st.borrow_mut();
                let Some(p) = st.as_mut() else { return };
                match p.kind {
                    Kind::Folder => p.chosen = vec![p.dir.to_string_lossy().into_owned()],
                    Kind::Save => {
                        let name = crate::ui::input_text(crate::ui::find(p.content, "fd.name")).trim().to_string();
                        if name.is_empty() {
                            return;
                        }
                        p.chosen = vec![p.dir.join(name).to_string_lossy().into_owned()];
                    }
                    Kind::Open => {}
                }
                unsafe { Rdialog_close(p.content, 1) };
            });
        });
        fill();
        let r = unsafe { Rdialog_run(crate::app::window(), content) };
        let chosen = ST.with(|st| st.borrow_mut().take().map(|p| p.chosen).unwrap_or_default());
        if r == 1 {
            chosen
        } else {
            Vec::new()
        }
    }

    fn answer(kind: Kind, desc: *const RFileDialogDesc) -> *const c_char {
        let chosen = run(kind, desc);
        RESULTS.with(|r| {
            let mut r = r.borrow_mut();
            *r = chosen.into_iter().filter_map(|c| CString::new(c).ok()).collect();
            r.first().map(|c| c.as_ptr()).unwrap_or(std::ptr::null())
        })
    }

    pub unsafe fn open(desc: *const RFileDialogDesc) -> *const c_char {
        if crate::os::link::get().is_none() {
            return raven::Rfile_dialog_open(desc);
        }
        answer(Kind::Open, desc)
    }
    pub unsafe fn save(desc: *const RFileDialogDesc) -> *const c_char {
        if crate::os::link::get().is_none() {
            return raven::Rfile_dialog_save(desc);
        }
        answer(Kind::Save, desc)
    }
    pub unsafe fn folder(desc: *const RFileDialogDesc) -> *const c_char {
        if crate::os::link::get().is_none() {
            return raven::Rfile_dialog_select_folder(desc);
        }
        answer(Kind::Folder, desc)
    }
    pub unsafe fn count() -> c_int {
        if crate::os::link::get().is_none() {
            return raven::Rfile_dialog_get_result_count();
        }
        RESULTS.with(|r| r.borrow().len() as c_int)
    }
    pub unsafe fn get(i: c_int) -> *const c_char {
        if crate::os::link::get().is_none() {
            return raven::Rfile_dialog_get_result(i);
        }
        RESULTS.with(|r| r.borrow().get(i.max(0) as usize).map(|c| c.as_ptr()).unwrap_or(std::ptr::null()))
    }
}

/// # Safety
/// As Raven's: `desc` is a valid descriptor for the call.
pub unsafe fn Rfile_dialog_open(desc: *const RFileDialogDesc) -> *const c_char {
    imp::open(desc)
}

/// # Safety
/// As Raven's.
pub unsafe fn Rfile_dialog_save(desc: *const RFileDialogDesc) -> *const c_char {
    imp::save(desc)
}

/// # Safety
/// As Raven's.
pub unsafe fn Rfile_dialog_select_folder(desc: *const RFileDialogDesc) -> *const c_char {
    imp::folder(desc)
}

/// # Safety
/// As Raven's.
pub unsafe fn Rfile_dialog_get_result_count() -> c_int {
    imp::count()
}

/// # Safety
/// As Raven's.
pub unsafe fn Rfile_dialog_get_result(index: c_int) -> *const c_char {
    imp::get(index)
}
