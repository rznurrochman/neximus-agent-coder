//! Settings › Version › Check for updates (src/update.rs): asks GitHub for the newest release only when clicked,
//! shows it with its notes, and on "Update now" (confirmed in a dialog) downloads, checks and installs it; the
//! progress shows here until the installer closes Neximus and opens the new version.
use crate::rt;
use crate::ui::{self, esc};
use crate::update::{self, Check, Release};
use raven::*;
use std::cell::RefCell;

thread_local! {
    static LAST: RefCell<Option<Check>> = const { RefCell::new(None) };
    static TICK: RefCell<Option<Rid>> = const { RefCell::new(None) };
}

fn w(name: &str) -> Rid {
    ui::find(crate::app::window(), name)
}

pub fn bind() {
    rt::on("set.update-check", check);
    rt::on("set.update-go", || {
        rt::later(0.0, confirm_install);
    });
    rt::on("set.update-cancel", update::cancel_install);
}

fn check() {
    let box_ = w("set.update");
    if box_ == R_INVALID_ID {
        return;
    }
    ui::visible(box_, true);
    ui::clear(box_);
    ui::add_xml(box_, r#"<Label Class="dim" Text="Asking GitHub for the newest release…"/>"#);
    crate::views::rowfx::spin(crate::app::window(), "set.update-check", "Checking…");
    std::thread::spawn(|| {
        let c = update::check();
        rt::post(move || {
            crate::views::rowfx::spun("set.update-check", c.error.is_none());
            LAST.with(|l| *l.borrow_mut() = Some(c));
            render();
        });
    });
}

fn render() {
    let box_ = w("set.update");
    if box_ == R_INVALID_ID {
        return;
    }
    ui::clear(box_);
    let Some(c) = LAST.with(|l| l.borrow().clone()) else { return };
    if let Some(p) = update::install_state() {
        return render_progress(box_, &p);
    }
    if let Some(e) = &c.error {
        ui::add_xml(box_, &format!(r#"<Label Class="bad" Wrap="true" Text="{}"/>"#, esc(e)));
        return;
    }
    let Some(r) = &c.latest else { return };
    if !c.newer {
        ui::add_xml(box_, &format!(r#"<Label Class="good" Wrap="true" Text="{}"/>"#, esc(&format!("\u{2713}  Neximus {} is the newest version.", c.current))));
        return;
    }
    let size = r.asset("appimage").map(|a| format!(" · {} MB", a.size >> 20)).unwrap_or_default();
    let date = r.published.get(..10).unwrap_or("");
    let mut xml = format!(
        r#"<VBox Spacing="6"><Label Text="{}" TextSize="15" Wrap="true"/><Label Class="dim" Wrap="true" Text="{}"/>"#,
        esc(&format!("Neximus {} is available", r.version)),
        esc(&format!("You have {}. Released {date}{size}.", c.current))
    );
    if !r.notes.trim().is_empty() {
        xml += &format!(r#"<Expander Title="What is new" Expanded="false"><Label Markdown="true" Wrap="true" Selectable="true" Text="{}" Slot.Padding="0,6,0,0"/></Expander>"#, esc(r.notes.trim()));
    }
    let page = if r.url.is_empty() { update::RELEASES_PAGE.to_string() } else { r.url.clone() };
    let page_btn = format!(r#"<Button Text="Release page" Style="Flat" OnClicked="open:{}"/>"#, esc(&page));
    let buttons = match update::cannot_install() {
        None => r#"<Button Text="&#xf019; Update now" Style="Primary" Tooltip="Downloads it, checks it, backs up your data, then Neximus closes and opens the new version" OnClicked="set.update-go"/>"#.to_string() + &page_btn,
        Some(why) => format!(r#"<Label Class="muted" Wrap="true" Text="{}"/>{page_btn}"#, esc(&why)),
    };
    xml += &format!(r#"<WrapBox Spacing="8">{buttons}</WrapBox></VBox>"#);
    ui::add_xml(box_, &xml);
}

fn render_progress(box_: Rid, p: &update::Progress) {
    let (cls, mut text) = match p.stage.as_str() {
        "failed" => ("bad", p.text.clone()),
        _ => ("dim", p.text.clone()),
    };
    if let Some(e) = &p.error {
        text = format!("{text} {e}");
    }
    let bar = match (p.stage.as_str(), p.percent) {
        ("download", Some(pc)) => format!(r#"<ProgressBar Value="{}" Height="6"/>"#, pc as f32 / 100.0),
        ("download" | "verify" | "install", None) => r#"<ProgressBar Indeterminate="true" Height="6"/>"#.to_string(),
        _ => String::new(),
    };
    let cancel = if p.stage == "download" { r#"<Button Text="Cancel" OnClicked="set.update-cancel"/>"# } else { "" };
    let again = if p.stage == "failed" { r#"<Button Text="Try again" OnClicked="set.update-check"/>"# } else { "" };
    ui::add_xml(box_, &format!(r#"<VBox Spacing="6"><Label Class="{cls}" Wrap="true" Text="{}"/>{bar}<WrapBox Spacing="8">{cancel}{again}</WrapBox></VBox>"#, esc(&text)));
}

fn confirm_install() {
    let Some(r): Option<Release> = LAST.with(|l| l.borrow().as_ref().and_then(|c| c.latest.clone())) else { return };
    let size = r.asset("appimage").map(|a| a.size >> 20).unwrap_or(0);
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="{w}">
  <VBox Spacing="10">
    <Label Text="{title}" TextSize="17" Wrap="true"/>
    <Label Wrap="true" Text="{a}"/>
    <Label Class="dim" Wrap="true" Text="{b}"/>
    <Label Class="muted" Wrap="true" Text="{c}"/>
    <WrapBox Spacing="8" Slot.HAlign="Right"><Button Text="Cancel" OnClicked="dialog.cancel"/><Button Text="Update now" Style="Primary" OnClicked="dialog.ok"/></WrapBox>
  </VBox>
</Border>"#,
        w = crate::remote::dialogs::width(520.0),
        title = esc(&format!("Update to Neximus {}?", r.version)),
        a = esc(&format!("Neximus downloads the new version ({size} MB) and checks it against the release's SHA-256 sums.")),
        b = esc("Then your data is backed up, the new version checks that it can read it, and Neximus closes and opens again. Agents keep running in the terminal daemon."),
        c = esc("Unsaved files in the editors: save them first."),
    );
    let (res, _) = crate::views::run_dialog(&xml);
    if res != 1 {
        return;
    }
    if let Err(e) = update::start_install(r) {
        crate::views::toast_error(&e);
        return;
    }
    // follow the progress until it ends (the installer closes Neximus itself)
    TICK.with(|t| {
        if t.borrow().is_none() {
            *t.borrow_mut() = Some(rt::every(0.4, || {
                render();
                let going = update::install_state().is_some_and(|p| matches!(p.stage.as_str(), "download" | "verify" | "install"));
                if !going {
                    TICK.with(|t| *t.borrow_mut() = None);
                }
                going
            }));
        }
    });
    render();
}
