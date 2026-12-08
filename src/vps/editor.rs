//! The dialog of one step of a custom template: its name, id, order, kind, condition, repetition, ports, note, and
//! a command, a check ("already done") and a rollback for each distro family.
use super::distro::{Family, FAMILIES};
use super::template::{self, Step, StepKind, Var, STEP_KINDS};
use crate::remote::dialogs;
use crate::ui::{self, esc, find};
use raven::*;
use std::cell::RefCell;
use std::rc::Rc;

fn set_editor(ed: Rid, text: &str) {
    unsafe { Rtext_editor_set_text(ed, cstr(text).as_ptr()) };
}

/// Edits a step; None when cancelled. `taken`: the ids of the other steps. `check_only` builds the dialog without
/// showing it (the self-test).
pub fn edit_step(step: Step, vars: &[Var], taken: &[String], check_only: bool) -> Option<Step> {
    let kind_index = STEP_KINDS.iter().position(|k| k.1 == step.kind).unwrap_or(0);
    let names: Vec<String> = vars.iter().map(|v| format!("{{{{{}}}}}", v.key)).chain(template::DERIVED.iter().map(|d| format!("{{{{{}}}}}", d.0))).collect();
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="{width}">
 <ScrollBox MaxHeight="{height}">
  <VBox Spacing="8" Slot.Padding="0,0,10,0">
    <Label Text="Step" TextSize="18"/>
    <WrapBox Spacing="8">
      <VBox Spacing="3" MinWidth="260"><Label Class="dim" Text="Name (may use variables)"/><TextInput Name="vse.name" Text="{name}"/></VBox>
      <VBox Spacing="3" MinWidth="140"><Label Class="dim" Text="Id"/><TextInput Name="vse.id" Text="{id}"/></VBox>
      <VBox Spacing="3" Width="90"><Label Class="dim" Text="Order"/><TextInput Name="vse.order" Text="{order}"/></VBox>
      <VBox Spacing="3" MinWidth="160"><Label Class="dim" Text="Kind"/><ComboBox Name="vse.kind" Items="Commands|Test a new login (before a lock-down)|Lock-down (only after a passed test)" Selected="{kind}"/></VBox>
    </WrapBox>
    <WrapBox Spacing="8">
      <VBox Spacing="3" MinWidth="260"><Label Class="dim" Text="Runs when (e.g. firewall &amp;&amp; web_server == nginx; empty: always)"/><TextInput Name="vse.when" Text="{when}"/></VBox>
      <VBox Spacing="3" MinWidth="160"><Label Class="dim" Text="For each line of (a lines variable)"/><TextInput Name="vse.foreach" Text="{foreach}"/></VBox>
      <VBox Spacing="3" MinWidth="160"><Label Class="dim" Text="Ports it opens (report)"/><TextInput Name="vse.ports" Text="{ports}" Placeholder="80/tcp 443/tcp"/></VBox>
    </WrapBox>
    <VBox Spacing="3"><Label Class="dim" Text="Note"/><TextInput Name="vse.note" Text="{note}"/></VBox>
    <HBox Spacing="8"><Label Class="dim" Text="Commands for" Slot.VAlign="Center"/><ComboBox Name="vse.family" Items="{families}" Selected="0" Slot.Fill="1"/><Button Text="Copy to the other families" Style="Flat" OnClicked="rd:copyall"/></HBox>
    <Label Class="dim" Text="Command (runs as root with set -eo pipefail; empty: not needed on this family)"/>
    <TextEditor Name="vse.cmd" Height="150" LineNumbers="true" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12"/>
    <Label Class="dim" Text="Already done when this exits 0 (optional)"/>
    <TextEditor Name="vse.check" Height="54" LineNumbers="false" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12"/>
    <Label Class="dim" Text="Rollback (optional)"/>
    <TextEditor Name="vse.rollback" Height="54" LineNumbers="false" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12"/>
    <Label Class="muted" Wrap="true" Text="{vars}"/>
    <Label Name="vse.error" Class="bad" Wrap="true" Text=""/>
    <WrapBox Spacing="8" Slot.HAlign="Right"><Button Text="Cancel" OnClicked="rd:"/><Button Text="OK" Style="Primary" OnClicked="rd:ok"/></WrapBox>
  </VBox>
 </ScrollBox>
</Border>"#,
        width = dialogs::width(720.0),
        height = dialogs::height(780.0),
        name = esc(&step.name),
        id = esc(&step.id),
        order = step.order,
        kind = kind_index,
        when = esc(&step.when),
        foreach = esc(&step.foreach),
        ports = esc(&step.ports),
        note = esc(&step.note),
        families = FAMILIES.iter().map(|f| f.short()).collect::<Vec<_>>().join("|"),
        vars = esc(&format!("Variables: {}", names.join(" "))),
    );
    let content = widget_from_xml(&xml);
    if check_only {
        unsafe { Rwidget_destroy(content) };
        return None;
    }
    let f = move |n: &str| find(content, n);
    let work = Rc::new(RefCell::new(step.clone()));
    let fam = Rc::new(RefCell::new(Family::Debian));
    let show = {
        let work = work.clone();
        move |family: Family| {
            let s = work.borrow();
            set_editor(f("vse.cmd"), s.cmd.get(family));
            set_editor(f("vse.check"), s.check.get(family));
            set_editor(f("vse.rollback"), s.rollback.get(family));
        }
    };
    // what is typed for the family shown goes into the step
    let store = {
        let work = work.clone();
        let fam = fam.clone();
        move || {
            let family = *fam.borrow();
            let mut s = work.borrow_mut();
            let (c, k, r) = (ui::editor_text(f("vse.cmd")), ui::editor_text(f("vse.check")), ui::editor_text(f("vse.rollback")));
            if c != s.cmd.get(family) {
                s.ansible.clear(); // its Ansible tasks no longer match: shell tasks are made from the commands
            }
            s.cmd.set(family, c);
            s.check.set(family, k);
            s.rollback.set(family, r);
        }
    };
    show(Family::Debian);
    {
        let (store, show, fam) = (store.clone(), show.clone(), fam.clone());
        dialogs::on_combo(f("vse.family"), move |i| {
            store();
            let family = FAMILIES[i.clamp(0, 2) as usize];
            *fam.borrow_mut() = family;
            show(family);
        });
    }
    let out: Rc<RefCell<Option<Step>>> = Rc::new(RefCell::new(None));
    let o2 = out.clone();
    let taken = taken.to_vec();
    dialogs::run_content(content, move |value, c| match value {
        "" => dialogs::close(c, 0),
        "copyall" => {
            store();
            let family = *fam.borrow();
            let mut s = work.borrow_mut();
            for other in FAMILIES {
                let (a, b, r) = (s.cmd.get(family).to_string(), s.check.get(family).to_string(), s.rollback.get(family).to_string());
                s.cmd.set(other, a);
                s.check.set(other, b);
                s.rollback.set(other, r);
            }
            s.ansible.clear();
        }
        "ok" => {
            store();
            let mut s = work.borrow().clone();
            s.name = ui::input_text(f("vse.name")).trim().to_string();
            s.id = ui::input_text(f("vse.id")).trim().to_string();
            s.when = ui::input_text(f("vse.when")).trim().to_string();
            s.foreach = ui::input_text(f("vse.foreach")).trim().to_string();
            s.ports = ui::input_text(f("vse.ports")).trim().to_string();
            s.note = ui::input_text(f("vse.note")).trim().to_string();
            s.kind = STEP_KINDS.get(dialogs::combo_selected(f("vse.kind")).max(0) as usize).map(|k| k.1).unwrap_or(StepKind::Shell);
            let err = match ui::input_text(f("vse.order")).trim().parse::<i32>() {
                Err(_) => Some("The order is a number (the built-in steps use 10 to 94; hardening's lock-down is 90-94).".to_string()),
                Ok(o) => {
                    s.order = o;
                    if s.name.is_empty() {
                        Some("The step needs a name.".into())
                    } else if s.id.is_empty() || s.id.contains(char::is_whitespace) {
                        Some("The id has no spaces.".into())
                    } else if taken.contains(&s.id) {
                        Some(format!("Another step has the id {}.", s.id))
                    } else if let Err(e) = template::parse_when(&s.when) {
                        Some(format!("Runs when: {e}"))
                    } else if s.kind != StepKind::TestLogin && s.cmd.is_empty() {
                        Some("Write a command for at least one family.".into())
                    } else {
                        None
                    }
                }
            };
            match err {
                Some(e) => ui::set_text(f("vse.error"), &e),
                None => {
                    *o2.borrow_mut() = Some(s);
                    dialogs::close(c, 1);
                }
            }
        }
        _ => {}
    });
    let r = out.borrow_mut().take();
    r
}
