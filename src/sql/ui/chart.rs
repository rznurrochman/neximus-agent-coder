//! A chart of a result in a tab of its own: bar / line / area / pie / scatter, with the X column, one or more Y
//! columns, a series (group by) column and how repeated X values add up (sum / average / count / min / max). It is
//! painted on a Custom widget, shows the value under the mouse, and exports as PNG (what the window shows, or drawn
//! by chartdraw's rasteriser) or SVG.
use super::kit;
use super::Tab;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::sql::sqlcore::{Cat, Col, Value};
use raven::*;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::rc::Rc;

#[path = "chartdraw.rs"]
pub mod chartdraw;
use chartdraw::{Agg, ChartKind, Config, Model, Palette, Scene, Shape};

struct St {
    cfg: Config,
    model: Result<Model, String>,
    scene: Scene,
    size: (f32, f32),
    dirty: bool,
    hover: Option<(f32, f32)>,
}

pub struct ChartTab {
    id: String,
    title: String,
    root: Rid,
    canvas: Rid,
    columns: Vec<Col>,
    rows: Vec<Vec<Value>>,
    st: RefCell<St>,
}

thread_local! {
    static TABS: RefCell<HashMap<String, Rc<ChartTab>>> = RefCell::new(HashMap::new());
    static FONT: Cell<Rid> = const { Cell::new(R_INVALID_ID) };
}

fn tab(id: &str) -> Option<Rc<ChartTab>> {
    TABS.with(|m| m.borrow().get(id).cloned())
}

fn font() -> Rid {
    FONT.with(|f| {
        if f.get() == R_INVALID_ID {
            let path = crate::ui_dir().join("fonts/JetBrainsMono-Regular.ttf");
            let mut id = unsafe { Rfont_create_from_file(cstr(&path.to_string_lossy()).as_ptr()) };
            if id == R_INVALID_ID {
                id = unsafe { Rfont_get_monospace() };
            }
            f.set(id);
        }
        f.get()
    })
}

/// The colours of the theme in use: its surface and inks, the categorical steps for light or dark.
fn palette() -> Palette {
    let t = kit::theme;
    let text = t(R_COLOR_TEXT);
    let sep = t(R_COLOR_SEPARATOR);
    Palette { surface: t(R_COLOR_INPUT), text, muted: t(R_COLOR_TEXT_DISABLED), grid: (sep.0, sep.1, sep.2, 0.55), axis: sep, series: chartdraw::series_colors(ui::app_is_dark()) }
}

fn init_actions() {
    thread_local! { static DONE: Cell<bool> = const { Cell::new(false) }; }
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    let bind = |name: &str, f: fn(&Rc<ChartTab>, &str)| {
        rt::on_arg(name, move |arg, _| {
            let (id, rest) = arg.split_once('|').unwrap_or((arg, ""));
            if let Some(t) = tab(id) {
                f(&t, rest);
            }
        });
    };
    bind("sqlch.png", |t, _| t.export("png"));
    bind("sqlch.svg", |t, _| t.export("svg"));
    bind("sqlch.copy", |t, _| {
        ui::clipboard_set(&t.svg_text());
        crate::views::toast("Copied the chart as SVG");
    });
}

/// The X and Y columns a chart starts with: X the first column that is not a number (or the first), Y the first
/// number column besides it.
fn defaults(columns: &[Col], rows: &[Vec<Value>]) -> (usize, Vec<usize>) {
    let numeric = |c: usize| columns[c].cat == Cat::Num || (!rows.is_empty() && rows.iter().take(50).all(|r| r[c].is_null() || chartdraw::num_of(&r[c]).is_some()) && rows.iter().take(50).any(|r| !r[c].is_null()));
    let x = (0..columns.len()).find(|&c| !numeric(c)).unwrap_or(0);
    let y = (0..columns.len()).filter(|&c| c != x && numeric(c)).take(1).collect();
    (x, y)
}

impl ChartTab {
    pub fn new(title: &str, columns: Vec<Col>, rows: Vec<Vec<Value>>) -> Rc<ChartTab> {
        init_actions();
        let id = format!("chart-{}", crate::views::sql::sqlcore::records::uuid());
        let (x, ys) = defaults(&columns, &rows);
        let names: Vec<&str> = columns.iter().map(|c| c.name.as_str()).collect();
        let mut series = vec!["(none)"];
        series.extend(names.iter().copied());
        let kinds: Vec<&str> = ChartKind::ALL.iter().map(|k| k.label()).collect();
        let aggs: Vec<&str> = Agg::ALL.iter().map(|a| a.label()).collect();
        let ybox: String = columns.iter().enumerate().map(|(i, c)| format!(r#"<Checkbox Name="sqlch.y{i}" Text="{}" Checked="{}"/>"#, esc(&c.name), ys.contains(&i))).collect();
        let xml = format!(
            r#"<VBox Spacing="0">
  <WrapBox Spacing="10" Slot.Padding="8,6">
    <Label Text="{}" TextSize="15" Slot.VAlign="Center"/>
    {}{}{}<VBox Name="sqlch.aggbox" Spacing="3"><Label Class="dim" Text="When X repeats"/>{}</VBox>
    <HBox Spacing="4" Slot.VAlign="Bottom"><Button Text="Export PNG" OnClicked="sqlch.png:{id}"/><Button Text="Export SVG" OnClicked="sqlch.svg:{id}"/><Button Text="Copy SVG" Style="Flat" OnClicked="sqlch.copy:{id}"/></HBox>
  </WrapBox>
  <WrapBox Spacing="8" Slot.Padding="8,0,8,4"><Label Class="dim" Text="Y" Slot.VAlign="Center"/>{ybox}</WrapBox>
  <Label Name="sqlch.note" Class="muted" Text="" Wrap="true" Slot.Padding="8,0"/>
  <Custom Name="sqlch.canvas" Clip="true" Slot.Fill="1" Slot.Padding="4"/>
</VBox>"#,
            esc(&kit::one_line(title, 40)),
            kit::field("Chart", &kit::combo_xml("sqlch.kind", &kinds, 0, r#"Width="120""#)),
            kit::field("X", &kit::combo_xml("sqlch.x", &names, x, r#"Width="160""#)),
            kit::field("Series (group by)", &kit::combo_xml("sqlch.series", &series, 0, r#"Width="160""#)),
            kit::combo_xml("sqlch.agg", &aggs, 0, r#"Width="130""#),
        );
        let root = widget_from_xml(&xml);
        let canvas = find(root, "sqlch.canvas");
        let cfg = Config { kind: ChartKind::Bar, x, ys, series: None, agg: Agg::Sum };
        let t = Rc::new(ChartTab { id: id.clone(), title: title.to_string(), root, canvas, columns, rows, st: RefCell::new(St { cfg, model: Err(String::new()), scene: Scene::default(), size: (0.0, 0.0), dirty: true, hover: None }) });
        TABS.with(|m| m.borrow_mut().insert(id.clone(), t.clone()));
        for name in ["sqlch.kind", "sqlch.x", "sqlch.series", "sqlch.agg"] {
            let tid = id.clone();
            kit::on_combo(find(root, name), move |_| {
                if let Some(t) = tab(&tid) {
                    t.read_form();
                }
            });
        }
        for i in 0..t.columns.len() {
            let tid = id.clone();
            ui::on_check(find(root, &format!("sqlch.y{i}")), move |_| {
                if let Some(t) = tab(&tid) {
                    t.read_form();
                }
            });
        }
        let data = Box::into_raw(Box::new(id.clone())) as *mut c_void;
        unsafe {
            Rcustom_set_paint_callback(canvas, Some(paint_cb), data);
            Rwidget_set_event_callback(canvas, Some(event_cb), data);
            Rwidget_set_destroy_callback(canvas, Some(destroy_cb), data);
        }
        t.rebuild();
        t
    }

    fn read_form(&self) {
        {
            let mut s = self.st.borrow_mut();
            let r = self.root;
            s.cfg.kind = ChartKind::ALL[kit::combo(r, "sqlch.kind").clamp(0, 4) as usize];
            s.cfg.x = kit::combo(r, "sqlch.x").max(0) as usize;
            let series = kit::combo(r, "sqlch.series");
            s.cfg.series = (series > 0).then(|| series as usize - 1);
            s.cfg.agg = Agg::ALL[kit::combo(r, "sqlch.agg").clamp(0, 4) as usize];
            s.cfg.ys = (0..self.columns.len()).filter(|i| kit::checked(r, &format!("sqlch.y{i}"))).collect();
        }
        self.rebuild();
    }

    /// Sets what is drawn (the self-test, and callers that know what they want).
    pub fn set_config(&self, cfg: Config) {
        let r = self.root;
        kit::set_combo(r, "sqlch.kind", ChartKind::ALL.iter().position(|k| *k == cfg.kind).unwrap_or(0) as i32);
        kit::set_combo(r, "sqlch.x", cfg.x as i32);
        kit::set_combo(r, "sqlch.series", cfg.series.map(|s| s as i32 + 1).unwrap_or(0));
        kit::set_combo(r, "sqlch.agg", Agg::ALL.iter().position(|a| *a == cfg.agg).unwrap_or(0) as i32);
        for i in 0..self.columns.len() {
            kit::set_checked(r, &format!("sqlch.y{i}"), cfg.ys.contains(&i));
        }
        self.st.borrow_mut().cfg = cfg;
        self.rebuild();
    }

    fn rebuild(&self) {
        let (model, kind) = {
            let s = self.st.borrow();
            (chartdraw::build(&self.columns, &self.rows, &s.cfg), s.cfg.kind)
        };
        ui::visible(find(self.root, "sqlch.aggbox"), kind != ChartKind::Scatter);
        let note = match &model {
            Ok(m) => {
                let pie = kind == ChartKind::Pie;
                let n = if pie { m.categories.len() } else { m.series.len() };
                let mut t = format!("{} · {}", kit::plural(self.rows.len(), "row", "rows"), kit::plural(n, if pie { "slice" } else { "series" }, if pie { "slices" } else { "series" }));
                if !m.note.is_empty() {
                    t.push_str(&format!(" · {}", m.note));
                }
                t
            }
            Err(e) => e.clone(),
        };
        ui::set_text(find(self.root, "sqlch.note"), &note);
        let mut s = self.st.borrow_mut();
        s.model = model;
        s.dirty = true;
        drop(s);
        unsafe { Rwidget_invalidate(self.canvas) };
    }

    /// Lays the chart out again when the size or the data changed.
    fn scene_for(&self, w: f32, h: f32) {
        let mut s = self.st.borrow_mut();
        if !s.dirty && s.size == (w, h) {
            return;
        }
        let pal = palette();
        let scene = match &s.model {
            Ok(m) => chartdraw::layout(m, s.cfg.kind, w, h, &pal),
            Err(_) => Scene::default(),
        };
        s.scene = scene;
        s.size = (w, h);
        s.dirty = false;
    }

    fn paint(&self, p: *mut RPainter, w: f32, h: f32) {
        self.scene_for(w, h);
        let pal = palette();
        let s = self.st.borrow();
        unsafe { Rdraw_rect(p, 0.0, 0.0, w, h, 6.0, pal.surface.0, pal.surface.1, pal.surface.2, 1.0) };
        if let Err(e) = &s.model {
            let c = pal.muted;
            unsafe { Rdraw_text(p, font(), 13.0, 16.0, 16.0, cstr(e).as_ptr(), c.0, c.1, c.2, c.3) };
            return;
        }
        for shape in &s.scene.shapes {
            draw(p, shape);
        }
        // the value under the mouse
        if let Some((mx, my)) = s.hover {
            if let Some(hit) = chartdraw::hit_test(&s.scene.hits, mx, my) {
                if let chartdraw::Area::Rect(x, y, hw, hh) = hit.area {
                    let a = kit::theme(R_COLOR_TEXT);
                    unsafe { Rdraw_rect_outline(p, x, y, hw, hh, 3.0, 1.5, a.0, a.1, a.2, 0.5) };
                }
                let tw = hit.label.chars().count() as f32 * 12.0 * 0.6 + 16.0;
                let tx = (mx + 14.0).min(w - tw - 4.0).max(4.0);
                let ty = if my > 40.0 { my - 34.0 } else { my + 18.0 };
                let bg = kit::theme(R_COLOR_TOOLTIP);
                let fg = kit::theme(R_COLOR_TOOLTIP_TEXT);
                unsafe {
                    Rdraw_shadow(p, tx, ty + 2.0, tw, 24.0, 5.0, 8.0, 0.0, 0.0, 0.0, 0.25);
                    Rdraw_rect(p, tx, ty, tw, 24.0, 5.0, bg.0, bg.1, bg.2, 0.97);
                    Rdraw_text(p, font(), 12.0, tx + 8.0, ty + 5.0, cstr(&hit.label).as_ptr(), fg.0, fg.1, fg.2, 1.0);
                }
            }
        }
    }

    fn event(&self, e: &REvent) -> bool {
        match e.type_ {
            R_EVENT_MOUSE_MOVE => {
                let now = Some((e.local_x, e.local_y));
                if self.st.borrow().hover != now {
                    self.st.borrow_mut().hover = now;
                    unsafe { Rwidget_invalidate(self.canvas) };
                }
                false
            }
            R_EVENT_MOUSE_LEAVE => {
                self.st.borrow_mut().hover = None;
                unsafe { Rwidget_invalidate(self.canvas) };
                false
            }
            _ => false,
        }
    }

    fn export_size(&self) -> (f32, f32) {
        let s = self.st.borrow();
        if s.size.0 > 60.0 && s.size.1 > 60.0 {
            s.size
        } else {
            (800.0, 500.0)
        }
    }

    fn scene_at(&self, w: f32, h: f32) -> Scene {
        let s = self.st.borrow();
        match &s.model {
            Ok(m) => chartdraw::layout(m, s.cfg.kind, w, h, &palette()),
            Err(_) => Scene::default(),
        }
    }

    /// The PNG of the chart: what the window shows of it (capture), or drawn by the rasteriser.
    pub fn png_bytes(&self, capture: bool) -> Vec<u8> {
        if capture {
            if let Some(png) = self.capture() {
                return png;
            }
        }
        let (w, h) = self.export_size();
        let (px, pw, ph) = chartdraw::raster(&self.scene_at(w, h), w, h, 2.0, palette().surface);
        chartdraw::png(&px, pw, ph)
    }

    fn capture(&self) -> Option<Vec<u8>> {
        self.st.borrow_mut().hover = None;
        unsafe {
            Rwidget_invalidate(self.canvas);
            Rwait_frame(0.0);
        }
        let win = kit::win();
        let (mut x, mut y, mut cw, mut ch) = (0.0, 0.0, 0.0, 0.0);
        unsafe { Rwidget_get_rect(self.canvas, &mut x, &mut y, &mut cw, &mut ch) };
        if cw <= 0.0 || ch <= 0.0 {
            return None;
        }
        let scale = unsafe { Rwindow_get_scale(win) }.max(0.5);
        let (mut ww, mut wh) = (0, 0);
        let pixels = unsafe { Rwindow_capture(win, &mut ww, &mut wh) };
        if pixels.is_null() {
            return None;
        }
        let (ww, wh) = (ww.max(0) as usize, wh.max(0) as usize);
        let all = unsafe { std::slice::from_raw_parts(pixels, ww * wh * 4) };
        let (px, py) = ((x * scale) as usize, (y * scale) as usize);
        let pw = ((cw * scale) as usize).min(ww.saturating_sub(px));
        let ph = ((ch * scale) as usize).min(wh.saturating_sub(py));
        let mut out = Vec::with_capacity(pw * ph * 4);
        for row in py..py + ph {
            out.extend_from_slice(&all[(row * ww + px) * 4..(row * ww + px + pw) * 4]);
        }
        unsafe { Rpixels_free(pixels) };
        (pw > 0 && ph > 0).then(|| chartdraw::png(&out, pw, ph))
    }

    pub fn svg_text(&self) -> String {
        let (w, h) = self.export_size();
        chartdraw::svg(&self.scene_at(w, h), w, h, palette().surface)
    }

    fn export(&self, format: &str) {
        if self.st.borrow().model.is_err() {
            return crate::views::toast_error("There is no chart to export.");
        }
        let name = crate::views::sql::sqlcore::transfer::file_name(&format!("chart-{}", self.title), format);
        let home = crate::store::home().to_string_lossy().into_owned();
        let Some(path) = kit::save_file(if format == "png" { "Save the chart as PNG" } else { "Save the chart as SVG" }, &name, &home) else { return };
        let bytes = if format == "png" { self.png_bytes(true) } else { self.svg_text().into_bytes() };
        match crate::os::fs::write(&path, &bytes) {
            Ok(()) => crate::views::toast(&format!("Saved {path}")),
            Err(e) => crate::views::toast_error(&format!("Cannot write {path}: {e}")),
        }
    }
}

fn draw(p: *mut RPainter, s: &Shape) {
    unsafe {
        match s {
            Shape::Rect { x, y, w, h, r, c } => Rdraw_rect(p, *x, *y, *w, *h, *r, c.0, c.1, c.2, c.3),
            Shape::Line { x0, y0, x1, y1, w, c } => Rdraw_line(p, *x0, *y0, *x1, *y1, *w, c.0, c.1, c.2, c.3),
            Shape::Circle { x, y, r, c } => Rdraw_circle(p, *x, *y, *r, c.0, c.1, c.2, c.3),
            Shape::Tri { p: t, c } => Rdraw_triangle(p, t[0].0, t[0].1, t[1].0, t[1].1, t[2].0, t[2].1, c.0, c.1, c.2, c.3),
            Shape::Text { x, y, size, text, c, align } => {
                let (mut tw, mut th) = (0.0, 0.0);
                Rfont_measure_text(font(), *size, cstr(text).as_ptr(), &mut tw, &mut th);
                let tx = match align {
                    -1 => *x,
                    0 => x - tw / 2.0,
                    _ => x - tw,
                };
                Rdraw_text(p, font(), *size, tx, *y, cstr(text).as_ptr(), c.0, c.1, c.2, c.3);
            }
        }
    }
}

unsafe extern "C" fn paint_cb(_w: Rid, painter: *mut RPainter, width: f32, height: f32, data: *mut c_void) {
    let id = &*(data as *const String);
    if let Some(t) = tab(id) {
        t.paint(painter, width, height);
    }
}

unsafe extern "C" fn event_cb(_w: Rid, event: *const REvent, data: *mut c_void) -> i32 {
    let id = &*(data as *const String);
    tab(id).map(|t| t.event(&*event)).unwrap_or(false) as i32
}

unsafe extern "C" fn destroy_cb(_w: Rid, data: *mut c_void) {
    drop(Box::from_raw(data as *mut String));
}

impl Tab for ChartTab {
    fn id(&self) -> String {
        self.id.clone()
    }
    fn kind(&self) -> &'static str {
        "chart"
    }
    fn conn_id(&self) -> Option<String> {
        None
    }
    fn title(&self) -> String {
        format!("Chart · {}", kit::one_line(&self.title, 24))
    }
    fn root(&self) -> Rid {
        self.root
    }
    fn show(&self) {
        self.st.borrow_mut().dirty = true;
        unsafe { Rwidget_invalidate(self.canvas) };
    }
    fn close(&self) -> bool {
        TABS.with(|m| m.borrow_mut().remove(&self.id));
        true
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Opens a chart of a result.
pub fn open(title: &str, columns: Vec<Col>, rows: Vec<Vec<Value>>) {
    if columns.is_empty() || rows.is_empty() {
        return crate::views::toast("There are no rows to chart.");
    }
    let t = ChartTab::new(title, columns, rows);
    crate::views::sql::add_tab(t, true);
}

/// Headless self-test (sqlui::selftest): a chart tab of sample rows in every kind, exported as PNG (drawn here,
/// read back with Raven's decoder) and SVG to /tmp.
pub fn selftest(conn: &str) {
    let _ = conn;
    let col = |n: &str, cat: Cat| Col { name: n.into(), cat, ..Default::default() };
    let columns = vec![col("month", Cat::Text), col("region", Cat::Text), col("sales", Cat::Num), col("cost", Cat::Num)];
    let mut rows = Vec::new();
    for (i, m) in ["2026-01", "2026-02", "2026-03", "2026-04"].iter().enumerate() {
        for (j, r) in ["north", "south", "east"].iter().enumerate() {
            rows.push(vec![Value::Text(m.to_string()), Value::Text(r.to_string()), Value::Int((i as i64 + 1) * 10 + j as i64 * 7), Value::Float(i as f64 * 2.5 + j as f64)]);
        }
    }
    let t = ChartTab::new("selftest", columns, rows);
    crate::views::sql::add_tab(t.clone(), true);
    let fail = |w: &str| eprintln!("sql selftest chart: {w}");
    for kind in ChartKind::ALL {
        t.set_config(Config { kind, x: if kind == ChartKind::Scatter { 2 } else { 0 }, ys: vec![2, 3], series: if kind == ChartKind::Pie { None } else { Some(1) }, agg: Agg::Sum });
        if let Err(e) = &t.st.borrow().model {
            fail(&format!("{kind:?}: {e}"));
        }
        if t.scene_at(380.0, 300.0).shapes.is_empty() {
            fail(&format!("{kind:?} draws nothing at 380 px"));
        }
    }
    t.set_config(Config { kind: ChartKind::Bar, x: 0, ys: vec![2], series: Some(1), agg: Agg::Avg });
    let png = t.png_bytes(false);
    let (mut w, mut h) = (0, 0);
    let px = unsafe { Rimage_decode(png.as_ptr() as *const c_void, png.len(), &mut w, &mut h) };
    if px.is_null() || w <= 0 || h <= 0 {
        fail("the PNG does not decode");
    } else {
        unsafe { Rpixels_free(px) };
    }
    let _ = crate::os::fs::write("/tmp/nx-g-chart.png", &png);
    let _ = crate::os::fs::write("/tmp/nx-g-chart.svg", t.svg_text());
    t.st.borrow_mut().hover = Some((100.0, 100.0));
    unsafe { Rwidget_invalidate(t.canvas) };
}
