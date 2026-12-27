use super::*;
impl Surface {
    pub(crate) fn capacity(&self) -> usize {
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
    pub(super) fn blank(&self) -> [u8; 4] {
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
    pub(super) fn rect(&mut self, width: usize, height: usize, clear: bool, rect: [f64; 4]) {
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
    pub(super) fn fill_path(&mut self, width: usize, height: usize, even_odd: bool) {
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
    pub(super) fn stroke_rect(&mut self, width: usize, height: usize, rect: [f64; 4]) {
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
    pub(super) fn stroke_path(&mut self, width: usize, height: usize) {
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
    pub(super) fn png(&self, width: usize, height: usize) -> std::io::Result<Vec<u8>> {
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
