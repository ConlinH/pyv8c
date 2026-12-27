//! A bitmap is owned by the canvas node. Moving the node preserves it,
//! cloning the node copies only its attributes, and resizing resets drawing
//! state without replacing the 2D context seen by script.
use super::{
    Argument, NodeId, ResultValue as Value, Tree,
    style::{self, values},
};
use crate::{Object, matrix::Matrix};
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

impl Surface {
    pub(super) fn capacity(&self) -> usize {
        self.pixels.capacity()
            + self.stack.capacity() * size_of::<Paint>()
            + self
                .subpaths
                .iter()
                .map(|p| p.points.capacity() * size_of::<(f64, f64)>())
                .sum::<usize>()
    }
    pub fn is_opaque(&self) -> bool {
        self.opaque
    }
    pub fn referenced_gradients(&self) -> Vec<u64> {
        let mut ids = Vec::new();
        let mut push_brush = |b: &Brush| {
            if let Brush::Gradient(id, _) = b
                && !ids.contains(id)
            {
                ids.push(*id);
            }
        };
        push_brush(&self.paint.fill);
        push_brush(&self.paint.stroke);
        for p in &self.stack {
            push_brush(&p.fill);
            push_brush(&p.stroke);
        }
        ids
    }
    pub fn restore(&mut self) {
        if let Some(paint) = self.stack.pop() {
            self.paint = paint;
        }
    }
    pub fn brush(&self, stroke: bool) -> &Brush {
        if stroke {
            &self.paint.stroke
        } else {
            &self.paint.fill
        }
    }
    pub fn set_brush(&mut self, stroke: bool, brush: Brush) {
        if stroke {
            self.paint.stroke = brush;
        } else {
            self.paint.fill = brush;
        }
    }
    pub fn fill_style(&self) -> String {
        match &self.paint.fill {
            Brush::Color(c) => Brush::serialize_color(*c),
            Brush::Gradient(..) => String::new(),
        }
    }
    pub fn stroke_style(&self) -> String {
        match &self.paint.stroke {
            Brush::Color(c) => Brush::serialize_color(*c),
            Brush::Gradient(..) => String::new(),
        }
    }
    pub fn global_alpha(&self) -> f64 {
        self.paint.alpha
    }
    pub fn set_global_alpha(&mut self, alpha: f64) {
        if (0.0..=1.0).contains(&alpha) {
            self.paint.alpha = alpha;
        }
    }
    pub fn line_width(&self) -> f64 {
        self.paint.line_width
    }
    pub fn set_line_width(&mut self, w: f64) {
        if w.is_finite() && w > 0.0 {
            self.paint.line_width = w;
        }
    }
    pub fn line_cap(&self) -> &'static str {
        self.paint.line_cap
    }
    pub fn set_line_cap(&mut self, v: &str) {
        self.paint.line_cap = match v {
            "butt" => "butt",
            "round" => "round",
            "square" => "square",
            _ => return,
        };
    }
    pub fn line_join(&self) -> &'static str {
        self.paint.line_join
    }
    pub fn set_line_join(&mut self, v: &str) {
        self.paint.line_join = match v {
            "bevel" => "bevel",
            "round" => "round",
            "miter" => "miter",
            _ => return,
        };
    }
    pub fn miter_limit(&self) -> f64 {
        self.paint.miter_limit
    }
    pub fn set_miter_limit(&mut self, v: f64) {
        if v.is_finite() && v > 0.0 {
            self.paint.miter_limit = v;
        }
    }
    pub fn line_dash_offset(&self) -> f64 {
        self.paint.line_dash_offset
    }
    pub fn set_line_dash_offset(&mut self, v: f64) {
        if v.is_finite() {
            self.paint.line_dash_offset = v;
        }
    }
    pub fn line_dash(&self) -> &[f64] {
        &self.paint.line_dash
    }
    pub fn set_line_dash(&mut self, segments: &[f64]) {
        if segments.iter().any(|&v| !v.is_finite() || v < 0.0) {
            return;
        }
        let mut out = segments.to_vec();
        if out.len() % 2 == 1 {
            out.extend_from_within(..);
        }
        self.paint.line_dash = out;
    }
    pub fn composite(&self) -> &'static str {
        self.paint.composite
    }
    pub fn set_composite(&mut self, v: &str) {
        const VALID: &[&str] = &[
            "source-over",
            "source-in",
            "source-out",
            "source-atop",
            "destination-over",
            "destination-in",
            "destination-out",
            "destination-atop",
            "lighter",
            "copy",
            "xor",
            "multiply",
            "screen",
            "overlay",
            "darken",
            "lighten",
            "color-dodge",
            "color-burn",
            "hard-light",
            "soft-light",
            "difference",
            "exclusion",
            "hue",
            "saturation",
            "color",
            "luminosity",
        ];
        if let Some(&op) = VALID.iter().find(|&&op| op == v) {
            self.paint.composite = op;
        }
    }
    pub fn shadow_blur(&self) -> f64 {
        self.paint.shadow_blur
    }
    pub fn set_shadow_blur(&mut self, v: f64) {
        if v.is_finite() && v >= 0.0 {
            self.paint.shadow_blur = v;
        }
    }
    pub fn shadow_color(&self) -> String {
        values::serialize_color(self.paint.shadow_color)
    }
    pub fn set_shadow_color(&mut self, v: &str) {
        if let Some(rgba) = values::rgba(v.trim()) {
            self.paint.shadow_color = rgba;
        }
    }
    pub fn shadow_offset_x(&self) -> f64 {
        self.paint.shadow_offset_x
    }
    pub fn set_shadow_offset_x(&mut self, v: f64) {
        if v.is_finite() {
            self.paint.shadow_offset_x = v;
        }
    }
    pub fn shadow_offset_y(&self) -> f64 {
        self.paint.shadow_offset_y
    }
    pub fn set_shadow_offset_y(&mut self, v: f64) {
        if v.is_finite() {
            self.paint.shadow_offset_y = v;
        }
    }
    pub fn image_smoothing_enabled(&self) -> bool {
        self.paint.image_smoothing_enabled
    }
    pub fn set_image_smoothing_enabled(&mut self, v: bool) {
        self.paint.image_smoothing_enabled = v;
    }
    pub fn image_smoothing_quality(&self) -> &'static str {
        self.paint.image_smoothing_quality
    }
    pub fn set_image_smoothing_quality(&mut self, v: &str) {
        self.paint.image_smoothing_quality = match v {
            "low" => "low",
            "medium" => "medium",
            "high" => "high",
            _ => return,
        };
    }
    pub fn get_transform(&self) -> Matrix {
        let [a, b, c, d, e, f] = self.paint.transform;
        Matrix::from_2d(a, b, c, d, e, f)
    }
    pub fn reset_transform(&mut self) {
        self.paint.transform = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    }
    pub fn transform(&mut self, m: [f64; 6]) {
        if m.iter().all(|v| v.is_finite()) {
            self.paint.transform = mul_transform(self.paint.transform, m);
        }
    }
    pub fn set_transform(&mut self, m: [f64; 6]) {
        if m.iter().all(|v| v.is_finite()) {
            self.paint.transform = m;
        }
    }
    pub fn translate(&mut self, x: f64, y: f64) {
        self.transform([1.0, 0.0, 0.0, 1.0, x, y]);
    }
    pub fn scale(&mut self, x: f64, y: f64) {
        self.transform([x, 0.0, 0.0, y, 0.0, 0.0]);
    }
    pub fn rotate(&mut self, angle: f64) {
        if angle.is_finite() {
            let (s, c) = angle.sin_cos();
            self.transform([c, s, -s, c, 0.0, 0.0]);
        }
    }
    pub fn begin_path(&mut self) {
        self.subpaths.clear();
    }
    pub fn close_path(&mut self) {
        if let Some(sp) = self.subpaths.last_mut()
            && !sp.points.is_empty()
        {
            sp.closed = true;
            let start = sp.points[0];
            self.subpaths.push(Subpath {
                points: vec![start],
                closed: false,
            });
        }
    }
    pub fn move_to(&mut self, x: f64, y: f64) {
        if !x.is_finite() || !y.is_finite() {
            return;
        }
        let pt = apply_transform(self.paint.transform, x, y);
        self.subpaths.push(Subpath {
            points: vec![pt],
            closed: false,
        });
    }
    pub fn line_to(&mut self, x: f64, y: f64) {
        if !x.is_finite() || !y.is_finite() {
            return;
        }
        let pt = apply_transform(self.paint.transform, x, y);
        if let Some(sp) = self.subpaths.last_mut() {
            sp.points.push(pt);
        } else {
            self.subpaths.push(Subpath {
                points: vec![pt],
                closed: false,
            });
        }
    }
    pub fn add_rect(&mut self, x: f64, y: f64, w: f64, h: f64) {
        if ![x, y, w, h].into_iter().all(f64::is_finite) {
            return;
        }
        let t = self.paint.transform;
        let p0 = apply_transform(t, x, y);
        let p1 = apply_transform(t, x + w, y);
        let p2 = apply_transform(t, x + w, y + h);
        let p3 = apply_transform(t, x, y + h);
        self.subpaths.push(Subpath {
            points: vec![p0, p1, p2, p3],
            closed: true,
        });
        self.subpaths.push(Subpath {
            points: vec![p0],
            closed: false,
        });
    }
    pub fn arc(
        &mut self,
        x: f64,
        y: f64,
        r: f64,
        start: f64,
        end: f64,
        ccw: bool,
    ) -> Result<(), &'static str> {
        if ![x, y, r, start, end].into_iter().all(f64::is_finite) {
            return Ok(());
        }
        if r < 0.0 {
            return Err("Arc radius must be non-negative.");
        }
        let tau = std::f64::consts::TAU;
        let mut sweep = end - start;
        if ccw {
            if sweep <= -tau {
                sweep = -tau;
            } else {
                while sweep > 0.0 {
                    sweep -= tau;
                }
            }
        } else if sweep >= tau {
            sweep = tau;
        } else {
            while sweep < 0.0 {
                sweep += tau;
            }
        }
        let steps = ((sweep.abs() * r).max(16.0).ceil() as usize).clamp(16, 256);
        let t = self.paint.transform;
        for i in 0..=steps {
            let a = start + sweep * (i as f64 / steps as f64);
            let pt = apply_transform(t, x + r * a.cos(), y + r * a.sin());
            if i == 0 {
                if let Some(sp) = self.subpaths.last_mut() {
                    sp.points.push(pt);
                } else {
                    self.subpaths.push(Subpath {
                        points: vec![pt],
                        closed: false,
                    });
                }
            } else {
                self.subpaths.last_mut().unwrap().points.push(pt);
            }
        }
        Ok(())
    }
    pub fn quadratic_curve_to(&mut self, cpx: f64, cpy: f64, x: f64, y: f64) {
        if ![cpx, cpy, x, y].into_iter().all(f64::is_finite) {
            return;
        }
        let t = self.paint.transform;
        let cp = apply_transform(t, cpx, cpy);
        let end = apply_transform(t, x, y);
        let start = if let Some(sp) = self.subpaths.last() {
            *sp.points.last().unwrap_or(&cp)
        } else {
            self.subpaths.push(Subpath {
                points: vec![cp],
                closed: false,
            });
            cp
        };
        let sp = self.subpaths.last_mut().unwrap();
        const STEPS: usize = 24;
        for i in 1..=STEPS {
            let u = i as f64 / STEPS as f64;
            let inv = 1.0 - u;
            sp.points.push((
                inv * inv * start.0 + 2.0 * inv * u * cp.0 + u * u * end.0,
                inv * inv * start.1 + 2.0 * inv * u * cp.1 + u * u * end.1,
            ));
        }
    }
    pub fn bezier_curve_to(&mut self, cp1x: f64, cp1y: f64, cp2x: f64, cp2y: f64, x: f64, y: f64) {
        if ![cp1x, cp1y, cp2x, cp2y, x, y]
            .into_iter()
            .all(f64::is_finite)
        {
            return;
        }
        let t = self.paint.transform;
        let c1 = apply_transform(t, cp1x, cp1y);
        let c2 = apply_transform(t, cp2x, cp2y);
        let end = apply_transform(t, x, y);
        let start = if let Some(sp) = self.subpaths.last() {
            *sp.points.last().unwrap_or(&c1)
        } else {
            self.subpaths.push(Subpath {
                points: vec![c1],
                closed: false,
            });
            c1
        };
        let sp = self.subpaths.last_mut().unwrap();
        const STEPS: usize = 32;
        for i in 1..=STEPS {
            let u = i as f64 / STEPS as f64;
            let inv = 1.0 - u;
            sp.points.push((
                inv * inv * inv * start.0
                    + 3.0 * inv * inv * u * c1.0
                    + 3.0 * inv * u * u * c2.0
                    + u * u * u * end.0,
                inv * inv * inv * start.1
                    + 3.0 * inv * inv * u * c1.1
                    + 3.0 * inv * u * u * c2.1
                    + u * u * u * end.1,
            ));
        }
    }
    pub fn is_point_in_path(&self, x: f64, y: f64, even_odd: bool) -> bool {
        if !x.is_finite() || !y.is_finite() {
            return false;
        }
        point_in_subpaths(&self.subpaths, x, y, even_odd)
    }
    fn blank(&self) -> [u8; 4] {
        [0, 0, 0, if self.opaque { 255 } else { 0 }]
    }
    fn ensure_pixels(&mut self, width: usize, height: usize) {
        if self.pixels.is_empty() {
            self.pixels = self.blank().repeat(width * height);
        }
    }
    fn blend_pixel(&mut self, idx: usize, color: [u8; 4], coverage: f64, clear: bool) {
        let alpha = if clear {
            coverage
        } else {
            coverage * self.paint.alpha * f64::from(color[3]) / 255.0
        };
        if alpha <= 0.0 {
            return;
        }
        let pixel = &mut self.pixels[idx..idx + 4];
        if !clear && self.paint.composite == "copy" {
            let out_a = if self.opaque {
                255
            } else {
                (alpha * 255.0).round() as u8
            };
            if out_a == 0 {
                pixel.fill(0);
            } else {
                pixel[0] = color[0];
                pixel[1] = color[1];
                pixel[2] = color[2];
                pixel[3] = out_a;
            }
            return;
        }
        let src = alpha;
        let dest = (1.0 - src) * f64::from(pixel[3]) / 255.0;
        let out = dest + if clear && !self.opaque { 0.0 } else { src };
        let byte = (out * 255.0).round().clamp(0.0, 255.0) as u8;
        if byte == 0 {
            pixel.fill(0);
            return;
        }
        for i in 0..3 {
            pixel[i] = ((src * f64::from(color[i]) + dest * f64::from(pixel[i])) / out)
                .round()
                .clamp(0.0, 255.0) as u8;
        }
        pixel[3] = byte;
    }
    fn rect(&mut self, width: usize, height: usize, clear: bool, rect: [f64; 4]) {
        let [x, y, w, h] = rect;
        if w == 0.0 || h == 0.0 || !rect.into_iter().all(f64::is_finite) {
            return;
        }
        let solid_color = match (&self.paint.fill, clear) {
            (_, true) => Some(self.blank()),
            (Brush::Color(c), false) => Some(*c),
            (Brush::Gradient(..), false) => None,
        };
        if is_identity_transform(self.paint.transform)
            && let Some(color) = solid_color
            && (clear || self.paint.composite == "source-over")
        {
            let clip = |p: f64, size: f64, limit: usize| {
                (p.min(p + size).max(0.0), p.max(p + size).min(limit as f64))
            };
            let (left, right) = clip(x, w, width);
            let (top, bottom) = clip(y, h, height);
            if left >= right || top >= bottom {
                return;
            }
            let alpha = if clear {
                1.0
            } else {
                self.paint.alpha * f64::from(color[3]) / 255.0
            };
            if alpha == 0.0 || (clear && self.pixels.is_empty()) {
                return;
            }
            self.ensure_pixels(width, height);
            let solid = alpha == 1.0 && [left, top, right, bottom].iter().all(|v| v.fract() == 0.0);
            for row in top as usize..bottom.ceil() as usize {
                let start = (row * width + left as usize) * 4;
                let end = (row * width + right.ceil() as usize) * 4;
                let (line, _) = self.pixels[start..end].as_chunks_mut::<4>();
                if solid {
                    line.fill(color);
                    continue;
                }
                let dy = bottom.min(row as f64 + 1.0) - top.max(row as f64);
                for (index, pixel) in line.iter_mut().enumerate() {
                    let col = (left as usize + index) as f64;
                    let coverage = dy * (right.min(col + 1.0) - left.max(col));
                    let src = coverage * alpha;
                    let dest = (1.0 - src) * f64::from(pixel[3]) / 255.0;
                    let out = dest + if clear && !self.opaque { 0.0 } else { src };
                    let byte = (out * 255.0).round() as u8;
                    if byte == 0 {
                        pixel.fill(0);
                        continue;
                    }
                    for i in 0..3 {
                        pixel[i] = ((src * f64::from(color[i]) + dest * f64::from(pixel[i])) / out)
                            .round() as u8;
                    }
                    pixel[3] = byte;
                }
            }
            return;
        }
        let t = self.paint.transform;
        let poly = [Subpath {
            points: vec![
                apply_transform(t, x, y),
                apply_transform(t, x + w, y),
                apply_transform(t, x + w, y + h),
                apply_transform(t, x, y + h),
            ],
            closed: true,
        }];
        if clear && self.pixels.is_empty() {
            return;
        }
        self.fill_subpaths(width, height, &poly, false, clear);
    }
    fn fill_path(&mut self, width: usize, height: usize, even_odd: bool) {
        if self.subpaths.is_empty() {
            return;
        }
        let subpaths = self.subpaths.clone();
        self.fill_subpaths(width, height, &subpaths, even_odd, false);
    }
    fn fill_subpaths(
        &mut self,
        width: usize,
        height: usize,
        subpaths: &[Subpath],
        even_odd: bool,
        clear: bool,
    ) {
        let Some((min_x, min_y, max_x, max_y)) = subpaths_bounds(subpaths) else {
            return;
        };
        let x0 = (min_x.floor() as isize).max(0) as usize;
        let y0 = (min_y.floor() as isize).max(0) as usize;
        let x1 = (max_x.ceil() as isize).min(width as isize).max(0) as usize;
        let y1 = (max_y.ceil() as isize).min(height as isize).max(0) as usize;
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        if !clear && self.paint.alpha <= 0.0 {
            return;
        }
        self.ensure_pixels(width, height);
        let inv = invert_2d(self.paint.transform);
        let brush = self.paint.fill.clone();
        let blank = self.blank();
        for row in y0..y1 {
            let py = row as f64 + 0.5;
            for col in x0..x1 {
                let px = col as f64 + 0.5;
                if point_in_subpaths(subpaths, px, py, even_odd) {
                    let color = if clear {
                        blank
                    } else {
                        let (sx, sy) = inv.map_or((px, py), |m| apply_transform(m, px, py));
                        brush.sample(sx, sy)
                    };
                    let idx = (row * width + col) * 4;
                    self.blend_pixel(idx, color, 1.0, clear);
                }
            }
        }
    }
    fn stroke_rect(&mut self, width: usize, height: usize, rect: [f64; 4]) {
        let [x, y, w, h] = rect;
        if ![x, y, w, h].into_iter().all(f64::is_finite) {
            return;
        }
        let t = self.paint.transform;
        let poly = [Subpath {
            points: vec![
                apply_transform(t, x, y),
                apply_transform(t, x + w, y),
                apply_transform(t, x + w, y + h),
                apply_transform(t, x, y + h),
            ],
            closed: true,
        }];
        self.stroke_subpaths(width, height, &poly);
    }
    fn stroke_path(&mut self, width: usize, height: usize) {
        if self.subpaths.is_empty() {
            return;
        }
        let subpaths = self.subpaths.clone();
        self.stroke_subpaths(width, height, &subpaths);
    }
    fn stroke_subpaths(&mut self, width: usize, height: usize, subpaths: &[Subpath]) {
        if self.paint.alpha <= 0.0 || self.paint.line_width <= 0.0 {
            return;
        }
        let Some((min_x, min_y, max_x, max_y)) = subpaths_bounds(subpaths) else {
            return;
        };
        let scale = (self.paint.transform[0].hypot(self.paint.transform[1]))
            .max(self.paint.transform[2].hypot(self.paint.transform[3]))
            .max(1.0);
        let half = self.paint.line_width * 0.5 * scale;
        let x0 = ((min_x - half - 1.0).floor() as isize).max(0) as usize;
        let y0 = ((min_y - half - 1.0).floor() as isize).max(0) as usize;
        let x1 = ((max_x + half + 1.0).ceil() as isize)
            .min(width as isize)
            .max(0) as usize;
        let y1 = ((max_y + half + 1.0).ceil() as isize)
            .min(height as isize)
            .max(0) as usize;
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        self.ensure_pixels(width, height);
        let inv = invert_2d(self.paint.transform);
        let brush = self.paint.stroke.clone();
        let half_local = self.paint.line_width * 0.5;
        for row in y0..y1 {
            let py = row as f64 + 0.5;
            for col in x0..x1 {
                let px = col as f64 + 0.5;
                let (lx, ly) = inv.map_or((px, py), |m| apply_transform(m, px, py));
                let mut hit = false;
                'outer: for sp in subpaths {
                    let n = sp.points.len();
                    if n < 2 {
                        continue;
                    }
                    let count = if sp.closed { n } else { n - 1 };
                    for i in 0..count {
                        let a = sp.points[i];
                        let b = sp.points[(i + 1) % n];
                        let (a, b) = if let Some(m) = inv {
                            (apply_transform(m, a.0, a.1), apply_transform(m, b.0, b.1))
                        } else {
                            (a, b)
                        };
                        if dist_to_segment(lx, ly, a, b) <= half_local {
                            hit = true;
                            break 'outer;
                        }
                    }
                }
                if hit {
                    let color = brush.sample(lx, ly);
                    let idx = (row * width + col) * 4;
                    self.blend_pixel(idx, color, 1.0, false);
                }
            }
        }
    }

    // RGBA8, no interlace, filter 0. Stream scanlines to zlib instead of
    // allocating a second image or materializing an untouched bitmap.
    fn png(&self, width: usize, height: usize) -> std::io::Result<Vec<u8>> {
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut header = [0u8; 13];
        header[..4].copy_from_slice(&(width as u32).to_be_bytes());
        header[4..8].copy_from_slice(&(height as u32).to_be_bytes());
        header[8..10].copy_from_slice(&[8, 6]);
        chunk(&mut bytes, b"IHDR", &header);
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
        let stride = width * 4;
        let blank = self.pixels.is_empty().then(|| self.blank().repeat(width));
        for y in 0..height {
            encoder.write_all(&[0])?;
            let line = blank
                .as_deref()
                .unwrap_or_else(|| &self.pixels[y * stride..(y + 1) * stride]);
            encoder.write_all(line)?;
        }
        chunk(&mut bytes, b"IDAT", &encoder.finish()?);
        chunk(&mut bytes, b"IEND", &[]);
        Ok(bytes)
    }
}

fn subpaths_bounds(subpaths: &[Subpath]) -> Option<(f64, f64, f64, f64)> {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut any = false;
    for sp in subpaths {
        for &(x, y) in &sp.points {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
            any = true;
        }
    }
    any.then_some((min_x, min_y, max_x, max_y))
}

fn point_in_subpaths(subpaths: &[Subpath], px: f64, py: f64, even_odd: bool) -> bool {
    let mut winding = 0i32;
    let mut crossings = 0i32;
    for sp in subpaths {
        let n = sp.points.len();
        if n < 3 {
            continue;
        }
        for i in 0..n {
            let (x0, y0) = sp.points[i];
            let (x1, y1) = sp.points[(i + 1) % n];
            if y0 <= py {
                if y1 > py && (x1 - x0) * (py - y0) - (px - x0) * (y1 - y0) > 0.0 {
                    winding += 1;
                    crossings += 1;
                }
            } else if y1 <= py && (x1 - x0) * (py - y0) - (px - x0) * (y1 - y0) < 0.0 {
                winding -= 1;
                crossings += 1;
            }
        }
    }
    if even_odd {
        crossings % 2 != 0
    } else {
        winding != 0
    }
}

fn dist_to_segment(px: f64, py: f64, a: (f64, f64), b: (f64, f64)) -> f64 {
    let dx = b.0 - a.0;
    let dy = b.1 - a.1;
    let len2 = dx * dx + dy * dy;
    if len2 == 0.0 {
        return (px - a.0).hypot(py - a.1);
    }
    let t = (((px - a.0) * dx + (py - a.1) * dy) / len2).clamp(0.0, 1.0);
    (px - (a.0 + t * dx)).hypot(py - (a.1 + t * dy))
}

fn chunk(out: &mut Vec<u8>, name: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(name);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc32fast::hash(&out[start..]).to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::{Document, LiveNode};
    use flate2::read::ZlibDecoder;
    use std::io::Read;

    #[test]
    fn export_saves_clipped_pixels_and_resize_discards_them() {
        let mut tree = Tree::default();
        let doc = tree.new_document(Document::default());
        let node = tree.allocate(LiveNode::new(doc, 1, "canvas", ""));
        tree.set_attr(node, "width", Some("3"));
        tree.set_attr(node, "height", Some("1"));
        tree.create_canvas_context(node, true);
        let blank = tree.canvas_data_url(node);
        assert_eq!(tree.external_bytes(), 0);
        tree.canvas_fill_style(node, "red", None).unwrap();
        tree.canvas_rect(node, false, [4., 1., -5., -1.]);
        let bitmap = tree.external_bytes();
        assert!(bitmap >= 12);
        tree.canvas_rect(node, true, [1., 0., 1., 1.]);
        tree.canvas_surface(node).unwrap().set_global_alpha(0.5);
        tree.canvas_fill_style(node, "blue", None).unwrap();
        tree.canvas_rect(node, false, [2., 0., 1., 1.]);
        let url = tree.canvas_data_url(node);
        let png = STANDARD
            .decode(url.strip_prefix("data:image/png;base64,").unwrap())
            .unwrap();
        let start = png.windows(4).position(|v| v == b"IDAT").unwrap() + 4;
        let mut row = vec![];
        ZlibDecoder::new(&png[start..])
            .read_to_end(&mut row)
            .unwrap();
        assert_eq!(row, [0, 255, 0, 0, 255, 0, 0, 0, 0, 128, 0, 128, 255]);
        assert_eq!(tree.external_bytes(), bitmap);
        tree.canvas_save(node);
        assert!(tree.external_bytes() > bitmap);
        tree.set_attr(node, "width", Some("3"));
        assert_eq!(tree.external_bytes(), 0);
        assert_eq!(tree.canvas_data_url(node), blank);
        tree.canvas_rect(node, false, [0., 0., 1., 1.]);
        assert_eq!(tree.external_bytes(), bitmap);
        tree.release_root(node);
        assert_eq!(tree.external_bytes(), 0);
        assert!(tree.canvas_surface(node).is_none());
    }
}
