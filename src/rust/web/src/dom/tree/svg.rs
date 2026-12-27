//! Detached SVG values and object bounding boxes in SVG user coordinates.
//! A getBBox() result is mutable and has no write-through link to the node.
use super::{LiveNode, NodeId, Tree, affine::Matrix, create::SVG, style::Viewport};
use crate::object::Object;

#[derive(Clone, Copy, Default)]
pub struct Point([f32; 2]);

#[derive(Clone, Copy)]
enum RectBacking {
    Detached([f32; 4]),
    ViewBox { node: NodeId, readonly: bool },
}

#[derive(Clone, Copy)]
pub struct Rect(RectBacking);

impl Default for Rect {
    fn default() -> Self {
        Self(RectBacking::Detached([0.; 4]))
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
pub struct Transform(Matrix<f64>);

impl Point {
    pub fn object(self) -> Object {
        Object::new("SVGPoint", None, self)
    }

    pub fn read(object: &Object) -> Option<Self> {
        object.data.downcast_ref::<Self>().copied()
    }
}

impl Rect {
    pub fn view_box(node: NodeId, readonly: bool) -> Self {
        Self(RectBacking::ViewBox { node, readonly })
    }

    pub fn object(self) -> Object {
        Object::new("SVGRect", None, self)
    }

    pub fn parse_view_box(raw: &str) -> Option<[f32; 4]> {
        let vals: Vec<f32> = raw
            .split(|c: char| c == ',' || c.is_ascii_whitespace())
            .filter(|s| !s.is_empty())
            .map(|s| s.parse::<f32>().ok().filter(|n| n.is_finite()))
            .collect::<Option<Vec<_>>>()?;
        if vals.len() != 4 || vals[2] < 0. || vals[3] < 0. {
            return None;
        }
        Some([vals[0], vals[1], vals[2], vals[3]])
    }

    pub fn format_view_box(v: [f32; 4]) -> String {
        let fmt = |n: f32| {
            let n = if n == 0. { 0. } else { n };
            format!("{n}")
        };
        format!("{} {} {} {}", fmt(v[0]), fmt(v[1]), fmt(v[2]), fmt(v[3]))
    }

    fn union(self, other: Self) -> Self {
        let Self(RectBacking::Detached([x, y, w, h])) = self else {
            return other;
        };
        let Self(RectBacking::Detached([u, v, a, b])) = other else {
            return self;
        };
        let left = x.min(u);
        let top = y.min(v);
        Self(RectBacking::Detached([
            left,
            top,
            (x + w).max(u + a) - left,
            (y + h).max(v + b) - top,
        ]))
    }
}

/// Scalar fields on points and rectangles are IDL floats. Only the six
/// matrix components retain the full precision of a JavaScript Number.
pub fn scalar(object: &mut Object, key: &str, write: Option<f64>) -> Option<f64> {
    scalar_with_tree(None, object, key, write).ok().flatten()
}

pub fn scalar_with_tree(
    tree: Option<&mut Tree>,
    object: &mut Object,
    key: &str,
    write: Option<f64>,
) -> Result<Option<f64>, (&'static str, &'static str)> {
    let n = match key {
        "a" | "x" => 0,
        "b" | "y" => 1,
        "c" | "width" => 2,
        "d" | "height" => 3,
        "e" => 4,
        "f" => 5,
        _ => return Ok(None),
    };
    if let Some(matrix) = object.data.downcast_mut::<Transform>() {
        let Matrix(components) = &mut matrix.0;
        if let Some(value) = write {
            components[n] = value;
        }
        return Ok(Some(components[n]));
    }
    match object.interface() {
        "SVGPoint" => {
            let Some(field) = object
                .data
                .downcast_mut::<Point>()
                .and_then(|p| p.0.get_mut(n))
            else {
                return Ok(None);
            };
            if let Some(value) = write {
                *field = value as f32;
            }
            Ok(Some((*field).into()))
        }
        "SVGRect" => {
            let Some(rect) = object.data.downcast_mut::<Rect>() else {
                return Ok(None);
            };
            match &mut rect.0 {
                RectBacking::Detached(vals) => {
                    let Some(field) = vals.get_mut(n) else {
                        return Ok(None);
                    };
                    if let Some(value) = write {
                        *field = value as f32;
                    }
                    Ok(Some((*field).into()))
                }
                RectBacking::ViewBox { node, readonly } => {
                    let Some(tree) = tree else {
                        return Ok(None);
                    };
                    let node = *node;
                    let readonly = *readonly;
                    if !tree.contains_id(node) {
                        if write.is_some() && readonly {
                            return Err((
                                "NoModificationAllowedError",
                                "Cannot modify a read-only SVGRect.",
                            ));
                        }
                        return Ok(Some(0.0));
                    }
                    let mut vals = tree[node]
                        .attr("viewBox")
                        .and_then(Rect::parse_view_box)
                        .unwrap_or([0.; 4]);
                    if n >= 4 {
                        return Ok(None);
                    }
                    if let Some(value) = write {
                        if readonly {
                            return Err((
                                "NoModificationAllowedError",
                                "Cannot modify a read-only SVGRect.",
                            ));
                        }
                        vals[n] = value as f32;
                        let formatted = Rect::format_view_box(vals);
                        tree.set_attr(node, "viewBox", Some(&formatted));
                    }
                    Ok(Some(vals[n].into()))
                }
            }
        }
        _ => Ok(None),
    }
}

impl Transform {
    pub fn object(self) -> Object {
        Object::new("SVGMatrix", None, self)
    }

    pub fn read(object: &Object) -> Option<Self> {
        object.data.downcast_ref::<Self>().copied()
    }

    pub fn apply(self, Point([x, y]): Point) -> Point {
        let Matrix([a, b, c, d, e, f]) = self.0;
        let (x, y) = (f64::from(x), f64::from(y));
        let clamp = |n: f64| n.clamp(f32::MIN.into(), f32::MAX.into()) as f32;
        Point([clamp(a * x + c * y + e), clamp(b * x + d * y + f)])
    }

    pub fn multiply(self, other: Self) -> Self {
        Self(self.0.concat(other.0))
    }

    pub fn inverse(self) -> Option<Self> {
        let Matrix([a, b, c, d, e, f]) = self.0;
        let det = a * d - b * c;
        det.is_normal().then(|| {
            Self(Matrix([
                d / det,
                -b / det,
                -c / det,
                a / det,
                (c * f - d * e) / det,
                (b * e - a * f) / det,
            ]))
        })
    }

    pub fn translate(self, x: f64, y: f64) -> Self {
        Self(self.0.concat(Matrix([1., 0., 0., 1., x, y])))
    }

    pub fn scale(self, x: f64, y: f64) -> Self {
        Self(self.0.concat(Matrix([x, 0., 0., y, 0., 0.])))
    }

    pub fn rotate(self, radians: f64) -> Self {
        let (s, c) = radians.sin_cos();
        Self(self.0.concat(Matrix([c, s, -s, c, 0., 0.])))
    }

    pub fn skew(self, x: f64, y: f64) -> Self {
        Self(self.0.concat(Matrix([
            1.,
            y.to_radians().tan(),
            x.to_radians().tan(),
            1.,
            0.,
            0.,
        ])))
    }

    // Unlike CSS transforms, SVG transforms accept unitless degrees and
    // whitespace as well as commas between arguments.
    fn parse(mut text: &str) -> Option<Self> {
        let mut result = Self::default();
        while !text.trim().is_empty() {
            let (function, args) = text.split_once('(')?;
            let (args, rest) = args.split_once(')')?;
            let mut numbers = [0.; 6];
            let mut len = 0;
            for arg in args
                .split(|c: char| c == ',' || c.is_ascii_whitespace())
                .filter(|s| !s.is_empty())
            {
                let v = arg.parse::<f32>().ok()?;
                if !v.is_finite() {
                    return None;
                }
                *numbers.get_mut(len)? = f64::from(v);
                len += 1;
            }
            result = match (function.trim(), &numbers[..len]) {
                ("translate", [x]) => result.translate(*x, 0.),
                ("translate", [x, y]) => result.translate(*x, *y),
                ("scale", [x]) => result.scale(*x, *x),
                ("scale", [x, y]) => result.scale(*x, *y),
                ("rotate", [a]) => result.rotate(a.to_radians()),
                ("rotate", [a, x, y]) => result
                    .translate(*x, *y)
                    .rotate(a.to_radians())
                    .translate(-x, -y),
                ("skewX", [a]) => result.skew(*a, 0.),
                ("skewY", [a]) => result.skew(0., *a),
                ("matrix", _) if len == 6 => result.multiply(Self(Matrix(numbers))),
                _ => return None,
            };
            text = rest.trim_start().trim_start_matches(',');
        }
        Some(result)
    }
}

impl LiveNode {
    fn shape_bounds(&self, transform: Transform) -> Option<Rect> {
        let length = |key: &str| {
            let s = self.attr(key).unwrap_or("").trim();
            s.strip_suffix("px")
                .unwrap_or(s)
                .parse::<f32>()
                .ok()
                .filter(|n| n.is_finite())
                .unwrap_or(0.)
        };
        let bounds = |Point([x, y]): Point, Point([u, v]): Point| {
            Rect(RectBacking::Detached([
                x.min(u),
                y.min(v),
                (x - u).abs(),
                (y - v).abs(),
            ]))
        };
        let map = |x, y| transform.apply(Point([x, y]));
        Some(match self.name.as_str() {
            "rect" => {
                let (x, y) = (length("x"), length("y"));
                let (w, h) = (length("width"), length("height"));
                if w <= 0. || h <= 0. {
                    return None;
                }
                if transform == Transform::default() {
                    return Some(Rect(RectBacking::Detached([x, y, w, h])));
                }
                bounds(map(x, y), map(x + w, y + h)).union(bounds(map(x + w, y), map(x, y + h)))
            }
            "circle" => {
                let r = length("r");
                if r <= 0. {
                    return None;
                }
                let Matrix([a, b, c, d, _, _]) = transform.0;
                let Point([x, y]) = map(length("cx"), length("cy"));
                let (rx, ry) = (a.hypot(c) as f32 * r, b.hypot(d) as f32 * r);
                Rect(RectBacking::Detached([x - rx, y - ry, 2. * rx, 2. * ry]))
            }
            "line" => bounds(
                map(length("x1"), length("y1")),
                map(length("x2"), length("y2")),
            ),
            _ => return None,
        })
    }
}

impl Tree {
    /// Use the shared layout snapshot to exclude detached and hidden shapes.
    /// The element's own transform is outside its local coordinate space.
    pub fn svg_bbox(&mut self, node: NodeId, viewport: Option<Viewport>) -> Rect {
        if !self.connected(node) {
            return Rect::default();
        }
        let mut stack = vec![(node, Transform::default())];
        let mut result: Option<Rect> = None;
        while let Some((id, transform)) = stack.pop() {
            if self[id].namespace != SVG || self.geometry(id, viewport).is_none() {
                continue;
            }
            if matches!(self[id].name.as_str(), "g" | "svg" | "a") {
                stack.extend(self[id].children.iter().map(|&child| {
                    let local = self[child]
                        .attr("transform")
                        .and_then(Transform::parse)
                        .unwrap_or_default();
                    (child, transform.multiply(local))
                }));
            } else if let Some(shape) = self[id].shape_bounds(transform) {
                result = Some(result.map_or(shape, |current| current.union(shape)));
            }
        }
        result.unwrap_or_default()
    }

    pub fn svg_viewport_element(&self, node: NodeId, farthest: bool) -> Option<NodeId> {
        let mut current = self[node].parent;
        let mut found = None;
        while let Some(id) = current {
            if self[id].kind == 1 && self[id].namespace == SVG && self[id].name == "svg" {
                if !farthest {
                    return Some(id);
                }
                found = Some(id);
            }
            current = self[id].parent;
        }
        found
    }

    pub fn svg_ctm(&mut self, node: NodeId, screen: bool, viewport: Option<Viewport>) -> Transform {
        if !self.contains_id(node) {
            return Transform::default();
        }
        let mut chain = Vec::new();
        let mut cur = Some(node);
        while let Some(id) = cur {
            if self[id].kind == 1 && self[id].namespace == SVG {
                let is_svg = self[id].name == "svg";
                chain.push(id);
                if is_svg && !screen {
                    break;
                }
            } else {
                break;
            }
            cur = self[id].parent;
        }
        chain.reverse();
        let mut ctm = Transform::default();
        if screen
            && let Some(&first) = chain.first()
            && self.connected(first)
            && let Some(geom) = self.geometry(first, viewport)
        {
            ctm = ctm.translate(geom.x as f64, geom.y as f64);
        }
        for id in chain {
            if self[id].name == "svg"
                && let Some(vb_raw) = self[id].attr("viewBox")
                && let Some([vb_x, vb_y, vb_w, vb_h]) = Rect::parse_view_box(vb_raw)
                && vb_w > 0.
                && vb_h > 0.
            {
                let parse_dim = |key: &str| {
                    let s = self[id].attr(key)?.trim();
                    s.strip_suffix("px")
                        .unwrap_or(s)
                        .parse::<f64>()
                        .ok()
                        .filter(|v| v.is_finite() && *v >= 0.)
                };
                let (w, h) = match (parse_dim("width"), parse_dim("height")) {
                    (Some(w), Some(h)) => (w, h),
                    _ => {
                        let g = self.geometry(id, viewport).unwrap_or_default();
                        (g.content_width as f64, g.content_height as f64)
                    }
                };
                let s = (w / vb_w as f64).min(h / vb_h as f64);
                let tx = (w - vb_w as f64 * s) * 0.5 - vb_x as f64 * s;
                let ty = (h - vb_h as f64 * s) * 0.5 - vb_y as f64 * s;
                ctm = ctm.translate(tx, ty).scale(s, s);
            }
            if let Some(tr) = self[id].attr("transform").and_then(Transform::parse) {
                ctm = ctm.multiply(tr);
            }
        }
        ctm
    }
}
