//! What a chart of a result is, without any UI: the data grouped into series (X column, one or more Y columns, a
//! series column, sum / average / count / min / max when X repeats), nice axis ticks, the drawing as a list of
//! shapes (painted by the chart tab, written as SVG, or rasterised to PNG by the small software renderer and PNG
//! encoder here, which the export falls back to when the window cannot be captured).
use crate::views::sql::sqlcore::{Cat, Col, Value};
use std::collections::HashMap;

pub type Rgba = (f32, f32, f32, f32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChartKind {
    Bar,
    Line,
    Area,
    Pie,
    Scatter,
}

impl ChartKind {
    pub const ALL: [ChartKind; 5] = [ChartKind::Bar, ChartKind::Line, ChartKind::Area, ChartKind::Pie, ChartKind::Scatter];
    pub fn label(self) -> &'static str {
        match self {
            ChartKind::Bar => "Bar",
            ChartKind::Line => "Line",
            ChartKind::Area => "Area",
            ChartKind::Pie => "Pie",
            ChartKind::Scatter => "Scatter",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Agg {
    Sum,
    Avg,
    Count,
    Min,
    Max,
}

impl Agg {
    pub const ALL: [Agg; 5] = [Agg::Sum, Agg::Avg, Agg::Count, Agg::Min, Agg::Max];
    pub fn label(self) -> &'static str {
        match self {
            Agg::Sum => "Sum",
            Agg::Avg => "Average",
            Agg::Count => "Count",
            Agg::Min => "Minimum",
            Agg::Max => "Maximum",
        }
    }
}

/// What to draw: the X column, the Y columns, an optional column whose values make the series.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub kind: ChartKind,
    pub x: usize,
    pub ys: Vec<usize>,
    pub series: Option<usize>,
    pub agg: Agg,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Series {
    pub name: String,
    /// (x, y): x is the index of the category, or the value itself for a numeric scatter X
    pub points: Vec<(f64, f64)>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Model {
    pub categories: Vec<String>,
    /// X is a number axis (scatter of a numeric column)
    pub numeric_x: bool,
    pub series: Vec<Series>,
    pub x_label: String,
    pub y_label: String,
    /// what was left out, said under the chart
    pub note: String,
}

/// A cell as a number: numbers, and text that reads as one ("12.5", " 3 ").
pub fn num_of(v: &Value) -> Option<f64> {
    match v {
        Value::Int(i) => Some(*i as f64),
        Value::Float(f) if f.is_finite() => Some(*f),
        Value::Bool(b) => Some(*b as i32 as f64),
        Value::Text(t) => t.trim().parse::<f64>().ok().filter(|f| f.is_finite()),
        _ => None,
    }
}

fn key_of(v: &Value) -> String {
    if v.is_null() {
        "(null)".into()
    } else {
        v.full_text()
    }
}

fn looks_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 7 && b[4] == b'-' && s[..4].chars().all(|c| c.is_ascii_digit())
}

#[derive(Default, Clone, Copy)]
struct Acc {
    n: usize,
    sum: f64,
    min: f64,
    max: f64,
}

impl Acc {
    fn add(&mut self, v: f64) {
        if self.n == 0 {
            self.min = v;
            self.max = v;
        } else {
            self.min = self.min.min(v);
            self.max = self.max.max(v);
        }
        self.n += 1;
        self.sum += v;
    }
    fn value(&self, agg: Agg) -> f64 {
        match agg {
            Agg::Sum => self.sum,
            Agg::Avg => self.sum / self.n.max(1) as f64,
            Agg::Count => self.n as f64,
            Agg::Min => self.min,
            Agg::Max => self.max,
        }
    }
}

const MAX_SERIES: usize = 8;
const MAX_SLICES: usize = 12;
const MAX_CATEGORIES: usize = 2000;

/// Groups the rows into the series of a chart.
pub fn build(columns: &[Col], rows: &[Vec<Value>], cfg: &Config) -> Result<Model, String> {
    let name = |i: usize| columns.get(i).map(|c| c.name.clone()).unwrap_or_default();
    if cfg.x >= columns.len() {
        return Err("Choose the X column.".into());
    }
    let count_only = cfg.ys.is_empty();
    if count_only && cfg.agg != Agg::Count && cfg.kind != ChartKind::Pie {
        return Err("Tick at least one Y column (or count the rows).".into());
    }
    let series_col = cfg.series.filter(|s| *s != cfg.x && *s < columns.len());
    let mut note = Vec::new();
    // the categories, in their first order; numbers and dates sorted
    let mut cats: Vec<String> = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    for r in rows {
        let k = key_of(&r[cfg.x]);
        if !seen.contains_key(&k) {
            seen.insert(k.clone(), cats.len());
            cats.push(k);
        }
    }
    let numeric = !cats.is_empty() && cats.iter().all(|c| c == "(null)" || c.trim().parse::<f64>().is_ok());
    if numeric {
        cats.sort_by(|a, b| a.trim().parse::<f64>().unwrap_or(f64::MAX).partial_cmp(&b.trim().parse::<f64>().unwrap_or(f64::MAX)).unwrap_or(std::cmp::Ordering::Equal));
    } else if cats.iter().all(|c| c == "(null)" || looks_date(c)) || columns[cfg.x].cat == Cat::Date {
        cats.sort();
    }
    let index: HashMap<String, usize> = cats.iter().enumerate().map(|(i, c)| (c.clone(), i)).collect();
    let scatter = cfg.kind == ChartKind::Scatter;
    let numeric_x = scatter && numeric;
    let mut order: Vec<String> = Vec::new();
    let mut accs: HashMap<String, HashMap<usize, Acc>> = HashMap::new();
    let mut points: HashMap<String, Vec<(f64, f64)>> = HashMap::new();
    let ys: Vec<Option<usize>> = if count_only { vec![None] } else { cfg.ys.iter().map(|y| Some(*y)).collect() };
    for r in rows {
        let ci = index[&key_of(&r[cfg.x])];
        let skey = series_col.map(|s| key_of(&r[s]));
        for y in &ys {
            let sname = match (&skey, y) {
                (Some(s), _) if ys.len() == 1 => s.clone(),
                (Some(s), Some(y)) => format!("{} · {s}", name(*y)),
                (None, Some(y)) => name(*y),
                (_, None) => "rows".into(),
            };
            if !accs.contains_key(&sname) {
                order.push(sname.clone());
                accs.insert(sname.clone(), HashMap::new());
            }
            let v = match y {
                Some(y) => num_of(&r[*y]),
                None => Some(1.0),
            };
            if scatter {
                let x = if numeric_x { num_of(&r[cfg.x]) } else { Some(ci as f64) };
                if let (Some(x), Some(v)) = (x, v) {
                    points.entry(sname.clone()).or_default().push((x, v));
                }
                continue;
            }
            let acc = accs.get_mut(&sname).and_then(|m| Some(m.entry(ci).or_default()));
            if let Some(acc) = acc {
                if cfg.agg == Agg::Count || y.is_none() {
                    if y.is_none() || !r[y.unwrap_or(0)].is_null() {
                        acc.add(1.0);
                    }
                } else if let Some(v) = v {
                    acc.add(v);
                }
            }
        }
    }
    let agg = if count_only { Agg::Count } else { cfg.agg };
    let mut series: Vec<Series> = order
        .iter()
        .map(|n| {
            let pts = if scatter {
                points.remove(n).unwrap_or_default()
            } else {
                let m = &accs[n];
                let mut p: Vec<(f64, f64)> = m.iter().filter(|(_, a)| a.n > 0).map(|(i, a)| (*i as f64, if agg == Agg::Count { a.n as f64 } else { a.value(agg) })).collect();
                p.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
                p
            };
            Series { name: n.clone(), points: pts }
        })
        .filter(|s| !s.points.is_empty())
        .collect();
    if series.is_empty() {
        return Err(if rows.is_empty() { "No rows to draw.".into() } else { "The Y columns hold no numbers.".into() });
    }
    // the largest series only; a ninth colour is never made up
    if series.len() > MAX_SERIES {
        let total = series.len();
        let mut by_size: Vec<(usize, f64)> = series.iter().enumerate().map(|(i, s)| (i, s.points.iter().map(|p| p.1.abs()).sum())).collect();
        by_size.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        let keep: Vec<usize> = by_size.iter().take(MAX_SERIES).map(|x| x.0).collect();
        series = series.into_iter().enumerate().filter(|(i, _)| keep.contains(i)).map(|(_, s)| s).collect();
        note.push(format!("the {MAX_SERIES} largest of {total} series"));
    }
    if cfg.kind == ChartKind::Pie {
        // one series: its slices, the small ones together as "Other"
        let s = &series[0];
        if series.len() > 1 {
            note.push(format!("the pie shows {} only", s.name));
        }
        let mut slices: Vec<(String, f64)> = s.points.iter().filter(|p| p.1 > 0.0).map(|p| (cats[p.0 as usize].clone(), p.1)).collect();
        slices.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        if slices.is_empty() {
            return Err("A pie needs values above zero.".into());
        }
        if slices.len() > MAX_SLICES {
            let other: f64 = slices[MAX_SLICES - 1..].iter().map(|s| s.1).sum();
            note.push(format!("{} small slices as Other", slices.len() - (MAX_SLICES - 1)));
            slices.truncate(MAX_SLICES - 1);
            slices.push(("Other".into(), other));
        }
        let name = s.name.clone();
        return Ok(Model {
            categories: slices.iter().map(|s| s.0.clone()).collect(),
            numeric_x: false,
            series: vec![Series { name, points: slices.iter().enumerate().map(|(i, s)| (i as f64, s.1)).collect() }],
            x_label: columns[cfg.x].name.clone(),
            y_label: y_title(columns, cfg, agg),
            note: note.join(", "),
        });
    }
    if cats.len() > MAX_CATEGORIES && !numeric_x {
        note.push(format!("{} values of X: labels thinned", cats.len()));
    }
    Ok(Model { categories: cats, numeric_x, series, x_label: columns[cfg.x].name.clone(), y_label: y_title(columns, cfg, agg), note: note.join(", ") })
}

fn y_title(columns: &[Col], cfg: &Config, agg: Agg) -> String {
    let names: Vec<String> = cfg.ys.iter().filter_map(|y| columns.get(*y)).map(|c| c.name.clone()).collect();
    if cfg.ys.is_empty() || agg == Agg::Count {
        return "count of rows".into();
    }
    if cfg.kind == ChartKind::Scatter {
        return names.join(", ");
    }
    format!("{} of {}", agg.label().to_lowercase(), names.join(", "))
}

// ---------- ticks and numbers ----------

/// Round tick values that cover [min, max] with about `target` steps (1, 2, 2.5 or 5 times a power of ten).
pub fn nice_ticks(min: f64, max: f64, target: usize) -> Vec<f64> {
    let (mut lo, mut hi) = if min <= max { (min, max) } else { (max, min) };
    if !lo.is_finite() || !hi.is_finite() {
        return vec![0.0, 1.0];
    }
    if (hi - lo).abs() < 1e-12 {
        let pad = if lo == 0.0 { 1.0 } else { lo.abs() * 0.1 };
        lo -= pad;
        hi += pad;
    }
    let raw = (hi - lo) / target.max(1) as f64;
    let mag = 10f64.powf(raw.log10().floor());
    let step = [1.0, 2.0, 2.5, 5.0, 10.0].iter().map(|m| m * mag).find(|s| *s >= raw * 0.999).unwrap_or(10.0 * mag);
    let start = (lo / step).floor() * step;
    let mut out = Vec::new();
    let mut v = start;
    while out.len() < 100 {
        out.push(if v.abs() < step * 1e-9 { 0.0 } else { v });
        if v >= hi - step * 1e-9 {
            break;
        }
        v += step;
    }
    out
}

/// A tick label: as many decimals as the step needs, large numbers with k / M / B.
pub fn fmt_tick(v: f64, step: f64) -> String {
    let a = v.abs();
    if a >= 1e9 && step >= 1e8 {
        return trim(format!("{:.1}", v / 1e9)) + "B";
    }
    if a >= 1e6 && step >= 1e5 {
        return trim(format!("{:.1}", v / 1e6)) + "M";
    }
    if a >= 1e4 && step >= 1e3 {
        return trim(format!("{:.1}", v / 1e3)) + "k";
    }
    // the fewest decimals that write the step exactly (0.25 needs two)
    let d: usize = (0..=6usize).find(|d| {
        let m = step * 10f64.powi(*d as i32);
        (m - m.round()).abs() < 1e-6
    }).unwrap_or(6);
    format!("{v:.d$}")
}

/// A value for a tooltip: up to four decimals, no trailing zeros.
pub fn fmt_value(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        return format!("{}", v as i64);
    }
    trim(format!("{v:.4}"))
}

fn trim(s: String) -> String {
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s
    }
}

// ---------- the drawing ----------

#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    Rect { x: f32, y: f32, w: f32, h: f32, r: f32, c: Rgba },
    Line { x0: f32, y0: f32, x1: f32, y1: f32, w: f32, c: Rgba },
    Circle { x: f32, y: f32, r: f32, c: Rgba },
    Tri { p: [(f32, f32); 3], c: Rgba },
    /// (x, y): the top of the text; align -1 left, 0 centre, 1 right of x
    Text { x: f32, y: f32, size: f32, text: String, c: Rgba, align: i8 },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Area {
    Rect(f32, f32, f32, f32),
    Wedge { cx: f32, cy: f32, r: f32, a0: f32, a1: f32 },
}

/// A place under the mouse that has a value to tell.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub area: Area,
    pub label: String,
}

#[derive(Debug, Clone, Default)]
pub struct Scene {
    pub shapes: Vec<Shape>,
    pub hits: Vec<Hit>,
}

/// The colours of a chart: the surface, inks, grid and the categorical series colours.
#[derive(Debug, Clone)]
pub struct Palette {
    pub surface: Rgba,
    pub text: Rgba,
    pub muted: Rgba,
    pub grid: Rgba,
    pub axis: Rgba,
    pub series: [Rgba; 8],
}

fn hex(h: &str) -> Rgba {
    let p = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).unwrap_or(128) as f32 / 255.0;
    (p(1), p(3), p(5), 1.0)
}

/// The categorical colours, light and dark steps of a validated palette (fixed order, never cycled).
pub fn series_colors(dark: bool) -> [Rgba; 8] {
    let light = ["#2a78d6", "#eb6834", "#1baf7a", "#eda100", "#e87ba4", "#008300", "#6250d6", "#e34948"];
    let darks = ["#3987e5", "#d95926", "#199e70", "#c98500", "#d55181", "#008300", "#9085e9", "#e66767"];
    let src = if dark { darks } else { light };
    let mut out = [(0.0, 0.0, 0.0, 1.0); 8];
    for (i, h) in src.iter().enumerate() {
        out[i] = hex(h);
    }
    out
}

const FS: f32 = 11.0;
/// width of a character of the chart font, per point of its size (a monospace font)
const CW: f32 = 0.6;

fn text_w(s: &str, size: f32) -> f32 {
    s.chars().count() as f32 * size * CW
}

fn cut(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else if n <= 1 {
        "…".into()
    } else {
        format!("{}…", s.chars().take(n - 1).collect::<String>())
    }
}

fn with_alpha(c: Rgba, a: f32) -> Rgba {
    (c.0, c.1, c.2, a)
}

/// Lays the chart out in a w × h box.
pub fn layout(m: &Model, kind: ChartKind, w: f32, h: f32, pal: &Palette) -> Scene {
    let mut sc = Scene::default();
    let pad = 12.0;
    if w < 60.0 || h < 60.0 {
        return sc;
    }
    // the legend: series names (slices for a pie); always for two or more
    let names: Vec<String> = if kind == ChartKind::Pie { m.categories.clone() } else { m.series.iter().map(|s| s.name.clone()).collect() };
    let mut top = pad;
    if kind == ChartKind::Pie || names.len() > 1 {
        let mut x = pad;
        for (i, n) in names.iter().enumerate() {
            let label = cut(n, 28);
            let iw = 16.0 + text_w(&label, FS) + 14.0;
            if x + iw > w - pad && x > pad {
                x = pad;
                top += 18.0;
            }
            sc.shapes.push(Shape::Rect { x, y: top + 2.0, w: 10.0, h: 10.0, r: 2.0, c: pal.series[i % 8] });
            sc.shapes.push(Shape::Text { x: x + 16.0, y: top, size: FS, text: label, c: pal.text, align: -1 });
            x += iw;
        }
        top += 24.0;
    }
    if kind == ChartKind::Pie {
        pie(m, &mut sc, pal, pad, top, w, h);
        return sc;
    }
    // the y axis
    let mut ymin = f64::INFINITY;
    let mut ymax = f64::NEG_INFINITY;
    for s in &m.series {
        for p in &s.points {
            ymin = ymin.min(p.1);
            ymax = ymax.max(p.1);
        }
    }
    if !ymin.is_finite() {
        return sc;
    }
    if kind != ChartKind::Scatter && kind != ChartKind::Line {
        ymin = ymin.min(0.0);
        ymax = ymax.max(0.0);
    }
    let ticks = nice_ticks(ymin, ymax, ((h / 60.0) as usize).clamp(2, 8));
    let step = if ticks.len() > 1 { ticks[1] - ticks[0] } else { 1.0 };
    let (lo, hi) = (ticks[0], *ticks.last().unwrap_or(&1.0));
    let labels: Vec<String> = ticks.iter().map(|t| fmt_tick(*t, step)).collect();
    let ylw = labels.iter().map(|l| text_w(l, FS)).fold(0.0, f32::max) + 8.0;
    sc.shapes.push(Shape::Text { x: pad, y: top, size: FS, text: cut(&m.y_label, ((w - 2.0 * pad) / (FS * CW)) as usize), c: pal.muted, align: -1 });
    top += 20.0;
    let left = pad + ylw;
    let right = w - pad;
    let bottom = h - pad - 34.0;
    if bottom - top < 30.0 || right - left < 30.0 {
        return sc;
    }
    let (pw, ph) = (right - left, bottom - top);
    let ypix = |v: f64| bottom - ((v - lo) / (hi - lo).max(1e-300)) as f32 * ph;
    for (t, l) in ticks.iter().zip(labels.iter()) {
        let y = ypix(*t);
        sc.shapes.push(Shape::Line { x0: left, y0: y, x1: right, y1: y, w: 1.0, c: pal.grid });
        sc.shapes.push(Shape::Text { x: left - 6.0, y: y - FS * 0.6, size: FS, text: l.clone(), c: pal.muted, align: 1 });
    }
    let base = ypix(0f64.clamp(lo, hi));
    sc.shapes.push(Shape::Line { x0: left, y0: base, x1: right, y1: base, w: 1.0, c: pal.axis });
    // the x axis
    let n = m.categories.len().max(1);
    let (xlo, xhi, xticks) = if m.numeric_x {
        let mut a = f64::INFINITY;
        let mut b = f64::NEG_INFINITY;
        for s in &m.series {
            for p in &s.points {
                a = a.min(p.0);
                b = b.max(p.0);
            }
        }
        let t = nice_ticks(a, b, ((pw / 90.0) as usize).clamp(2, 8));
        (t[0], *t.last().unwrap_or(&1.0), t)
    } else {
        (0.0, n as f64, Vec::new())
    };
    let slot = pw / n as f32;
    let xpix = |x: f64| if m.numeric_x { left + ((x - xlo) / (xhi - xlo).max(1e-300)) as f32 * pw } else { left + slot * (x as f32 + 0.5) };
    if m.numeric_x {
        let st = if xticks.len() > 1 { xticks[1] - xticks[0] } else { 1.0 };
        for t in &xticks {
            let x = xpix(*t);
            sc.shapes.push(Shape::Line { x0: x, y0: bottom, x1: x, y1: bottom + 4.0, w: 1.0, c: pal.axis });
            sc.shapes.push(Shape::Text { x, y: bottom + 6.0, size: FS, text: fmt_tick(*t, st), c: pal.muted, align: 0 });
        }
    } else {
        let longest = m.categories.iter().map(|c| c.chars().count().min(16)).max().unwrap_or(1) as f32;
        let lw = longest * FS * CW + 10.0;
        let every = (lw / slot).ceil().max(1.0) as usize;
        let room = ((slot * every as f32 - 6.0) / (FS * CW)).floor().max(1.0) as usize;
        for (i, c) in m.categories.iter().enumerate() {
            if i % every != 0 {
                continue;
            }
            let x = xpix(i as f64);
            sc.shapes.push(Shape::Text { x, y: bottom + 6.0, size: FS, text: cut(c, room.min(16)), c: pal.muted, align: 0 });
        }
    }
    sc.shapes.push(Shape::Text { x: left + pw / 2.0, y: bottom + 21.0, size: FS, text: cut(&m.x_label, (pw / (FS * CW)) as usize), c: pal.muted, align: 0 });
    let cat_name = |x: f64| if m.numeric_x { fmt_value(x) } else { m.categories.get(x as usize).cloned().unwrap_or_default() };
    let ns = m.series.len();
    match kind {
        ChartKind::Bar => {
            let group = slot * 0.8;
            let gap = if ns > 1 { 2.0 } else { 0.0 };
            let bw = ((group - gap * (ns as f32 - 1.0)) / ns as f32).max(1.0);
            for (si, s) in m.series.iter().enumerate() {
                for p in &s.points {
                    let x = left + slot * p.0 as f32 + (slot - group) / 2.0 + si as f32 * (bw + gap);
                    let y = ypix(p.1);
                    let (y0, y1) = if y < base { (y, base) } else { (base, y) };
                    sc.shapes.push(Shape::Rect { x, y: y0, w: bw, h: (y1 - y0).max(1.0), r: 2f32.min(bw / 2.0), c: pal.series[si % 8] });
                    sc.hits.push(Hit { area: Area::Rect(x, y0.min(y1 - 4.0), bw, (y1 - y0).max(8.0)), label: format!("{} · {}: {}", s.name, cat_name(p.0), fmt_value(p.1)) });
                }
            }
        }
        ChartKind::Line | ChartKind::Area | ChartKind::Scatter => {
            for (si, s) in m.series.iter().enumerate() {
                let c = pal.series[si % 8];
                let pts: Vec<(f32, f32)> = s.points.iter().map(|p| (xpix(p.0), ypix(p.1))).collect();
                if kind == ChartKind::Area {
                    for w2 in pts.windows(2) {
                        let (a, b) = (w2[0], w2[1]);
                        let fill = with_alpha(c, 0.25);
                        sc.shapes.push(Shape::Tri { p: [(a.0, base), a, b], c: fill });
                        sc.shapes.push(Shape::Tri { p: [(a.0, base), b, (b.0, base)], c: fill });
                    }
                }
                if kind != ChartKind::Scatter {
                    for w2 in pts.windows(2) {
                        sc.shapes.push(Shape::Line { x0: w2[0].0, y0: w2[0].1, x1: w2[1].0, y1: w2[1].1, w: 2.0, c });
                    }
                }
                let markers = kind == ChartKind::Scatter || pts.len() <= 60;
                for (p, raw) in pts.iter().zip(s.points.iter()) {
                    if markers {
                        sc.shapes.push(Shape::Circle { x: p.0, y: p.1, r: 5.0, c: pal.surface });
                        sc.shapes.push(Shape::Circle { x: p.0, y: p.1, r: 4.0, c: if kind == ChartKind::Scatter { with_alpha(c, 0.85) } else { c } });
                    }
                    let label = if kind == ChartKind::Scatter { format!("{} · {}, {}", s.name, cat_name(raw.0), fmt_value(raw.1)) } else { format!("{} · {}: {}", s.name, cat_name(raw.0), fmt_value(raw.1)) };
                    sc.hits.push(Hit { area: Area::Rect(p.0 - 8.0, p.1 - 8.0, 16.0, 16.0), label });
                }
            }
        }
        ChartKind::Pie => {}
    }
    sc
}

fn pie(m: &Model, sc: &mut Scene, pal: &Palette, pad: f32, top: f32, w: f32, h: f32) {
    let Some(s) = m.series.first() else { return };
    let total: f64 = s.points.iter().map(|p| p.1.max(0.0)).sum();
    if total <= 0.0 {
        return;
    }
    let r = ((w - 2.0 * pad).min(h - top - pad) / 2.0 - 18.0).max(10.0);
    let (cx, cy) = (w / 2.0, top + (h - top - pad) / 2.0);
    let mut a0 = -std::f32::consts::FRAC_PI_2;
    let mut edges = Vec::new();
    for (i, p) in s.points.iter().enumerate() {
        let share = (p.1.max(0.0) / total) as f32;
        let a1 = a0 + share * std::f32::consts::TAU;
        let c = pal.series[i % 8];
        let steps = ((a1 - a0) / 0.05).ceil().max(1.0) as usize;
        for k in 0..steps {
            let t0 = a0 + (a1 - a0) * k as f32 / steps as f32;
            let t1 = a0 + (a1 - a0) * (k + 1) as f32 / steps as f32;
            sc.shapes.push(Shape::Tri { p: [(cx, cy), (cx + r * t0.cos(), cy + r * t0.sin()), (cx + r * t1.cos(), cy + r * t1.sin())], c });
        }
        let name = m.categories.get(i).cloned().unwrap_or_default();
        sc.hits.push(Hit { area: Area::Wedge { cx, cy, r, a0, a1 }, label: format!("{name}: {} ({:.1}%)", fmt_value(p.1), share * 100.0) });
        if share >= 0.05 {
            let mid = (a0 + a1) / 2.0;
            let (lx, ly) = (cx + r * 1.12 * mid.cos(), cy + r * 1.12 * mid.sin());
            sc.shapes.push(Shape::Text { x: lx, y: ly - FS * 0.6, size: FS, text: format!("{:.0}%", share * 100.0), c: pal.text, align: if mid.cos() > 0.3 { -1 } else if mid.cos() < -0.3 { 1 } else { 0 } });
        }
        edges.push(a0);
        a0 = a1;
    }
    // a gap of the surface between the slices
    if s.points.len() > 1 {
        for a in edges {
            sc.shapes.push(Shape::Line { x0: cx, y0: cy, x1: cx + r * a.cos(), y1: cy + r * a.sin(), w: 2.0, c: pal.surface });
        }
    }
}

/// The value under the mouse.
pub fn hit_test(hits: &[Hit], x: f32, y: f32) -> Option<&Hit> {
    hits.iter().rev().find(|h| match h.area {
        Area::Rect(hx, hy, hw, hh) => x >= hx && x <= hx + hw && y >= hy && y <= hy + hh,
        Area::Wedge { cx, cy, r, a0, a1 } => {
            let (dx, dy) = (x - cx, y - cy);
            if dx * dx + dy * dy > r * r {
                return false;
            }
            let mut a = dy.atan2(dx);
            while a < a0 {
                a += std::f32::consts::TAU;
            }
            a <= a1
        }
    })
}

// ---------- SVG ----------

fn svg_color(c: Rgba) -> (String, String) {
    (format!("rgb({},{},{})", (c.0 * 255.0).round() as u8, (c.1 * 255.0).round() as u8, (c.2 * 255.0).round() as u8), if c.3 < 1.0 { format!("{:.3}", c.3) } else { "1".into() })
}

fn xml_esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The chart as an SVG document.
pub fn svg(sc: &Scene, w: f32, h: f32, background: Rgba) -> String {
    let (bg, _) = svg_color(background);
    let mut s = format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w:.0}\" height=\"{h:.0}\" viewBox=\"0 0 {w:.0} {h:.0}\" font-family=\"JetBrains Mono, DejaVu Sans Mono, monospace\">\n<rect width=\"100%\" height=\"100%\" fill=\"{bg}\"/>\n");
    for shape in &sc.shapes {
        match shape {
            Shape::Rect { x, y, w, h, r, c } => {
                let (f, o) = svg_color(*c);
                s.push_str(&format!("<rect x=\"{x:.1}\" y=\"{y:.1}\" width=\"{w:.1}\" height=\"{h:.1}\" rx=\"{r:.1}\" fill=\"{f}\" fill-opacity=\"{o}\"/>\n"));
            }
            Shape::Line { x0, y0, x1, y1, w, c } => {
                let (f, o) = svg_color(*c);
                s.push_str(&format!("<line x1=\"{x0:.1}\" y1=\"{y0:.1}\" x2=\"{x1:.1}\" y2=\"{y1:.1}\" stroke=\"{f}\" stroke-opacity=\"{o}\" stroke-width=\"{w:.1}\" stroke-linecap=\"round\"/>\n"));
            }
            Shape::Circle { x, y, r, c } => {
                let (f, o) = svg_color(*c);
                s.push_str(&format!("<circle cx=\"{x:.1}\" cy=\"{y:.1}\" r=\"{r:.1}\" fill=\"{f}\" fill-opacity=\"{o}\"/>\n"));
            }
            Shape::Tri { p, c } => {
                let (f, o) = svg_color(*c);
                s.push_str(&format!("<polygon points=\"{:.2},{:.2} {:.2},{:.2} {:.2},{:.2}\" fill=\"{f}\" fill-opacity=\"{o}\" stroke=\"{f}\" stroke-opacity=\"{o}\" stroke-width=\"0.4\"/>\n", p[0].0, p[0].1, p[1].0, p[1].1, p[2].0, p[2].1));
            }
            Shape::Text { x, y, size, text, c, align } => {
                let (f, o) = svg_color(*c);
                let anchor = match align {
                    -1 => "start",
                    0 => "middle",
                    _ => "end",
                };
                s.push_str(&format!("<text x=\"{x:.1}\" y=\"{:.1}\" font-size=\"{size:.0}\" fill=\"{f}\" fill-opacity=\"{o}\" text-anchor=\"{anchor}\">{}</text>\n", y + size * 0.85, xml_esc(text)));
            }
        }
    }
    s.push_str("</svg>\n");
    s
}

// ---------- a small rasteriser (the PNG export when the window cannot be captured) ----------

/// 5 × 7 glyphs, one byte per row (bit 4 is the left column).
fn glyph(c: char) -> [u8; 7] {
    match c {
        ' ' => [0; 7],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x11, 0x19, 0x15, 0x13, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x15, 0x0A],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x11, 0x0A, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        'a' => [0, 0, 0x0E, 0x01, 0x0F, 0x11, 0x0F],
        'b' => [0x10, 0x10, 0x16, 0x19, 0x11, 0x11, 0x1E],
        'c' => [0, 0, 0x0E, 0x10, 0x10, 0x11, 0x0E],
        'd' => [0x01, 0x01, 0x0D, 0x13, 0x11, 0x11, 0x0F],
        'e' => [0, 0, 0x0E, 0x11, 0x1F, 0x10, 0x0E],
        'f' => [0x06, 0x09, 0x08, 0x1C, 0x08, 0x08, 0x08],
        'g' => [0, 0, 0x0F, 0x11, 0x0F, 0x01, 0x0E],
        'h' => [0x10, 0x10, 0x16, 0x19, 0x11, 0x11, 0x11],
        'i' => [0x04, 0, 0x0C, 0x04, 0x04, 0x04, 0x0E],
        'j' => [0x02, 0, 0x06, 0x02, 0x02, 0x12, 0x0C],
        'k' => [0x10, 0x10, 0x12, 0x14, 0x18, 0x14, 0x12],
        'l' => [0x0C, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'm' => [0, 0, 0x1A, 0x15, 0x15, 0x11, 0x11],
        'n' => [0, 0, 0x16, 0x19, 0x11, 0x11, 0x11],
        'o' => [0, 0, 0x0E, 0x11, 0x11, 0x11, 0x0E],
        'p' => [0, 0, 0x1E, 0x11, 0x1E, 0x10, 0x10],
        'q' => [0, 0, 0x0D, 0x13, 0x0F, 0x01, 0x01],
        'r' => [0, 0, 0x16, 0x19, 0x10, 0x10, 0x10],
        's' => [0, 0, 0x0E, 0x10, 0x0E, 0x01, 0x1E],
        't' => [0x08, 0x08, 0x1C, 0x08, 0x08, 0x09, 0x06],
        'u' => [0, 0, 0x11, 0x11, 0x11, 0x13, 0x0D],
        'v' => [0, 0, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'w' => [0, 0, 0x11, 0x11, 0x15, 0x15, 0x0A],
        'x' => [0, 0, 0x11, 0x0A, 0x04, 0x0A, 0x11],
        'y' => [0, 0, 0x11, 0x11, 0x0F, 0x01, 0x0E],
        'z' => [0, 0, 0x1F, 0x02, 0x04, 0x08, 0x1F],
        '.' => [0, 0, 0, 0, 0, 0x0C, 0x0C],
        ',' => [0, 0, 0, 0, 0x0C, 0x04, 0x08],
        '-' | '−' => [0, 0, 0, 0x1F, 0, 0, 0],
        '+' => [0, 0x04, 0x04, 0x1F, 0x04, 0x04, 0],
        ':' => [0, 0x0C, 0x0C, 0, 0x0C, 0x0C, 0],
        ';' => [0, 0x0C, 0x0C, 0, 0x0C, 0x04, 0x08],
        '/' => [0, 0x01, 0x02, 0x04, 0x08, 0x10, 0],
        '%' => [0x18, 0x19, 0x02, 0x04, 0x08, 0x13, 0x03],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        '[' => [0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E],
        ']' => [0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E],
        '_' => [0, 0, 0, 0, 0, 0, 0x1F],
        '\'' => [0x0C, 0x04, 0x08, 0, 0, 0, 0],
        '"' => [0x0A, 0x0A, 0x0A, 0, 0, 0, 0],
        '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0, 0x04],
        '?' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0, 0x04],
        '=' => [0, 0, 0x1F, 0, 0x1F, 0, 0],
        '<' => [0x02, 0x04, 0x08, 0x10, 0x08, 0x04, 0x02],
        '>' => [0x08, 0x04, 0x02, 0x01, 0x02, 0x04, 0x08],
        '#' => [0x0A, 0x0A, 0x1F, 0x0A, 0x1F, 0x0A, 0x0A],
        '*' => [0, 0x04, 0x15, 0x0E, 0x15, 0x04, 0],
        '@' => [0x0E, 0x11, 0x01, 0x0D, 0x15, 0x15, 0x0E],
        '&' => [0x0C, 0x12, 0x14, 0x08, 0x15, 0x12, 0x0D],
        '$' => [0x04, 0x0F, 0x14, 0x0E, 0x05, 0x1E, 0x04],
        '|' => [0x04; 7],
        '·' => [0, 0, 0, 0x04, 0, 0, 0],
        '…' => [0, 0, 0, 0, 0, 0, 0x15],
        '×' => [0, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0],
        _ => [0x1F, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1F],
    }
}

struct Canvas {
    w: usize,
    h: usize,
    px: Vec<[f32; 4]>,
}

impl Canvas {
    fn blend(&mut self, x: i64, y: i64, c: Rgba) {
        if x < 0 || y < 0 || x as usize >= self.w || y as usize >= self.h {
            return;
        }
        let p = &mut self.px[y as usize * self.w + x as usize];
        let a = c.3;
        p[0] = c.0 * a + p[0] * (1.0 - a);
        p[1] = c.1 * a + p[1] * (1.0 - a);
        p[2] = c.2 * a + p[2] * (1.0 - a);
        p[3] = a + p[3] * (1.0 - a);
    }
    fn bbox(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> (i64, i64, i64, i64) {
        (x0.floor().max(0.0) as i64, y0.floor().max(0.0) as i64, (x1.ceil() as i64).min(self.w as i64 - 1), (y1.ceil() as i64).min(self.h as i64 - 1))
    }
    fn tri(&mut self, p: [(f32, f32); 3], c: Rgba) {
        let (xa, xb) = (p.iter().map(|q| q.0).fold(f32::MAX, f32::min), p.iter().map(|q| q.0).fold(f32::MIN, f32::max));
        let (ya, yb) = (p.iter().map(|q| q.1).fold(f32::MAX, f32::min), p.iter().map(|q| q.1).fold(f32::MIN, f32::max));
        let (x0, y0, x1, y1) = self.bbox(xa, ya, xb, yb);
        let edge = |a: (f32, f32), b: (f32, f32), x: f32, y: f32| (b.0 - a.0) * (y - a.1) - (b.1 - a.1) * (x - a.0);
        for y in y0..=y1 {
            for x in x0..=x1 {
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                let e0 = edge(p[0], p[1], fx, fy);
                let e1 = edge(p[1], p[2], fx, fy);
                let e2 = edge(p[2], p[0], fx, fy);
                if (e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0) || (e0 <= 0.0 && e1 <= 0.0 && e2 <= 0.0) {
                    self.blend(x, y, c);
                }
            }
        }
    }
    fn circle(&mut self, cx: f32, cy: f32, r: f32, c: Rgba) {
        let (x0, y0, x1, y1) = self.bbox(cx - r, cy - r, cx + r, cy + r);
        for y in y0..=y1 {
            for x in x0..=x1 {
                let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
                if dx * dx + dy * dy <= r * r {
                    self.blend(x, y, c);
                }
            }
        }
    }
    fn rect(&mut self, rx: f32, ry: f32, rw: f32, rh: f32, r: f32, c: Rgba) {
        let (x0, y0, x1, y1) = self.bbox(rx, ry, rx + rw - 0.01, ry + rh - 0.01);
        for y in y0..=y1 {
            for x in x0..=x1 {
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                if fx < rx || fx > rx + rw || fy < ry || fy > ry + rh {
                    continue;
                }
                if r > 0.0 {
                    let cx = fx.clamp(rx + r, rx + rw - r);
                    let cy = fy.clamp(ry + r, ry + rh - r);
                    if (fx - cx).powi(2) + (fy - cy).powi(2) > r * r {
                        continue;
                    }
                }
                self.blend(x, y, c);
            }
        }
    }
    fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, w: f32, c: Rgba) {
        let (dx, dy) = (x1 - x0, y1 - y0);
        let len = (dx * dx + dy * dy).sqrt().max(1e-6);
        let (nx, ny) = (-dy / len * w / 2.0, dx / len * w / 2.0);
        let a = (x0 + nx, y0 + ny);
        let b = (x1 + nx, y1 + ny);
        let cc = (x1 - nx, y1 - ny);
        let d = (x0 - nx, y0 - ny);
        // one pass per pixel: a quad as two triangles would blend the diagonal twice
        let xs = [a.0, b.0, cc.0, d.0];
        let ys = [a.1, b.1, cc.1, d.1];
        let (bx0, by0, bx1, by1) = self.bbox(xs.iter().copied().fold(f32::MAX, f32::min), ys.iter().copied().fold(f32::MAX, f32::min), xs.iter().copied().fold(f32::MIN, f32::max), ys.iter().copied().fold(f32::MIN, f32::max));
        for y in by0..=by1 {
            for x in bx0..=bx1 {
                let (fx, fy) = (x as f32 + 0.5 - x0, y as f32 + 0.5 - y0);
                let along = (fx * dx + fy * dy) / len;
                let across = (fx * -dy + fy * dx) / len;
                if along >= 0.0 && along <= len && across.abs() <= w / 2.0 {
                    self.blend(x, y, c);
                }
            }
        }
    }
    fn text(&mut self, x: f32, y: f32, size: f32, text: &str, c: Rgba, align: i8, scale: f32) {
        let k = size * scale * 0.1;
        let width = text.chars().count() as f32 * 6.0 * k;
        let x = match align {
            -1 => x,
            0 => x - width / 2.0,
            _ => x - width,
        };
        let top = y + size * scale * 0.15;
        for (i, ch) in text.chars().enumerate() {
            let g = glyph(ch);
            let gx = x + i as f32 * 6.0 * k;
            for (row, bits) in g.iter().enumerate() {
                for col in 0..5 {
                    if bits & (0x10 >> col) != 0 {
                        self.rect(gx + col as f32 * k, top + row as f32 * k, k, k, 0.0, c);
                    }
                }
            }
        }
    }
}

/// The chart as RGBA pixels (w × h logical units at `scale` pixels each), drawn at twice that and averaged down.
pub fn raster(sc: &Scene, w: f32, h: f32, scale: f32, background: Rgba) -> (Vec<u8>, usize, usize) {
    let ss = 2.0;
    let (fw, fh) = ((w * scale).round().max(1.0) as usize, (h * scale).round().max(1.0) as usize);
    let s = scale * ss;
    let mut cv = Canvas { w: fw * 2, h: fh * 2, px: vec![[background.0, background.1, background.2, 1.0]; fw * fh * 4] };
    for shape in &sc.shapes {
        match shape {
            Shape::Rect { x, y, w, h, r, c } => cv.rect(x * s, y * s, w * s, h * s, r * s, *c),
            Shape::Line { x0, y0, x1, y1, w, c } => {
                cv.line(x0 * s, y0 * s, x1 * s, y1 * s, (w * s).max(1.0), *c);
                if *w > 1.5 {
                    cv.circle(x1 * s, y1 * s, w * s / 2.0, *c);
                }
            }
            Shape::Circle { x, y, r, c } => cv.circle(x * s, y * s, r * s, *c),
            Shape::Tri { p, c } => cv.tri([(p[0].0 * s, p[0].1 * s), (p[1].0 * s, p[1].1 * s), (p[2].0 * s, p[2].1 * s)], *c),
            Shape::Text { x, y, size, text, c, align } => cv.text(x * s, y * s, *size, text, *c, *align, s),
        }
    }
    let mut out = vec![0u8; fw * fh * 4];
    for y in 0..fh {
        for x in 0..fw {
            let mut acc = [0f32; 4];
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let p = cv.px[(y * 2 + dy) * cv.w + x * 2 + dx];
                for i in 0..4 {
                    acc[i] += p[i] / 4.0;
                }
            }
            for i in 0..4 {
                out[(y * fw + x) * 4 + i] = (acc[i].clamp(0.0, 1.0) * 255.0).round() as u8;
            }
        }
    }
    (out, fw, fh)
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let mut body = Vec::with_capacity(4 + data.len());
    body.extend_from_slice(kind);
    body.extend_from_slice(data);
    out.extend_from_slice(&body);
    out.extend_from_slice(&crate::views::sql::sqlcore::transfer::crc32(0, &body).to_be_bytes());
}

/// RGBA pixels as a PNG file (8 bits per channel, the image compressed with zlib).
pub fn png(rgba: &[u8], w: usize, h: usize) -> Vec<u8> {
    use std::io::Write;
    let mut raw = Vec::with_capacity((w * 4 + 1) * h);
    for y in 0..h {
        raw.push(0); // no filter
        raw.extend_from_slice(&rgba[y * w * 4..(y + 1) * w * 4]);
    }
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    let _ = z.write_all(&raw);
    let data = z.finish().unwrap_or_default();
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(w as u32).to_be_bytes());
    ihdr.extend_from_slice(&(h as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &data);
    chunk(&mut out, b"IEND", &[]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cols() -> Vec<Col> {
        vec![Col { name: "month".into(), ..Default::default() }, Col { name: "region".into(), ..Default::default() }, Col { name: "sales".into(), cat: Cat::Num, ..Default::default() }, Col { name: "cost".into(), cat: Cat::Num, ..Default::default() }]
    }

    fn rows() -> Vec<Vec<Value>> {
        let r = |m: &str, g: &str, s: i64, c: f64| vec![Value::Text(m.into()), Value::Text(g.into()), Value::Int(s), Value::Float(c)];
        vec![r("2026-02", "north", 10, 1.0), r("2026-01", "north", 5, 2.0), r("2026-01", "south", 7, 3.0), r("2026-02", "north", 20, 4.0), r("2026-03", "south", 1, 5.0)]
    }

    #[test]
    fn sql_chart_aggregation_and_series() {
        let cfg = Config { kind: ChartKind::Bar, x: 0, ys: vec![2], series: None, agg: Agg::Sum };
        let m = build(&cols(), &rows(), &cfg).unwrap();
        assert_eq!(m.categories, vec!["2026-01", "2026-02", "2026-03"]);
        assert_eq!(m.series.len(), 1);
        assert_eq!(m.series[0].points, vec![(0.0, 12.0), (1.0, 30.0), (2.0, 1.0)]);
        let avg = build(&cols(), &rows(), &Config { agg: Agg::Avg, ..cfg.clone() }).unwrap();
        assert_eq!(avg.series[0].points[1], (1.0, 15.0));
        let cnt = build(&cols(), &rows(), &Config { agg: Agg::Count, ..cfg.clone() }).unwrap();
        assert_eq!(cnt.series[0].points, vec![(0.0, 2.0), (1.0, 2.0), (2.0, 1.0)]);
        assert_eq!(cnt.y_label, "count of rows");
        let mx = build(&cols(), &rows(), &Config { agg: Agg::Max, ..cfg.clone() }).unwrap();
        assert_eq!(mx.series[0].points[1], (1.0, 20.0));
        // a series column splits the values
        let by = build(&cols(), &rows(), &Config { series: Some(1), ..cfg.clone() }).unwrap();
        assert_eq!(by.series.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), vec!["north", "south"]);
        assert_eq!(by.series[1].points, vec![(0.0, 7.0), (2.0, 1.0)]);
        // two Y columns with a series column
        let two = build(&cols(), &rows(), &Config { ys: vec![2, 3], series: Some(1), ..cfg.clone() }).unwrap();
        assert_eq!(two.series.len(), 4);
        assert_eq!(two.series[1].name, "cost · north");
        // count without a Y column
        let rows_only = build(&cols(), &rows(), &Config { ys: vec![], agg: Agg::Count, ..cfg.clone() }).unwrap();
        assert_eq!(rows_only.series[0].points.iter().map(|p| p.1).sum::<f64>(), 5.0);
        assert!(build(&cols(), &rows(), &Config { ys: vec![], ..cfg.clone() }).is_err());
        assert!(build(&cols(), &[], &cfg).is_err());
        // numbers on X are sorted as numbers; a scatter keeps them as values
        let nrows: Vec<Vec<Value>> = [10, 9, 100].iter().map(|x| vec![Value::Text(x.to_string()), Value::Null, Value::Int(*x), Value::Null]).collect();
        let n = build(&cols(), &nrows, &cfg).unwrap();
        assert_eq!(n.categories, vec!["9", "10", "100"]);
        let sc = build(&cols(), &nrows, &Config { kind: ChartKind::Scatter, ..cfg.clone() }).unwrap();
        assert!(sc.numeric_x);
        assert_eq!(sc.series[0].points, vec![(10.0, 10.0), (9.0, 9.0), (100.0, 100.0)]);
        // a pie: slices by size, the small ones as Other
        let many: Vec<Vec<Value>> = (0..20).map(|i| vec![Value::Text(format!("c{i}")), Value::Null, Value::Int(i + 1), Value::Null]).collect();
        let pie = build(&cols(), &many, &Config { kind: ChartKind::Pie, ..cfg.clone() }).unwrap();
        assert_eq!(pie.categories.len(), 12);
        assert_eq!(pie.categories[0], "c19");
        assert_eq!(pie.categories[11], "Other");
        assert_eq!(pie.series[0].points.iter().map(|p| p.1).sum::<f64>(), 210.0);
        // never more than 8 series
        let wide: Vec<Vec<Value>> = (0..12).map(|i| vec![Value::Text("a".into()), Value::Text(format!("s{i}")), Value::Int(i), Value::Null]).collect();
        let w = build(&cols(), &wide, &Config { series: Some(1), ..cfg.clone() }).unwrap();
        assert_eq!(w.series.len(), 8);
        assert!(w.note.contains("8 largest"));
    }

    #[test]
    fn sql_chart_ticks() {
        assert_eq!(nice_ticks(0.0, 30.0, 5), vec![0.0, 10.0, 20.0, 30.0]);
        assert_eq!(nice_ticks(0.0, 97.0, 5), vec![0.0, 20.0, 40.0, 60.0, 80.0, 100.0]);
        assert_eq!(nice_ticks(-3.0, 12.0, 5), vec![-5.0, 0.0, 5.0, 10.0, 15.0]);
        assert_eq!(nice_ticks(0.0, 1.0, 4), vec![0.0, 0.25, 0.5, 0.75, 1.0]);
        let t = nice_ticks(5.0, 5.0, 4);
        assert!(t.first().unwrap() < &5.0 && t.last().unwrap() > &5.0);
        assert_eq!(fmt_tick(0.25, 0.25), "0.25");
        assert_eq!(fmt_tick(20.0, 20.0), "20");
        assert_eq!(fmt_tick(2_500_000.0, 500_000.0), "2.5M");
        assert_eq!(fmt_tick(40_000.0, 10_000.0), "40k");
        assert_eq!(fmt_value(1.5), "1.5");
        assert_eq!(fmt_value(3.0), "3");
        assert_eq!(fmt_value(1.0 / 3.0), "0.3333");
    }

    #[test]
    fn sql_chart_layout_svg_png() {
        let pal = Palette { surface: (1.0, 1.0, 1.0, 1.0), text: (0.0, 0.0, 0.0, 1.0), muted: (0.5, 0.5, 0.5, 1.0), grid: (0.9, 0.9, 0.9, 1.0), axis: (0.7, 0.7, 0.7, 1.0), series: series_colors(false) };
        for kind in ChartKind::ALL {
            let m = build(&cols(), &rows(), &Config { kind, x: 0, ys: vec![2], series: Some(1), agg: Agg::Sum }).unwrap();
            let sc = layout(&m, kind, 380.0, 260.0, &pal);
            assert!(!sc.shapes.is_empty() && !sc.hits.is_empty(), "{kind:?}");
            // everything inside the box
            for s in &sc.shapes {
                if let Shape::Rect { x, y, w, h, .. } = s {
                    assert!(*x >= 0.0 && *y >= 0.0 && x + w <= 380.5 && y + h <= 260.5, "{kind:?} {s:?}");
                }
            }
            let svg = svg(&sc, 380.0, 260.0, pal.surface);
            assert!(svg.starts_with("<svg") && svg.trim_end().ends_with("</svg>"));
        }
        let m = build(&cols(), &rows(), &Config { kind: ChartKind::Bar, x: 0, ys: vec![2], series: None, agg: Agg::Sum }).unwrap();
        let sc = layout(&m, ChartKind::Bar, 300.0, 200.0, &pal);
        let Some(Hit { area: Area::Rect(x, y, w, h), .. }) = sc.hits.get(1).cloned() else { panic!() };
        assert_eq!(hit_test(&sc.hits, x + w / 2.0, y + h / 2.0).map(|h| h.label.as_str()), Some("sales · 2026-02: 30"));
        assert!(hit_test(&sc.hits, 1.0, 1.0).is_none());
        let pie = build(&cols(), &rows(), &Config { kind: ChartKind::Pie, x: 0, ys: vec![2], series: None, agg: Agg::Sum }).unwrap();
        let ps = layout(&pie, ChartKind::Pie, 300.0, 300.0, &pal);
        assert!(ps.hits.iter().all(|h| matches!(h.area, Area::Wedge { .. })));
        // pixels and a PNG of them
        let (px, w, h) = raster(&sc, 300.0, 200.0, 1.0, pal.surface);
        assert_eq!((w, h, px.len()), (300, 200, 300 * 200 * 4));
        assert_eq!(&px[0..4], &[255, 255, 255, 255]);
        assert!(px.chunks(4).any(|p| p[0] < 100 && p[2] > 150), "a blue bar is drawn");
        let file = png(&px, w, h);
        assert_eq!(&file[..8], &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
        assert_eq!(&file[12..16], b"IHDR");
        assert_eq!(u32::from_be_bytes([file[16], file[17], file[18], file[19]]), 300);
        let crc = u32::from_be_bytes([file[29], file[30], file[31], file[32]]);
        assert_eq!(crc, crate::views::sql::sqlcore::transfer::crc32(0, &file[12..29]));
        // the image data inflates back to the rows with their filter bytes
        let len = u32::from_be_bytes([file[33], file[34], file[35], file[36]]) as usize;
        assert_eq!(&file[37..41], b"IDAT");
        let mut back = Vec::new();
        use std::io::Read;
        flate2::read::ZlibDecoder::new(&file[41..41 + len]).read_to_end(&mut back).unwrap();
        assert_eq!(back.len(), (300 * 4 + 1) * 200);
        assert_eq!(&back[1..5], &px[0..4]);
        assert!(file.ends_with(&[0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xae, 0x42, 0x60, 0x82]));
    }
}
