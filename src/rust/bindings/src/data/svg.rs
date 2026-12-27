//! SVG value factories and snapshots use ordinary object handles. The
//! detached values neither retain the source node nor share its attributes.
use super::{Action, Arg, Input, Inputs, Return, Session};
use pyv8c_web::tree::svg::{Point, Rect, Transform, scalar_with_tree};

pub(super) fn signature(owner: &str, key: &str, action: Action) -> Option<Inputs> {
    use Action::*;
    use Input::*;
    Some(match (owner, key, action) {
        ("SVGSVGElement", "createSVGPoint" | "createSVGMatrix" | "createSVGRect", Method)
        | ("SVGGraphicsElement", "getBBox" | "getCTM" | "getScreenCTM", Method)
        | ("SVGMatrix", "inverse" | "flipX" | "flipY", Method)
        | ("SVGMatrix", "a" | "b" | "c" | "d" | "e" | "f", Get)
        | ("SVGPoint" | "SVGRect", "x" | "y", Get)
        | ("SVGRect", "width" | "height", Get) => &[],
        ("SVGMatrix", "a" | "b" | "c" | "d" | "e" | "f", Set) => &[Double],
        ("SVGPoint" | "SVGRect", "x" | "y", Set)
        | ("SVGRect", "width" | "height", Set)
        | ("SVGMatrix", "rotate" | "scale" | "skewX" | "skewY", Method) => &[Float],
        ("SVGMatrix", "translate" | "rotateFromVector" | "scaleNonUniform", Method) => {
            &[Float, Float]
        }
        ("SVGMatrix", "multiply", Method) | ("SVGPoint", "matrixTransform", Method) => {
            &[Native("SVGMatrix")]
        }
        _ => return None,
    })
}

pub(super) fn execute(
    session: &mut Session,
    owner: &str,
    key: &str,
    action: Action,
    receiver: u64,
    args: &[Arg<'_>],
) -> Option<Return> {
    use Arg::{Handle, Number};
    if action == Action::Get {
        let obj = session.objects.get_mut(&receiver)?;
        return match scalar_with_tree(Some(&mut session.services.tree), obj, key, None) {
            Ok(Some(v)) => Some(Return::Number(v)),
            Ok(None) => None,
            Err((name, msg)) => Some(Return::Exception(name, msg)),
        };
    }
    // The linked float/double plan has already converted each argument
    // and rejected non-finite values before reading subsequent arguments.
    if action == Action::Set {
        let [Number(n)] = args else { return None };
        let obj = session.objects.get_mut(&receiver)?;
        return match scalar_with_tree(Some(&mut session.services.tree), obj, key, Some(*n)) {
            Ok(Some(_)) => Some(Return::Undefined),
            Ok(None) => None,
            Err((name, msg)) => Some(Return::Exception(name, msg)),
        };
    }
    let matrix = |id| Transform::read(session.objects.get(&id)?);
    let value = match (owner, key, args) {
        ("SVGSVGElement", "createSVGPoint", []) => Point::default().object(),
        ("SVGSVGElement", "createSVGMatrix", []) => Transform::default().object(),
        ("SVGSVGElement", "createSVGRect", []) => Rect::default().object(),
        ("SVGGraphicsElement", "getBBox", []) => session.services.svg_bbox(receiver)?.object(),
        ("SVGGraphicsElement", "getCTM", []) => session.services.svg_ctm(receiver, false)?.object(),
        ("SVGGraphicsElement", "getScreenCTM", []) => {
            session.services.svg_ctm(receiver, true)?.object()
        }
        ("SVGPoint", "matrixTransform", [Handle(id)]) => matrix(*id)?
            .apply(Point::read(session.objects.get(&receiver)?)?)
            .object(),
        ("SVGMatrix", key, args) => {
            let m = matrix(receiver)?;
            match (key, args) {
                ("inverse", []) => match m.inverse() {
                    Some(inverse) => inverse,
                    None => {
                        return Some(Return::Exception(
                            "InvalidStateError",
                            "The matrix is not invertible.",
                        ));
                    }
                },
                ("multiply", [Handle(id)]) => m.multiply(matrix(*id)?),
                ("translate", [Number(x), Number(y)]) => m.translate(*x, *y),
                ("scale", [Number(x)]) => m.scale(*x, *x),
                ("scaleNonUniform", [Number(x), Number(y)]) => m.scale(*x, *y),
                ("rotate", [Number(x)]) => m.rotate(x.to_radians()),
                ("rotateFromVector", [Number(x), Number(y)]) if *x == 0. || *y == 0. => {
                    return Some(Return::Exception(
                        "InvalidAccessError",
                        "Arguments cannot be zero.",
                    ));
                }
                ("rotateFromVector", [Number(x), Number(y)]) => m.rotate(y.atan2(*x)),
                ("flipX", []) => m.scale(-1., 1.),
                ("flipY", []) => m.scale(1., -1.),
                ("skewX", [Number(x)]) => m.skew(*x, 0.),
                ("skewY", [Number(y)]) => m.skew(0., *y),
                _ => return None,
            }
            .object()
        }
        _ => return None,
    };
    Some(Return::Object(session.insert(value)))
}
