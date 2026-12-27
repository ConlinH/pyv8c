//! CSS layout uses single precision. SVGMatrix keeps double precision until
//! a result crosses the SVGPoint or SVGRect boundary.
use std::ops::{Add, Mul};

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Matrix<T = f32>(pub(super) [T; 6]);

impl<T: From<u8>> Default for Matrix<T> {
    fn default() -> Self {
        Self([1.into(), 0.into(), 0.into(), 1.into(), 0.into(), 0.into()])
    }
}

impl<T: Copy + Mul<Output = T> + Add<Output = T>> Matrix<T> {
    pub(super) fn concat(self, rhs: Self) -> Self {
        let Self([a, b, c, d, e, f]) = self;
        let Self([s, t, u, v, x, y]) = rhs;
        Self([
            a * s + c * t,
            b * s + d * t,
            a * u + c * v,
            b * u + d * v,
            a * x + c * y + e,
            b * x + d * y + f,
        ])
    }
}
