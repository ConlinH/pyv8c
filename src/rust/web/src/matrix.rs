//! Pure-Rust DOMMatrix / DOMMatrixReadOnly math and CSS transform parsing.
//! Column-major 4x4 layout: m[0]=a, m[1]=b, m[4]=c, m[5]=d, m[12]=e, m[13]=f.
use crate::Object;
use cssparser::{Parser, Token};

#[derive(Clone, Copy, Debug)]
pub struct Matrix {
    pub m: [f64; 16],
    pub is_2d: bool,
}

#[derive(Default, Debug)]
pub struct MatrixInit {
    pub a: Option<f64>,
    pub b: Option<f64>,
    pub c: Option<f64>,
    pub d: Option<f64>,
    pub e: Option<f64>,
    pub f: Option<f64>,
    pub is_2d: Option<bool>,
    pub m11: Option<f64>,
    pub m12: Option<f64>,
    pub m13: f64,
    pub m14: f64,
    pub m21: Option<f64>,
    pub m22: Option<f64>,
    pub m23: f64,
    pub m24: f64,
    pub m31: f64,
    pub m32: f64,
    pub m33: f64,
    pub m34: f64,
    pub m41: Option<f64>,
    pub m42: Option<f64>,
    pub m43: f64,
    pub m44: f64,
}

impl Default for Matrix {
    fn default() -> Self {
        Self::identity()
    }
}

fn same_value_zero(x: f64, y: f64) -> bool {
    (x.is_nan() && y.is_nan()) || x == y
}

fn alias(short: Option<f64>, long: Option<f64>, default: f64) -> Result<f64, &'static str> {
    match (short, long) {
        (Some(x), Some(y)) if !same_value_zero(x, y) => {
            Err("Conflicting 2D and 4x4 matrix dictionary entries.")
        }
        (Some(x), _) | (_, Some(x)) => Ok(x),
        (None, None) => Ok(default),
    }
}

fn is_zero(v: f64) -> bool {
    v == 0.0
}

fn is_one(v: f64) -> bool {
    v == 1.0
}

fn normalize_zero(v: f64) -> f64 {
    if v == 0.0 { 0.0 } else { v }
}

fn format_num(v: f64) -> String {
    let v = normalize_zero(v);
    format!("{v}")
}

impl Matrix {
    pub fn identity() -> Self {
        Self {
            m: [
                1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ],
            is_2d: true,
        }
    }

    pub fn from_2d(a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) -> Self {
        Self {
            m: [
                a, b, 0.0, 0.0, c, d, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, e, f, 0.0, 1.0,
            ],
            is_2d: true,
        }
    }

    pub fn from_seq(vals: &[f64]) -> Result<Self, &'static str> {
        match vals.len() {
            6 => Ok(Self::from_2d(
                vals[0], vals[1], vals[2], vals[3], vals[4], vals[5],
            )),
            16 => {
                let mut m = [0.0; 16];
                m.copy_from_slice(vals);
                Ok(Self { m, is_2d: false })
            }
            _ => Err("Matrix sequence must contain 6 or 16 elements."),
        }
    }

    pub fn from_init(init: MatrixInit) -> Result<Self, &'static str> {
        let m11 = alias(init.a, init.m11, 1.0)?;
        let m12 = alias(init.b, init.m12, 0.0)?;
        let m21 = alias(init.c, init.m21, 0.0)?;
        let m22 = alias(init.d, init.m22, 1.0)?;
        let m41 = alias(init.e, init.m41, 0.0)?;
        let m42 = alias(init.f, init.m42, 0.0)?;
        let m = [
            m11, m12, init.m13, init.m14, m21, m22, init.m23, init.m24, init.m31, init.m32,
            init.m33, init.m34, m41, m42, init.m43, init.m44,
        ];
        let has_3d = !is_zero(init.m13)
            || !is_zero(init.m14)
            || !is_zero(init.m23)
            || !is_zero(init.m24)
            || !is_zero(init.m31)
            || !is_zero(init.m32)
            || !is_zero(init.m34)
            || !is_zero(init.m43)
            || !is_one(init.m33)
            || !is_one(init.m44);
        if init.is_2d == Some(true) && has_3d {
            return Err("is2D cannot be true when 3D components are set.");
        }
        let is_2d = init.is_2d.unwrap_or(!has_3d);
        Ok(Self { m, is_2d })
    }

    pub fn from_f32_bytes(bytes: &[u8]) -> Result<Self, &'static str> {
        if bytes.len() != 16 * 4 {
            return Err("Float32Array must have length 16.");
        }
        let mut m = [0.0; 16];
        for (slot, chunk) in m.iter_mut().zip(bytes.as_chunks::<4>().0) {
            *slot = f64::from(f32::from_ne_bytes(*chunk));
        }
        Ok(Self { m, is_2d: false })
    }

    pub fn from_f64_bytes(bytes: &[u8]) -> Result<Self, &'static str> {
        if bytes.len() != 16 * 8 {
            return Err("Float64Array must have length 16.");
        }
        let mut m = [0.0; 16];
        for (slot, chunk) in m.iter_mut().zip(bytes.as_chunks::<8>().0) {
            *slot = f64::from_ne_bytes(*chunk);
        }
        Ok(Self { m, is_2d: false })
    }

    pub fn to_f32_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(16 * 4);
        for &v in &self.m {
            out.extend_from_slice(&(v as f32).to_ne_bytes());
        }
        out
    }

    pub fn to_f64_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(16 * 8);
        for &v in &self.m {
            out.extend_from_slice(&v.to_ne_bytes());
        }
        out
    }

    pub fn from_css(input: &str) -> Result<Self, &'static str> {
        let trimmed = input.trim_matches(|c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c'));
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
            return Ok(Self::identity());
        }
        let mut parser = Parser::new(trimmed);
        let mut result = Self::identity();
        while !parser.is_exhausted() {
            let name = parser
                .expect_function()
                .map_err(|_| "Invalid transform string.")?
                .to_ascii_lowercase();
            let step = parser
                .parse_nested_block(|p| parse_transform_fn(&name, p))
                .map_err(|_| "Invalid transform function.")?;
            result.multiply_self(&step);
            if !result.m.iter().all(|v| v.is_finite()) {
                return Err("Non-finite transform matrix.");
            }
        }
        Ok(result)
    }

    pub fn object(self, writable: bool) -> Object {
        if writable {
            Object::new("DOMMatrix", Some("DOMMatrixReadOnly"), self)
        } else {
            Object::new("DOMMatrixReadOnly", None, self)
        }
    }

    pub fn read(object: &Object) -> Option<Self> {
        object.downcast_ref::<Self>().copied()
    }

    pub fn get_component(&self, name: &str) -> Option<f64> {
        Some(match name {
            "a" | "m11" => self.m[0],
            "b" | "m12" => self.m[1],
            "m13" => self.m[2],
            "m14" => self.m[3],
            "c" | "m21" => self.m[4],
            "d" | "m22" => self.m[5],
            "m23" => self.m[6],
            "m24" => self.m[7],
            "m31" => self.m[8],
            "m32" => self.m[9],
            "m33" => self.m[10],
            "m34" => self.m[11],
            "e" | "m41" => self.m[12],
            "f" | "m42" => self.m[13],
            "m43" => self.m[14],
            "m44" => self.m[15],
            _ => return None,
        })
    }

    pub fn set_component(&mut self, name: &str, value: f64) -> Option<()> {
        let idx = match name {
            "a" | "m11" => 0,
            "b" | "m12" => 1,
            "m13" => 2,
            "m14" => 3,
            "c" | "m21" => 4,
            "d" | "m22" => 5,
            "m23" => 6,
            "m24" => 7,
            "m31" => 8,
            "m32" => 9,
            "m33" => 10,
            "m34" => 11,
            "e" | "m41" => 12,
            "f" | "m42" => 13,
            "m43" => 14,
            "m44" => 15,
            _ => return None,
        };
        self.m[idx] = value;
        match idx {
            2 | 3 | 6 | 7 | 8 | 9 | 11 | 14 if !is_zero(value) => self.is_2d = false,
            10 | 15 if !is_one(value) => self.is_2d = false,
            _ => {}
        }
        Some(())
    }

    pub fn is_identity(&self) -> bool {
        const ID: [f64; 16] = [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        self.m.iter().zip(ID).all(|(&a, b)| a == b)
    }

    pub fn to_2d(&self) -> [f64; 6] {
        [
            self.m[0], self.m[1], self.m[4], self.m[5], self.m[12], self.m[13],
        ]
    }

    pub fn multiply_self(&mut self, other: &Matrix) {
        let mut out = [0.0; 16];
        for col in 0..4 {
            for row in 0..4 {
                let mut sum = 0.0;
                for k in 0..4 {
                    sum += self.m[k * 4 + row] * other.m[col * 4 + k];
                }
                out[col * 4 + row] = sum;
            }
        }
        self.m = out;
        self.is_2d = self.is_2d && other.is_2d;
    }

    pub fn pre_multiply_self(&mut self, other: &Matrix) {
        let mut tmp = *other;
        tmp.multiply_self(self);
        *self = tmp;
    }

    pub fn translate_self(&mut self, tx: f64, ty: f64, tz: f64) {
        let mut t = Self::identity();
        t.m[12] = tx;
        t.m[13] = ty;
        t.m[14] = tz;
        if !is_zero(tz) {
            t.is_2d = false;
        }
        self.multiply_self(&t);
    }

    pub fn scale_self(&mut self, sx: f64, sy: Option<f64>, sz: f64, ox: f64, oy: f64, oz: f64) {
        let sy = sy.unwrap_or(sx);
        let translate_origin = !is_zero(ox) || !is_zero(oy) || !is_zero(oz);
        if translate_origin {
            self.translate_self(ox, oy, oz);
        }
        let mut s = Self::identity();
        s.m[0] = sx;
        s.m[5] = sy;
        s.m[10] = sz;
        if !is_one(sz) || !is_zero(oz) {
            s.is_2d = false;
        }
        self.multiply_self(&s);
        if translate_origin {
            self.translate_self(-ox, -oy, -oz);
        }
    }

    pub fn scale_non_uniform(&mut self, sx: f64, sy: f64) {
        self.scale_self(sx, Some(sy), 1.0, 0.0, 0.0, 0.0);
    }

    pub fn scale_3d_self(&mut self, scale: f64, ox: f64, oy: f64, oz: f64) {
        self.is_2d = false;
        self.scale_self(scale, Some(scale), scale, ox, oy, oz);
    }

    pub fn rotate_self(&mut self, rx: f64, ry: Option<f64>, rz: Option<f64>) {
        let (ax, ay, az) = match (ry, rz) {
            (None, None) => (0.0, 0.0, rx),
            _ => (rx, ry.unwrap_or(0.0), rz.unwrap_or(0.0)),
        };
        if !is_zero(az) {
            self.rotate_axis_angle_self(0.0, 0.0, 1.0, az);
        }
        if !is_zero(ay) {
            self.rotate_axis_angle_self(0.0, 1.0, 0.0, ay);
            self.is_2d = false;
        }
        if !is_zero(ax) {
            self.rotate_axis_angle_self(1.0, 0.0, 0.0, ax);
            self.is_2d = false;
        }
    }

    pub fn rotate_from_vector_self(&mut self, x: f64, y: f64) {
        if x == 0.0 && y == 0.0 {
            return;
        }
        let deg = y.atan2(x).to_degrees();
        self.rotate_axis_angle_self(0.0, 0.0, 1.0, deg);
    }

    pub fn rotate_axis_angle_self(&mut self, x: f64, y: f64, z: f64, angle_deg: f64) {
        let len = (x * x + y * y + z * z).sqrt();
        if len == 0.0 {
            return;
        }
        let (nx, ny, nz) = (x / len, y / len, z / len);
        let rad = angle_deg.to_radians();
        let (s, c) = rad.sin_cos();
        let t = 1.0 - c;
        let mut r = Self::identity();
        if !is_zero(x) || !is_zero(y) {
            r.is_2d = false;
        }
        r.m[0] = t * nx * nx + c;
        r.m[1] = t * nx * ny + s * nz;
        r.m[2] = t * nx * nz - s * ny;
        r.m[4] = t * nx * ny - s * nz;
        r.m[5] = t * ny * ny + c;
        r.m[6] = t * ny * nz + s * nx;
        r.m[8] = t * nx * nz + s * ny;
        r.m[9] = t * ny * nz - s * nx;
        r.m[10] = t * nz * nz + c;
        self.multiply_self(&r);
    }

    pub fn skew_x_self(&mut self, sx_deg: f64) {
        let mut s = Self::identity();
        s.m[4] = sx_deg.to_radians().tan();
        self.multiply_self(&s);
    }

    pub fn skew_y_self(&mut self, sy_deg: f64) {
        let mut s = Self::identity();
        s.m[1] = sy_deg.to_radians().tan();
        self.multiply_self(&s);
    }

    pub fn flip_x(&self) -> Self {
        let mut out = *self;
        out.multiply_self(&Self::from_2d(-1.0, 0.0, 0.0, 1.0, 0.0, 0.0));
        out
    }

    pub fn flip_y(&self) -> Self {
        let mut out = *self;
        out.multiply_self(&Self::from_2d(1.0, 0.0, 0.0, -1.0, 0.0, 0.0));
        out
    }

    pub fn invert_self(&mut self) {
        if self.is_2d {
            let [a, b, c, d, e, f] = self.to_2d();
            let det = a * d - b * c;
            if det == 0.0 || !det.is_finite() {
                self.m = [f64::NAN; 16];
                self.is_2d = false;
                return;
            }
            let inv = 1.0 / det;
            *self = Self::from_2d(
                d * inv,
                -b * inv,
                -c * inv,
                a * inv,
                (c * f - d * e) * inv,
                (b * e - a * f) * inv,
            );
            return;
        }
        let Some(inv) = invert_4x4(&self.m) else {
            self.m = [f64::NAN; 16];
            self.is_2d = false;
            return;
        };
        self.m = inv;
    }

    pub fn transform_point(&self, [x, y, z, w]: [f64; 4]) -> [f64; 4] {
        let m = &self.m;
        if self.is_2d && z == 0.0 && w == 1.0 {
            [
                m[0] * x + m[4] * y + m[12],
                m[1] * x + m[5] * y + m[13],
                0.0,
                1.0,
            ]
        } else {
            [
                m[0] * x + m[4] * y + m[8] * z + m[12] * w,
                m[1] * x + m[5] * y + m[9] * z + m[13] * w,
                m[2] * x + m[6] * y + m[10] * z + m[14] * w,
                m[3] * x + m[7] * y + m[11] * z + m[15] * w,
            ]
        }
    }

    pub fn to_css_string(&self) -> Result<String, &'static str> {
        if !self.m.iter().all(|v| v.is_finite()) {
            return Err("DOMMatrix cannot be serialized with non-finite values.");
        }
        if self.is_2d {
            let parts = self.to_2d().map(format_num);
            Ok(format!("matrix({})", parts.join(", ")))
        } else {
            let parts = self.m.map(format_num);
            Ok(format!("matrix3d({})", parts.join(", ")))
        }
    }
}

fn invert_4x4(m: &[f64; 16]) -> Option<[f64; 16]> {
    let mut inv = [0.0; 16];
    inv[0] = m[5] * m[10] * m[15] - m[5] * m[11] * m[14] - m[9] * m[6] * m[15]
        + m[9] * m[7] * m[14]
        + m[13] * m[6] * m[11]
        - m[13] * m[7] * m[10];
    inv[4] = -m[4] * m[10] * m[15] + m[4] * m[11] * m[14] + m[8] * m[6] * m[15]
        - m[8] * m[7] * m[14]
        - m[12] * m[6] * m[11]
        + m[12] * m[7] * m[10];
    inv[8] = m[4] * m[9] * m[15] - m[4] * m[11] * m[13] - m[8] * m[5] * m[15]
        + m[8] * m[7] * m[13]
        + m[12] * m[5] * m[11]
        - m[12] * m[7] * m[9];
    inv[12] = -m[4] * m[9] * m[14] + m[4] * m[10] * m[13] + m[8] * m[5] * m[14]
        - m[8] * m[6] * m[13]
        - m[12] * m[5] * m[10]
        + m[12] * m[6] * m[9];
    inv[1] = -m[1] * m[10] * m[15] + m[1] * m[11] * m[14] + m[9] * m[2] * m[15]
        - m[9] * m[3] * m[14]
        - m[13] * m[2] * m[11]
        + m[13] * m[3] * m[10];
    inv[5] = m[0] * m[10] * m[15] - m[0] * m[11] * m[14] - m[8] * m[2] * m[15]
        + m[8] * m[3] * m[14]
        + m[12] * m[2] * m[11]
        - m[12] * m[3] * m[10];
    inv[9] = -m[0] * m[9] * m[15] + m[0] * m[11] * m[13] + m[8] * m[1] * m[15]
        - m[8] * m[3] * m[13]
        - m[12] * m[1] * m[11]
        + m[12] * m[3] * m[9];
    inv[13] = m[0] * m[9] * m[14] - m[0] * m[10] * m[13] - m[8] * m[1] * m[14]
        + m[8] * m[2] * m[13]
        + m[12] * m[1] * m[10]
        - m[12] * m[2] * m[9];
    inv[2] = m[1] * m[6] * m[15] - m[1] * m[7] * m[14] - m[5] * m[2] * m[15]
        + m[5] * m[3] * m[14]
        + m[13] * m[2] * m[7]
        - m[13] * m[3] * m[6];
    inv[6] = -m[0] * m[6] * m[15] + m[0] * m[7] * m[14] + m[4] * m[2] * m[15]
        - m[4] * m[3] * m[14]
        - m[12] * m[2] * m[7]
        + m[12] * m[3] * m[6];
    inv[10] = m[0] * m[5] * m[15] - m[0] * m[7] * m[13] - m[4] * m[1] * m[15]
        + m[4] * m[3] * m[13]
        + m[12] * m[1] * m[7]
        - m[12] * m[3] * m[5];
    inv[14] = -m[0] * m[5] * m[14] + m[0] * m[6] * m[13] + m[4] * m[1] * m[14]
        - m[4] * m[2] * m[13]
        - m[12] * m[1] * m[6]
        + m[12] * m[2] * m[5];
    inv[3] = -m[1] * m[6] * m[11] + m[1] * m[7] * m[10] + m[5] * m[2] * m[11]
        - m[5] * m[3] * m[10]
        - m[9] * m[2] * m[7]
        + m[9] * m[3] * m[6];
    inv[7] = m[0] * m[6] * m[11] - m[0] * m[7] * m[10] - m[4] * m[2] * m[11]
        + m[4] * m[3] * m[10]
        + m[8] * m[2] * m[7]
        - m[8] * m[3] * m[6];
    inv[11] = -m[0] * m[5] * m[11] + m[0] * m[7] * m[9] + m[4] * m[1] * m[11]
        - m[4] * m[3] * m[9]
        - m[8] * m[1] * m[7]
        + m[8] * m[3] * m[5];
    inv[15] = m[0] * m[5] * m[10] - m[0] * m[6] * m[9] - m[4] * m[1] * m[10]
        + m[4] * m[2] * m[9]
        + m[8] * m[1] * m[6]
        - m[8] * m[2] * m[5];
    let det = m[0] * inv[0] + m[1] * inv[4] + m[2] * inv[8] + m[3] * inv[12];
    if det == 0.0 || !det.is_finite() {
        return None;
    }
    let d = 1.0 / det;
    for v in &mut inv {
        *v *= d;
        if !v.is_finite() {
            return None;
        }
    }
    Some(inv)
}

fn parse_abs_length(p: &mut Parser<'_>) -> Result<f64, ()> {
    match p.next().map_err(|_| ())? {
        Token::Number { value, .. } if *value == 0.0 => Ok(0.0),
        Token::Dimension { value, unit, .. } => {
            let v = f64::from(*value);
            let px = match unit.to_ascii_lowercase().as_str() {
                "px" => v,
                "cm" => v * 96.0 / 2.54,
                "mm" => v * 96.0 / 25.4,
                "q" => v * 96.0 / 101.6,
                "in" => v * 96.0,
                "pt" => v * 96.0 / 72.0,
                "pc" => v * 16.0,
                _ => return Err(()),
            };
            if px.is_finite() { Ok(px) } else { Err(()) }
        }
        _ => Err(()),
    }
}

fn parse_angle_deg(p: &mut Parser<'_>) -> Result<f64, ()> {
    match p.next().map_err(|_| ())? {
        Token::Number { value, .. } if *value == 0.0 => Ok(0.0),
        Token::Dimension { value, unit, .. } => {
            let v = f64::from(*value);
            let deg = match unit.to_ascii_lowercase().as_str() {
                "deg" => v,
                "rad" => v.to_degrees(),
                "grad" => v * 0.9,
                "turn" => v * 360.0,
                _ => return Err(()),
            };
            if deg.is_finite() { Ok(deg) } else { Err(()) }
        }
        _ => Err(()),
    }
}

fn parse_number(p: &mut Parser<'_>) -> Result<f64, ()> {
    let v = f64::from(p.expect_number().map_err(|_| ())?);
    if v.is_finite() { Ok(v) } else { Err(()) }
}

fn parse_comma_opt<'i>(p: &mut Parser<'i>) -> Result<bool, ()> {
    if p.is_exhausted() {
        Ok(false)
    } else {
        p.expect_comma().map_err(|_| ())?;
        Ok(true)
    }
}

fn parse_transform_fn(name: &str, p: &mut Parser<'_>) -> Result<Matrix, cssparser::ParseError<()>> {
    let err = || cssparser::ParseError::<()>::custom(());
    let mut mat = Matrix::identity();
    match name {
        "matrix" => {
            let mut vals = [0.0; 6];
            for (i, slot) in vals.iter_mut().enumerate() {
                *slot = parse_number(p).map_err(|_| err())?;
                if i < 5 {
                    p.expect_comma().map_err(|_| err())?;
                }
            }
            mat = Matrix::from_2d(vals[0], vals[1], vals[2], vals[3], vals[4], vals[5]);
        }
        "matrix3d" => {
            let mut vals = [0.0; 16];
            for (i, slot) in vals.iter_mut().enumerate() {
                *slot = parse_number(p).map_err(|_| err())?;
                if i < 15 {
                    p.expect_comma().map_err(|_| err())?;
                }
            }
            mat = Matrix {
                m: vals,
                is_2d: false,
            };
        }
        "translate" => {
            let x = parse_abs_length(p).map_err(|_| err())?;
            let y = if parse_comma_opt(p).map_err(|_| err())? {
                parse_abs_length(p).map_err(|_| err())?
            } else {
                0.0
            };
            mat.translate_self(x, y, 0.0);
        }
        "translatex" => {
            let x = parse_abs_length(p).map_err(|_| err())?;
            mat.translate_self(x, 0.0, 0.0);
        }
        "translatey" => {
            let y = parse_abs_length(p).map_err(|_| err())?;
            mat.translate_self(0.0, y, 0.0);
        }
        "translatez" => {
            let z = parse_abs_length(p).map_err(|_| err())?;
            mat.translate_self(0.0, 0.0, z);
            mat.is_2d = false;
        }
        "translate3d" => {
            let x = parse_abs_length(p).map_err(|_| err())?;
            p.expect_comma().map_err(|_| err())?;
            let y = parse_abs_length(p).map_err(|_| err())?;
            p.expect_comma().map_err(|_| err())?;
            let z = parse_abs_length(p).map_err(|_| err())?;
            mat.translate_self(x, y, z);
            mat.is_2d = false;
        }
        "scale" => {
            let x = parse_number(p).map_err(|_| err())?;
            let y = if parse_comma_opt(p).map_err(|_| err())? {
                parse_number(p).map_err(|_| err())?
            } else {
                x
            };
            mat.scale_self(x, Some(y), 1.0, 0.0, 0.0, 0.0);
        }
        "scalex" => {
            let x = parse_number(p).map_err(|_| err())?;
            mat.scale_self(x, Some(1.0), 1.0, 0.0, 0.0, 0.0);
        }
        "scaley" => {
            let y = parse_number(p).map_err(|_| err())?;
            mat.scale_self(1.0, Some(y), 1.0, 0.0, 0.0, 0.0);
        }
        "scalez" => {
            let z = parse_number(p).map_err(|_| err())?;
            mat.scale_self(1.0, Some(1.0), z, 0.0, 0.0, 0.0);
            mat.is_2d = false;
        }
        "scale3d" => {
            let x = parse_number(p).map_err(|_| err())?;
            p.expect_comma().map_err(|_| err())?;
            let y = parse_number(p).map_err(|_| err())?;
            p.expect_comma().map_err(|_| err())?;
            let z = parse_number(p).map_err(|_| err())?;
            mat.scale_self(x, Some(y), z, 0.0, 0.0, 0.0);
            mat.is_2d = false;
        }
        "rotate" | "rotatez" => {
            let a = parse_angle_deg(p).map_err(|_| err())?;
            mat.rotate_axis_angle_self(0.0, 0.0, 1.0, a);
            if name == "rotatez" {
                mat.is_2d = false;
            }
        }
        "rotatex" => {
            let a = parse_angle_deg(p).map_err(|_| err())?;
            mat.rotate_axis_angle_self(1.0, 0.0, 0.0, a);
            mat.is_2d = false;
        }
        "rotatey" => {
            let a = parse_angle_deg(p).map_err(|_| err())?;
            mat.rotate_axis_angle_self(0.0, 1.0, 0.0, a);
            mat.is_2d = false;
        }
        "rotate3d" => {
            let x = parse_number(p).map_err(|_| err())?;
            p.expect_comma().map_err(|_| err())?;
            let y = parse_number(p).map_err(|_| err())?;
            p.expect_comma().map_err(|_| err())?;
            let z = parse_number(p).map_err(|_| err())?;
            p.expect_comma().map_err(|_| err())?;
            let a = parse_angle_deg(p).map_err(|_| err())?;
            mat.rotate_axis_angle_self(x, y, z, a);
            mat.is_2d = false;
        }
        "skew" => {
            let x = parse_angle_deg(p).map_err(|_| err())?;
            let y = if parse_comma_opt(p).map_err(|_| err())? {
                parse_angle_deg(p).map_err(|_| err())?
            } else {
                0.0
            };
            mat.m[4] = x.to_radians().tan();
            mat.m[1] = y.to_radians().tan();
        }
        "skewx" => {
            let x = parse_angle_deg(p).map_err(|_| err())?;
            mat.skew_x_self(x);
        }
        "skewy" => {
            let y = parse_angle_deg(p).map_err(|_| err())?;
            mat.skew_y_self(y);
        }
        "perspective" => {
            let d = parse_abs_length(p).map_err(|_| err())?;
            if d <= 0.0 {
                return Err(err());
            }
            mat.m[11] = -1.0 / d;
            mat.is_2d = false;
        }
        _ => return Err(err()),
    }
    p.expect_exhausted().map_err(|_| err())?;
    Ok(mat)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrix_init_css_invert_rotate_and_serialize() {
        assert!(
            Matrix::from_init(MatrixInit {
                a: Some(2.0),
                m11: Some(3.0),
                m33: 1.0,
                m44: 1.0,
                ..Default::default()
            })
            .is_err()
        );
        let nan_same = Matrix::from_init(MatrixInit {
            a: Some(f64::NAN),
            m11: Some(f64::NAN),
            m33: 1.0,
            m44: 1.0,
            ..Default::default()
        })
        .unwrap();
        assert!(nan_same.m[0].is_nan());
        assert!(nan_same.to_css_string().is_err());

        let m = Matrix::from_css("translate(10px, 20px) scale(2)").unwrap();
        assert!(m.is_2d);
        assert_eq!(m.to_css_string().unwrap(), "matrix(2, 0, 0, 2, 10, 20)");
        assert!(Matrix::from_css("translate(10%)").is_err());

        let mut inv2d = Matrix::from_2d(2.0, 0.0, 0.0, 4.0, 10.0, 20.0);
        inv2d.invert_self();
        assert_eq!(inv2d.to_2d(), [0.5, 0.0, 0.0, 0.25, -5.0, -5.0]);

        let mut inv3d = Matrix::identity();
        inv3d.translate_self(1.0, 2.0, 3.0);
        inv3d.invert_self();
        assert!(!inv3d.is_2d);
        assert_eq!((inv3d.m[12], inv3d.m[13], inv3d.m[14]), (-1.0, -2.0, -3.0));

        let mut sing = Matrix::from_2d(0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
        sing.invert_self();
        assert!(!sing.is_2d && sing.m[0].is_nan() && sing.m[15].is_nan());

        let mut r1 = Matrix::identity();
        r1.rotate_self(90.0, None, None);
        assert!(r1.is_2d && (r1.m[1] - 1.0).abs() < 1e-12);

        let mut r2 = Matrix::identity();
        r2.rotate_self(90.0, Some(0.0), None);
        assert!(!r2.is_2d && r2.m[5].abs() < 1e-12 && (r2.m[6] - 1.0).abs() < 1e-12);
    }
}
