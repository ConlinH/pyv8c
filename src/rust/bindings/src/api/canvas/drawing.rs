use crate::api::geometry::{MATRIX_INIT, read_matrix_init};
// Scalar and geometric canvas calls. DOM mutations and linking a new context
// use the service path, so attribute observers and heap edges keep their order.
use crate::bridge::arguments::{Action, Arg, Input, Inputs, Return, Session, TypedArrayKind};
use pyv8c_web::{
    Object,
    dom::tree::canvas::{Brush, Gradient, GradientRef, ImageDataMeta},
};
use std::sync::{Arc, Mutex};

const COLOR_SPACES: &[&str] = &[
    "srgb",
    "rec2020",
    "display-p3",
    "rec2100-hlg",
    "rec2100-pq",
    "srgb-linear",
    "display-p3-linear",
    "rec2100-linear",
];
const IMAGE_DATA_SETTINGS: &[(&str, Input)] = &[(
    "colorSpace",
    Input::Optional(&Input::Enum("PredefinedColorSpace", COLOR_SPACES), None),
)];
const FILL_RULES: &[&str] = &["nonzero", "evenodd"];
const SMOOTHING_QUALITY: &[&str] = &["low", "medium", "high"];

pub(crate) fn signature(owner: &str, key: &str, action: Action) -> Option<Inputs> {
    use Action::*;
    use Input::*;
    Some(match (owner, key, action) {
        // A PNG encoder has no quality parameter. Use ToBoolean to consume
        // the optional any without running user conversions.
        ("HTMLCanvasElement", "toDataURL", Method) => &[
            Optional(&Text, Some(r#""image/png""#)),
            Optional(&AsAny(&Boolean), None),
        ],
        ("CanvasGradient", "addColorStop", Method) => &[Double, Text],
        ("ImageData", "constructor", Construct) => &[Overloads(&[
            &[Unsigned, Unsigned],
            &[
                Unsigned,
                Unsigned,
                RequiredSubsetDictionary("ImageDataSettings", IMAGE_DATA_SETTINGS),
            ],
            &[
                TypedView(TypedArrayKind::Uint8Clamped, true),
                Unsigned,
                Optional(&Unsigned, None),
                SubsetDictionary("ImageDataSettings", IMAGE_DATA_SETTINGS),
            ],
        ])],
        ("ImageData", "width" | "height" | "data" | "colorSpace" | "pixelFormat", Get) => &[],
        (
            "CanvasRenderingContext2D",
            "canvas"
            | "fillStyle"
            | "strokeStyle"
            | "globalAlpha"
            | "lineWidth"
            | "lineCap"
            | "lineJoin"
            | "miterLimit"
            | "lineDashOffset"
            | "globalCompositeOperation"
            | "shadowBlur"
            | "shadowColor"
            | "shadowOffsetX"
            | "shadowOffsetY"
            | "imageSmoothingEnabled"
            | "imageSmoothingQuality",
            Get,
        )
        | (
            "CanvasRenderingContext2D",
            "save"
            | "restore"
            | "reset"
            | "resetTransform"
            | "getTransform"
            | "beginPath"
            | "closePath"
            | "getLineDash"
            | "isContextLost"
            | "getContextAttributes",
            Method,
        ) => &[],
        ("CanvasRenderingContext2D", "fillStyle" | "strokeStyle", Set) => {
            &[AsAny(&Union(&[Native("CanvasGradient"), Text]))]
        }
        (
            "CanvasRenderingContext2D",
            "globalAlpha" | "lineWidth" | "miterLimit" | "lineDashOffset" | "shadowBlur"
            | "shadowOffsetX" | "shadowOffsetY",
            Set,
        ) => &[UnrestrictedDouble],
        (
            "CanvasRenderingContext2D",
            "lineCap" | "lineJoin" | "globalCompositeOperation" | "shadowColor",
            Set,
        ) => &[Text],
        ("CanvasRenderingContext2D", "imageSmoothingEnabled", Set) => &[Boolean],
        ("CanvasRenderingContext2D", "imageSmoothingQuality", Set) => {
            &[Enum("ImageSmoothingQuality", SMOOTHING_QUALITY)]
        }
        ("CanvasRenderingContext2D", "setLineDash", Method) => &[Sequence(&UnrestrictedDouble)],
        ("CanvasRenderingContext2D", "createLinearGradient", Method) => &[Double; 4],
        ("CanvasRenderingContext2D", "createRadialGradient", Method) => &[Double; 6],
        ("CanvasRenderingContext2D", "createConicGradient", Method) => &[Double; 3],
        (
            "CanvasRenderingContext2D",
            "fillRect" | "clearRect" | "strokeRect" | "rect" | "quadraticCurveTo",
            Method,
        ) => &[UnrestrictedDouble; 4],
        ("CanvasRenderingContext2D", "bezierCurveTo" | "transform", Method) => {
            &[UnrestrictedDouble; 6]
        }
        ("CanvasRenderingContext2D", "translate" | "scale" | "moveTo" | "lineTo", Method) => {
            &[UnrestrictedDouble; 2]
        }
        ("CanvasRenderingContext2D", "rotate", Method) => &[UnrestrictedDouble],
        ("CanvasRenderingContext2D", "setTransform", Method) => {
            &[Overloads(&[&[UnrestrictedDouble; 6], &[MATRIX_INIT]])]
        }
        ("CanvasRenderingContext2D", "arc", Method) => &[
            UnrestrictedDouble,
            UnrestrictedDouble,
            UnrestrictedDouble,
            UnrestrictedDouble,
            UnrestrictedDouble,
            Optional(&Boolean, Some("false")),
        ],
        ("CanvasRenderingContext2D", "fill", Method) => &[Overloads(&[&[Optional(
            &Enum("CanvasFillRule", FILL_RULES),
            None,
        )]])],
        ("CanvasRenderingContext2D", "stroke", Method) => &[Overloads(&[&[]])],
        ("CanvasRenderingContext2D", "isPointInPath", Method) => &[Overloads(&[&[
            UnrestrictedDouble,
            UnrestrictedDouble,
            Optional(&Enum("CanvasFillRule", FILL_RULES), None),
        ]])],
        ("CanvasRenderingContext2D", "createImageData", Method) => &[Overloads(&[
            &[EnforceRangeLong, EnforceRangeLong],
            &[
                EnforceRangeLong,
                EnforceRangeLong,
                RequiredSubsetDictionary("ImageDataSettings", IMAGE_DATA_SETTINGS),
            ],
            &[Native("ImageData")],
        ])],
        ("CanvasRenderingContext2D", "getImageData", Method) => &[Overloads(&[
            &[EnforceRangeLong; 4],
            &[
                EnforceRangeLong,
                EnforceRangeLong,
                EnforceRangeLong,
                EnforceRangeLong,
                RequiredSubsetDictionary("ImageDataSettings", IMAGE_DATA_SETTINGS),
            ],
        ])],
        ("CanvasRenderingContext2D", "putImageData", Method) => &[Overloads(&[
            &[
                NativeWithView("ImageData"),
                EnforceRangeLong,
                EnforceRangeLong,
            ],
            &[
                NativeWithView("ImageData"),
                EnforceRangeLong,
                EnforceRangeLong,
                EnforceRangeLong,
                EnforceRangeLong,
                EnforceRangeLong,
                EnforceRangeLong,
            ],
        ])],
        _ => return None,
    })
}

fn color_space_from_arg(arg: Option<&Arg<'_>>) -> &'static str {
    match arg {
        Some(Arg::Enum(idx)) => COLOR_SPACES.get(*idx as usize).copied().unwrap_or("srgb"),
        _ => "srgb",
    }
}

fn image_data_object(width: u32, height: u32, color_space: &'static str) -> Object {
    Object::host_object_with_base(
        "ImageData",
        "ImageData",
        ImageDataMeta {
            width,
            height,
            color_space,
            pixel_format: "rgba-unorm8",
        },
    )
}

fn finish_bytes(s: &Session, previous: usize, retain: Option<u64>) -> Return {
    let bytes = s.external_bytes();
    match (previous != bytes, retain) {
        (true, Some(owner)) => Return::ExternalBytesAndRetain(bytes, owner),
        (true, None) => Return::ExternalBytes(bytes),
        (false, Some(owner)) => Return::UndefinedAndRetain(owner),
        (false, None) => Return::Undefined,
    }
}

pub(crate) fn execute(
    s: &mut Session,
    owner: &str,
    key: &str,
    action: Action,
    id: u64,
    args: &[Arg<'_>],
) -> Option<Return> {
    use Action::*;
    use Arg::*;
    if owner == "CanvasGradient" && key == "addColorStop" {
        let [Number(offset), Text(color)] = args else {
            return None;
        };
        let grad = s.objects.get(&id)?.downcast_ref::<GradientRef>()?.0.clone();
        let color = String::from_utf16_lossy(color);
        return match grad.lock().unwrap().add_stop(*offset, &color) {
            Ok(()) => Some(Return::Undefined),
            Err((name, msg)) => Some(Return::Exception(name, msg)),
        };
    }
    if owner == "ImageData" {
        return match (key, action, args) {
            ("constructor", Construct, [Enum(0), Number(w), Number(h)]) => {
                let (w, h) = (*w as u32, *h as u32);
                if w == 0 || h == 0 {
                    return Some(Return::Exception(
                        "IndexSizeError",
                        "The source width and height must be greater than zero.",
                    ));
                }
                let Some(len) = (w as usize)
                    .checked_mul(h as usize)
                    .and_then(|n| n.checked_mul(4))
                else {
                    return Some(Return::RangeError("ImageData size overflow."));
                };
                Some(Return::BindView(
                    image_data_object(w, h, "srgb"),
                    Some(vec![0u8; len]),
                ))
            }
            ("constructor", Construct, [Enum(1), Number(w), Number(h), cs]) => {
                let (w, h) = (*w as u32, *h as u32);
                if w == 0 || h == 0 {
                    return Some(Return::Exception(
                        "IndexSizeError",
                        "The source width and height must be greater than zero.",
                    ));
                }
                let Some(len) = (w as usize)
                    .checked_mul(h as usize)
                    .and_then(|n| n.checked_mul(4))
                else {
                    return Some(Return::RangeError("ImageData size overflow."));
                };
                Some(Return::BindView(
                    image_data_object(w, h, color_space_from_arg(Some(cs))),
                    Some(vec![0u8; len]),
                ))
            }
            ("constructor", Construct, [Enum(2), Bytes(bytes), Number(w), h_arg, cs]) => {
                let w = *w as u32;
                let len = bytes.len();
                if len == 0 || !len.is_multiple_of(4) {
                    return Some(Return::Exception(
                        "InvalidStateError",
                        "The input data length is not a multiple of 4.",
                    ));
                }
                if w == 0 {
                    return Some(Return::Exception(
                        "IndexSizeError",
                        "The source width is zero or not a divisor of the input data length.",
                    ));
                }
                let pixels = len / 4;
                if !pixels.is_multiple_of(w as usize) {
                    return Some(Return::Exception(
                        "IndexSizeError",
                        "The input data length is not a multiple of (4 * width).",
                    ));
                }
                let expected_h = (pixels / w as usize) as u32;
                let h = match h_arg {
                    Number(v) => {
                        let hv = *v as u32;
                        if hv != expected_h {
                            return Some(Return::Exception(
                                "IndexSizeError",
                                "The input data length is not equal to (4 * width * height).",
                            ));
                        }
                        hv
                    }
                    _ => expected_h,
                };
                Some(Return::BindView(
                    image_data_object(w, h, color_space_from_arg(Some(cs))),
                    None,
                ))
            }
            ("width", Get, _) => Some(Return::Number(
                s.objects
                    .get(&id)?
                    .downcast_ref::<ImageDataMeta>()?
                    .width
                    .into(),
            )),
            ("height", Get, _) => Some(Return::Number(
                s.objects
                    .get(&id)?
                    .downcast_ref::<ImageDataMeta>()?
                    .height
                    .into(),
            )),
            ("colorSpace", Get, _) => Some(Return::Text(
                s.objects
                    .get(&id)?
                    .downcast_ref::<ImageDataMeta>()?
                    .color_space
                    .encode_utf16()
                    .collect(),
            )),
            ("pixelFormat", Get, _) => Some(Return::Text(
                s.objects
                    .get(&id)?
                    .downcast_ref::<ImageDataMeta>()?
                    .pixel_format
                    .encode_utf16()
                    .collect(),
            )),
            ("data", Get, _) => Some(Return::Retained),
            _ => None,
        };
    }
    let previous = s.external_bytes();
    let mut retain = None;
    match (key, action, args) {
        ("toDataURL", Method, _) => {
            return Some(Return::Text(
                s.canvas_data_url(id)?.encode_utf16().collect(),
            ));
        }
        ("canvas", Get, _) => return Some(Return::Object(s.context_canvas(id)?)),
        ("fillStyle" | "strokeStyle", Get, _) => {
            let stroke = key == "strokeStyle";
            let surface = s.canvas_surface(id)?;
            return Some(match surface.brush(stroke) {
                Brush::Gradient(grad_id, _) => Return::Object(*grad_id),
                Brush::Color(_) => Return::Text(
                    if stroke {
                        surface.stroke_style()
                    } else {
                        surface.fill_style()
                    }
                    .encode_utf16()
                    .collect(),
                ),
            });
        }
        ("fillStyle" | "strokeStyle", Set, [Handle(grad_id)]) => {
            s.canvas_set_gradient(id, key == "strokeStyle", *grad_id)?;
            retain = Some(id);
        }
        ("fillStyle" | "strokeStyle", Set, [Text(input)]) => {
            s.canvas_color(id, key == "strokeStyle", &String::from_utf16_lossy(input))?;
            retain = Some(id);
        }
        ("createLinearGradient", Method, [Number(x0), Number(y0), Number(x1), Number(y1)]) => {
            let gid = s.insert(Object::host_object_with_base(
                "CanvasGradient",
                "CanvasGradient",
                GradientRef(Arc::new(Mutex::new(Gradient::linear(*x0, *y0, *x1, *y1)))),
            ));
            return Some(Return::Object(gid));
        }
        (
            "createRadialGradient",
            Method,
            [
                Number(x0),
                Number(y0),
                Number(r0),
                Number(x1),
                Number(y1),
                Number(r1),
            ],
        ) => match Gradient::radial(*x0, *y0, *r0, *x1, *y1, *r1) {
            Ok(g) => {
                let gid = s.insert(Object::host_object_with_base(
                    "CanvasGradient",
                    "CanvasGradient",
                    GradientRef(Arc::new(Mutex::new(g))),
                ));
                return Some(Return::Object(gid));
            }
            Err(msg) => return Some(Return::Exception("IndexSizeError", msg)),
        },
        ("createConicGradient", Method, [Number(angle), Number(x), Number(y)]) => {
            let gid = s.insert(Object::host_object_with_base(
                "CanvasGradient",
                "CanvasGradient",
                GradientRef(Arc::new(Mutex::new(Gradient::conic(*angle, *x, *y)))),
            ));
            return Some(Return::Object(gid));
        }
        ("globalAlpha", Get, _) => {
            return Some(Return::Number(s.canvas_surface(id)?.global_alpha()));
        }
        ("globalAlpha", Set, [Number(alpha)]) => s.canvas_surface(id)?.set_global_alpha(*alpha),
        ("lineWidth", Get, _) => return Some(Return::Number(s.canvas_surface(id)?.line_width())),
        ("lineWidth", Set, [Number(v)]) => s.canvas_surface(id)?.set_line_width(*v),
        ("lineCap", Get, _) => {
            return Some(Return::Text(
                s.canvas_surface(id)?.line_cap().encode_utf16().collect(),
            ));
        }
        ("lineCap", Set, [Text(v)]) => s
            .canvas_surface(id)?
            .set_line_cap(&String::from_utf16_lossy(v)),
        ("lineJoin", Get, _) => {
            return Some(Return::Text(
                s.canvas_surface(id)?.line_join().encode_utf16().collect(),
            ));
        }
        ("lineJoin", Set, [Text(v)]) => s
            .canvas_surface(id)?
            .set_line_join(&String::from_utf16_lossy(v)),
        ("miterLimit", Get, _) => {
            return Some(Return::Number(s.canvas_surface(id)?.miter_limit()));
        }
        ("miterLimit", Set, [Number(v)]) => s.canvas_surface(id)?.set_miter_limit(*v),
        ("lineDashOffset", Get, _) => {
            return Some(Return::Number(s.canvas_surface(id)?.line_dash_offset()));
        }
        ("lineDashOffset", Set, [Number(v)]) => s.canvas_surface(id)?.set_line_dash_offset(*v),
        ("getLineDash", Method, _) => {
            let dashes = s.canvas_surface(id)?.line_dash().to_vec();
            let json = format!(
                "[{}]",
                dashes
                    .iter()
                    .map(|d| format!("{d}"))
                    .collect::<Vec<_>>()
                    .join(",")
            );
            return Some(Return::Json(json.encode_utf16().collect()));
        }
        ("setLineDash", Method, [Group(n), rest @ ..]) if rest.len() == *n => {
            let mut vals = Vec::with_capacity(*n);
            for a in rest {
                let Number(v) = a else { return None };
                vals.push(*v);
            }
            s.canvas_surface(id)?.set_line_dash(&vals);
        }
        ("globalCompositeOperation", Get, _) => {
            return Some(Return::Text(
                s.canvas_surface(id)?.composite().encode_utf16().collect(),
            ));
        }
        ("globalCompositeOperation", Set, [Text(v)]) => s
            .canvas_surface(id)?
            .set_composite(&String::from_utf16_lossy(v)),
        ("shadowBlur", Get, _) => {
            return Some(Return::Number(s.canvas_surface(id)?.shadow_blur()));
        }
        ("shadowBlur", Set, [Number(v)]) => s.canvas_surface(id)?.set_shadow_blur(*v),
        ("shadowColor", Get, _) => {
            return Some(Return::Text(
                s.canvas_surface(id)?
                    .shadow_color()
                    .encode_utf16()
                    .collect(),
            ));
        }
        ("shadowColor", Set, [Text(v)]) => s
            .canvas_surface(id)?
            .set_shadow_color(&String::from_utf16_lossy(v)),
        ("shadowOffsetX", Get, _) => {
            return Some(Return::Number(s.canvas_surface(id)?.shadow_offset_x()));
        }
        ("shadowOffsetX", Set, [Number(v)]) => s.canvas_surface(id)?.set_shadow_offset_x(*v),
        ("shadowOffsetY", Get, _) => {
            return Some(Return::Number(s.canvas_surface(id)?.shadow_offset_y()));
        }
        ("shadowOffsetY", Set, [Number(v)]) => s.canvas_surface(id)?.set_shadow_offset_y(*v),
        ("imageSmoothingEnabled", Get, _) => {
            return Some(Return::Boolean(
                s.canvas_surface(id)?.image_smoothing_enabled(),
            ));
        }
        ("imageSmoothingEnabled", Set, [Boolean(v)]) => {
            s.canvas_surface(id)?.set_image_smoothing_enabled(*v)
        }
        ("imageSmoothingQuality", Get, _) => {
            return Some(Return::Text(
                s.canvas_surface(id)?
                    .image_smoothing_quality()
                    .encode_utf16()
                    .collect(),
            ));
        }
        ("imageSmoothingQuality", Set, [Enum(idx)]) => {
            let quality = SMOOTHING_QUALITY.get(*idx as usize)?;
            s.canvas_surface(id)?.set_image_smoothing_quality(quality);
        }
        ("isContextLost", Method, _) => return Some(Return::Boolean(false)),
        ("getContextAttributes", Method, _) => {
            let alpha = !s.canvas_surface(id)?.is_opaque();
            let json = format!(
                r#"{{"alpha":{alpha},"colorSpace":"srgb","colorType":"unorm8","desynchronized":false,"toneMapping":{{"mode":"standard"}},"willReadFrequently":false}}"#
            );
            return Some(Return::Json(json.encode_utf16().collect()));
        }
        ("fillRect" | "clearRect", Method, [Number(x), Number(y), Number(w), Number(h)]) => {
            s.canvas_rect(id, key == "clearRect", [*x, *y, *w, *h]);
        }
        ("strokeRect", Method, [Number(x), Number(y), Number(w), Number(h)]) => {
            s.canvas_stroke_rect(id, [*x, *y, *w, *h])?;
        }
        ("translate", Method, [Number(x), Number(y)]) => s.canvas_surface(id)?.translate(*x, *y),
        ("scale", Method, [Number(x), Number(y)]) => s.canvas_surface(id)?.scale(*x, *y),
        ("rotate", Method, [Number(a)]) => s.canvas_surface(id)?.rotate(*a),
        (
            "transform",
            Method,
            [
                Number(a),
                Number(b),
                Number(c),
                Number(d),
                Number(e),
                Number(f),
            ],
        ) => s.canvas_surface(id)?.transform([*a, *b, *c, *d, *e, *f]),
        (
            "setTransform",
            Method,
            [
                Enum(0),
                Number(a),
                Number(b),
                Number(c),
                Number(d),
                Number(e),
                Number(f),
            ],
        ) => s
            .canvas_surface(id)?
            .set_transform([*a, *b, *c, *d, *e, *f]),
        ("setTransform", Method, [Enum(1), rest @ ..]) => {
            let mat = match read_matrix_init(rest) {
                Ok(Some(m)) => m,
                Ok(None) => return None,
                Err(msg) => return Some(Return::TypeError(msg)),
            };
            s.canvas_surface(id)?.set_transform(mat.to_2d());
        }
        ("resetTransform", Method, _) => s.canvas_surface(id)?.reset_transform(),
        ("getTransform", Method, _) => {
            let mat = s.canvas_surface(id)?.get_transform();
            return Some(Return::Object(s.insert(mat.object(true))));
        }
        ("beginPath", Method, _) => s.update_canvas_ctx(id, |sf| sf.begin_path())?,
        ("closePath", Method, _) => s.update_canvas_ctx(id, |sf| sf.close_path())?,
        ("moveTo", Method, [Number(x), Number(y)]) => {
            s.update_canvas_ctx(id, |sf| sf.move_to(*x, *y))?
        }
        ("lineTo", Method, [Number(x), Number(y)]) => {
            s.update_canvas_ctx(id, |sf| sf.line_to(*x, *y))?
        }
        ("rect", Method, [Number(x), Number(y), Number(w), Number(h)]) => {
            s.update_canvas_ctx(id, |sf| sf.add_rect(*x, *y, *w, *h))?
        }
        ("arc", Method, [Number(x), Number(y), Number(r), Number(st), Number(en), ccw]) => {
            let ccw = matches!(ccw, Boolean(true));
            if let Err(msg) = s.update_canvas_ctx(id, |sf| sf.arc(*x, *y, *r, *st, *en, ccw))? {
                return Some(Return::Exception("IndexSizeError", msg));
            }
        }
        ("quadraticCurveTo", Method, [Number(cpx), Number(cpy), Number(x), Number(y)]) => {
            s.update_canvas_ctx(id, |sf| sf.quadratic_curve_to(*cpx, *cpy, *x, *y))?
        }
        (
            "bezierCurveTo",
            Method,
            [
                Number(c1x),
                Number(c1y),
                Number(c2x),
                Number(c2y),
                Number(x),
                Number(y),
            ],
        ) => s.update_canvas_ctx(id, |sf| sf.bezier_curve_to(*c1x, *c1y, *c2x, *c2y, *x, *y))?,
        ("fill", Method, [Enum(0), rule]) => {
            let even_odd = matches!(rule, Enum(1));
            s.canvas_fill_path(id, even_odd)?;
        }
        ("stroke", Method, [Enum(0)]) => s.canvas_stroke_path(id)?,
        ("isPointInPath", Method, [Enum(0), Number(x), Number(y), rule]) => {
            let even_odd = matches!(rule, Enum(1));
            return Some(Return::Boolean(
                s.canvas_surface(id)?.is_point_in_path(*x, *y, even_odd),
            ));
        }
        ("createImageData", Method, [Enum(0), Number(w), Number(h)]) => {
            let (w, h) = (w.abs() as u32, h.abs() as u32);
            if w == 0 || h == 0 {
                return Some(Return::Exception(
                    "IndexSizeError",
                    "The source width and height must be non-zero.",
                ));
            }
            let Some(len) = (w as usize)
                .checked_mul(h as usize)
                .and_then(|n| n.checked_mul(4))
            else {
                return Some(Return::RangeError("ImageData size overflow."));
            };
            let handle = s.insert(image_data_object(w, h, "srgb"));
            return Some(Return::ObjectView(handle, Some(vec![0u8; len])));
        }
        ("createImageData", Method, [Enum(1), Number(w), Number(h), cs]) => {
            let (w, h) = (w.abs() as u32, h.abs() as u32);
            if w == 0 || h == 0 {
                return Some(Return::Exception(
                    "IndexSizeError",
                    "The source width and height must be non-zero.",
                ));
            }
            let Some(len) = (w as usize)
                .checked_mul(h as usize)
                .and_then(|n| n.checked_mul(4))
            else {
                return Some(Return::RangeError("ImageData size overflow."));
            };
            let handle = s.insert(image_data_object(w, h, color_space_from_arg(Some(cs))));
            return Some(Return::ObjectView(handle, Some(vec![0u8; len])));
        }
        ("createImageData", Method, [Enum(2), Handle(src_id)]) => {
            let meta = *s.objects.get(src_id)?.downcast_ref::<ImageDataMeta>()?;
            let Some(len) = (meta.width as usize)
                .checked_mul(meta.height as usize)
                .and_then(|n| n.checked_mul(4))
            else {
                return Some(Return::RangeError("ImageData size overflow."));
            };
            let handle = s.insert(image_data_object(meta.width, meta.height, meta.color_space));
            return Some(Return::ObjectView(handle, Some(vec![0u8; len])));
        }
        ("getImageData", Method, [Enum(0), Number(sx), Number(sy), Number(sw), Number(sh)])
        | ("getImageData", Method, [Enum(1), Number(sx), Number(sy), Number(sw), Number(sh), _]) => {
            let node = s.canvas_node(id)?;
            let (w, h, pixels) = match s
                .dom
                .tree
                .canvas_get_image_data(node, *sx as i32, *sy as i32, *sw as i32, *sh as i32)
            {
                Ok(res) => res,
                Err((name, msg)) => return Some(Return::Exception(name, msg)),
            };
            let handle = s.insert(image_data_object(w, h, "srgb"));
            return Some(Return::ObjectView(handle, Some(pixels)));
        }
        (
            "putImageData",
            Method,
            [
                Enum(0),
                Handle(img_id),
                Bytes(bytes),
                Number(dx),
                Number(dy),
            ],
        ) => {
            let meta = *s.objects.get(img_id)?.downcast_ref::<ImageDataMeta>()?;
            let node = s.canvas_node(id)?;
            s.dom.tree.canvas_put_image_data(
                node,
                (meta.width, meta.height),
                bytes,
                [*dx as i32, *dy as i32],
                None,
            );
        }
        (
            "putImageData",
            Method,
            [
                Enum(1),
                Handle(img_id),
                Bytes(bytes),
                Number(dx),
                Number(dy),
                Number(rx),
                Number(ry),
                Number(rw),
                Number(rh),
            ],
        ) => {
            let meta = *s.objects.get(img_id)?.downcast_ref::<ImageDataMeta>()?;
            let node = s.canvas_node(id)?;
            s.dom.tree.canvas_put_image_data(
                node,
                (meta.width, meta.height),
                bytes,
                [*dx as i32, *dy as i32],
                Some([*rx as i32, *ry as i32, *rw as i32, *rh as i32]),
            );
        }
        ("save", Method, _) => {
            s.canvas_save(id)?;
            retain = Some(id);
        }
        ("restore", Method, _) => {
            s.canvas_surface(id)?.restore();
            retain = Some(id);
        }
        ("reset", Method, _) => {
            s.canvas_reset(id)?;
            retain = Some(id);
        }
        _ => return None,
    }
    Some(finish_bytes(s, previous, retain))
}
