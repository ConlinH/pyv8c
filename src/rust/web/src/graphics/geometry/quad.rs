//! Detached DOMQuad storing four point snapshots (live DOMPoint wrappers are
//! linked in bindings and synced on getBounds/toJSON/structuredClone).
use crate::{Object, graphics::geometry::rect::Rect};

#[derive(Clone, Copy, Debug)]
pub struct Quad {
    pub points: [[f64; 4]; 4],
}

impl Default for Quad {
    fn default() -> Self {
        Self::from_rect(0.0, 0.0, 0.0, 0.0)
    }
}

impl Quad {
    pub fn new(points: [[f64; 4]; 4]) -> Self {
        Self { points }
    }

    pub fn from_rect(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            points: [
                [x, y, 0.0, 1.0],
                [x + width, y, 0.0, 1.0],
                [x + width, y + height, 0.0, 1.0],
                [x, y + height, 0.0, 1.0],
            ],
        }
    }

    pub fn object(self) -> Object {
        Object::new("DOMQuad", None, self)
    }

    pub fn read(object: &Object) -> Option<Self> {
        object.downcast_ref::<Self>().copied()
    }

    pub fn bounds(points: [[f64; 4]; 4]) -> Object {
        let mut left = points[0][0];
        let mut right = points[0][0];
        let mut top = points[0][1];
        let mut bottom = points[0][1];
        for p in &points[1..] {
            left = if p[0].is_nan() || left.is_nan() {
                f64::NAN
            } else {
                left.min(p[0])
            };
            right = if p[0].is_nan() || right.is_nan() {
                f64::NAN
            } else {
                right.max(p[0])
            };
            top = if p[1].is_nan() || top.is_nan() {
                f64::NAN
            } else {
                top.min(p[1])
            };
            bottom = if p[1].is_nan() || bottom.is_nan() {
                f64::NAN
            } else {
                bottom.max(p[1])
            };
        }
        Object::new(
            "DOMRect",
            Some("DOMRectReadOnly"),
            Rect::new(left, top, right - left, bottom - top),
        )
    }
}
