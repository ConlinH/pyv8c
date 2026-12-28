//! DOMMatrix, DOMMatrixReadOnly, DOMPointReadOnly.matrixTransform, and DOMQuad.
use crate::bridge::arguments::{Action, Arg, Input, Inputs, Return, Session, result::RecordField};
use crate::runtime::objects::Cleanup;
use pyv8c_web::{
    graphics::geometry::matrix::{Matrix, MatrixInit},
    graphics::geometry::point,
    graphics::geometry::quad::Quad,
};
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct State {
    quad_points: HashMap<u64, [Option<u64>; 4]>,
}

impl State {
    pub fn release(&mut self, handle: u64) {
        self.quad_points.remove(&handle);
    }

    pub fn quad_point_handle(&self, quad: u64, index: usize) -> Option<u64> {
        self.quad_points.get(&quad)?.get(index).copied().flatten()
    }
}

const MATRIX_INIT_FIELDS: &[(&str, Input)] = {
    use Input::*;
    &[
        ("a", Optional(&UnrestrictedDouble, None)),
        ("b", Optional(&UnrestrictedDouble, None)),
        ("c", Optional(&UnrestrictedDouble, None)),
        ("d", Optional(&UnrestrictedDouble, None)),
        ("e", Optional(&UnrestrictedDouble, None)),
        ("f", Optional(&UnrestrictedDouble, None)),
        ("m11", Optional(&UnrestrictedDouble, None)),
        ("m12", Optional(&UnrestrictedDouble, None)),
        ("m21", Optional(&UnrestrictedDouble, None)),
        ("m22", Optional(&UnrestrictedDouble, None)),
        ("m41", Optional(&UnrestrictedDouble, None)),
        ("m42", Optional(&UnrestrictedDouble, None)),
        ("is2D", Optional(&Boolean, None)),
        ("m13", Optional(&UnrestrictedDouble, Some("0"))),
        ("m14", Optional(&UnrestrictedDouble, Some("0"))),
        ("m23", Optional(&UnrestrictedDouble, Some("0"))),
        ("m24", Optional(&UnrestrictedDouble, Some("0"))),
        ("m31", Optional(&UnrestrictedDouble, Some("0"))),
        ("m32", Optional(&UnrestrictedDouble, Some("0"))),
        ("m33", Optional(&UnrestrictedDouble, Some("1"))),
        ("m34", Optional(&UnrestrictedDouble, Some("0"))),
        ("m43", Optional(&UnrestrictedDouble, Some("0"))),
        ("m44", Optional(&UnrestrictedDouble, Some("1"))),
    ]
};

const POINT_INIT_FIELDS: &[(&str, Input)] = {
    use Input::*;
    &[
        ("w", Optional(&UnrestrictedDouble, Some("1"))),
        ("x", Optional(&UnrestrictedDouble, Some("0"))),
        ("y", Optional(&UnrestrictedDouble, Some("0"))),
        ("z", Optional(&UnrestrictedDouble, Some("0"))),
    ]
};

const RECT_INIT_FIELDS: &[(&str, Input)] = {
    use Input::*;
    &[
        ("height", Optional(&UnrestrictedDouble, Some("0"))),
        ("width", Optional(&UnrestrictedDouble, Some("0"))),
        ("x", Optional(&UnrestrictedDouble, Some("0"))),
        ("y", Optional(&UnrestrictedDouble, Some("0"))),
    ]
};

const QUAD_INIT_FIELDS: &[(&str, Input)] = {
    use Input::*;
    &[
        (
            "p1",
            Optional(&Dictionary("DOMPointInit", POINT_INIT_FIELDS), None),
        ),
        (
            "p2",
            Optional(&Dictionary("DOMPointInit", POINT_INIT_FIELDS), None),
        ),
        (
            "p3",
            Optional(&Dictionary("DOMPointInit", POINT_INIT_FIELDS), None),
        ),
        (
            "p4",
            Optional(&Dictionary("DOMPointInit", POINT_INIT_FIELDS), None),
        ),
    ]
};

pub(crate) const MATRIX_INIT: Input = Input::Dictionary("DOMMatrixInit", MATRIX_INIT_FIELDS);
const POINT_INIT: Input = Input::Dictionary("DOMPointInit", POINT_INIT_FIELDS);
const RECT_INIT: Input = Input::Dictionary("DOMRectInit", RECT_INIT_FIELDS);
const QUAD_INIT: Input = Input::Dictionary("DOMQuadInit", QUAD_INIT_FIELDS);

const COMPONENTS: &[&str] = &[
    "a", "b", "c", "d", "e", "f", "m11", "m12", "m13", "m14", "m21", "m22", "m23", "m24", "m31",
    "m32", "m33", "m34", "m41", "m42", "m43", "m44",
];

pub(crate) fn signature(owner: &str, key: &str, action: Action) -> Option<Inputs> {
    use crate::bridge::arguments::TypedArrayKind;
    use Action::*;
    use Input::*;
    Some(match (owner, key, action) {
        ("DOMPointReadOnly", "matrixTransform", Method) => &[MATRIX_INIT],
        ("DOMMatrixReadOnly" | "DOMMatrix", "constructor", Construct) => &[Optional(
            &Union(&[Text, Sequence(&UnrestrictedDouble)]),
            None,
        )],
        ("DOMMatrixReadOnly" | "DOMMatrix", "fromMatrix", Static) => &[MATRIX_INIT],
        ("DOMMatrixReadOnly" | "DOMMatrix", "fromFloat32Array", Static) => {
            &[TypedView(TypedArrayKind::Float32, false)]
        }
        ("DOMMatrixReadOnly" | "DOMMatrix", "fromFloat64Array", Static) => {
            &[TypedView(TypedArrayKind::Float64, false)]
        }
        ("DOMMatrixReadOnly", "is2D" | "isIdentity", Get) => &[],
        ("DOMMatrixReadOnly" | "DOMMatrix", prop, Get) if COMPONENTS.contains(&prop) => &[],
        ("DOMMatrix", prop, Set) if COMPONENTS.contains(&prop) => &[UnrestrictedDouble],
        (
            "DOMMatrixReadOnly",
            "flipX" | "flipY" | "inverse" | "toFloat32Array" | "toFloat64Array" | "toJSON"
            | "toString",
            Method,
        )
        | ("DOMMatrix", "invertSelf", Method) => &[],
        ("DOMMatrixReadOnly", "multiply", Method)
        | ("DOMMatrix", "multiplySelf" | "preMultiplySelf", Method) => &[MATRIX_INIT],
        ("DOMMatrix", "setMatrixValue", Method) => &[Text],
        ("DOMMatrixReadOnly", "translate", Method) | ("DOMMatrix", "translateSelf", Method) => &[
            Optional(&UnrestrictedDouble, Some("0")),
            Optional(&UnrestrictedDouble, Some("0")),
            Optional(&UnrestrictedDouble, Some("0")),
        ],
        ("DOMMatrixReadOnly", "scale", Method) | ("DOMMatrix", "scaleSelf", Method) => &[
            Optional(&UnrestrictedDouble, Some("1")),
            Optional(&UnrestrictedDouble, None),
            Optional(&UnrestrictedDouble, Some("1")),
            Optional(&UnrestrictedDouble, Some("0")),
            Optional(&UnrestrictedDouble, Some("0")),
            Optional(&UnrestrictedDouble, Some("0")),
        ],
        ("DOMMatrixReadOnly", "scaleNonUniform", Method) => &[
            Optional(&UnrestrictedDouble, Some("1")),
            Optional(&UnrestrictedDouble, Some("1")),
        ],
        ("DOMMatrixReadOnly", "scale3d", Method) | ("DOMMatrix", "scale3dSelf", Method) => &[
            Optional(&UnrestrictedDouble, Some("1")),
            Optional(&UnrestrictedDouble, Some("0")),
            Optional(&UnrestrictedDouble, Some("0")),
            Optional(&UnrestrictedDouble, Some("0")),
        ],
        ("DOMMatrixReadOnly", "rotate", Method) | ("DOMMatrix", "rotateSelf", Method) => &[
            Optional(&UnrestrictedDouble, Some("0")),
            Optional(&UnrestrictedDouble, None),
            Optional(&UnrestrictedDouble, None),
        ],
        ("DOMMatrixReadOnly", "rotateFromVector", Method)
        | ("DOMMatrix", "rotateFromVectorSelf", Method) => &[
            Optional(&UnrestrictedDouble, Some("0")),
            Optional(&UnrestrictedDouble, Some("0")),
        ],
        ("DOMMatrixReadOnly", "rotateAxisAngle", Method)
        | ("DOMMatrix", "rotateAxisAngleSelf", Method) => &[
            Optional(&UnrestrictedDouble, Some("0")),
            Optional(&UnrestrictedDouble, Some("0")),
            Optional(&UnrestrictedDouble, Some("0")),
            Optional(&UnrestrictedDouble, Some("0")),
        ],
        ("DOMMatrixReadOnly", "skewX" | "skewY", Method)
        | ("DOMMatrix", "skewXSelf" | "skewYSelf", Method) => {
            &[Optional(&UnrestrictedDouble, Some("0"))]
        }
        ("DOMMatrixReadOnly", "transformPoint", Method) => &[POINT_INIT],
        ("DOMQuad", "constructor", Construct) => &[POINT_INIT, POINT_INIT, POINT_INIT, POINT_INIT],
        ("DOMQuad", "fromRect", Static) => &[RECT_INIT],
        ("DOMQuad", "fromQuad", Static) => &[QUAD_INIT],
        ("DOMQuad", "p1" | "p2" | "p3" | "p4", Get)
        | ("DOMQuad", "getBounds" | "toJSON", Method) => &[],
        _ => return None,
    })
}

fn opt_num(arg: &Arg<'_>) -> Option<Option<f64>> {
    match arg {
        Arg::Missing | Arg::ExplicitUndefined => Some(None),
        Arg::Number(v) => Some(Some(*v)),
        _ => None,
    }
}

fn num_or(arg: &Arg<'_>, default: f64) -> Option<f64> {
    match arg {
        Arg::Missing | Arg::ExplicitUndefined => Some(default),
        Arg::Number(v) => Some(*v),
        _ => None,
    }
}

pub(crate) fn read_matrix_init(args: &[Arg<'_>]) -> Result<Option<Matrix>, &'static str> {
    if args.len() != 23 {
        return Ok(None);
    }
    let opt = |i: usize| opt_num(&args[i]).unwrap_or(None);
    let num = |i: usize, d: f64| num_or(&args[i], d).unwrap_or(d);
    let is_2d = match &args[12] {
        Arg::Missing | Arg::ExplicitUndefined => None,
        Arg::Boolean(b) => Some(*b),
        _ => return Ok(None),
    };
    let init = MatrixInit {
        a: opt(0),
        b: opt(1),
        c: opt(2),
        d: opt(3),
        e: opt(4),
        f: opt(5),
        m11: opt(6),
        m12: opt(7),
        m21: opt(8),
        m22: opt(9),
        m41: opt(10),
        m42: opt(11),
        is_2d,
        m13: num(13, 0.0),
        m14: num(14, 0.0),
        m23: num(15, 0.0),
        m24: num(16, 0.0),
        m31: num(17, 0.0),
        m32: num(18, 0.0),
        m33: num(19, 1.0),
        m34: num(20, 0.0),
        m43: num(21, 0.0),
        m44: num(22, 1.0),
    };
    Matrix::from_init(init).map(Some)
}

fn read_point_init(args: &[Arg<'_>]) -> Option<[f64; 4]> {
    let [w, x, y, z] = args else { return None };
    Some([
        num_or(x, 0.0)?,
        num_or(y, 0.0)?,
        num_or(z, 0.0)?,
        num_or(w, 1.0)?,
    ])
}

fn read_quad_points_from_dict(args: &[Arg<'_>]) -> Option<[[f64; 4]; 4]> {
    let mut pts = [[0.0, 0.0, 0.0, 1.0]; 4];
    let mut idx = 0;
    for slot in &mut pts {
        match args.get(idx)? {
            Arg::Missing | Arg::ExplicitUndefined => {
                idx += 1;
            }
            _ => {
                *slot = read_point_init(args.get(idx..idx + 4)?)?;
                idx += 4;
            }
        }
    }
    Some(pts)
}

pub(crate) fn live_quad_points(session: &Session, quad_handle: u64) -> Option<[[f64; 4]; 4]> {
    let mut pts = Quad::read(session.objects.get(&quad_handle)?)?.points;
    for (i, slot) in pts.iter_mut().enumerate() {
        if let Some(pid) = session.geometry.quad_point_handle(quad_handle, i)
            && let Some(obj) = session.objects.get(&pid)
            && let Some(live) = point::coords(obj)
        {
            *slot = live;
        }
    }
    Some(pts)
}

fn quad_point(session: &mut Session, quad_handle: u64, idx: usize) -> Option<u64> {
    if let Some(pid) = session.geometry.quad_point_handle(quad_handle, idx)
        && session.objects.contains_key(&pid)
    {
        return Some(pid);
    }
    let pt = Quad::read(session.objects.get(&quad_handle)?)?.points[idx];
    session.objects.track(quad_handle, Cleanup::Geometry);
    let pid = session.insert(point::from_coords(pt));
    session
        .geometry
        .quad_points
        .entry(quad_handle)
        .or_insert([None; 4])[idx] = Some(pid);
    Some(pid)
}

fn parse_matrix_ctor(args: &[Arg<'_>]) -> Result<Option<Matrix>, (&'static str, &'static str)> {
    match args {
        [Arg::Missing | Arg::ExplicitUndefined] => Ok(Some(Matrix::identity())),
        [Arg::Text(raw)] => {
            let text = String::from_utf16_lossy(raw);
            Matrix::from_css(&text)
                .map(Some)
                .map_err(|msg| ("SyntaxError", msg))
        }
        [Arg::Group(n), rest @ ..] if rest.len() == *n => {
            let mut vals = Vec::with_capacity(*n);
            for a in rest {
                let Arg::Number(v) = a else {
                    return Ok(None);
                };
                vals.push(*v);
            }
            Matrix::from_seq(&vals)
                .map(Some)
                .map_err(|msg| ("TypeError", msg))
        }
        _ => Ok(None),
    }
}

fn apply_mut(
    m: &mut Matrix,
    key: &str,
    args: &[Arg<'_>],
) -> Result<Option<()>, (&'static str, &'static str)> {
    match key {
        "multiply" | "multiplySelf" => match read_matrix_init(args) {
            Ok(Some(other)) => {
                m.multiply_self(&other);
                Ok(Some(()))
            }
            Ok(None) => Ok(None),
            Err(msg) => Err(("TypeError", msg)),
        },
        "preMultiplySelf" => match read_matrix_init(args) {
            Ok(Some(other)) => {
                m.pre_multiply_self(&other);
                Ok(Some(()))
            }
            Ok(None) => Ok(None),
            Err(msg) => Err(("TypeError", msg)),
        },
        "translate" | "translateSelf" => {
            let [tx, ty, tz] = args else { return Ok(None) };
            m.translate_self(
                num_or(tx, 0.0).unwrap_or(0.0),
                num_or(ty, 0.0).unwrap_or(0.0),
                num_or(tz, 0.0).unwrap_or(0.0),
            );
            Ok(Some(()))
        }
        "scale" | "scaleSelf" => {
            let [sx, sy, sz, ox, oy, oz] = args else {
                return Ok(None);
            };
            m.scale_self(
                num_or(sx, 1.0).unwrap_or(1.0),
                opt_num(sy).unwrap_or(None),
                num_or(sz, 1.0).unwrap_or(1.0),
                num_or(ox, 0.0).unwrap_or(0.0),
                num_or(oy, 0.0).unwrap_or(0.0),
                num_or(oz, 0.0).unwrap_or(0.0),
            );
            Ok(Some(()))
        }
        "scaleNonUniform" => {
            let [sx, sy] = args else { return Ok(None) };
            m.scale_non_uniform(
                num_or(sx, 1.0).unwrap_or(1.0),
                num_or(sy, 1.0).unwrap_or(1.0),
            );
            Ok(Some(()))
        }
        "scale3d" | "scale3dSelf" => {
            let [s, ox, oy, oz] = args else {
                return Ok(None);
            };
            m.scale_3d_self(
                num_or(s, 1.0).unwrap_or(1.0),
                num_or(ox, 0.0).unwrap_or(0.0),
                num_or(oy, 0.0).unwrap_or(0.0),
                num_or(oz, 0.0).unwrap_or(0.0),
            );
            Ok(Some(()))
        }
        "rotate" | "rotateSelf" => {
            let [rx, ry, rz] = args else { return Ok(None) };
            m.rotate_self(
                num_or(rx, 0.0).unwrap_or(0.0),
                opt_num(ry).unwrap_or(None),
                opt_num(rz).unwrap_or(None),
            );
            Ok(Some(()))
        }
        "rotateFromVector" | "rotateFromVectorSelf" => {
            let [x, y] = args else { return Ok(None) };
            m.rotate_from_vector_self(num_or(x, 0.0).unwrap_or(0.0), num_or(y, 0.0).unwrap_or(0.0));
            Ok(Some(()))
        }
        "rotateAxisAngle" | "rotateAxisAngleSelf" => {
            let [x, y, z, a] = args else { return Ok(None) };
            m.rotate_axis_angle_self(
                num_or(x, 0.0).unwrap_or(0.0),
                num_or(y, 0.0).unwrap_or(0.0),
                num_or(z, 0.0).unwrap_or(0.0),
                num_or(a, 0.0).unwrap_or(0.0),
            );
            Ok(Some(()))
        }
        "skewX" | "skewXSelf" => {
            let [sx] = args else { return Ok(None) };
            m.skew_x_self(num_or(sx, 0.0).unwrap_or(0.0));
            Ok(Some(()))
        }
        "skewY" | "skewYSelf" => {
            let [sy] = args else { return Ok(None) };
            m.skew_y_self(num_or(sy, 0.0).unwrap_or(0.0));
            Ok(Some(()))
        }
        "inverse" | "invertSelf" => {
            m.invert_self();
            Ok(Some(()))
        }
        "flipX" => {
            *m = m.flip_x();
            Ok(Some(()))
        }
        "flipY" => {
            *m = m.flip_y();
            Ok(Some(()))
        }
        "setMatrixValue" => {
            let [Arg::Text(raw)] = args else {
                return Ok(None);
            };
            let text = String::from_utf16_lossy(raw);
            *m = Matrix::from_css(&text).map_err(|msg| ("SyntaxError", msg))?;
            Ok(Some(()))
        }
        _ => Ok(None),
    }
}

pub(crate) fn execute(
    session: &mut Session,
    owner: &str,
    key: &str,
    action: Action,
    receiver: u64,
    args: &[Arg<'_>],
) -> Option<Return> {
    use Action::*;
    match (owner, key, action) {
        ("DOMPointReadOnly", "matrixTransform", Method) => {
            let coords = point::coords(session.objects.get(&receiver)?)?;
            let mat = match read_matrix_init(args) {
                Ok(Some(m)) => m,
                Ok(None) => return None,
                Err(msg) => return Some(Return::TypeError(msg)),
            };
            let id = session.insert(point::from_coords(mat.transform_point(coords)));
            Some(Return::Object(id))
        }
        ("DOMMatrixReadOnly" | "DOMMatrix", "constructor", Construct) => {
            let mat = match parse_matrix_ctor(args) {
                Ok(Some(m)) => m,
                Ok(None) => return None,
                Err(("TypeError", msg)) => return Some(Return::TypeError(msg)),
                Err((name, msg)) => return Some(Return::Exception(name, msg)),
            };
            Some(Return::Bind(mat.object(owner == "DOMMatrix")))
        }
        ("DOMMatrixReadOnly" | "DOMMatrix", "fromMatrix", Static) => {
            let mat = match read_matrix_init(args) {
                Ok(Some(m)) => m,
                Ok(None) => return None,
                Err(msg) => return Some(Return::TypeError(msg)),
            };
            Some(Return::Object(
                session.insert(mat.object(owner == "DOMMatrix")),
            ))
        }
        ("DOMMatrixReadOnly" | "DOMMatrix", "fromFloat32Array", Static) => {
            let [Arg::Bytes(bytes)] = args else {
                return None;
            };
            match Matrix::from_f32_bytes(bytes) {
                Ok(m) => Some(Return::Object(
                    session.insert(m.object(owner == "DOMMatrix")),
                )),
                Err(msg) => Some(Return::TypeError(msg)),
            }
        }
        ("DOMMatrixReadOnly" | "DOMMatrix", "fromFloat64Array", Static) => {
            let [Arg::Bytes(bytes)] = args else {
                return None;
            };
            match Matrix::from_f64_bytes(bytes) {
                Ok(m) => Some(Return::Object(
                    session.insert(m.object(owner == "DOMMatrix")),
                )),
                Err(msg) => Some(Return::TypeError(msg)),
            }
        }
        ("DOMMatrixReadOnly", "is2D", Get) => Some(Return::Boolean(
            Matrix::read(session.objects.get(&receiver)?)?.is_2d,
        )),
        ("DOMMatrixReadOnly", "isIdentity", Get) => Some(Return::Boolean(
            Matrix::read(session.objects.get(&receiver)?)?.is_identity(),
        )),
        ("DOMMatrixReadOnly" | "DOMMatrix", prop, Get) if COMPONENTS.contains(&prop) => Some(
            Return::Number(Matrix::read(session.objects.get(&receiver)?)?.get_component(prop)?),
        ),
        ("DOMMatrix", prop, Set) if COMPONENTS.contains(&prop) => {
            let [Arg::Number(v)] = args else {
                return None;
            };
            let mut m = Matrix::read(session.objects.get(&receiver)?)?;
            m.set_component(prop, *v)?;
            *session.objects.get_mut(&receiver)? = m.object(true);
            Some(Return::Undefined)
        }
        ("DOMMatrixReadOnly", "toFloat32Array", Method) => Some(Return::TypedBytes(
            2,
            Matrix::read(session.objects.get(&receiver)?)?.to_f32_bytes(),
        )),
        ("DOMMatrixReadOnly", "toFloat64Array", Method) => Some(Return::TypedBytes(
            3,
            Matrix::read(session.objects.get(&receiver)?)?.to_f64_bytes(),
        )),
        ("DOMMatrixReadOnly", "toString", Method) => {
            match Matrix::read(session.objects.get(&receiver)?)?.to_css_string() {
                Ok(s) => Some(Return::Text(s.encode_utf16().collect())),
                Err(msg) => Some(Return::Exception("InvalidStateError", msg)),
            }
        }
        ("DOMMatrixReadOnly", "toJSON", Method) => {
            let m = Matrix::read(session.objects.get(&receiver)?)?;
            let [a, b, c, d, e, f] = m.to_2d();
            let fields = vec![
                RecordField::Number("a", a),
                RecordField::Number("b", b),
                RecordField::Number("c", c),
                RecordField::Number("d", d),
                RecordField::Number("e", e),
                RecordField::Number("f", f),
                RecordField::Number("m11", m.m[0]),
                RecordField::Number("m12", m.m[1]),
                RecordField::Number("m13", m.m[2]),
                RecordField::Number("m14", m.m[3]),
                RecordField::Number("m21", m.m[4]),
                RecordField::Number("m22", m.m[5]),
                RecordField::Number("m23", m.m[6]),
                RecordField::Number("m24", m.m[7]),
                RecordField::Number("m31", m.m[8]),
                RecordField::Number("m32", m.m[9]),
                RecordField::Number("m33", m.m[10]),
                RecordField::Number("m34", m.m[11]),
                RecordField::Number("m41", m.m[12]),
                RecordField::Number("m42", m.m[13]),
                RecordField::Number("m43", m.m[14]),
                RecordField::Number("m44", m.m[15]),
                RecordField::Boolean("is2D", m.is_2d),
                RecordField::Boolean("isIdentity", m.is_identity()),
            ];
            Some(Return::Record(fields))
        }
        ("DOMMatrixReadOnly", "transformPoint", Method) => {
            let m = Matrix::read(session.objects.get(&receiver)?)?;
            let pt = read_point_init(args)?;
            let id = session.insert(point::from_coords(m.transform_point(pt)));
            Some(Return::Object(id))
        }
        ("DOMMatrixReadOnly", op, Method) => {
            let mut m = Matrix::read(session.objects.get(&receiver)?)?;
            match apply_mut(&mut m, op, args) {
                Ok(Some(())) => Some(Return::Object(session.insert(m.object(true)))),
                Ok(None) => None,
                Err(("TypeError", msg)) => Some(Return::TypeError(msg)),
                Err((name, msg)) => Some(Return::Exception(name, msg)),
            }
        }
        ("DOMMatrix", op, Method) => {
            let mut m = Matrix::read(session.objects.get(&receiver)?)?;
            match apply_mut(&mut m, op, args) {
                Ok(Some(())) => {
                    *session.objects.get_mut(&receiver)? = m.object(true);
                    Some(Return::Object(receiver))
                }
                Ok(None) => None,
                Err(("TypeError", msg)) => Some(Return::TypeError(msg)),
                Err((name, msg)) => Some(Return::Exception(name, msg)),
            }
        }
        ("DOMQuad", "constructor", Construct) => {
            let pts = [
                read_point_init(args.get(0..4)?)?,
                read_point_init(args.get(4..8)?)?,
                read_point_init(args.get(8..12)?)?,
                read_point_init(args.get(12..16)?)?,
            ];
            Some(Return::Bind(Quad::new(pts).object()))
        }
        ("DOMQuad", "fromRect", Static) => {
            let [h, w, x, y] = args else { return None };
            let quad = Quad::from_rect(
                num_or(x, 0.0)?,
                num_or(y, 0.0)?,
                num_or(w, 0.0)?,
                num_or(h, 0.0)?,
            );
            Some(Return::Object(session.insert(quad.object())))
        }
        ("DOMQuad", "fromQuad", Static) => {
            let pts = read_quad_points_from_dict(args)?;
            Some(Return::Object(session.insert(Quad::new(pts).object())))
        }
        ("DOMQuad", p @ ("p1" | "p2" | "p3" | "p4"), Get) => {
            let idx = (p.as_bytes()[1] - b'1') as usize;
            let pid = quad_point(session, receiver, idx)?;
            Some(Return::SameObject(pid))
        }
        ("DOMQuad", "getBounds", Method) => {
            let pts = live_quad_points(session, receiver)?;
            let id = session.insert(Quad::bounds(pts));
            Some(Return::Object(id))
        }
        ("DOMQuad", "toJSON", Method) => {
            let p1 = quad_point(session, receiver, 0)?;
            let p2 = quad_point(session, receiver, 1)?;
            let p3 = quad_point(session, receiver, 2)?;
            let p4 = quad_point(session, receiver, 3)?;
            Some(Return::Record(vec![
                RecordField::Object("p1", p1),
                RecordField::Object("p2", p2),
                RecordField::Object("p3", p3),
                RecordField::Object("p4", p4),
            ]))
        }
        _ => None,
    }
}
