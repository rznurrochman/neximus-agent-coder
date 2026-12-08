//! Add / edit an agent: name, folder, CLI, command and arguments, shell, run as, resume and start with Neximus.
#[allow(unused_imports)]
use crate::os::NxPath;
use crate::agents::{self, Agent, SHELLS, TYPES};
use crate::app;
use crate::ui::{self, esc, find};
use raven::*;
use serde_json::json;
use std::path::Path;

pub fn open(id: Option<&str>) {
    let existing: Option<Agent> = id.and_then(|id| app::with(|a| a.agent(id)));
    let v = |k: &str| existing.as_ref().and_then(|a| a.0.get(k)).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let kind = existing.as_ref().map(|a| a.kind()).unwrap_or_else(|| "claude".into());
    let type_index = TYPES.iter().position(|t| t.key == kind).unwrap_or(0);
    let shell = existing.as_ref().map(|a| a.shell()).unwrap_or_else(|| "default".into());
    let shell_items = std::iter::once("Default (Settings)".to_string()).chain(SHELLS.iter().map(|s| {
        if agents::which(s.exe).is_some() { s.label.to_string() } else { format!("{} (not found)", s.label) }
    })).collect::<Vec<_>>().join("|");
    let shell_index = SHELLS.iter().position(|s| s.key == shell).map(|i| i + 1).unwrap_or(0);
    let resume = existing.as_ref().map(|a| a.resume()).unwrap_or(true);
    let auto = existing.as_ref().map(|a| a.auto_start()).unwrap_or(false);
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="20" Width="560">
  <VBox Spacing="10">
    <Label Text="{title}" TextSize="18"/>
    <Grid Columns="auto,1" Spacing="10">
      <Label Text="Name" Slot.Row="0" Slot.Column="0" Slot.VAlign="Center"/>
      <TextInput Name="ad.name" Text="{name}" Placeholder="My project" Slot.Row="0" Slot.Column="1"/>
      <Label Text="Folder" Slot.Row="1" Slot.Column="0" Slot.VAlign="Center"/>
      <HBox Spacing="6" Slot.Row="1" Slot.Column="1"><TextInput Name="ad.folder" Text="{folder}" Placeholder="/home/me/projects/app  (or drop a folder here)" Slot.Fill="1"/><Button Text="Browse…" Tooltip="Pick the folder (or drop a folder from the file manager on this dialog)" OnClicked="ad.browse"/></HBox>
      <Label Text="CLI" Slot.Row="2" Slot.Column="0" Slot.VAlign="Center"/>
      <ComboBox Name="ad.type" Items="{types}" Selected="{type_index}" Slot.Row="2" Slot.Column="1"/>
      <Label Text="Command" Slot.Row="3" Slot.Column="0" Slot.VAlign="Center"/>
      <TextInput Name="ad.command" Text="{command}" Placeholder="leave empty for the CLI's own command" Slot.Row="3" Slot.Column="1"/>
      <Label Text="Arguments" Slot.Row="4" Slot.Column="0" Slot.VAlign="Center"/>
      <TextInput Name="ad.args" Text="{args}" Placeholder="extra arguments" Slot.Row="4" Slot.Column="1"/>
      <Label Text="Shell" Slot.Row="5" Slot.Column="0" Slot.VAlign="Center"/>
      <ComboBox Name="ad.shell" Items="{shells}" Selected="{shell_index}" Slot.Row="5" Slot.Column="1"/>
      <Label Text="Run as" Slot.Row="6" Slot.Column="0" Slot.VAlign="Center"/>
      <TextInput Name="ad.runas" Text="{runas}" Placeholder="you (empty), root, or another user (through sudo)" Slot.Row="6" Slot.Column="1"/>
      <Label Text="Account" Slot.Row="7" Slot.Column="0" Slot.VAlign="Center"/>
      <ComboBox Name="ad.account" Items="" Tooltip="The login its CLI runs with (Accounts menu). Following the default: whichever account is the default of its CLI. At a usage limit the agent is moved to another account for a while, and comes back to this one" Slot.Row="7" Slot.Column="1"/>
    </Grid>
    <Checkbox Name="ad.resume" Text="Resume the previous chat when it starts" Checked="{resume}"/>
    <Checkbox Name="ad.auto" Text="Start with Neximus" Checked="{auto}"/>
    <Label Name="ad.error" Class="bad" Text=""/>
    <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Cancel" Tooltip="Cancel (Esc)" OnClicked="dialog.cancel"/><Button Text="{ok}" Style="Primary" Tooltip="{ok} (Enter in the name or the folder)" OnClicked="ad.save"/></HBox>
  </VBox>
</Border>"#,
        title = if existing.is_some() { "Edit agent" } else { "Add an agent" },
        name = esc(&v("name")),
        folder = esc(&v("folder")),
        types = TYPES.iter().map(|t| t.label).collect::<Vec<_>>().join("|"),
        command = esc(&v("command")),
        args = esc(&v("args")),
        shells = esc(&shell_items),
        runas = esc(&v("runAs")),
        ok = if existing.is_some() { "Save" } else { "Add agent" },
    );
    let content = widget_from_xml(&xml);
    let id_owned = id.map(String::from);
    // the accounts of the CLI chosen above (filled again when the CLI changes); the first is "follow the default"
    let home = v("account");
    let account_ids: std::rc::Rc<std::cell::RefCell<Vec<String>>> = Default::default();
    let fill_accounts = {
        let (account_ids, home) = (account_ids.clone(), home.clone());
        move |kind: &str, keep: bool| {
            let choices = crate::views::accounts::account_choices(kind);
            let combo = find(content, "ad.account");
            unsafe {
                Rcombo_box_clear_items(combo);
                if choices.is_empty() {
                    Rcombo_box_add_item(combo, cstr("— (this type has no accounts)").as_ptr());
                }
                for (_, text) in &choices {
                    Rcombo_box_add_item(combo, cstr(text).as_ptr());
                }
                let at = if keep { choices.iter().position(|(id, _)| *id == home).unwrap_or(0) } else { 0 };
                Rcombo_box_set_selected(combo, at as i32);
                Rwidget_set_enabled(combo, !choices.is_empty() as i32);
            }
            *account_ids.borrow_mut() = choices.into_iter().map(|(id, _)| id).collect();
        }
    };
    fill_accounts(&kind, true);
    {
        // (the callback lives as long as the app: a few bytes for each dialog opened)
        unsafe extern "C" fn type_changed(_combo: Rid, index: std::os::raw::c_int, data: *mut std::ffi::c_void) {
            let f = &*(data as *const Box<dyn Fn(i32)>);
            f(index);
        }
        let original = kind.clone();
        let on_type: Box<dyn Fn(i32)> = Box::new(move |i| {
            let k = TYPES.get(i.max(0) as usize).map(|t| t.key).unwrap_or("");
            fill_accounts(k, k == original);
        });
        unsafe { Rcombo_box_set_changed_callback(find(content, "ad.type"), Some(type_changed), Box::into_raw(Box::new(on_type)) as *mut std::ffi::c_void) };
    }
    // a folder (or a file of it) dropped on the dialog: the agent's folder, and its name when there is none yet
    crate::views::workspace::lively::on_drop(content, move |e| {
        use crate::views::workspace::lively;
        if !lively::may_carry_files(e) {
            return false;
        }
        if e.phase == R_DROP_DROPPED {
            let Some(first) = lively::files_of(e).into_iter().next() else { return false };
            let p = Path::new(&first);
            let dir = if p.nx_is_dir() { p.to_path_buf() } else { p.parent().map(Path::to_path_buf).unwrap_or_default() };
            ui::set_input_text(find(content, "ad.folder"), &dir.to_string_lossy());
            let name = find(content, "ad.name");
            if ui::input_text(name).trim().is_empty() {
                ui::set_input_text(name, dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default().as_str());
            }
            ui::set_text(find(content, "ad.error"), "");
        }
        true
    });
    for field in ["ad.name", "ad.folder"] {
        ui::on_text_committed(find(content, field), |_| unsafe { Raction_fire(cstr("ad.save").as_ptr(), R_INVALID_ID) });
    }
    crate::rt::on("ad.browse", move || {
        let d = find(content, "ad.folder");
        let start = ui::input_text(d);
        if let Some(path) = crate::views::pick_folder("Folder of the agent", &start) {
            ui::set_input_text(d, &path);
            let name = find(content, "ad.name");
            if ui::input_text(name).trim().is_empty() {
                ui::set_input_text(name, Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default().as_str());
            }
        }
    });
    crate::rt::on("ad.save", move || {
        let get = |n: &str| ui::input_text(find(content, n)).trim().to_string();
        let folder = get("ad.folder").trim_matches('"').to_string();
        let err = find(content, "ad.error");
        if folder.is_empty() {
            return ui::set_text(err, "Folder is required.");
        }
        if !Path::new(&folder).is_absolute() {
            return ui::set_text(err, "Folder must be an absolute path, e.g. /home/me/projects/my-app");
        }
        if !Path::new(&folder).nx_is_dir() {
            return ui::set_text(err, &format!("Folder does not exist: {folder}"));
        }
        let name = {
            let n = get("ad.name");
            if n.is_empty() { Path::new(&folder).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Agent".into()) } else { n }
        };
        let kind = TYPES[unsafe { Rcombo_box_get_selected(find(content, "ad.type")) }.max(0) as usize].key;
        let shell_i = unsafe { Rcombo_box_get_selected(find(content, "ad.shell")) };
        let shell = if shell_i <= 0 { "default" } else { SHELLS[(shell_i - 1) as usize].key };
        let checked = |n: &str| unsafe { Rcheckbox_is_checked(find(content, n)) } != 0;
        let id = id_owned.clone();
        let mut data = match id.as_deref().and_then(|id| app::with(|a| a.agent(id))) {
            Some(a) => a.0,
            None => agents::new_agent(&name, &folder, kind),
        };
        data["name"] = json!(name);
        data["folder"] = json!(folder);
        data["type"] = json!(kind);
        data["command"] = json!(get("ad.command"));
        data["args"] = json!(get("ad.args"));
        data["shell"] = json!(shell);
        data["runAs"] = json!(get("ad.runas"));
        data["resume"] = json!(checked("ad.resume"));
        data["autoStart"] = json!(checked("ad.auto"));
        let aid = data["id"].as_str().unwrap_or("").to_string();
        // the account chosen ("" follows the default): applied after the save, so that a running agent whose account
        // changed is started again with it
        let picked = account_ids.borrow().get(unsafe { Rcombo_box_get_selected(find(content, "ad.account")) }.max(0) as usize).cloned();
        let had = data.get("account").and_then(|x| x.as_str()).unwrap_or("").to_string();
        app::with(|a| {
            a.store.put("agents", &aid, &data);
            a.reload_agents();
        });
        if let Some(picked) = picked.filter(|p| *p != had) {
            crate::views::accounts::set_agent_account(&aid, &picked);
        }
        crate::views::close_dialog(1);
        crate::views::toast(&if id.is_some() { format!("Saved {name}") } else { format!("{name} joined the office") });
        crate::views::workspace::render_list();
    });
    // registered as the open dialog: Cancel, Esc and a save close it (close_dialog)
    crate::views::run_dialog_widget(content);
}
