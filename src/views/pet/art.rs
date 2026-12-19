//! The pet's drawing: the layers of ui/pet/pet.json (the user's design: an ape with glasses between two braces) as
//! textures, with the eyes, brows, mouth and marks drawn over them by mood.
//! mobile/flutter/lib/pet/painter.dart draws the same: change both.
use super::brain::Mood;
use crate::ui::esc;
use raven::*;
use serde_json::Value;

pub struct Art {
    w: f32,
    h: f32,
    brace_l: Rid,
    brace_r: Rid,
    head: Rid,
}

/// What moves from one frame to the next.
#[derive(Clone, Copy, Default)]
pub struct Pose {
    /// seconds, for what swings
    pub t: f32,
    /// 1 open .. 0 closed
    pub lids: f32,
    /// where the eyes look, -1..1
    pub look: (f32, f32),
    /// height of a hop, 0..1
    pub hop: f32,
}

const INK: (f32, f32, f32) = (0.106, 0.145, 0.200);
const PINK: (f32, f32, f32) = (0.98, 0.36, 0.52);
const BLUE: (f32, f32, f32) = (0.30, 0.60, 0.98);
const AMBER: (f32, f32, f32) = (0.98, 0.75, 0.14);

impl Art {
    pub fn load(json: &str) -> Option<Art> {
        let v: Value = serde_json::from_str(json).ok()?;
        let (w, h) = (v["width"].as_f64()? as f32, v["height"].as_f64()? as f32);
        let layer = |name: &str| -> Option<Rid> {
            let paths: String = v["layers"][name].as_array()?.iter().map(|p| format!(r#"<path fill="{}" d="{}"/>"#, esc(p["fill"].as_str().unwrap_or("")), esc(p["d"].as_str().unwrap_or("")))).collect();
            let svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}">{paths}</svg>"#);
            let t = unsafe { Rtexture_create_from_svg(svg.as_ptr() as *const _, svg.len(), 0.0) };
            (t != R_INVALID_ID).then_some(t)
        };
        Some(Art { w, h, brace_l: layer("braceL")?, brace_r: layer("braceR")?, head: layer("head")? })
    }

    /// Height of a pet SIZE wide.
    pub fn height(&self, size: f32) -> f32 {
        size * self.h / self.w
    }

    /// Draws the pet SIZE wide with its top left corner at (X, Y).
    pub fn paint(&self, p: *mut RPainter, x: f32, y: f32, size: f32, mood: Mood, pose: &Pose) {
        let k = size / self.w;
        let t = pose.t;
        // the head breathes, hops, shakes; the braces follow late, like hands
        let (mut dx, mut dy, mut open) = (0.0, (t * 1.6).sin() * 2.0, 0.0);
        match mood {
            Mood::Working => {
                dy = (t * 7.0).sin() * 2.5;
                open = (t * 7.0).sin() * 5.0;
            }
            Mood::Done | Mood::Love => {
                dy = -(t * 8.0).sin().abs() * 12.0;
                open = 5.0 + (t * 8.0).sin() * 6.0;
            }
            Mood::Error => dx = (t * 26.0).sin() * 3.5,
            Mood::Waiting => open = (t * 3.0).sin() * 4.0,
            Mood::Drag => {
                dx = (t * 9.0).sin() * 3.0;
                open = 7.0;
            }
            Mood::Sleep => dy = 4.0 + (t * 1.1).sin() * 3.0,
            Mood::Idle => {}
        }
        dy -= pose.hop * 22.0;
        let image = |tex: Rid, dx: f32, dy: f32| unsafe { Rdraw_image(p, tex, x + dx * k, y + dy * k, size, self.h * k, 1.0, 1.0, 1.0, 1.0) };
        image(self.brace_l, dx * 0.5 - open, dy * 0.4);
        image(self.brace_r, dx * 0.5 + open, dy * 0.4);
        image(self.head, dx, dy);
        let (ox, oy) = (x + dx * k, y + dy * k);
        let line = |x0: f32, y0: f32, x1: f32, y1: f32, w: f32| unsafe { Rdraw_line(p, ox + x0 * k, oy + y0 * k, ox + x1 * k, oy + y1 * k, w * k, INK.0, INK.1, INK.2, 1.0) };
        // an arc from x0 to x1 at Y, its middle BEND lower
        let arc = |x0: f32, x1: f32, y: f32, bend: f32, w: f32| unsafe {
            let third = (x1 - x0) * 0.22;
            Rdraw_curve(p, ox + x0 * k, oy + y * k, ox + (x0 + third) * k, oy + (y + bend * 1.33) * k, ox + (x1 - third) * k, oy + (y + bend * 1.33) * k, ox + x1 * k, oy + y * k, w * k, INK.0, INK.1, INK.2, 1.0)
        };

        // eyes
        let (lx, ly) = match mood {
            Mood::Working => ((t * 2.4).sin() * 7.0, 7.0),
            Mood::Waiting => (pose.look.0 * 8.0, -3.0 + pose.look.1 * 6.0),
            _ => (pose.look.0 * 9.0, pose.look.1 * 8.0),
        };
        for ex in [136.0, 218.0] {
            match mood {
                Mood::Done | Mood::Love => arc(ex - 13.0, ex + 13.0, 153.0, -13.0, 6.0),
                Mood::Sleep => arc(ex - 13.0, ex + 13.0, 149.0, 8.0, 5.0),
                Mood::Error => {
                    line(ex - 9.0, 139.0, ex + 9.0, 157.0, 5.5);
                    line(ex + 9.0, 139.0, ex - 9.0, 157.0, 5.5);
                }
                _ => {
                    let r = if mood == Mood::Drag { 14.0 } else { 11.0 };
                    let h = (r * 2.0 * pose.lids).max(4.0);
                    unsafe { Rdraw_rect(p, ox + (ex + lx - r) * k, oy + (148.0 + ly - h / 2.0) * k, 2.0 * r * k, h * k, (r.min(h / 2.0)) * k, INK.0, INK.1, INK.2, 1.0) };
                }
            }
        }
        // brows, over the glasses
        match mood {
            Mood::Waiting | Mood::Drag => {
                arc(116.0, 152.0, 108.0, -7.0, 5.0);
                arc(202.0, 238.0, 108.0, -7.0, 5.0);
            }
            Mood::Error => {
                line(118.0, 99.0, 150.0, 109.0, 5.0);
                line(236.0, 99.0, 204.0, 109.0, 5.0);
            }
            _ => {}
        }
        // mouth: the frown of the design at rest
        match mood {
            Mood::Done | Mood::Love => arc(140.0, 214.0, 228.0, 22.0, 6.5),
            Mood::Working => arc(152.0, 202.0, 236.0, -3.0, 6.0),
            Mood::Waiting => arc(150.0, 204.0, 234.0, 7.0, 6.0),
            Mood::Drag => unsafe { Rdraw_circle(p, ox + 177.0 * k, oy + 234.0 * k, 13.0 * k, INK.0, INK.1, INK.2, 1.0) },
            Mood::Sleep => arc(160.0, 194.0, 236.0, 4.0, 5.0),
            _ => arc(135.0, 219.0, 240.0, -11.0, 6.5),
        }
        // marks
        let text = |s: &str, size: f32, tx: f32, ty: f32, c: (f32, f32, f32), a: f32| unsafe { Rdraw_text(p, R_INVALID_ID, (size * k).max(8.0), x + tx * k, y + ty * k, cstr(s).as_ptr(), c.0, c.1, c.2, a) };
        match mood {
            Mood::Sleep => {
                for i in 0..3 {
                    let f = (t * 0.35 + i as f32 / 3.0).fract();
                    text("z", 34.0 + f * 26.0, 262.0 + f * 40.0, 70.0 - f * 70.0, BLUE, 1.0 - f);
                }
            }
            Mood::Love => {
                for i in 0..3 {
                    let f = (t * 0.7 + i as f32 / 3.0).fract();
                    heart(p, x + (70.0 + i as f32 * 105.0 + (t * 4.0 + i as f32).sin() * 8.0) * k, y + (90.0 - f * 85.0) * k, 15.0 * k, 1.0 - f);
                }
            }
            Mood::Waiting => text("?", 60.0, 292.0, (t * 3.0).sin() * 4.0, AMBER, 1.0),
            _ => {}
        }
    }
}

fn heart(p: *mut RPainter, cx: f32, cy: f32, r: f32, a: f32) {
    unsafe {
        Rdraw_circle(p, cx - r * 0.5, cy, r * 0.56, PINK.0, PINK.1, PINK.2, a);
        Rdraw_circle(p, cx + r * 0.5, cy, r * 0.56, PINK.0, PINK.1, PINK.2, a);
        Rdraw_triangle(p, cx - r * 0.99, cy + r * 0.26, cx + r * 0.99, cy + r * 0.26, cx, cy + r * 1.35, PINK.0, PINK.1, PINK.2, a);
    }
}
