//! SVG value factories and snapshots use ordinary object handles. The
//! detached values neither retain the source node nor share its attributes.
use crate::api::dom::Invocation;
use crate::bridge::arguments::{Action, Arg, Input, Inputs, Return, Session};
use crate::runtime::objects::Cleanup;
use pyv8c_web::dom::tree::svg::{Point, Rect, Transform, scalar_with_tree};

pub(crate) fn dom_signature(
    owner: &str,
    key: &str,
    action: pyv8c_web::Action,
) -> Option<&'static [pyv8c_web::protocol::service::Param]> {
    use pyv8c_web::Action;
    match (owner, key, action) {
        ("SVGSVGElement", "viewBox", Action::Get)
        | ("SVGAnimatedRect", "baseVal" | "animVal", Action::Get)
        | (
            "SVGGraphicsElement",
            "nearestViewportElement" | "farthestViewportElement",
            Action::Get,
        ) => Some(&[]),
        _ => None,
    }
}

pub(crate) fn signature(owner: &str, key: &str, action: Action) -> Option<Inputs> {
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

pub(crate) fn execute(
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
        return match scalar_with_tree(Some(&mut session.dom.tree), obj, key, None) {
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
        return match scalar_with_tree(Some(&mut session.dom.tree), obj, key, Some(*n)) {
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
        ("SVGGraphicsElement", "getBBox", []) => session.dom.svg_bbox(receiver)?.object(),
        ("SVGGraphicsElement", "getCTM", []) => session.dom.svg_ctm(receiver, false)?.object(),
        ("SVGGraphicsElement", "getScreenCTM", []) => session.dom.svg_ctm(receiver, true)?.object(),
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
    Some(Return::Object(session.insert_owned(Cleanup::Graph, value)))
}

impl crate::runtime::session::Session {
    pub(crate) fn svg_value(
        &mut self,
        call: Invocation<'_>,
    ) -> Option<crate::bridge::service::Output> {
        use crate::bridge::service::*;
        let Invocation {
            interface,
            key,
            receiver,
            ..
        } = call;
        let interface = self.plan.name(interface);
        let key = self.plan.name(key);
        if interface == "SVGSVGElement" && key == "viewBox" {
            let node = *self.dom.graph.nodes.get(&receiver)?;
            if let Some(&handle) = self.dom.graph.svg_view_box_by_node.get(&node)
                && self.objects.contains_key(&handle)
            {
                let brand = self.class_id("SVGAnimatedRect")?;
                return Some(Output {
                    kind: Kind::Object,
                    brand,
                    handle,
                    ..Default::default()
                });
            }
            let handle = self.insert_owned(
                Cleanup::Graph,
                pyv8c_web::object::Object::host_object("SVGAnimatedRect"),
            );
            let brand = self.class_id("SVGAnimatedRect")?;
            self.dom.graph.svg_view_boxes.insert(handle, node);
            self.dom.graph.svg_view_box_by_node.insert(node, handle);
            self.dom
                .graph
                .retain(handle, receiver, graph::Edge::SameObject);
            return Some(Output {
                kind: Kind::Object,
                brand,
                handle,
                links: self.dom.graph.links.as_ptr(),
                link_count: self.dom.graph.links.len(),
                ..Default::default()
            });
        }
        if interface == "SVGAnimatedRect" && matches!(key, "baseVal" | "animVal") {
            let node = *self.dom.graph.svg_view_boxes.get(&receiver)?;
            let readonly = key == "animVal";
            let brand = self.class_id("SVGRect")?;
            if let Some(&handle) = self.dom.graph.svg_rects.get(&(receiver, readonly))
                && self.objects.contains_key(&handle)
            {
                return Some(Output {
                    kind: Kind::Object,
                    brand,
                    handle,
                    ..Default::default()
                });
            }
            let rect = pyv8c_web::dom::tree::svg::Rect::view_box(node, readonly);
            let handle = self.insert_owned(Cleanup::Graph, rect.object());
            self.dom
                .graph
                .svg_rects
                .insert((receiver, readonly), handle);
            self.dom
                .graph
                .svg_rect_owners
                .insert(handle, (receiver, readonly));
            self.dom
                .graph
                .retain(handle, receiver, graph::Edge::SameObject);
            return Some(Output {
                kind: Kind::Object,
                brand,
                handle,
                links: self.dom.graph.links.as_ptr(),
                link_count: self.dom.graph.links.len(),
                ..Default::default()
            });
        }
        if interface == "SVGGraphicsElement"
            && matches!(key, "nearestViewportElement" | "farthestViewportElement")
        {
            let node = *self.dom.graph.nodes.get(&receiver)?;
            let found = self
                .dom
                .tree
                .svg_viewport_element(node, key == "farthestViewportElement");
            return self.output(found.map_or(Value::Null, Value::Node));
        }
        None
    }
}

impl crate::runtime::dom::DomState {
    pub(crate) fn svg_bbox(&mut self, handle: u64) -> Option<pyv8c_web::dom::tree::svg::Rect> {
        let node = *self.graph.nodes.get(&handle)?;
        let viewport = self.viewport(node);
        Some(self.tree.svg_bbox(node, viewport))
    }
    pub(crate) fn svg_ctm(
        &mut self,
        handle: u64,
        screen: bool,
    ) -> Option<pyv8c_web::dom::tree::svg::Transform> {
        let node = *self.graph.nodes.get(&handle)?;
        let viewport = self.viewport(node);
        Some(self.tree.svg_ctm(node, screen, viewport))
    }
}
