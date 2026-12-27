//! CSS transform lists multiply in source order. The serialized matrix excludes
//! transform-origin and ancestor transforms; the viewport rectangle includes both.
use super::super::values::Units;
use super::{Geometry, Properties, Viewport, prop, px, resolve_length};
pub(super) use crate::dom::tree::affine::Matrix;
use cssparser::{ParseError, Parser};
use taffy::Size;

impl Matrix {
    pub(super) fn translate(self, x: f32, y: f32) -> Self {
        self.concat(Self([1., 0., 0., 1., x, y]))
    }
    pub(super) fn bounds(self, size: Size<f32>) -> Geometry {
        let Self([a, b, c, d, e, f]) = self;
        let (ax, ay, bx, by) = (
            a * size.width,
            b * size.width,
            c * size.height,
            d * size.height,
        );
        Geometry {
            x: e + ax.min(0.) + bx.min(0.),
            y: f + ay.min(0.) + by.min(0.),
            width: ax.abs() + bx.abs(),
            height: ay.abs() + by.abs(),
            ..Geometry::default()
        }
    }
    fn serialize(self) -> String {
        let values: [String; 6] = self.0.map(|n| {
            if n.abs() < 1e-7 {
                return "0".into();
            }
            let digits = (5. - n.abs().log10().floor()).max(0.) as usize;
            if digits == 0 {
                return format!("{n:.0}");
            }
            format!("{n:.digits$}")
                .trim_end_matches('0')
                .trim_end_matches('.')
                .into()
        });
        format!("matrix({})", values.join(", "))
    }
    pub(super) fn transform(
        self,
        css: &mut Properties,
        size: Size<f32>,
        viewport: Viewport,
        root: f32,
        inline: bool,
    ) -> Self {
        let units = Units {
            font: resolve_length(prop(css, "font-size"), 16.).unwrap_or(16.),
            root,
            viewport,
        };
        let (x, y) = origin(prop(css, "transform-origin"), size, &units);
        css.insert("transform-origin".into(), format!("{} {}", px(x), px(y)));
        let text = prop(css, "transform");
        if matches!(text, "" | "none") {
            return self;
        }
        let Some(matrix) = parse(text, size, &units) else {
            return self;
        };
        css.insert("transform".into(), matrix.serialize());
        if inline {
            self
        } else {
            self.translate(x, y).concat(matrix).translate(-x, -y)
        }
    }
}

fn origin(input: &str, size: Size<f32>, units: &Units) -> (f32, f32) {
    let mut args = input.split_ascii_whitespace();
    let mut x = args.next().unwrap_or("center");
    let mut y = args.next().unwrap_or("center");
    if matches!(x, "top" | "bottom") || matches!(y, "left" | "right") {
        std::mem::swap(&mut x, &mut y);
    }
    let axis = |v: &str, extent: f32| match v {
        "left" | "top" => 0.,
        "right" | "bottom" => extent,
        _ => units.resolve(v, extent).unwrap_or(extent * 0.5),
    };
    (axis(x, size.width), axis(y, size.height))
}

fn angle(value: &str) -> Option<f32> {
    let v = value.to_ascii_lowercase();
    let radians = if let Some(n) = v.strip_suffix("deg") {
        n.parse::<f64>().ok()?.to_radians()
    } else if let Some(n) = v.strip_suffix("grad") {
        n.parse::<f64>().ok()? * std::f64::consts::PI / 200.
    } else if let Some(n) = v.strip_suffix("rad") {
        n.parse().ok()?
    } else if let Some(n) = v.strip_suffix("turn") {
        n.parse::<f64>().ok()? * std::f64::consts::TAU
    } else if value == "0" {
        0.
    } else {
        return None;
    };
    Some((radians % std::f64::consts::TAU) as f32)
}

fn parse(input: &str, size: Size<f32>, units: &Units) -> Option<Matrix> {
    let mut parser = Parser::new(input);
    let mut out = Matrix::default();
    while !parser.is_exhausted() {
        let name = parser.expect_function().ok()?.to_ascii_lowercase();
        let args = parser
            .parse_nested_block(|p| {
                let start = p.position();
                while p.next().is_ok() {}
                Ok::<_, ParseError<()>>(p.slice_from(start))
            })
            .ok()?;
        let mut args = args.split(',').map(str::trim);
        let a = args.next()?;
        let b = args.next();
        let x = |s| units.resolve(s, size.width);
        let y = |s| units.resolve(s, size.height);
        let factor = |s: &str| {
            s.strip_suffix('%').map_or_else(
                || s.parse::<f32>().ok(),
                |s| Some(s.parse::<f32>().ok()? / 100.),
            )
        };
        let matrix = match name.as_str() {
            "translate" | "translatex" => [1., 0., 0., 1., x(a)?, y(b.unwrap_or("0"))?],
            "translatey" => [1., 0., 0., 1., 0., y(a)?],
            "scale" => [factor(a)?, 0., 0., factor(b.unwrap_or(a))?, 0., 0.],
            "scalex" => [factor(a)?, 0., 0., 1., 0., 0.],
            "scaley" => [1., 0., 0., factor(a)?, 0., 0.],
            "rotate" | "rotatez" => {
                let (s, c) = angle(a)?.sin_cos();
                let snap = |v: f32| if v.abs() < 1e-7 { 0. } else { v };
                [snap(c), snap(s), -snap(s), snap(c), 0., 0.]
            }
            "skewx" | "skew" => [
                1.,
                angle(b.unwrap_or("0"))?.tan(),
                angle(a)?.tan(),
                1.,
                0.,
                0.,
            ],
            "skewy" => [1., angle(a)?.tan(), 0., 1., 0., 0.],
            "matrix" => [
                a.parse().ok()?,
                b?.parse().ok()?,
                args.next()?.parse().ok()?,
                args.next()?.parse().ok()?,
                args.next()?.parse().ok()?,
                args.next()?.parse().ok()?,
            ],
            _ => return None,
        };
        out = out.concat(Matrix(matrix));
        if args.next().is_some() || !out.0.iter().all(|n| n.is_finite()) {
            return None;
        }
    }
    Some(out)
}
