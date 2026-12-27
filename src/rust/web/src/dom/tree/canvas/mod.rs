//! A bitmap is owned by the canvas node. Moving the node preserves it,
//! cloning the node copies only its attributes, and resizing resets drawing
//! state without replacing the 2D context seen by script.
use super::{
    Argument, NodeId, ResultValue as Value, Tree,
    style::{self, values},
};
use crate::{Object, graphics::geometry::matrix::Matrix};
use base64::{Engine, engine::general_purpose::STANDARD};
use flate2::{Compression, write::ZlibEncoder};
use std::{
    io::Write,
    sync::{Arc, Mutex},
};

// Bound work and allocation per surface, including when exporting a blank
// canvas directly from untrusted width and height content attributes.
const MAX_PIXELS: usize = 4096 * 4096;
const MAX_SIDE: usize = 32_767;

#[derive(Clone, Copy)]
pub struct ImageDataMeta {
    pub width: u32,
    pub height: u32,
    pub color_space: &'static str,
    pub pixel_format: &'static str,
}

#[derive(Clone, Copy)]
pub enum GradientKind {
    Linear {
        x0: f64,
        y0: f64,
        x1: f64,
        y1: f64,
    },
    Radial {
        x0: f64,
        y0: f64,
        r0: f64,
        x1: f64,
        y1: f64,
        r1: f64,
    },
    Conic {
        start_angle: f64,
        x: f64,
        y: f64,
    },
}

pub struct Gradient {
    kind: GradientKind,
    stops: Vec<(f64, [u8; 4])>,
}

impl Gradient {
    pub fn linear(x0: f64, y0: f64, x1: f64, y1: f64) -> Self {
        Self {
            kind: GradientKind::Linear { x0, y0, x1, y1 },
            stops: Vec::new(),
        }
    }

    pub fn radial(
        x0: f64,
        y0: f64,
        r0: f64,
        x1: f64,
        y1: f64,
        r1: f64,
    ) -> Result<Self, &'static str> {
        if r0 < 0.0 || r1 < 0.0 {
            return Err("Radial gradient radii must be non-negative.");
        }
        Ok(Self {
            kind: GradientKind::Radial {
                x0,
                y0,
                r0,
                x1,
                y1,
                r1,
            },
            stops: Vec::new(),
        })
    }

    pub fn conic(start_angle: f64, x: f64, y: f64) -> Self {
        Self {
            kind: GradientKind::Conic { start_angle, x, y },
            stops: Vec::new(),
        }
    }

    pub fn add_stop(
        &mut self,
        offset: f64,
        color: &str,
    ) -> Result<(), (&'static str, &'static str)> {
        if !(0.0..=1.0).contains(&offset) {
            return Err((
                "IndexSizeError",
                "Gradient stop offset must be between 0 and 1.",
            ));
        }
        let Some(rgba) = values::rgba(color.trim()) else {
            return Err(("SyntaxError", "Invalid gradient stop color."));
        };
        let pos = self
            .stops
            .iter()
            .position(|(o, _)| *o > offset)
            .unwrap_or(self.stops.len());
        self.stops.insert(pos, (offset, rgba));
        Ok(())
    }

    fn sample(&self, x: f64, y: f64) -> [u8; 4] {
        if self.stops.is_empty() {
            return [0, 0, 0, 0];
        }
        let t = match self.kind {
            GradientKind::Linear { x0, y0, x1, y1 } => {
                let dx = x1 - x0;
                let dy = y1 - y0;
                let len2 = dx * dx + dy * dy;
                if len2 == 0.0 {
                    return self.stops.last().unwrap().1;
                }
                ((x - x0) * dx + (y - y0) * dy) / len2
            }
            GradientKind::Radial {
                x0,
                y0,
                r0,
                x1,
                y1,
                r1,
            } => {
                let dx = x1 - x0;
                let dy = y1 - y0;
                let dr = r1 - r0;
                let px = x - x0;
                let py = y - y0;
                let a = dx * dx + dy * dy - dr * dr;
                let b = -2.0 * (px * dx + py * dy + r0 * dr);
                let c = px * px + py * py - r0 * r0;
                if a.abs() < 1e-12 {
                    if b.abs() < 1e-12 {
                        return [0, 0, 0, 0];
                    }
                    let w = -c / b;
                    if r0 + w * dr >= 0.0 {
                        w
                    } else {
                        return [0, 0, 0, 0];
                    }
                } else {
                    let disc = b * b - 4.0 * a * c;
                    if disc < 0.0 {
                        return [0, 0, 0, 0];
                    }
                    let sd = disc.sqrt();
                    let w1 = (-b + sd) / (2.0 * a);
                    let w2 = (-b - sd) / (2.0 * a);
                    let hi = w1.max(w2);
                    let lo = w1.min(w2);
                    if r0 + hi * dr >= 0.0 {
                        hi
                    } else if r0 + lo * dr >= 0.0 {
                        lo
                    } else {
                        return [0, 0, 0, 0];
                    }
                }
            }
            GradientKind::Conic {
                start_angle,
                x: cx,
                y: cy,
            } => {
                let mut angle = (y - cy).atan2(x - cx) - start_angle;
                let tau = std::f64::consts::TAU;
                angle = angle.rem_euclid(tau);
                angle / tau
            }
        };
        let t = t.clamp(0.0, 1.0);
        if t <= self.stops[0].0 {
            return self.stops[0].1;
        }
        let last = self.stops.last().unwrap();
        if t >= last.0 {
            return last.1;
        }
        for pair in self.stops.windows(2) {
            let (t0, c0) = pair[0];
            let (t1, c1) = pair[1];
            if t >= t0 && t <= t1 {
                let span = t1 - t0;
                if span == 0.0 {
                    return c1;
                }
                let u = (t - t0) / span;
                let a0 = f64::from(c0[3]) / 255.0;
                let a1 = f64::from(c1[3]) / 255.0;
                let a = a0 + (a1 - a0) * u;
                if a <= 0.0 {
                    return [0, 0, 0, 0];
                }
                let lerp_pm = |v0: u8, v1: u8| {
                    let p0 = f64::from(v0) * a0;
                    let p1 = f64::from(v1) * a1;
                    ((p0 + (p1 - p0) * u) / a).round().clamp(0.0, 255.0) as u8
                };
                return [
                    lerp_pm(c0[0], c1[0]),
                    lerp_pm(c0[1], c1[1]),
                    lerp_pm(c0[2], c1[2]),
                    (a * 255.0).round().clamp(0.0, 255.0) as u8,
                ];
            }
        }
        last.1
    }
}

#[derive(Clone)]
pub struct GradientRef(pub Arc<Mutex<Gradient>>);

#[derive(Clone)]
pub enum Brush {
    Color([u8; 4]),
    Gradient(u64, Arc<Mutex<Gradient>>),
}

impl Brush {
    fn sample(&self, x: f64, y: f64) -> [u8; 4] {
        match self {
            Self::Color(c) => *c,
            Self::Gradient(_, g) => g.lock().unwrap().sample(x, y),
        }
    }
    fn serialize_color(c: [u8; 4]) -> String {
        match c {
            [r, g, b, 255] => format!("#{r:02x}{g:02x}{b:02x}"),
            color => values::serialize_color(color),
        }
    }
}

#[derive(Clone)]
struct Paint {
    fill: Brush,
    stroke: Brush,
    alpha: f64,
    transform: [f64; 6],
    line_width: f64,
    line_cap: &'static str,
    line_join: &'static str,
    miter_limit: f64,
    line_dash: Vec<f64>,
    line_dash_offset: f64,
    composite: &'static str,
    shadow_blur: f64,
    shadow_color: [u8; 4],
    shadow_offset_x: f64,
    shadow_offset_y: f64,
    image_smoothing_enabled: bool,
    image_smoothing_quality: &'static str,
}

impl Default for Paint {
    fn default() -> Self {
        Self {
            fill: Brush::Color([0, 0, 0, 255]),
            stroke: Brush::Color([0, 0, 0, 255]),
            alpha: 1.0,
            transform: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            line_width: 1.0,
            line_cap: "butt",
            line_join: "miter",
            miter_limit: 10.0,
            line_dash: Vec::new(),
            line_dash_offset: 0.0,
            composite: "source-over",
            shadow_blur: 0.0,
            shadow_color: [0, 0, 0, 0],
            shadow_offset_x: 0.0,
            shadow_offset_y: 0.0,
            image_smoothing_enabled: true,
            image_smoothing_quality: "low",
        }
    }
}

#[derive(Clone)]
struct Subpath {
    points: Vec<(f64, f64)>,
    closed: bool,
}

#[derive(Default)]
pub struct Surface {
    opaque: bool,
    paint: Paint,
    stack: Vec<Paint>,
    subpaths: Vec<Subpath>,
    pixels: Vec<u8>,
}

fn default_dimension(key: &str) -> u32 {
    if key == "width" { 300 } else { 150 }
}

fn apply_transform(t: [f64; 6], x: f64, y: f64) -> (f64, f64) {
    (t[0] * x + t[2] * y + t[4], t[1] * x + t[3] * y + t[5])
}

fn is_identity_transform(t: [f64; 6]) -> bool {
    t == [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]
}

fn mul_transform(a: [f64; 6], b: [f64; 6]) -> [f64; 6] {
    [
        a[0] * b[0] + a[2] * b[1],
        a[1] * b[0] + a[3] * b[1],
        a[0] * b[2] + a[2] * b[3],
        a[1] * b[2] + a[3] * b[3],
        a[0] * b[4] + a[2] * b[5] + a[4],
        a[1] * b[4] + a[3] * b[5] + a[5],
    ]
}

fn invert_2d(t: [f64; 6]) -> Option<[f64; 6]> {
    let det = t[0] * t[3] - t[1] * t[2];
    if det == 0.0 || !det.is_finite() {
        return None;
    }
    let inv = 1.0 / det;
    Some([
        t[3] * inv,
        -t[1] * inv,
        -t[2] * inv,
        t[0] * inv,
        (t[2] * t[5] - t[3] * t[4]) * inv,
        (t[1] * t[4] - t[0] * t[5]) * inv,
    ])
}

impl Tree {
    fn dimension(&self, node: NodeId, key: &str) -> u32 {
        let default = default_dimension(key);
        let Some(raw) = self[node].attr(key) else {
            return default;
        };
        let raw = raw.trim_ascii_start();
        let sign = usize::from(raw.starts_with(['+', '-']));
        let len = sign + raw[sign..].bytes().take_while(u8::is_ascii_digit).count();
        raw[..len]
            .parse::<i32>()
            .ok()
            .and_then(|v| v.try_into().ok())
            .unwrap_or(default)
    }
    pub(super) fn canvas_dimension(
        &mut self,
        node: NodeId,
        key: &str,
        write: bool,
        args: &[Argument],
    ) -> Option<Value> {
        if !write {
            return Some(Value::Number(self.dimension(node, key).into()));
        }
        let [Argument::Index(n)] = args else {
            return None;
        };
        let size = if *n > i32::MAX as u32 {
            default_dimension(key)
        } else {
            *n
        };
        self.set_attr(node, key, Some(&size.to_string()));
        Some(Value::Undefined)
    }
    fn bitmap_size(&self, node: NodeId) -> Option<(usize, usize)> {
        let w = self.dimension(node, "width") as usize;
        let h = self.dimension(node, "height") as usize;
        (w > 0 && h > 0 && w <= MAX_SIDE && h <= MAX_SIDE && w * h <= MAX_PIXELS).then_some((w, h))
    }
    pub fn create_canvas_context(&mut self, node: NodeId, alpha: bool) -> Object {
        self.canvases.entry(node).or_insert_with(|| Surface {
            opaque: !alpha,
            ..Default::default()
        });
        Object::new("CanvasRenderingContext2D", None, ())
    }
    pub fn canvas_surface(&mut self, node: NodeId) -> Option<&mut Surface> {
        self.canvases.get_mut(&node)
    }
    pub fn canvas_size(&self, node: NodeId) -> Option<(usize, usize)> {
        self.bitmap_size(node)
    }
    // Count retained allocation capacity, not nominal canvas dimensions:
    // transparent/untouched canvases and clipped draws need no pixel buffer.
    pub fn external_bytes(&self) -> usize {
        self.canvas_bytes
    }
    pub fn update_canvas<R>(
        &mut self,
        node: NodeId,
        update: impl FnOnce(&mut Surface) -> R,
    ) -> Option<R> {
        let surface = self.canvases.get_mut(&node)?;
        let previous = surface.capacity();
        let out = update(surface);
        self.canvas_bytes = self.canvas_bytes - previous + surface.capacity();
        Some(out)
    }
    pub fn canvas_save(&mut self, node: NodeId) {
        self.update_canvas(node, |s| s.stack.push(s.paint.clone()));
    }
    pub fn canvas_reset(&mut self, node: NodeId) {
        self.update_canvas(node, |s| {
            *s = Surface {
                opaque: s.opaque,
                ..Default::default()
            };
        });
    }
    pub fn canvas_set_brush_color(
        &mut self,
        node: NodeId,
        stroke: bool,
        value: &str,
        viewport: Option<style::Viewport>,
    ) -> Option<()> {
        let value = value.trim();
        let color = if value.eq_ignore_ascii_case("currentcolor") {
            let color = style::View::Computed(node, false).named(self, "color", None, viewport);
            Some(match color {
                Some(Value::Text(s)) => values::rgba(&s).unwrap_or([0, 0, 0, 255]),
                _ => [0, 0, 0, 255],
            })
        } else {
            values::rgba(value)
        };
        if let Some(color) = color {
            let s = self.canvas_surface(node)?;
            if stroke {
                s.paint.stroke = Brush::Color(color);
            } else {
                s.paint.fill = Brush::Color(color);
            }
        }
        Some(())
    }
    pub fn canvas_fill_style(
        &mut self,
        node: NodeId,
        value: &str,
        viewport: Option<style::Viewport>,
    ) -> Option<()> {
        self.canvas_set_brush_color(node, false, value, viewport)
    }
    pub fn canvas_rect(&mut self, node: NodeId, clear: bool, rect: [f64; 4]) {
        if let Some((width, height)) = self.bitmap_size(node) {
            self.update_canvas(node, |s| s.rect(width, height, clear, rect));
        }
    }
    pub fn canvas_stroke_rect(&mut self, node: NodeId, rect: [f64; 4]) {
        if let Some((width, height)) = self.bitmap_size(node) {
            self.update_canvas(node, |s| s.stroke_rect(width, height, rect));
        }
    }
    pub fn canvas_fill_path(&mut self, node: NodeId, even_odd: bool) {
        if let Some((width, height)) = self.bitmap_size(node) {
            self.update_canvas(node, |s| s.fill_path(width, height, even_odd));
        }
    }
    pub fn canvas_stroke_path(&mut self, node: NodeId) {
        if let Some((width, height)) = self.bitmap_size(node) {
            self.update_canvas(node, |s| s.stroke_path(width, height));
        }
    }
    pub fn canvas_get_image_data(
        &self,
        node: NodeId,
        sx: i32,
        sy: i32,
        sw: i32,
        sh: i32,
    ) -> Result<(u32, u32, Vec<u8>), (&'static str, &'static str)> {
        if sw == 0 || sh == 0 {
            return Err((
                "IndexSizeError",
                "The source width and height must be non-zero.",
            ));
        }
        let (x, w) = if sw < 0 {
            (sx.saturating_add(sw), sw.unsigned_abs())
        } else {
            (sx, sw as u32)
        };
        let (y, h) = if sh < 0 {
            (sy.saturating_add(sh), sh.unsigned_abs())
        } else {
            (sy, sh as u32)
        };
        let total = (w as usize)
            .checked_mul(h as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or(("RangeError", "ImageData size overflow."))?;
        let mut out = vec![0u8; total];
        if let Some((cw, ch)) = self.bitmap_size(node)
            && let Some(surface) = self.canvases.get(&node)
        {
            if surface.pixels.is_empty() {
                if surface.opaque {
                    for px in out.as_chunks_mut::<4>().0 {
                        px[3] = 255;
                    }
                }
            } else {
                for row in 0..h {
                    let sy_abs = i64::from(y) + i64::from(row);
                    if sy_abs < 0 || sy_abs >= ch as i64 {
                        continue;
                    }
                    for col in 0..w {
                        let sx_abs = i64::from(x) + i64::from(col);
                        if sx_abs < 0 || sx_abs >= cw as i64 {
                            continue;
                        }
                        let src_i = (sy_abs as usize * cw + sx_abs as usize) * 4;
                        let dst_i = (row as usize * w as usize + col as usize) * 4;
                        out[dst_i..dst_i + 4].copy_from_slice(&surface.pixels[src_i..src_i + 4]);
                    }
                }
            }
        }
        Ok((w, h, out))
    }
    pub fn canvas_put_image_data(
        &mut self,
        node: NodeId,
        src_size: (u32, u32),
        bytes: &[u8],
        dest: [i32; 2],
        dirty: Option<[i32; 4]>,
    ) {
        let (src_w, src_h) = src_size;
        let [dx, dy] = dest;
        let Some((cw, ch)) = self.bitmap_size(node) else {
            return;
        };
        let (rx0, ry0, rx1, ry1) = if let Some([mut x, mut y, mut w, mut h]) = dirty {
            if w < 0 {
                x = x.saturating_add(w);
                w = w.saturating_neg();
            }
            if h < 0 {
                y = y.saturating_add(h);
                h = h.saturating_neg();
            }
            (
                x.max(0) as i64,
                y.max(0) as i64,
                (i64::from(x) + i64::from(w)).min(i64::from(src_w)),
                (i64::from(y) + i64::from(h)).min(i64::from(src_h)),
            )
        } else {
            (0, 0, i64::from(src_w), i64::from(src_h))
        };
        if rx0 >= rx1 || ry0 >= ry1 {
            return;
        }
        self.update_canvas(node, |s| {
            let blank = s.blank();
            if s.pixels.is_empty() {
                s.pixels = blank.repeat(cw * ch);
            }
            for sy in ry0..ry1 {
                let ty = i64::from(dy) + sy;
                if ty < 0 || ty >= ch as i64 {
                    continue;
                }
                for sx in rx0..rx1 {
                    let tx = i64::from(dx) + sx;
                    if tx < 0 || tx >= cw as i64 {
                        continue;
                    }
                    let src_i = (sy as usize * src_w as usize + sx as usize) * 4;
                    if src_i + 4 > bytes.len() {
                        continue;
                    }
                    let dst_i = (ty as usize * cw + tx as usize) * 4;
                    if s.opaque {
                        s.pixels[dst_i..dst_i + 3].copy_from_slice(&bytes[src_i..src_i + 3]);
                        s.pixels[dst_i + 3] = 255;
                    } else {
                        s.pixels[dst_i..dst_i + 4].copy_from_slice(&bytes[src_i..src_i + 4]);
                    }
                }
            }
        });
    }
    pub fn canvas_data_url(&self, node: NodeId) -> String {
        let Some((width, height)) = self.bitmap_size(node) else {
            return "data:,".into();
        };
        let empty = Surface::default();
        self.canvases
            .get(&node)
            .unwrap_or(&empty)
            .png(width, height)
            .map(|bytes| {
                let mut url = String::from("data:image/png;base64,");
                STANDARD.encode_string(bytes, &mut url);
                url
            })
            .unwrap_or_else(|_| "data:,".into())
    }
}

mod surface;

#[cfg(test)]
mod tests;
