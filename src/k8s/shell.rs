//! The Terminal tab: `kubectl exec -it` shells in pods' containers, one tab each, in the embedded terminal.
use super::cli;
use super::menu::{self, T_TERM};
use super::model::{self, Row};
use super::state::{self, w};
use crate::term::{Launch, Session, State, TermView};
use crate::ui::{self, esc, find};
use crate::views::services::linux::widgets as lw;
use raven::*;
use std::cell::RefCell;
use std::rc::Rc;

struct Term {
    title: String,
    command: String,
    content: Rid,
    view: Rc<TermView>,
}

thread_local! {
    static TERMS: RefCell<Vec<Term>> = const { RefCell::new(Vec::new()) };
}

pub fn build() {
    let tabs = w("t-tabs");
    ui::on_tab_close(tabs, |_, content| {
        let t = TERMS.with(|t| {
            let mut t = t.borrow_mut();
            let i = t.iter().position(|x| x.content == content)?;
            Some(t.remove(i))
        });
        if let Some(t) = t {
            if let Some(s) = t.view.session() {
                s.stop();
            }
        }
        crate::rt::later(0.0, render);
        true
    });
    ui::on_tab_changed(tabs, |_| render());
    crate::rt::on_arg("k8s.t", |a, _| {
        let Some(view) = active().map(|t| t.1) else { return };
        match a {
            "stop" => {
                if let Some(s) = view.session() {
                    s.stop();
                }
                render();
            }
            "copy" => {
                if !view.copy() {
                    crate::views::toast("Select some text in the terminal first.");
                }
            }
            "paste" => view.paste(&ui::clipboard_get()),
            _ => {}
        }
    });
    render();
}

fn active() -> Option<(String, Rc<TermView>, String)> {
    let tabs = w("t-tabs");
    let i = unsafe { Rtab_view_get_active(tabs) };
    if i < 0 {
        return None;
    }
    let content = unsafe { Rtab_view_get_tab(tabs, i) };
    TERMS.with(|t| t.borrow().iter().find(|x| x.content == content).map(|x| (x.title.clone(), x.view.clone(), x.command.clone())))
}

pub fn render() {
    let n = TERMS.with(|t| t.borrow().len());
    ui::visible(w("t-empty"), n == 0);
    ui::visible(w("t-head"), n > 0);
    let Some((title, view, command)) = active() else { return };
    ui::set_text(w("t-title"), &title);
    let (label, class) = match view.session().map(|s| (s.state(), *s.exit_code.lock())) {
        Some((State::Running, _)) => ("connected".to_string(), "good"),
        Some((State::Stopping, _)) => ("stopping…".to_string(), "dim"),
        Some((State::Exited, Some(c))) if c != 0 => (format!("exited ({c})"), "bad"),
        _ => ("ended".to_string(), "muted"),
    };
    ui::set_text(w("t-status"), &format!("{label} · {command}"));
    ui::set_attr(w("t-status"), "Class", class);
    lw::enable(w("t-stop"), view.session().is_some_and(|s| s.is_live()));
}

/// Every second while the menu shows: the state of the shell shown.
pub fn tick() {
    if menu::active_tab() == T_TERM {
        render();
    }
}

/// Asks for the container (when there are several) and the command, then opens the shell.
pub fn open(pod: &Row) {
    let info = model::pod_info(&pod.raw);
    if info.status != "Running" && !info.status.starts_with("Init") {
        crate::views::toast_error(&format!("{} is {}: a shell needs a running container.", pod.name, info.status));
        return;
    }
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="{}">
  <VBox Spacing="10">
    <Label Text="Shell in {}" TextSize="16" Wrap="true"/>
    <Label Class="dim" Text="Container"/>
    <ComboBox Name="k8s.sh-container"/>
    <Label Class="dim" Text="Command (empty: bash when the image has it, else sh)"/>
    <TextInput Name="k8s.sh-command" Placeholder="e.g. /bin/ash"/>
    <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Name="k8s.sh-cancel" Text="Cancel"/><Button Name="k8s.sh-ok" Text="Open shell" Style="Primary"/></HBox>
  </VBox>
</Border>"#,
        lw::fit_width(440.0),
        esc(&pod.name)
    );
    let chosen: Rc<RefCell<Option<(String, String)>>> = Rc::new(RefCell::new(None));
    let c2 = chosen.clone();
    let containers = info.containers.clone();
    if containers.len() <= 1 {
        start(pod, containers.first().map(|s| s.as_str()).unwrap_or(""), "");
        return;
    }
    lw::run(&xml, move |c| {
        let combo = find(c, "k8s.sh-container");
        state::combo_set(combo, &containers, 0);
        lw::on_click(find(c, "k8s.sh-cancel"), move || lw::close(c, 0));
        let cs = containers.clone();
        lw::on_click(find(c, "k8s.sh-ok"), move || {
            let i = state::combo_get(combo).max(0) as usize;
            *c2.borrow_mut() = Some((cs.get(i).cloned().unwrap_or_default(), ui::input_text(find(c, "k8s.sh-command"))));
            lw::close(c, 1);
        });
    });
    let picked = chosen.borrow().clone();
    if let Some((container, command)) = picked {
        start(pod, &container, &command);
    }
}

fn start(pod: &Row, container: &str, command: &str) {
    let Some(k) = state::kubectl() else { return };
    let args = cli::exec(&pod.name, &pod.namespace, container, command);
    let argv = k.argv(&args);
    let tabs = w("t-tabs");
    let content = widget_from_xml(r#"<Custom Clip="true"/>"#);
    let title = if container.is_empty() { pod.name.clone() } else { format!("{} ({container})", pod.name) };
    let launch = Launch {
        program: argv[0].clone(),
        args: argv[1..].to_vec(),
        cwd: crate::store::home().to_string_lossy().into_owned(),
        env: Vec::new(),
        banner: format!("\x1b[2m$ {}\x1b[0m\r\n", cli::shell_line(&argv)),
    };
    match Session::spawn(launch, 120, 32) {
        Ok(s) => {
            unsafe {
                Rtab_view_add_tab(tabs, cstr(&title).as_ptr(), content);
                Rtab_view_set_tab_closable(tabs, content, 1);
            }
            let view = TermView::new(content);
            view.attach(Some(s));
            TERMS.with(|t| t.borrow_mut().push(Term { title, command: if command.trim().is_empty() { "bash (or sh)".into() } else { command.trim().to_string() }, content, view: view.clone() }));
            unsafe { Rtab_view_show_tab(tabs, content) };
            menu::select_tab(T_TERM);
            render();
            view.focus();
        }
        Err(e) => {
            unsafe { Rwidget_destroy(content) };
            crate::views::toast_error(&e);
        }
    }
}

/// Ends every shell (Neximus quits).
pub fn stop_all() {
    let views: Vec<Rc<TermView>> = TERMS.with(|t| t.borrow().iter().map(|x| x.view.clone()).collect());
    for v in views {
        if let Some(s) = v.session() {
            s.stop();
        }
    }
}
