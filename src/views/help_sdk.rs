//! The Android SDK Manager of Help › Dependencies (ui/help_sdk.xml): it takes the place of the dependency list (its
//! button in the tab's header and on the Android SDK / emulator cards; Back returns). Like Android Studio's: SDK
//! Platforms by Android version (platform, sources, system images, add-ons), SDK Tools (build-tools, NDK side by side,
//! CMake, platform-tools, the command-line tools, the emulator, extras), with "Show package details" (off: one row per
//! Android version / per tool, on: every package and version); Updates ("Update all"), Licences (their texts, accept),
//! Settings (SDK location, channel, proxy, plain HTTP). A tick installs, an untick removes, "Update to" updates; the
//! bar under the list sums them up and Apply confirms the plan (dependencies added, download size, warnings, the
//! licences to accept with their text) before ONE sdkmanager job runs it. The jobs show above the list with their
//! progress and Cancel; the list is read again when one ends.
//!
//! The work is `vmcore::avd::pkgs` (src/vms/avd/pkgs.rs, shared with the server's /api/deps/android*): its listing
//! blocks (sdkmanager, the disk), so it runs in a thread here.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::*;
use crate::views::vms::vmcore::avd::{self as avdcore, avds, jobs, pkgs, SdkInfo};
use pkgs::{Licence, Listing, Package, Plan};

const TAB_PLATFORMS: usize = 0;
const TAB_TOOLS: usize = 1;
const TAB_UPDATES: usize = 2;
const TAB_LICENCES: usize = 3;
const TAB_SETTINGS: usize = 4;
/// Package rows drawn at most (a search narrows the rest).
const MAX_ROWS: usize = 400;
const PROXIES: [&str; 3] = ["none", "http", "socks"];

#[derive(Default)]
struct Sm {
    /// the SDK Manager is shown instead of the dependency list
    open: bool,
    tab: usize,
    details: bool,
    show_obsolete: bool,
    /// the search, lower case
    query: String,
    sdk: Option<SdkInfo>,
    listing: Option<Listing>,
    loading: bool,
    /// the wanted state of the packages whose tick changed: true = installed
    ticks: HashMap<String, bool>,
    /// installed packages ticked for their update
    updates: HashSet<String>,
    /// jobs started here, and the ones seen running: their end is told and the list read again
    watched: HashSet<String>,
    running: HashSet<String>,
    jobs_sig: String,
    /// XML that Raven refused (the self-check counts them)
    xml_errors: usize,
}

thread_local! {
    static SM: RefCell<Sm> = RefCell::new(Sm::default());
    static WIDTH_HOOKED: Cell<bool> = const { Cell::new(false) };
}

fn sm<R>(f: impl FnOnce(&mut Sm) -> R) -> R {
    SM.with(|s| f(&mut s.borrow_mut()))
}

fn narrow() -> bool {
    st(|s| s.narrow).unwrap_or_else(|| crate::views::settings::local::widgets::window_size().0 < NARROW)
}

fn checked(cb: Rid) -> bool {
    unsafe { Rcheckbox_is_checked(cb) != 0 }
}

fn valid(id: Rid) -> bool {
    id != R_INVALID_ID && unsafe { Rwidget_is_valid(id) } != 0
}

fn set_checked(name: &str, on: bool) {
    let cb = w(name);
    if valid(cb) && checked(cb) != on {
        unsafe { Rcheckbox_set_checked(cb, on as i32) };
    }
}

/// Adds XML to a host; a mistake is counted (the self-check reports it).
fn add(host: Rid, xml: &str) {
    if ui::add_xml(host, xml) == R_INVALID_ID {
        sm(|s| s.xml_errors += 1);
    }
}

fn chip(text: &str, cls: &str) -> String {
    format!(r#"<Border Class="chip" Padding="7,0" Slot.VAlign="Center"><Label Class="{cls}" Text="{}" TextSize="10"/></Border>"#, esc(text))
}

// ---------- for help.rs ----------

/// Builds the view into its host (after Help itself was built: the first time and after a language switch).
pub(super) fn build(l: &str) {
    let host = w("help.sdk");
    if host == R_INVALID_ID {
        return;
    }
    let r = widget_from_xml(&ui_xml("help_sdk.xml", l));
    if r == R_INVALID_ID {
        return;
    }
    unsafe { Rwidget_add_child(host, r) };
    ui::on_text_changed(w("help.sdk.q"), |q| {
        sm(|s| s.query = q.trim().to_lowercase());
        render_list();
    });
    let (q, details, obsolete) = sm(|s| (s.query.clone(), s.details, s.show_obsolete));
    if !q.is_empty() {
        ui::set_input_text(w("help.sdk.q"), &q);
    }
    set_checked("help.sdk.details", details);
    set_checked("help.sdk.obsolete", !obsolete);
    if !WIDTH_HOOKED.with(|h| h.replace(true)) {
        // the search box fits a phone
        crate::views::responsive::on_width(|width| {
            let q = w("help.sdk.q");
            if valid(q) {
                ui::set_attr(q, "Width", &format!("{:.0}", (width - 72.0).clamp(160.0, 260.0)));
            }
        });
    }
    let open = sm(|s| s.open);
    show_page(open);
    if open {
        render();
    }
}

/// Shows the SDK Manager in the Dependencies tab (its list read the first time).
pub(super) fn open() {
    sm(|s| s.open = true);
    show_page(true);
    if sm(|s| s.listing.is_none() && !s.loading) {
        load(false);
    }
    render();
}

/// Back to the dependency list.
pub(super) fn close() {
    sm(|s| s.open = false);
    show_page(false);
}

fn show_page(open: bool) {
    ui::visible(w("help.deps.page"), !open);
    ui::visible(w("help.sdk"), open);
}

/// Every half second (help.rs): the jobs' progress; one that ended is told and the packages are read again.
pub(super) fn tick() {
    let list = pkgs::jobs();
    let sig = format!("{:?}", list.iter().map(|j| (&j.id, j.percent, &j.text, j.done)).collect::<Vec<_>>());
    if sm(|s| s.jobs_sig == sig) {
        return;
    }
    let ended: Vec<jobs::JobInfo> = sm(|s| {
        s.jobs_sig = sig;
        let mut v = Vec::new();
        for j in &list {
            if !j.done {
                s.running.insert(j.id.clone());
            } else if s.running.remove(&j.id) | s.watched.remove(&j.id) {
                v.push(j.clone());
            }
        }
        v
    });
    if sm(|s| s.open) {
        render_jobs(&lang());
    }
    if ended.is_empty() {
        return;
    }
    let l = lang();
    for j in &ended {
        match (&j.error, j.cancelled) {
            (_, true) => crate::views::toast(&fill(t(&l, "sdk.job.cancelled"), &[("t", &j.title)])),
            (Some(e), _) => crate::views::toast_error(&format!("{}: {e}", j.title)),
            (None, _) => crate::views::motion::toast_ok(&fill(t(&l, "sdk.job.done"), &[("t", &j.title)])),
        }
    }
    load(false);
    recheck_deps();
}

/// The Android items of Dependencies are checked again (an install or a new SDK location changes them).
fn recheck_deps() {
    let list: Vec<&'static Dep> = ["android-sdk", "android-emulator"].iter().filter_map(|k| deps::dep(k)).collect();
    check_some(Some(list), None);
}

// ---------- loading ----------

/// Reads the SDK and its packages in a thread (`refresh`: sdkmanager is asked again, not its list of the day).
fn load(refresh: bool) {
    if headless() || sm(|s| s.loading) {
        return;
    }
    sm(|s| s.loading = true);
    if refresh {
        crate::views::rowfx::spin(root(), "help.sdk.reload", tr("sdk.loading"));
    }
    render();
    std::thread::spawn(move || {
        let sdk = avdcore::detect();
        let l = pkgs::list(&sdk, refresh);
        rt::post(move || {
            sm(|s| {
                s.loading = false;
                // the ticks that still change something
                s.ticks.retain(|p, want| l.packages.iter().any(|x| x.path == *p && x.installed.is_empty() == *want));
                s.updates.retain(|p| l.packages.iter().any(|x| x.path == *p && x.update));
                s.sdk = Some(sdk);
                s.listing = Some(l);
            });
            crate::views::rowfx::spun("help.sdk.reload", true);
            render();
        });
    });
}

// ---------- rendering ----------

pub(super) fn render() {
    if !sm(|s| s.open) || w("help.sdk.list") == R_INVALID_ID {
        return;
    }
    let l = lang();
    render_head(&l);
    render_jobs(&l);
    render_list();
}

fn age(secs: u64, l: &str) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let d = now.saturating_sub(secs);
    if d < 90 {
        t(l, "sdk.age.now").to_string()
    } else if d < 5400 {
        fill(t(l, "sdk.age.min"), &[("n", &(d / 60).to_string())])
    } else {
        fill(t(l, "sdk.age.h"), &[("n", &(d / 3600).to_string())])
    }
}

/// Where the SDK is, the updates, the tabs, the note when sdkmanager cannot be used, which controls the tab has.
fn render_head(l: &str) {
    let (tab, listing, loading) = sm(|s| (s.tab, s.listing.as_ref().map(|x| (x.sdk_root.clone(), x.listed_at, x.note.clone(), x.can_manage, x.packages.iter().filter(|p| p.update).count())), s.loading));
    let mut whre = match &listing {
        Some((root, at, ..)) => format!("{} · {}", fill(t(l, "sdk.where"), &[("p", root)]), if *at > 0 { fill(t(l, "sdk.listed"), &[("t", &age(*at, l))]) } else { t(l, "sdk.listed.none").to_string() }),
        None => String::new(),
    };
    if loading {
        whre = if whre.is_empty() { t(l, "sdk.loading").to_string() } else { format!("{whre} · {}", t(l, "sdk.loading")) };
    }
    ui::set_text(w("help.sdk.where"), &whre);
    let updates = listing.as_ref().map(|x| x.4).unwrap_or(0);
    ui::visible(w("help.sdk.upd-chip"), updates > 0);
    ui::set_text(w("help.sdk.upd-count"), &fill(t(l, "sdk.updates.chip"), &[("n", &updates.to_string())]));
    ui::set_text(w("help.sdk.tab-2"), &if updates > 0 { fill(t(l, "sdk.tab.updates.n"), &[("n", &updates.to_string())]) } else { t(l, "sdk.tab.updates").to_string() });
    for i in 0..5 {
        ui::set_attr(w(&format!("help.sdk.tab-{i}")), "Style", if i == tab { "Primary" } else { "Default" });
    }
    let packages = tab <= TAB_UPDATES;
    ui::visible(w("help.sdk.filters"), packages);
    ui::visible(w("help.sdk.details"), tab <= TAB_TOOLS);
    ui::visible(w("help.sdk.obsolete"), tab <= TAB_TOOLS);
    let (note, manage) = listing.as_ref().map(|x| (x.2.clone(), x.3)).unwrap_or_default();
    let show_note = !note.is_empty() && tab != TAB_SETTINGS;
    ui::visible(w("help.sdk.note"), show_note);
    ui::set_text(w("help.sdk.note-text"), &note);
    ui::set_attr(w("help.sdk.note-text"), "Class", if manage { "warn" } else { "bad" });
    ui::visible(w("help.sdk.note-btns"), !manage);
    update_bar();
}

fn job_xml(j: &jobs::JobInfo, l: &str) -> String {
    let (cls, text) = match &j.error {
        Some(e) => (if j.cancelled { "dim" } else { "bad" }, e.clone()),
        None if j.done => ("good", if j.text.is_empty() { "Done".to_string() } else { j.text.clone() }),
        None => ("dim", j.text.clone()),
    };
    let bar = if !j.done { format!(r#"<ProgressBar Value="{:.3}" Slot.VAlign="Center" Slot.Fill="1"/>"#, j.percent.map(|p| p as f32 / 100.0).unwrap_or(0.02)) } else { r#"<Spacer Slot.Fill="1"/>"#.to_string() };
    let pct = match (j.done, j.percent) {
        (false, Some(p)) => format!(r#"<Label Class="mono" Text="{p}%" Slot.VAlign="Center"/>"#),
        _ => String::new(),
    };
    let button = if j.done {
        format!(r#"<Button Text="&#xf00d;" Style="Flat" Width="28" Tooltip="{}" OnClicked="help.sdk-job-close:{}"/>"#, esc(t(l, "sdk.job.close")), esc(&j.id))
    } else {
        format!(r#"<Button Text="{}" Style="Flat" Class="danger" OnClicked="help.sdk-job-cancel:{}"/>"#, esc(t(l, "plan.cancel")), esc(&j.id))
    };
    format!(
        r#"<Border Class="card" Padding="10,8"><VBox Spacing="4"><Label Text="{}" TextSize="13" Wrap="true"/><HBox Spacing="6">{bar}{pct}{button}</HBox><Label Class="{cls}" Wrap="true" Text="{}"/></VBox></Border>"#,
        esc(&j.title),
        esc(&text)
    )
}

fn render_jobs(l: &str) {
    let host = w("help.sdk.jobs");
    if host == R_INVALID_ID {
        return;
    }
    let list = pkgs::jobs();
    ui::clear(host);
    ui::visible(host, !list.is_empty());
    for j in &list {
        add(host, &job_xml(j, l));
    }
}

/// What the list shows: a snapshot of the state.
struct View {
    l: String,
    listing: Listing,
    ticks: HashMap<String, bool>,
    updates: HashSet<String>,
    words: Vec<String>,
    show_obsolete: bool,
    details: bool,
    narrow: bool,
}

impl View {
    fn wanted(&self, p: &Package) -> bool {
        self.ticks.get(&p.path).copied().unwrap_or(!p.installed.is_empty())
    }
    fn shown(&self, p: &Package) -> bool {
        if !self.show_obsolete && p.obsolete && p.installed.is_empty() {
            return false;
        }
        if self.words.is_empty() {
            return true;
        }
        let hay = format!("{} {} {} api {}", p.path, p.name, p.android_name, p.api).to_lowercase();
        self.words.iter().all(|x| hay.contains(x.as_str()))
    }
    fn manage(&self) -> bool {
        self.listing.can_manage
    }
}

fn render_list() {
    let host = w("help.sdk.list");
    if host == R_INVALID_ID || !sm(|s| s.open) {
        return;
    }
    let l = lang();
    let (tab, listing, loading) = sm(|s| (s.tab, s.listing.clone(), s.loading));
    if tab == TAB_SETTINGS {
        // the form keeps what is typed in it while the rest is drawn again
        if valid(w("help.sdk.set.path")) {
            return;
        }
        ui::clear(host);
        let s = listing.as_ref().map(|x| x.settings.clone()).unwrap_or_else(pkgs::settings);
        let root = listing.as_ref().map(|x| x.sdk_root.clone()).unwrap_or_default();
        add(host, &settings_xml(&l, &s, &root));
        return;
    }
    let Some(listing) = listing else {
        if loading {
            crate::views::motion::skeleton(host, 6);
        } else {
            ui::clear(host);
        }
        return;
    };
    ui::clear(host);
    let v = sm(|s| View {
        l: l.clone(),
        ticks: s.ticks.clone(),
        updates: s.updates.clone(),
        words: s.query.split_whitespace().map(String::from).collect(),
        show_obsolete: s.show_obsolete,
        details: s.details,
        narrow: narrow(),
        listing,
    });
    if v.listing.packages.is_empty() && tab != TAB_LICENCES {
        add(host, &format!(r#"<Label Class="muted" Wrap="true" Text="{}"/>"#, esc(t(&l, "sdk.empty"))));
        return;
    }
    match tab {
        TAB_PLATFORMS => render_platforms(host, &v),
        TAB_TOOLS => render_tools(host, &v),
        TAB_UPDATES => render_updates(host, &v),
        _ => render_licences(host, &v),
    }
}

/// The status of one package: (text, class).
fn status(p: &Package, l: &str) -> (String, &'static str) {
    if p.update {
        (fill(t(l, "sdk.st.update"), &[("a", &p.installed), ("b", &p.available)]), "warn")
    } else if !p.installed.is_empty() {
        (format!("{} {}", t(l, "sdk.st.installed"), p.installed), "good")
    } else {
        (t(l, "sdk.st.not").to_string(), "muted")
    }
}

/// Its size: on disk when installed, else the download.
fn size(p: &Package) -> String {
    match (p.installed.is_empty(), p.disk, p.download) {
        (false, Some(d), _) => pkgs::human(d),
        (true, _, Some(d)) => pkgs::human(d),
        _ => String::new(),
    }
}

fn chips_of(p: &Package, l: &str) -> String {
    let mut c = String::new();
    if p.obsolete {
        c += &chip(t(l, "sdk.obsolete"), "warn");
    }
    if p.channel > 0 {
        c += &chip(pkgs::CHANNELS[(p.channel as usize).min(3)], "dim");
    }
    c
}

fn tick_xml(p: &Package, v: &View) -> String {
    format!(
        r#"<Checkbox Name="help.sdk.cb:{path}" Checked="{on}" Enabled="{en}" Tooltip="{tip}" OnChanged="help.sdk-tick:{path}" Slot.VAlign="Center"/>"#,
        path = esc(&p.path),
        on = v.wanted(p),
        en = v.manage(),
        tip = esc(t(&v.l, "sdk.tick.tip"))
    )
}

fn update_xml(p: &Package, v: &View, with_text: bool) -> String {
    if !p.update {
        return String::new();
    }
    let text = if with_text { fill(t(&v.l, "sdk.update-to"), &[("v", &p.available)]) } else { String::new() };
    format!(
        r#"<Checkbox Name="help.sdk.up:{path}" Text="{}" Checked="{}" Enabled="{}" Tooltip="{}" OnChanged="help.sdk-upd:{path}" Slot.VAlign="Center"/>"#,
        esc(&text),
        v.updates.contains(&p.path),
        v.manage(),
        esc(&fill(t(&v.l, "sdk.update-to"), &[("v", &p.available)])),
        path = esc(&p.path)
    )
}

/// One package as a line of a group (details on): tick, name and path, status, size, "Update to".
fn pkg_line(p: &Package, v: &View) -> String {
    let (st, cls) = status(p, &v.l);
    let chips = chips_of(p, &v.l);
    let (name, path, size) = (esc(&p.name), esc(&p.path), esc(&size(p)));
    let st = esc(&st);
    if v.narrow {
        format!(
            r#"<HBox Spacing="8">{tick}<VBox Spacing="2" Slot.Fill="1"><Label Text="{name}" Wrap="true"/><Label Class="mono muted" TextSize="11" Text="{path}" Clip="true"/><WrapBox Spacing="8"><Label Class="{cls}" Text="{st}" Slot.VAlign="Center"/><Label Class="dim" Text="{size}" Slot.VAlign="Center"/>{chips}</WrapBox>{upd}</VBox></HBox>"#,
            tick = tick_xml(p, v),
            upd = update_xml(p, v, true)
        )
    } else {
        format!(
            r#"<HBox Spacing="10">{tick}<VBox Spacing="1" Slot.Fill="1" Slot.VAlign="Center"><WrapBox Spacing="8"><Label Text="{name}" Slot.VAlign="Center"/>{chips}</WrapBox><Label Class="mono muted" TextSize="11" Text="{path}" Clip="true"/></VBox><VBox Spacing="2" Slot.VAlign="Center"><Label Class="{cls}" Text="{st}"/>{upd}</VBox><Label Class="dim" Text="{size}" MinWidth="72" TextAlign="Right" Slot.VAlign="Center"/></HBox>"#,
            tick = tick_xml(p, v),
            upd = update_xml(p, v, true)
        )
    }
}

/// One row standing for a group (details off): the tick of its main package, the group's title and state.
fn group_row(title: &str, sub: &str, main: &Package, state: (String, &'static str), v: &View) -> String {
    let chips = chips_of(main, &v.l);
    let (title, sub, size, st) = (esc(title), esc(sub), esc(&size(main)), esc(&state.0));
    let cls = state.1;
    let body = if v.narrow {
        format!(r#"<VBox Spacing="2" Slot.Fill="1"><WrapBox Spacing="8"><Label Text="{title}" TextSize="14" Slot.VAlign="Center"/>{chips}</WrapBox><Label Class="dim" Wrap="true" Text="{sub}"/><WrapBox Spacing="8"><Label Class="{cls}" Text="{st}" Slot.VAlign="Center"/><Label Class="dim" Text="{size}" Slot.VAlign="Center"/></WrapBox>{upd}</VBox>"#, upd = update_xml(main, v, true))
    } else {
        format!(
            r#"<VBox Spacing="2" Slot.Fill="1" Slot.VAlign="Center"><WrapBox Spacing="8"><Label Text="{title}" TextSize="14" Slot.VAlign="Center"/>{chips}</WrapBox><Label Class="dim" Wrap="true" Text="{sub}"/></VBox><VBox Spacing="2" Slot.VAlign="Center"><Label Class="{cls}" Text="{st}"/>{upd}</VBox><Label Class="dim" Text="{size}" MinWidth="72" TextAlign="Right" Slot.VAlign="Center"/>"#,
            upd = update_xml(main, v, true)
        )
    };
    format!(r#"<Border Class="card" Padding="10,8"><HBox Spacing="10">{tick}{body}</HBox></Border>"#, tick = tick_xml(main, v))
}

/// A group with every package of it (details on): its title and how many are installed, then a line per package.
fn group_card(title: &str, members: &[&Package], v: &View, drawn: &mut usize) -> String {
    let inst = members.iter().filter(|p| !p.installed.is_empty()).count();
    let tag = if inst > 0 { chip(&fill(t(&v.l, "sdk.st.partly"), &[("n", &inst.to_string()), ("m", &members.len().to_string())]), "good") } else { String::new() };
    let mut lines = String::new();
    for p in members.iter().filter(|p| v.shown(p)) {
        if *drawn >= MAX_ROWS {
            break;
        }
        *drawn += 1;
        lines += &pkg_line(p, v);
    }
    format!(r#"<Border Class="card" Padding="10,8"><VBox Spacing="8"><WrapBox Spacing="8"><Label Text="{}" TextSize="15" Slot.VAlign="Center"/>{tag}</WrapBox>{lines}</VBox></Border>"#, esc(title))
}

fn more_xml(n: usize, l: &str) -> String {
    format!(r#"<Label Class="muted" Wrap="true" Text="{}"/>"#, esc(&fill(t(l, "sdk.more"), &[("n", &n.to_string())])))
}

/// Groups in the order they first appear.
fn group_by<'a>(pkgs: impl Iterator<Item = &'a Package>, key: impl Fn(&Package) -> String) -> Vec<(String, Vec<&'a Package>)> {
    let mut groups: Vec<(String, Vec<&'a Package>)> = Vec::new();
    for p in pkgs {
        let k = key(p);
        match groups.iter_mut().find(|g| g.0 == k) {
            Some(g) => g.1.push(p),
            None => groups.push((k, vec![p])),
        }
    }
    groups
}

fn api_title(p: &Package, l: &str) -> String {
    let api = fill(t(l, "sdk.api"), &[("a", &p.api)]);
    if p.android_name.is_empty() || p.android_name == p.api {
        api
    } else {
        format!("{} · {api}", p.android_name)
    }
}

/// The state of a group: its main package, else how many of it are installed.
fn group_state(main: &Package, members: &[&Package], l: &str) -> (String, &'static str) {
    let inst = members.iter().filter(|p| !p.installed.is_empty()).count();
    if !main.installed.is_empty() {
        status(main, l)
    } else if inst > 0 {
        (fill(t(l, "sdk.st.partly"), &[("n", &inst.to_string()), ("m", &members.len().to_string())]), "dim")
    } else {
        status(main, l)
    }
}

fn render_platforms(host: Rid, v: &View) {
    let groups = group_by(v.listing.packages.iter().filter(|p| p.tab == "platforms"), |p| p.api.clone());
    let groups: Vec<_> = groups.into_iter().filter(|g| g.1.iter().any(|p| v.shown(p))).collect();
    if groups.is_empty() {
        return add(host, &format!(r#"<Label Class="muted" Text="{}"/>"#, esc(t(&v.l, "sdk.none"))));
    }
    let mut drawn = 0;
    for (n, (_, members)) in groups.iter().enumerate() {
        if drawn >= MAX_ROWS {
            add(host, &more_xml(groups.len() - n, &v.l));
            break;
        }
        let title = api_title(members[0], &v.l);
        if v.details {
            add(host, &group_card(&title, members, v, &mut drawn));
        } else {
            // the platform stands for its Android version (else the first package of it)
            let main = members.iter().find(|p| p.kind == "platform").or_else(|| members.iter().find(|p| v.shown(p))).copied().unwrap_or(members[0]);
            let rev = if main.available.is_empty() { &main.installed } else { &main.available };
            let mut sub = format!("{} · {}", main.name, fill(t(&v.l, "sdk.rev"), &[("r", rev)]));
            if members.len() > 1 {
                sub += &format!(" · {}", fill(t(&v.l, "sdk.st.partly"), &[("n", &members.iter().filter(|p| !p.installed.is_empty()).count().to_string()), ("m", &members.len().to_string())]));
            }
            drawn += 1;
            add(host, &group_row(&title, &sub, main, group_state(main, members, &v.l), v));
        }
    }
}

fn tool_key(p: &Package) -> String {
    match p.kind.as_str() {
        "build-tools" | "ndk" | "cmake" | "cmdline-tools" | "platform-tools" | "emulator" => p.kind.clone(),
        _ => p.path.clone(),
    }
}

fn tool_order(kind: &str) -> u8 {
    match kind {
        "build-tools" => 0,
        "ndk" => 1,
        "cmake" => 2,
        "cmdline-tools" => 3,
        "emulator" => 4,
        "platform-tools" => 5,
        "extra" => 6,
        _ => 7,
    }
}

fn tool_title(p: &Package) -> String {
    match p.kind.as_str() {
        "build-tools" => "Android SDK Build-Tools".into(),
        "ndk" => "NDK (Side by side)".into(),
        "cmake" => "CMake".into(),
        "cmdline-tools" => "Android SDK Command-line Tools".into(),
        "platform-tools" => "Android SDK Platform-Tools".into(),
        "emulator" => "Android Emulator".into(),
        _ => p.name.clone(),
    }
}

fn version(p: &Package) -> &str {
    if p.available.is_empty() {
        &p.installed
    } else {
        &p.available
    }
}

fn render_tools(host: Rid, v: &View) {
    let mut groups = group_by(v.listing.packages.iter().filter(|p| p.tab == "tools"), tool_key);
    groups.retain(|g| g.1.iter().any(|p| v.shown(p)));
    groups.sort_by_key(|g| tool_order(&g.1[0].kind));
    // newest first ("cmdline-tools;latest" before the numbered ones)
    for g in &mut groups {
        g.1.sort_by(|a, b| (b.path.ends_with(";latest"), pkgs::rev_key(version(b))).cmp(&(a.path.ends_with(";latest"), pkgs::rev_key(version(a)))));
    }
    if groups.is_empty() {
        return add(host, &format!(r#"<Label Class="muted" Text="{}"/>"#, esc(t(&v.l, "sdk.none"))));
    }
    let mut drawn = 0;
    for (n, (_, members)) in groups.iter().enumerate() {
        if drawn >= MAX_ROWS {
            add(host, &more_xml(groups.len() - n, &v.l));
            break;
        }
        let title = tool_title(members[0]);
        if v.details {
            add(host, &group_card(&title, members, v, &mut drawn));
            continue;
        }
        let main = members.iter().find(|p| v.shown(p)).copied().unwrap_or(members[0]);
        let mut sub = format!("{} · {}", main.name, fill(t(&v.l, "sdk.rev"), &[("r", version(main))]));
        if members.len() > 1 {
            sub += &format!(" · {}", fill(t(&v.l, "sdk.versions"), &[("n", &members.len().to_string())]));
        }
        // the newest is not installed but older versions are: which ones
        let others: Vec<&str> = members.iter().filter(|p| p.path != main.path && !p.installed.is_empty()).map(|p| p.installed.as_str()).collect();
        let state = if main.installed.is_empty() && !others.is_empty() {
            let mut shown: Vec<&str> = others.iter().take(3).copied().collect();
            if others.len() > 3 {
                shown.push("…");
            }
            (fill(t(&v.l, "sdk.st.others"), &[("v", &shown.join(", "))]), "dim")
        } else {
            status(main, &v.l)
        };
        drawn += 1;
        add(host, &group_row(&title, &sub, main, state, v));
    }
}

fn render_updates(host: Rid, v: &View) {
    let all: Vec<&Package> = v.listing.packages.iter().filter(|p| p.update).collect();
    if all.is_empty() {
        return add(host, &format!(r#"<Border Class="card" Padding="12,10"><Label Class="good" Wrap="true" Text="{}"/></Border>"#, esc(t(&v.l, "sdk.uptodate"))));
    }
    add(
        host,
        &format!(
            r#"<Border Class="card" Padding="12,10"><VBox Spacing="8"><Label Class="dim" Wrap="true" Text="{}"/><WrapBox Spacing="8"><Button Text="{}" Style="Primary" Enabled="{m}" OnClicked="help.sdk-update-all"/><Button Text="{}" Enabled="{m}" OnClicked="help.sdk-tick-updates"/></WrapBox></VBox></Border>"#,
            esc(t(&v.l, "sdk.updates.note")),
            esc(&fill(t(&v.l, "sdk.update-all"), &[("n", &all.len().to_string())])),
            esc(t(&v.l, "sdk.tick-all")),
            m = v.manage()
        ),
    );
    let mut lines = String::new();
    for p in all.iter().filter(|p| v.shown(p)).take(MAX_ROWS) {
        let (st, _) = status(p, &v.l);
        let (name, path, st, size) = (esc(&p.name), esc(&p.path), esc(&st), esc(&p.download.map(pkgs::human).unwrap_or_default()));
        lines += &if v.narrow {
            format!(r#"<HBox Spacing="8">{upd}<VBox Spacing="2" Slot.Fill="1"><Label Text="{name}" Wrap="true"/><Label Class="mono muted" TextSize="11" Text="{path}" Clip="true"/><WrapBox Spacing="8"><Label Class="warn" Text="{st}"/><Label Class="dim" Text="{size}"/></WrapBox></VBox></HBox>"#, upd = update_xml(p, v, false))
        } else {
            format!(r#"<HBox Spacing="10">{upd}<VBox Spacing="1" Slot.Fill="1" Slot.VAlign="Center"><Label Text="{name}"/><Label Class="mono muted" TextSize="11" Text="{path}" Clip="true"/></VBox><Label Class="warn" Text="{st}" Slot.VAlign="Center"/><Label Class="dim" Text="{size}" MinWidth="72" TextAlign="Right" Slot.VAlign="Center"/></HBox>"#, upd = update_xml(p, v, false))
        };
    }
    if lines.is_empty() {
        return add(host, &format!(r#"<Label Class="muted" Text="{}"/>"#, esc(t(&v.l, "sdk.none"))));
    }
    add(host, &format!(r#"<Border Class="card" Padding="10,8"><VBox Spacing="8">{lines}</VBox></Border>"#));
}

fn licence_text_xml(lic: &Licence, l: &str) -> String {
    if lic.text.is_empty() {
        format!(r#"<Label Class="muted" Wrap="true" Text="{}"/>"#, esc(t(l, "sdk.lic.notext")))
    } else {
        format!(r#"<Border Class="chip" Padding="8,6" Slot.Padding="0,6,0,0"><Label Class="mono" Wrap="true" Selectable="true" Text="{}"/></Border>"#, esc(&lic.text))
    }
}

fn render_licences(host: Rid, v: &View) {
    let lics = &v.listing.licences;
    let pending = lics.iter().filter(|x| !x.accepted).count();
    let head = if lics.is_empty() {
        t(&v.l, "sdk.lic.none")
    } else if pending == 0 {
        t(&v.l, "sdk.lic.all-ok")
    } else {
        t(&v.l, "sdk.lic.note")
    };
    let button = if pending > 0 { format!(r#"<Button Text="{}" Style="Primary" Enabled="{}" OnClicked="help.sdk-accept" Slot.HAlign="Left"/>"#, esc(t(&v.l, "sdk.lic.accept-all")), v.manage()) } else { String::new() };
    add(host, &format!(r#"<Border Class="card" Padding="12,10"><VBox Spacing="8"><Label Class="{}" Wrap="true" Text="{}"/>{button}</VBox></Border>"#, if pending == 0 && !lics.is_empty() { "good" } else { "dim" }, esc(head)));
    for lic in lics {
        let tag = if lic.accepted { chip(t(&v.l, "sdk.lic.accepted"), "good") } else { chip(t(&v.l, "sdk.lic.pending"), "warn") };
        let users = v.listing.packages.iter().filter(|p| p.licence == lic.id).count();
        add(
            host,
            &format!(
                r#"<Border Class="card" Padding="10,8"><VBox Spacing="6"><WrapBox Spacing="8"><Label Class="mono" Text="{}" TextSize="13" Slot.VAlign="Center"/>{tag}<Label Class="muted" Text="{}" Slot.VAlign="Center"/></WrapBox><Expander Title="{}" Expanded="false">{}</Expander></VBox></Border>"#,
                esc(&lic.id),
                esc(&fill(t(&v.l, "sdk.lic.used"), &[("n", &users.to_string())])),
                esc(t(&v.l, "sdk.lic.text")),
                licence_text_xml(lic, &v.l)
            ),
        );
    }
}

fn field(label: &str, inner: &str, hint: &str) -> String {
    let hint = if hint.is_empty() { String::new() } else { format!(r#"<Label Class="muted" Wrap="true" Text="{}"/>"#, esc(hint)) };
    format!(r#"<VBox Spacing="4"><Label Text="{}" TextSize="14"/>{inner}{hint}</VBox>"#, esc(label))
}

fn settings_xml(l: &str, s: &pkgs::Settings, root: &str) -> String {
    let path = field(
        t(l, "sdk.set.path"),
        &format!(r#"<HBox Spacing="6"><TextInput Name="help.sdk.set.path" Text="{}" Placeholder="{}" Slot.Fill="1"/><Button Text="{}" OnClicked="help.sdk-pick"/></HBox>"#, esc(&s.sdk_path), esc(root), esc(t(l, "sdk.set.choose"))),
        &fill(t(l, "sdk.set.path.hint"), &[("p", root)]),
    );
    let channel = field(t(l, "sdk.set.channel"), &format!(r#"<ComboBox Name="help.sdk.set.channel" Items="{}" Selected="{}" Width="200" Slot.HAlign="Left"/>"#, pkgs::CHANNELS.join("|"), s.channel.min(3)), t(l, "sdk.set.channel.hint"));
    let pi = PROXIES.iter().position(|p| *p == s.proxy).unwrap_or(0);
    let port = if s.proxy_port > 0 { s.proxy_port.to_string() } else { String::new() };
    let proxy = field(
        t(l, "sdk.set.proxy"),
        &format!(
            r#"<WrapBox Spacing="8"><ComboBox Name="help.sdk.set.proxy" Items="{}|HTTP|SOCKS" Selected="{pi}" Width="150"/><TextInput Name="help.sdk.set.host" Text="{}" Placeholder="{}" Width="220"/><TextInput Name="help.sdk.set.port" Text="{port}" Placeholder="{}" Width="90"/></WrapBox><Checkbox Name="help.sdk.set.nohttps" Text="{}" Checked="{}"/>"#,
            esc(t(l, "sdk.set.proxy.none")),
            esc(&s.proxy_host),
            esc(t(l, "sdk.set.host")),
            esc(t(l, "sdk.set.port")),
            esc(t(l, "sdk.set.nohttps")),
            s.no_https
        ),
        "",
    );
    format!(
        r#"<Border Class="card" Padding="14"><VBox Spacing="14">{path}{channel}{proxy}<Label Name="help.sdk.set.err" Class="bad" Wrap="true" Text="" Visibility="Collapsed"/><Button Text="{}" Style="Primary" OnClicked="help.sdk-save" Slot.HAlign="Left"/></VBox></Border>"#,
        esc(t(l, "sdk.set.save"))
    )
}

// ---------- the ticks and the bar ----------

/// What the ticks change: (to install, to remove), in the listing's order.
fn changes() -> (Vec<String>, Vec<String>) {
    sm(|s| {
        let Some(l) = &s.listing else { return (Vec::new(), Vec::new()) };
        let mut install = Vec::new();
        let mut remove = Vec::new();
        for p in &l.packages {
            match s.ticks.get(&p.path) {
                Some(true) if p.installed.is_empty() => install.push(p.path.clone()),
                Some(false) if !p.installed.is_empty() => remove.push(p.path.clone()),
                _ if p.update && s.updates.contains(&p.path) => install.push(p.path.clone()),
                _ => {}
            }
        }
        (install, remove)
    })
}

fn update_bar() {
    let label = w("help.sdk.summary");
    if label == R_INVALID_ID {
        return;
    }
    let l = lang();
    let (install, remove) = changes();
    let (download, unknown, frees, manage) = sm(|s| {
        let Some(x) = &s.listing else { return (0, 0, 0, false) };
        let find = |p: &str| x.packages.iter().find(|y| y.path == p);
        let download: u64 = install.iter().filter_map(|p| find(p).and_then(|y| y.download)).sum();
        let unknown = install.iter().filter(|p| find(p).is_none_or(|y| y.download.is_none())).count();
        let frees: u64 = remove.iter().filter_map(|p| find(p).and_then(|y| y.disk)).sum();
        (download, unknown, frees, x.can_manage)
    });
    let text = if install.is_empty() && remove.is_empty() {
        t(&l, "sdk.bar.none").to_string()
    } else {
        let mut parts = Vec::new();
        if !install.is_empty() {
            let size = if unknown > 0 { format!("{} + ?", pkgs::human(download)) } else { pkgs::human(download) };
            parts.push(fill(t(&l, "sdk.bar.install"), &[("n", &install.len().to_string()), ("s", &size)]));
        }
        if !remove.is_empty() {
            parts.push(fill(t(&l, "sdk.bar.remove"), &[("m", &remove.len().to_string()), ("f", &pkgs::human(frees))]));
        }
        parts.join(" · ")
    };
    ui::set_text(label, &text);
    ui::set_attr(label, "Class", if install.is_empty() && remove.is_empty() { "muted" } else { "" });
    let any = !install.is_empty() || !remove.is_empty();
    // (on a phone the bar comes once something is ticked)
    ui::visible(w("help.sdk.bar"), sm(|s| s.tab) <= TAB_UPDATES && (any || !narrow()));
    ui::set_attr(w("help.sdk.apply"), "Enabled", if any && manage { "true" } else { "false" });
    ui::set_attr(w("help.sdk.reset"), "Enabled", if any { "true" } else { "false" });
}

fn package(path: &str) -> Option<Package> {
    sm(|s| s.listing.as_ref().and_then(|l| l.packages.iter().find(|p| p.path == path).cloned()))
}

/// A package's tick: installed wanted or not (an untick also drops its update).
fn set_tick(path: &str, on: bool) {
    let Some(p) = package(path) else { return };
    let installed = !p.installed.is_empty();
    sm(|s| {
        if on == installed {
            s.ticks.remove(path);
        } else {
            s.ticks.insert(path.to_string(), on);
        }
        if !on {
            s.updates.remove(path);
        }
    });
    if !on {
        set_checked(&format!("help.sdk.up:{path}"), false);
    }
    update_bar();
}

/// A package's "Update to" (it keeps the package: a removal ticked before is undone).
fn set_update(path: &str, on: bool) {
    let Some(p) = package(path) else { return };
    if !p.update {
        return;
    }
    sm(|s| {
        if on {
            s.updates.insert(path.to_string());
            s.ticks.remove(path);
        } else {
            s.updates.remove(path);
        }
    });
    if on {
        set_checked(&format!("help.sdk.cb:{path}"), true);
    }
    update_bar();
}

// ---------- the dialogs ----------

fn name_of(l: &Listing, path: &str) -> String {
    l.packages.iter().find(|p| p.path == path).map(|p| p.name.clone()).filter(|n| !n.is_empty() && n != path).unwrap_or_default()
}

fn plan_items(l: &Listing, paths: &[String], removal: bool) -> String {
    let mut rows = String::new();
    for path in paths {
        let p = l.packages.iter().find(|x| &x.path == path);
        let size = p.and_then(|p| if removal { p.disk } else { p.download }).map(pkgs::human).unwrap_or_default();
        let name = name_of(l, path);
        let name = if name.is_empty() { String::new() } else { format!(r#"<Label Text="{}" Wrap="true"/>"#, esc(&name)) };
        let upd = match p {
            Some(p) if !removal && p.update => format!(r#"<Label Class="warn" Text="{}"/>"#, esc(&format!("{} \u{2192} {}", p.installed, p.available))),
            _ => String::new(),
        };
        rows += &format!(r#"<HBox Spacing="8"><VBox Spacing="1" Slot.Fill="1">{name}<Label Class="mono muted" TextSize="11" Text="{}" Wrap="true"/>{upd}</VBox><Label Class="dim" Text="{}" Slot.VAlign="Center"/></HBox>"#, esc(path), esc(&size));
    }
    rows
}

fn licences_xml(lics: &[Licence], l: &str) -> String {
    let mut x = format!(r#"<Label Class="warn" Wrap="true" Text="{}"/>"#, esc(t(l, "sdk.plan.licences")));
    for lic in lics {
        x += &format!(r#"<Expander Title="{}" Expanded="{}">{}</Expander>"#, esc(&lic.id), lics.len() == 1, licence_text_xml(lic, l));
    }
    x
}

/// The confirmation of a plan: what is installed (and added for it), removed, the sizes, the warnings, the licences
/// with their text; with licences, OK waits for "I accept".
fn plan_xml(p: &Plan, listing: &Listing, title: &str, l: &str) -> String {
    let mut body = String::new();
    let section = |head: String, rows: String| format!(r#"<VBox Spacing="6"><Label Text="{}" TextSize="14"/><VBox Spacing="6" Slot.Padding="8,0,0,0">{rows}</VBox></VBox>"#, esc(&head));
    if !p.install.is_empty() {
        body += &section(fill(t(l, "sdk.plan.install"), &[("n", &p.install.len().to_string())]), plan_items(listing, &p.install, false));
    }
    if !p.also.is_empty() {
        body += &section(fill(t(l, "sdk.plan.also"), &[("n", &p.also.len().to_string())]), plan_items(listing, &p.also, false));
    }
    if !p.remove.is_empty() {
        body += &section(fill(t(l, "sdk.plan.remove"), &[("n", &p.remove.len().to_string())]), plan_items(listing, &p.remove, true));
    }
    let mut sizes = Vec::new();
    if !p.install.is_empty() {
        let mut d = fill(t(l, "sdk.plan.download"), &[("s", &pkgs::human(p.download))]);
        if p.unknown_sizes > 0 {
            d += &format!(" + {}", fill(t(l, "sdk.plan.unknown"), &[("n", &p.unknown_sizes.to_string())]));
        }
        sizes.push(d);
    }
    if !p.remove.is_empty() {
        sizes.push(fill(t(l, "sdk.plan.frees"), &[("s", &pkgs::human(p.frees))]));
    }
    if !sizes.is_empty() {
        body += &format!(r#"<Label Class="mono" Wrap="true" Text="{}"/>"#, esc(&sizes.join(" · ")));
    }
    for warn in &p.warnings {
        body += &format!(r#"<Label Class="warn" Wrap="true" Text="{}"/>"#, esc(&format!("\u{f071}  {warn}")));
    }
    if !p.licences.is_empty() {
        body += &licences_xml(&p.licences, l);
    }
    body += &format!(r#"<Label Class="muted" Wrap="true" Text="{}"/>"#, esc(t(l, "sdk.plan.job")));
    dialog_xml(title, &body, !p.licences.is_empty(), t(l, "sdk.apply"), l)
}

fn dialog_xml(title: &str, body: &str, accept: bool, go: &str, l: &str) -> String {
    let accept_box = if accept { format!(r#"<Checkbox Name="help.sdk.plan.accept" Text="{}"/>"#, esc(t(l, "sdk.plan.accept"))) } else { String::new() };
    format!(
        r#"<Border Class="dialog panel" Padding="18" Width="{w}">
  <VBox Spacing="10">
    <Label Text="{title}" TextSize="17" Wrap="true"/>
    <ScrollBox MaxHeight="{h}"><VBox Spacing="10" Slot.Padding="0,0,10,0">{body}</VBox></ScrollBox>
    {accept_box}
    <WrapBox Spacing="8" Slot.HAlign="Right"><Button Text="{cancel}" OnClicked="dialog.cancel"/><Button Name="help.sdk.plan.ok" Text="{go}" Style="Primary" OnClicked="dialog.ok" Enabled="{en}"/></WrapBox>
  </VBox>
</Border>"#,
        w = crate::remote::dialogs::width(640.0),
        h = crate::remote::dialogs::height(720.0) - 170.0,
        title = esc(title),
        cancel = esc(t(l, "plan.cancel")),
        go = esc(go),
        en = !accept,
    )
}

/// Runs a confirmation; true for OK (with "I accept" ticked when it has one).
fn confirm(xml: &str, accept: bool) -> bool {
    let content = widget_from_xml(xml);
    if content == R_INVALID_ID {
        return false;
    }
    let agreed = Rc::new(Cell::new(!accept));
    if accept {
        let ok = find(content, "help.sdk.plan.ok");
        let a = agreed.clone();
        ui::on_check(find(content, "help.sdk.plan.accept"), move |on| {
            a.set(on);
            ui::set_attr(ok, "Enabled", if on { "true" } else { "false" });
        });
    }
    let r = crate::views::run_dialog_widget(content);
    r == 1 && agreed.get()
}

fn current() -> Option<(SdkInfo, Listing)> {
    sm(|s| Some((s.sdk.clone()?, s.listing.clone()?)))
}

fn started(r: Result<String, String>) {
    match r {
        Ok(id) => {
            sm(|s| {
                s.watched.insert(id);
                s.ticks.clear();
                s.updates.clear();
                s.jobs_sig.clear();
            });
            tick();
            render();
        }
        Err(e) => crate::views::toast_error(&e),
    }
}

/// Apply: the plan of the ticks, confirmed, as one job.
fn apply_ticks() {
    let Some((sdk, listing)) = current() else { return };
    let (install, remove) = changes();
    let p = match pkgs::plan(&listing, &install, &remove, &|x| avds::using_image(&sdk, x)) {
        Ok(p) => p,
        Err(e) => return crate::views::toast_error(&e),
    };
    let l = lang();
    if confirm(&plan_xml(&p, &listing, t(&l, "sdk.plan.title"), &l), !p.licences.is_empty()) {
        started(pkgs::apply(&sdk, install, remove, true));
    }
}

/// Update all: every update (their licences asked for first), as one `sdkmanager --update`.
fn update_all() {
    let Some((sdk, listing)) = current() else { return };
    let ups: Vec<String> = listing.packages.iter().filter(|p| p.update).map(|p| p.path.clone()).collect();
    if ups.is_empty() {
        return;
    }
    let p = match pkgs::plan(&listing, &ups, &[], &|x| avds::using_image(&sdk, x)) {
        Ok(p) => p,
        Err(e) => return crate::views::toast_error(&e),
    };
    let l = lang();
    if confirm(&plan_xml(&p, &listing, t(&l, "sdk.plan.update-title"), &l), !p.licences.is_empty()) {
        started(pkgs::update_all(&sdk, true));
    }
}

/// Accept all licences: their texts, "I accept", then `sdkmanager --licenses`.
fn accept_all() {
    let Some((sdk, listing)) = current() else { return };
    let pending: Vec<Licence> = listing.licences.iter().filter(|x| !x.accepted).cloned().collect();
    if pending.is_empty() {
        return;
    }
    let l = lang();
    if confirm(&dialog_xml(t(&l, "sdk.plan.lic-title"), &licences_xml(&pending, &l), true, t(&l, "sdk.lic.accept-all"), &l), true) {
        started(pkgs::accept_licences(&sdk));
    }
}

// ---------- the settings ----------

fn combo(name: &str) -> i32 {
    let c = w(name);
    if c == R_INVALID_ID {
        0
    } else {
        unsafe { Rcombo_box_get_selected(c) }.max(0)
    }
}

fn settings_error(e: &str) {
    let label = w("help.sdk.set.err");
    ui::set_text(label, e);
    ui::visible(label, !e.is_empty());
}

fn save_settings() {
    let l = lang();
    let path = ui::input_text(w("help.sdk.set.path")).trim().to_string();
    let proxy = PROXIES[(combo("help.sdk.set.proxy") as usize).min(2)].to_string();
    let port_text = ui::input_text(w("help.sdk.set.port")).trim().to_string();
    let port: u16 = match port_text.parse::<u16>() {
        Ok(p) if p > 0 => p,
        _ if port_text.is_empty() && proxy == "none" => 0,
        _ if proxy == "none" => 0,
        _ => return settings_error(t(&l, "sdk.set.badport")),
    };
    let p = std::path::Path::new(&path);
    // a folder that does not exist yet is allowed (sdkmanager makes it); its parent must exist
    if !path.is_empty() && p.is_absolute() && !p.nx_is_dir() && !p.parent().is_some_and(|d| d.nx_is_dir()) {
        return settings_error(t(&l, "sdk.set.nofolder"));
    }
    let s = pkgs::Settings {
        sdk_path: path,
        channel: (combo("help.sdk.set.channel") as u8).min(3),
        proxy,
        proxy_host: ui::input_text(w("help.sdk.set.host")).trim().to_string(),
        proxy_port: port,
        no_https: checked(w("help.sdk.set.nohttps")),
    };
    match pkgs::save_settings(&s) {
        Ok(()) => {
            settings_error("");
            crate::views::toast(t(&l, "sdk.set.saved"));
            sm(|x| {
                x.sdk = None;
                x.listing = None;
                x.ticks.clear();
                x.updates.clear();
            });
            load(false);
            recheck_deps();
        }
        Err(e) => settings_error(&e),
    }
}

fn pick_folder() {
    let input = w("help.sdk.set.path");
    let now = ui::input_text(input);
    let start = if now.trim().is_empty() { sm(|s| s.listing.as_ref().map(|l| l.sdk_root.clone())).unwrap_or_default() } else { now };
    let start = if std::path::Path::new(&start).nx_is_dir() { start } else { crate::store::home().to_string_lossy().into_owned() };
    if let Some(p) = crate::views::pick_folder(tr("sdk.set.pick"), &start) {
        ui::set_input_text(input, &p);
    }
}

// ---------- actions ----------

pub(super) fn bind_actions() {
    rt::on("help.sdk-back", close);
    rt::on_arg("help.sdk-tab", |i, _| {
        let i = i.parse::<usize>().unwrap_or(0).min(TAB_SETTINGS);
        sm(|s| s.tab = i);
        // (a fresh settings form)
        if i == TAB_SETTINGS {
            ui::clear(w("help.sdk.list"));
        }
        render();
        unsafe { Rscroll_box_set_offset(w("help.sdk.scroll"), 0.0, 0.0) };
    });
    // a checkbox (its state), or a scripted action (a toggle)
    rt::on_arg("help.sdk-details", |_, sender| {
        let on = if valid(sender) { checked(sender) } else { !sm(|s| s.details) };
        sm(|s| s.details = on);
        set_checked("help.sdk.details", on);
        render_list();
    });
    rt::on_arg("help.sdk-obsolete", |_, sender| {
        let hide = if valid(sender) { checked(sender) } else { sm(|s| s.show_obsolete) };
        sm(|s| s.show_obsolete = !hide);
        set_checked("help.sdk.obsolete", hide);
        render_list();
    });
    rt::on("help.sdk-reload", || load(true));
    rt::on_arg("help.sdk-tick", |path, sender| {
        let on = if valid(sender) { checked(sender) } else { !package(path).is_some_and(|p| sm(|s| s.ticks.get(path).copied()).unwrap_or(!p.installed.is_empty())) };
        set_tick(path, on);
    });
    rt::on_arg("help.sdk-upd", |path, sender| {
        let on = if valid(sender) { checked(sender) } else { !sm(|s| s.updates.contains(path)) };
        set_update(path, on);
    });
    rt::on("help.sdk-reset", || {
        sm(|s| {
            s.ticks.clear();
            s.updates.clear();
        });
        render_list();
        update_bar();
    });
    rt::on("help.sdk-apply", || {
        rt::later(0.0, apply_ticks);
    });
    rt::on("help.sdk-update-all", || {
        rt::later(0.0, update_all);
    });
    rt::on("help.sdk-tick-updates", || {
        sm(|s| {
            if let Some(l) = &s.listing {
                s.updates = l.packages.iter().filter(|p| p.update).map(|p| p.path.clone()).collect();
                for p in l.packages.iter().filter(|p| p.update) {
                    s.ticks.remove(&p.path);
                }
            }
        });
        render_list();
        update_bar();
    });
    rt::on("help.sdk-accept", || {
        rt::later(0.0, accept_all);
    });
    rt::on_arg("help.sdk-job-cancel", |id, _| {
        jobs::cancel(id);
        sm(|s| s.jobs_sig.clear());
        tick();
    });
    rt::on_arg("help.sdk-job-close", |id, _| {
        jobs::close(id);
        sm(|s| s.jobs_sig.clear());
        tick();
    });
    rt::on("help.sdk-save", save_settings);
    rt::on("help.sdk-pick", || {
        rt::later(0.0, pick_folder);
    });
}

// ---------- the headless self-check ----------

/// A made-up listing: platforms with sources and images, tools in several versions, an update, an obsolete add-on,
/// licences accepted and not.
fn sample() -> Listing {
    let pk = |path: &str, name: &str, installed: &str, available: &str| {
        let (kind, tab, api) = pkgs::classify(path);
        Package {
            path: path.into(),
            name: name.into(),
            kind: kind.into(),
            tab: tab.into(),
            android_name: if api.is_empty() { String::new() } else { format!("Android {api}") },
            api,
            installed: installed.into(),
            available: available.into(),
            update: pkgs::newer(available, installed) && !installed.is_empty(),
            disk: (!installed.is_empty()).then_some(3_000_000),
            download: Some(65_000_000),
            licence: "android-sdk-license".into(),
            ..Default::default()
        }
    };
    let mut packages = vec![
        pk("platforms;android-36", "Android SDK Platform 36", "1", "2"),
        pk("sources;android-36", "Sources for Android 36", "", "1"),
        pk("system-images;android-36;google_apis;x86_64", "Google APIs Intel x86_64 Atom System Image", "7", "7"),
        pk("platforms;android-35", "Android SDK Platform 35", "", "2"),
        pk("build-tools;36.1.0", "Android SDK Build-Tools 36.1", "", "36.1.0"),
        pk("build-tools;36.0.0", "Android SDK Build-Tools 36", "36.0.0", "36.0.0"),
        pk("ndk;28.2.13676358", "NDK (Side by side) 28.2.13676358", "", "28.2.13676358"),
        pk("cmdline-tools;latest", "Android SDK Command-line Tools (latest)", "19.0", "19.0"),
        pk("emulator", "Android Emulator", "36.1.9", "37.3.10"),
        pk("add-ons;addon-google_apis-google-10", "Google APIs", "", "2"),
    ];
    packages.last_mut().unwrap().obsolete = true;
    packages[4].channel = 1;
    Listing {
        packages,
        licences: vec![Licence { id: "android-sdk-license".into(), text: "Terms & <Conditions>".into(), accepted: true }, Licence { id: "android-sdk-preview-license".into(), text: String::new(), accepted: false }],
        listed_at: 1,
        note: "Java was not found: sdkmanager needs it.".into(),
        sdk_root: "/tmp/sdk".into(),
        sdk_exists: true,
        can_manage: false,
        ..Default::default()
    }
}

/// NEXIMUS_HELP_CHECK: every tab of the SDK Manager in both layouts, the plan, update and licence dialogs and a job
/// are built once from a made-up listing, so that Raven reports any XML mistake.
pub(super) fn self_check() {
    let listing = sample();
    let saved = sm(std::mem::take);
    sm(|s| {
        s.listing = Some(listing.clone());
        s.open = true;
        s.ticks.insert("platforms;android-35".into(), true);
        s.ticks.insert("build-tools;36.0.0".into(), false);
        s.updates.insert("emulator".into());
    });
    show_page(true);
    let mut drawn = 0;
    for tab in 0..=TAB_SETTINGS {
        for details in [false, true] {
            sm(|s| {
                s.tab = tab;
                s.details = details;
            });
            render();
            drawn += 1;
        }
    }
    let (install, remove) = changes();
    let p = pkgs::plan(&listing, &install, &remove, &|_| vec!["Pixel_9".to_string()]);
    let p = p.unwrap_or_else(|e| Plan { warnings: vec![e], ..Default::default() });
    let mut p = p;
    p.licences = listing.licences.clone();
    p.also = vec!["patcher;v4".into()];
    p.unknown_sizes = 1;
    for l in ["en", "id"] {
        for xml in [plan_xml(&p, &listing, t(l, "sdk.plan.title"), l), dialog_xml(t(l, "sdk.plan.lic-title"), &licences_xml(&listing.licences, l), true, t(l, "sdk.lic.accept-all"), l)] {
            let r = widget_from_xml(&xml);
            if r == R_INVALID_ID {
                sm(|s| s.xml_errors += 1);
            } else {
                unsafe { Rwidget_destroy(r) };
            }
        }
        let job = jobs::JobInfo { id: "x".into(), kind: "sdk-apply".into(), title: "Installing 2 SDK package(s)".into(), percent: Some(40), text: "Downloading…".into(), ..Default::default() };
        for j in [job.clone(), jobs::JobInfo { done: true, error: Some("Failed <here>".into()), ..job }] {
            let r = widget_from_xml(&job_xml(&j, l));
            if r == R_INVALID_ID {
                sm(|s| s.xml_errors += 1);
            } else {
                unsafe { Rwidget_destroy(r) };
            }
        }
    }
    let errors = sm(|s| s.xml_errors);
    println!(
        "help: sdk manager: {drawn} views, {} to install, {} to remove, plan {} B, {}",
        install.len(),
        remove.len(),
        p.download,
        if errors == 0 { "ok".to_string() } else { format!("{errors} XML ERROR(S)") }
    );
    sm(|s| *s = saved);
    show_page(false);
    if let Some(list) = Some(w("help.sdk.list")).filter(|x| *x != R_INVALID_ID) {
        ui::clear(list);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every text of the SDK Manager (here and in ui/help_sdk.xml) exists in both languages.
    #[test]
    fn texts_exist() {
        let re = regex::Regex::new(r#""((?:sdk|plan|pal)\.[a-z0-9.\-]+)""#).unwrap();
        // (dotted keys: the file's comment names "{{key}}" itself)
        let xml = regex::Regex::new(r"\{\{([a-z0-9\-]+\.[a-z0-9.\-]+)\}\}").unwrap();
        let src = include_str!("help_sdk.rs");
        let ui = include_str!("../../ui/help_sdk.xml");
        let keys: Vec<String> = re.captures_iter(src).chain(xml.captures_iter(ui)).map(|c| c[1].to_string()).collect();
        assert!(keys.len() > 40);
        for k in keys {
            assert!(!t("en", &k).is_empty() && !t("id", &k).is_empty(), "missing text {k}");
        }
    }

    /// Tools group by kind (extras by package), in Android Studio's order, newest version first.
    #[test]
    fn tool_groups() {
        let l = sample();
        let mut groups = group_by(l.packages.iter().filter(|p| p.tab == "tools"), tool_key);
        groups.sort_by_key(|g| tool_order(&g.1[0].kind));
        let keys: Vec<&str> = groups.iter().map(|g| g.0.as_str()).collect();
        assert_eq!(keys, ["build-tools", "ndk", "cmdline-tools", "emulator"]);
        let mut bt = groups[0].1.clone();
        bt.sort_by(|a, b| pkgs::rev_key(version(b)).cmp(&pkgs::rev_key(version(a))));
        assert_eq!(bt[0].path, "build-tools;36.1.0");
        let plat = group_by(l.packages.iter().filter(|p| p.tab == "platforms"), |p| p.api.clone());
        assert_eq!(plat.iter().map(|g| g.0.as_str()).collect::<Vec<_>>(), ["36", "35", "10"]);
        let main = plat[0].1[0];
        assert_eq!(main.kind, "platform");
        let (text, cls) = group_state(main, &plat[0].1, "en");
        assert_eq!((text.as_str(), cls), ("Update: 1 \u{2192} 2", "warn"));
        assert_eq!(group_state(plat[1].1[0], &plat[1].1, "en").0, "Not installed");
        assert_eq!(api_title(main, "en"), "Android 36 · API 36");
    }
}
