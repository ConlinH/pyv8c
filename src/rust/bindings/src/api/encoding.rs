use crate::bridge::arguments::{Action, Arg, Input, Inputs, Return, Session};
use pyv8c_web::primitives::encoding::TextDecoder;

pub(crate) fn signature(owner: &str, key: &str, action: Action) -> Option<Inputs> {
    use Input::*;
    const FLAG: Input = Optional(&Boolean, Some("false"));
    Some(match (owner, key, action) {
        ("Window" | "WorkerGlobalScope", "atob" | "btoa", Action::Method) => &[Text],
        ("TextDecoder", "constructor", Action::Construct) => &[
            Optional(&Text, Some(r#""utf-8""#)),
            Dictionary(
                "TextDecoderOptions",
                &[("fatal", FLAG), ("ignoreBOM", FLAG)],
            ),
        ],
        ("TextDecoder", "decode", Action::Method) => &[
            Optional(&Span, None),
            Dictionary("TextDecodeOptions", &[("stream", FLAG)]),
        ],
        ("TextEncoder", "encode", Action::Method) => &[Optional(&Text, Some(r#""""#))],
        ("TextEncoder", "encodeInto", Action::Method) => &[
            Text,
            WriteBack("TextEncoderEncodeIntoResult", ["read", "written"]),
        ],
        ("TextEncoder", "constructor", Action::Construct)
        | ("TextEncoder", "encoding", Action::Get)
        | ("TextDecoder", "encoding" | "fatal" | "ignoreBOM", Action::Get) => &[],
        _ => return None,
    })
}

pub(crate) fn execute(
    session: &mut Session,
    owner: &str,
    key: &str,
    _action: Action,
    receiver: u64,
    args: &[Arg<'_>],
) -> Option<Return> {
    Some(match (owner, key, args) {
        ("Window" | "WorkerGlobalScope", "atob", [Arg::Text(text)]) => {
            match pyv8c_web::primitives::encoding::atob(text) {
                Some(s) => Return::Text(s),
                None => Return::Exception(
                    "InvalidCharacterError",
                    "The string is not correctly encoded.",
                ),
            }
        }
        ("Window" | "WorkerGlobalScope", "btoa", [Arg::Text(text)]) => {
            match pyv8c_web::primitives::encoding::btoa(text) {
                Some(s) => Return::Text(s),
                None => Return::Exception(
                    "InvalidCharacterError",
                    "The string contains characters outside of the Latin1 range.",
                ),
            }
        }
        ("TextEncoder", "constructor", []) => {
            Return::Bind(pyv8c_web::primitives::encoding::encoder())
        }
        ("TextEncoder", "encoding", []) => Return::Text("utf-8".encode_utf16().collect()),
        ("TextEncoder", "encode", [Arg::Text(text)]) => {
            Return::Bytes(pyv8c_web::primitives::encoding::encode(text))
        }
        ("TextEncoder", "encodeInto", [Arg::Text(text), Arg::Number(capacity)]) => {
            let (read, bytes) =
                pyv8c_web::primitives::encoding::encode_into(text, *capacity as usize);
            Return::Encoded { read, bytes }
        }
        (
            "TextDecoder",
            "constructor",
            [Arg::Text(label), Arg::Boolean(fatal), Arg::Boolean(ignore)],
        ) => match TextDecoder::create(label, *fatal, *ignore) {
            Some(decoder) => Return::Bind(decoder),
            None => Return::RangeError("The encoding label provided is invalid."),
        },
        ("TextDecoder", _, _) => {
            let decoder = TextDecoder::get(session.objects.get_mut(&receiver)?)?;
            match (key, args) {
                ("encoding", []) => Return::Text(decoder.name().encode_utf16().collect()),
                ("fatal", []) => Return::Boolean(decoder.fatal),
                ("ignoreBOM", []) => Return::Boolean(decoder.ignore_bom),
                ("decode", [input, Arg::Boolean(stream)]) => {
                    let bytes = match input {
                        Arg::Missing => &[][..],
                        Arg::Bytes(bytes) => *bytes,
                        _ => return None,
                    };
                    match decoder.decode(bytes, *stream) {
                        Some(text) => Return::Text(text),
                        None => Return::TypeError("The encoded data was not valid."),
                    }
                }
                _ => return None,
            }
        }
        _ => return None,
    })
}
