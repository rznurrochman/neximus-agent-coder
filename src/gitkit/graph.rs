//! The commit graph (legacy/public/js/gitk/graph.js): which lane (column) each commit sits in, and the lines between
//! them. Lanes never move sideways once a line is in them, which keeps long lines straight; a branch that starts or
//! ends bends into its neighbour's lane with a curve, as in GitKraken.

pub const ROW_H: f32 = 28.0;
pub const LANE_W: f32 = 16.0;
pub const PAD: f32 = 12.0;
/// The lane colours of the legacy page (they are the same in both themes there).
pub const LANE_COLORS: [u32; 12] = [0x4da3ff, 0xf472b6, 0x34d399, 0xfbbf24, 0xa78bfa, 0x22d3ee, 0xfb923c, 0xf87171, 0xa3e635, 0xe879f9, 0x60a5fa, 0x2dd4bf];

pub fn lane_color(i: usize) -> (f32, f32, f32) {
    let c = LANE_COLORS[i % LANE_COLORS.len()];
    (((c >> 16) & 255) as f32 / 255.0, ((c >> 8) & 255) as f32 / 255.0, (c & 255) as f32 / 255.0)
}

pub fn lane_x(i: usize) -> f32 {
    PAD + i as f32 * LANE_W
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub sha: String,
    pub lane: usize,
    /// what each lane waits for above the row / below it
    pub before: Vec<Option<String>>,
    pub after: Vec<Option<String>>,
    /// lanes that end in this commit
    pub joins: Vec<usize>,
    /// the lanes its lines go down to
    pub parents: Vec<usize>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub rows: Vec<Row>,
    pub width: usize,
}

/// commits: (sha, parents), newest first.
pub fn layout(commits: &[(String, Vec<String>)]) -> Layout {
    let mut lanes: Vec<Option<String>> = Vec::new();
    let mut rows = Vec::with_capacity(commits.len());
    let mut width = 1;
    fn free(lanes: &mut Vec<Option<String>>) -> usize {
        if let Some(i) = lanes.iter().position(Option::is_none) {
            return i;
        }
        lanes.push(None);
        lanes.len() - 1
    }
    for (sha, parents) in commits {
        let before = lanes.clone();
        let lane = match lanes.iter().position(|l| l.as_deref() == Some(sha.as_str())) {
            Some(i) => i,
            None => free(&mut lanes),
        };
        let mut joins = Vec::new();
        for (i, l) in lanes.iter_mut().enumerate() {
            if i != lane && l.as_deref() == Some(sha.as_str()) {
                joins.push(i);
                *l = None;
            }
        }
        let mut plist = Vec::new();
        match parents.first() {
            None => lanes[lane] = None,
            Some(first) => {
                // the parent already waits in a lane further left: join it there
                let there = lanes.iter().position(|l| l.as_deref() == Some(first.as_str()));
                match there {
                    Some(t) if t < lane => {
                        lanes[lane] = None;
                        plist.push(t);
                    }
                    _ => {
                        lanes[lane] = Some(first.clone());
                        plist.push(lane);
                    }
                }
            }
        }
        for p in parents.iter().skip(1) {
            let j = match lanes.iter().position(|l| l.as_deref() == Some(p.as_str())) {
                Some(j) => j,
                None => {
                    let j = free(&mut lanes);
                    lanes[j] = Some(p.clone());
                    j
                }
            };
            plist.push(j);
        }
        while lanes.last().is_some_and(Option::is_none) {
            lanes.pop();
        }
        width = width.max(before.len()).max(lanes.len()).max(lane + 1);
        rows.push(Row { sha: sha.clone(), lane, before, after: lanes.clone(), joins, parents: plist });
    }
    Layout { rows, width }
}

/// What the dot of a row looks like.
#[derive(Clone, Debug, PartialEq)]
pub enum Dot {
    Commit { head: bool, initials: String },
    Merge,
    Wip,
}

/// A line of the graph inside one row: from (lane, y fraction) to (lane, y fraction), in a lane's colour.
#[derive(Clone, Debug, PartialEq)]
pub struct Seg {
    pub from: (usize, f32),
    pub to: (usize, f32),
    pub color: usize,
}

/// The segments of row `r` (y fractions: 0 top, 0.5 middle, 1 bottom), lanes clamped to `max_lanes`.
pub fn segments(lay: &Layout, r: usize, max_lanes: usize) -> Vec<Seg> {
    let row = &lay.rows[r];
    let clamp = |i: usize| i.min(max_lanes.saturating_sub(1));
    let mut out = Vec::new();
    for (i, sha) in row.before.iter().enumerate() {
        let Some(sha) = sha else { continue };
        if i >= max_lanes {
            continue;
        }
        if *sha == row.sha {
            out.push(Seg { from: (i, 0.0), to: (clamp(row.lane), 0.5), color: i });
        } else if row.after.get(i).and_then(|x| x.as_ref()) == Some(sha) {
            out.push(Seg { from: (i, 0.0), to: (i, 1.0), color: i });
        }
    }
    for &j in &row.parents {
        if j >= max_lanes && row.lane >= max_lanes {
            continue;
        }
        out.push(Seg { from: (clamp(row.lane), 0.5), to: (clamp(j), 1.0), color: if j == row.lane { row.lane } else { j } });
    }
    out
}

/// Width of the graph column for `lanes` lanes.
pub fn graph_width(lanes: usize) -> f32 {
    lane_x(lanes.max(1) - 1) + PAD
}

/// Initials of an author, for the dot (legacy initials()).
pub fn initials(name: &str) -> String {
    let s: String = name
        .split(|c: char| c.is_whitespace() || c == '.' || c == '_' || c == '-')
        .filter(|w| !w.is_empty())
        .take(2)
        .filter_map(|w| w.chars().next())
        .flat_map(char::to_uppercase)
        .collect();
    if s.is_empty() { "?".into() } else { s }
}

/// The colour of an avatar (legacy hashColor: hsl(h 60% 55%)).
pub fn hash_color(text: &str) -> (f32, f32, f32) {
    let mut h: i32 = 0;
    for c in text.encode_utf16() {
        h = h.wrapping_mul(31).wrapping_add(c as i32);
    }
    let hue = (h.unsigned_abs() % 360) as f32;
    hsl(hue, 0.6, 0.55)
}

pub fn hsl(h: f32, s: f32, l: f32) -> (f32, f32, f32) {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = h / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    (r + m, g + m, b + m)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(sha: &str, parents: &[&str]) -> (String, Vec<String>) {
        (sha.to_string(), parents.iter().map(|p| p.to_string()).collect())
    }

    #[test]
    fn straight_line() {
        let lay = layout(&[c("c", &["b"]), c("b", &["a"]), c("a", &[])]);
        assert_eq!(lay.width, 1);
        assert!(lay.rows.iter().all(|r| r.lane == 0));
        assert_eq!(lay.rows[2].after, Vec::<Option<String>>::new());
    }

    #[test]
    fn branch_and_merge() {
        // m merges f into main: m(b, f), f(a), b(a), a
        let lay = layout(&[c("m", &["b", "f"]), c("f", &["a"]), c("b", &["a"]), c("a", &[])]);
        assert_eq!(lay.width, 2);
        assert_eq!(lay.rows[0].parents, vec![0, 1]);
        assert_eq!(lay.rows[1].lane, 1);
        // f's parent a goes to lane 1 (nothing waits for a yet), b then waits in lane 0 and a joins there
        assert_eq!(lay.rows[2].lane, 0);
        assert_eq!(lay.rows[3].lane, 0);
        assert_eq!(lay.rows[3].joins, vec![1]);
        let segs = segments(&lay, 0, 14);
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[1], Seg { from: (0, 0.5), to: (1, 1.0), color: 1 });
    }

    #[test]
    fn wip_on_top() {
        let lay = layout(&[c("WIP", &["h"]), c("h", &[])]);
        assert_eq!(lay.rows[1].lane, 0);
        assert_eq!(segments(&lay, 1, 14)[0], Seg { from: (0, 0.0), to: (0, 0.5), color: 0 });
    }

    #[test]
    fn initials_and_colours() {
        assert_eq!(initials("Ada Lovelace"), "AL");
        assert_eq!(initials("bob.smith"), "BS");
        assert_eq!(initials(""), "?");
        let (r, g, b) = hsl(0.0, 0.6, 0.55);
        assert!((r - 0.82).abs() < 0.01 && (g - 0.28).abs() < 0.01 && (b - 0.28).abs() < 0.01);
    }
}
