//! Link callback shapes and ordered option fields once per IDL plan. JS
//! references remain with the engine; only the converted values cross back.
use super::{Action, Builder, Result, Slot};
use crate::api::events::Effect;
use crate::bridge::arguments::Input::{self, *};

#[derive(Default, Clone, Copy)]
#[repr(u16)]
pub(crate) enum EffectInput {
    #[default]
    Empty,
    TextOptions,
    CallbackOptions,
    Wrapped,
    Function,
    Timer,
    TimerId,
    RealmFunction,
    NodeOptions,
    Flag,
    Handler,
    Value,
    NativeSequence,
    Scalar,
    Positional,
    RegisterClass,
    SuperConstruct,
    RegistryText,
    RegistryLookup,
    RegistryNode,
}

const FALSE: Input = Optional(&Boolean, Some("false"));
const OPTIONAL_FLAG: Input = Optional(&Boolean, None);
const EVENT: [(&str, Input); 3] = [
    ("bubbles", FALSE),
    ("cancelable", FALSE),
    ("composed", FALSE),
];
const MODIFIERS: [(&str, Input); 10] = [
    ("altKey", FALSE),
    ("ctrlKey", FALSE),
    ("metaKey", FALSE),
    ("modifierAltGraph", FALSE),
    ("modifierCapsLock", FALSE),
    ("modifierFn", FALSE),
    ("modifierNumLock", FALSE),
    ("modifierScrollLock", FALSE),
    ("modifierSymbol", FALSE),
    ("shiftKey", FALSE),
];

impl Builder<'_> {
    pub(super) fn effect_parameters(
        &mut self,
        slot: &mut Slot,
        owner: &str,
        key: &str,
        action: Action,
    ) -> Result<Option<Effect>> {
        use Action::*;
        use EffectInput::*;
        let mut fields = Vec::new();
        let (effect, input, required) = match (owner, key, action) {
            ("AbortController", "constructor", Construct)
            | ("AbortController" | "Request", "signal", Get)
            | ("AbortSignal", "reason" | "aborted", Get)
            | ("AbortSignal", "throwIfAborted", Method) => (Effect::Abort, Empty, 0),
            ("AbortController", "abort", Method) | ("AbortSignal", "abort", Static) => {
                (Effect::Abort, Value, 0)
            }
            ("AbortSignal", "any", Static) => {
                let mut field = super::Parameter::leaf(super::Conversion::Native);
                field.reserved_field = self.offset("AbortSignal")?;
                fields.push(field);
                (Effect::Abort, NativeSequence, 1)
            }
            ("AbortSignal", "timeout", Static) => (Effect::Abort, Scalar, 1),
            (
                "Window" | "HTMLElement" | "Document",
                "onload" | "onerror" | "onreset" | "onclick" | "ondblclick" | "oncontextmenu"
                | "onmousedown" | "onmouseup" | "onmousemove" | "onmouseover" | "onmouseout"
                | "onmouseenter" | "onmouseleave" | "onpointerdown" | "onpointerup"
                | "onpointermove" | "onpointerover" | "onpointerout" | "onpointerenter"
                | "onpointerleave" | "onfocus" | "onblur" | "oninput" | "onchange" | "onsubmit"
                | "onkeydown" | "onkeyup" | "onkeypress" | "onwheel" | "onbeforeinput",
                Get | Set,
            )
            | ("ShadowRoot", "onslotchange", Get | Set)
            | (
                "Window" | "HTMLBodyElement" | "HTMLFrameSetElement",
                "onpopstate" | "onhashchange" | "onunhandledrejection" | "onrejectionhandled",
                Get | Set,
            )
            | ("WorkerGlobalScope", "onunhandledrejection" | "onrejectionhandled", Get | Set)
            | ("Performance", "onresourcetimingbufferfull", Get | Set)
            | ("Document", "onreadystatechange", Get | Set)
            | ("MediaQueryList", "onchange", Get | Set)
            | ("AbortSignal", "onabort", Get | Set)
            | ("WebSocket", "onopen" | "onmessage" | "onerror" | "onclose", Get | Set)
            | ("EventSource", "onopen" | "onmessage" | "onerror", Get | Set)
            | ("XMLHttpRequest", "onreadystatechange", Get | Set)
            | (
                "XMLHttpRequestEventTarget",
                "onabort" | "onerror" | "onload" | "onloadend" | "onloadstart" | "onprogress"
                | "ontimeout",
                Get | Set,
            ) => (
                Effect::Handler,
                if action == Set { Handler } else { Empty },
                0,
            ),
            ("ProgressEvent", "constructor", Construct) => {
                fields = self.fields(
                    "ProgressEventInit",
                    &[
                        EVENT[0],
                        EVENT[1],
                        EVENT[2],
                        ("lengthComputable", FALSE),
                        ("loaded", Optional(&Double, Some("0"))),
                        ("total", Optional(&Double, Some("0"))),
                    ],
                )?;
                (Effect::Event, TextOptions, 1)
            }
            ("ProgressEvent", "lengthComputable" | "loaded" | "total" | "isTrusted", Get) => {
                (Effect::Event, Empty, 0)
            }
            (
                "Worker"
                | "MessagePort"
                | "BroadcastChannel"
                | "DedicatedWorkerGlobalScope"
                | "WorkerGlobalScope"
                | "Window",
                "onmessage" | "onmessageerror",
                Get | Set,
            )
            | ("Worker" | "WorkerGlobalScope", "onerror", Get | Set) => (
                Effect::Handler,
                if action == Set { Handler } else { Empty },
                0,
            ),
            (
                "MessageEvent",
                "data" | "ports" | "source" | "origin" | "lastEventId" | "isTrusted",
                Get,
            ) => (Effect::Event, Empty, 0),
            ("MessageEvent", "constructor", Construct) => {
                fields = self.fields(
                    "MessageEventInit",
                    &[
                        EVENT[0],
                        EVENT[1],
                        EVENT[2],
                        ("data", Optional(&AnyNull, Some("null"))),
                        ("lastEventId", Optional(&Text, Some(r#""""#))),
                        ("origin", Optional(&Text, Some(r#""""#))),
                        (
                            "ports",
                            Optional(&Sequence(&Native("MessagePort")), Some("[]")),
                        ),
                        (
                            "source",
                            Optional(&Nullable(&Native("EventTarget")), Some("null")),
                        ),
                        (
                            "userActivation",
                            Optional(&Nullable(&Native("UserActivation")), Some("null")),
                        ),
                    ],
                )?;
                (Effect::Event, TextOptions, 1)
            }
            ("MessageEvent", "initMessageEvent", Method) => {
                let mut src = super::Parameter::leaf(super::Conversion::Native);
                src.flags |= super::parameters::OPTIONAL | super::parameters::NULLABLE;
                src.reserved_field = self.offset("EventTarget")?;
                let mut port = super::Parameter::leaf(super::Conversion::Native);
                port.reserved_field = self.offset("MessagePort")?;
                let mut ports = self.composite(super::Conversion::Sequence, vec![port])?;
                ports.flags |= super::parameters::OPTIONAL;
                let mut origin = super::Parameter::leaf(super::Conversion::Text);
                origin.flags |= super::parameters::OPTIONAL;
                let mut last_id = super::Parameter::leaf(super::Conversion::Text);
                last_id.flags |= super::parameters::OPTIONAL;
                fields = vec![
                    super::Parameter::leaf(super::Conversion::Text),
                    super::Parameter::leaf(super::Conversion::Boolean),
                    super::Parameter::leaf(super::Conversion::Boolean),
                    super::Parameter::leaf(super::Conversion::AnyNull),
                    origin,
                    last_id,
                    src,
                    ports,
                ];
                (Effect::Event, Positional, 1)
            }
            ("EventTarget", "constructor", Construct) => (Effect::Event, Empty, 0),
            ("EventTarget", "addEventListener", Method) => {
                fields = self.fields(
                    "AddEventListenerOptions",
                    &[
                        ("capture", FALSE),
                        ("once", FALSE),
                        ("passive", OPTIONAL_FLAG),
                        ("signal", Optional(&Native("AbortSignal"), None)),
                    ],
                )?;
                (Effect::Listener, CallbackOptions, 2)
            }
            ("EventTarget", "removeEventListener", Method) => {
                fields = self.fields("EventListenerOptions", &[("capture", FALSE)])?;
                (Effect::Listener, CallbackOptions, 2)
            }
            ("EventTarget", "dispatchEvent", Method) => (Effect::Listener, Wrapped, 1),
            ("Event", "constructor", Construct) => {
                fields = self.fields("EventInit", &EVENT)?;
                (Effect::Event, TextOptions, 1)
            }
            ("CustomEvent", "constructor", Construct) => {
                fields = self.fields(
                    "CustomEventInit",
                    &[
                        EVENT[0],
                        EVENT[1],
                        EVENT[2],
                        ("detail", Optional(&AnyNull, Some("null"))),
                    ],
                )?;
                (Effect::Event, TextOptions, 1)
            }
            ("ErrorEvent", "constructor", Construct) => {
                fields = self.fields(
                    "ErrorEventInit",
                    &[
                        EVENT[0],
                        EVENT[1],
                        EVENT[2],
                        ("colno", Optional(&Unsigned, Some("0"))),
                        ("error", Optional(&AnyNull, None)),
                        ("filename", Optional(&Text, Some(r#""""#))),
                        ("lineno", Optional(&Unsigned, Some("0"))),
                        ("message", Optional(&Text, Some(r#""""#))),
                    ],
                )?;
                (Effect::Event, TextOptions, 1)
            }
            ("Event", "initEvent", Method) => {
                fields = vec![
                    super::Parameter::leaf(super::Conversion::Text),
                    super::Parameter::leaf(super::Conversion::Boolean),
                    super::Parameter::leaf(super::Conversion::Boolean),
                ];
                (Effect::Event, Positional, 1)
            }
            ("CustomEvent", "initCustomEvent", Method) => {
                fields = vec![
                    super::Parameter::leaf(super::Conversion::Text),
                    super::Parameter::leaf(super::Conversion::Boolean),
                    super::Parameter::leaf(super::Conversion::Boolean),
                    super::Parameter::leaf(super::Conversion::AnyNull),
                ];
                (Effect::Event, Positional, 1)
            }
            ("Event", "cancelBubble" | "returnValue", Set) => (Effect::Event, Flag, 0),
            (
                "Event",
                "type" | "bubbles" | "cancelable" | "composed" | "target" | "currentTarget"
                | "eventPhase" | "isTrusted" | "defaultPrevented" | "cancelBubble" | "returnValue"
                | "srcElement" | "timeStamp",
                Get,
            )
            | ("CustomEvent", "detail", Get)
            | (
                "ErrorEvent",
                "message" | "filename" | "lineno" | "colno" | "error" | "isTrusted",
                Get,
            )
            | (
                "Event",
                "preventDefault" | "stopPropagation" | "stopImmediatePropagation" | "composedPath",
                Method,
            ) => (Effect::Event, Empty, 0),
            ("MutationObserver", "disconnect" | "takeRecords", Method) => {
                (Effect::Observer, Empty, 0)
            }
            (
                "HTMLFormElement",
                "reset" | "submit" | "checkValidity" | "reportValidity",
                Method,
            )
            | (
                "HTMLInputElement"
                | "HTMLTextAreaElement"
                | "HTMLSelectElement"
                | "HTMLButtonElement"
                | "HTMLFieldSetElement",
                "checkValidity" | "reportValidity",
                Method,
            ) => (Effect::Forms, Empty, 0),
            ("HTMLElement", "click", Method) => (Effect::Click, Empty, 0),
            ("HTMLElement", "blur", Method) => (Effect::Focus, Empty, 0),
            ("HTMLElement", "focus", Method) => {
                fields =
                    self.dictionary_fields("FocusOptions", &[("preventScroll", FALSE)], true)?;
                (Effect::Focus, Empty, 0)
            }
            ("UIEvent", "constructor", Construct) => {
                fields = self.dictionary_fields(
                    "UIEventInit",
                    &[
                        EVENT[0],
                        EVENT[1],
                        EVENT[2],
                        ("detail", Optional(&Double, Some("0"))),
                        ("view", Optional(&Nullable(&Native("Window")), Some("null"))),
                    ],
                    true,
                )?;
                (Effect::Event, TextOptions, 1)
            }
            ("UIEvent", "view" | "detail" | "which" | "isTrusted", Get) => {
                (Effect::Event, Empty, 0)
            }
            ("FocusEvent", "constructor", Construct) => {
                fields = self.dictionary_fields(
                    "FocusEventInit",
                    &[
                        EVENT[0],
                        EVENT[1],
                        EVENT[2],
                        ("detail", Optional(&Double, Some("0"))),
                        ("view", Optional(&Nullable(&Native("Window")), Some("null"))),
                        (
                            "relatedTarget",
                            Optional(&Nullable(&Native("EventTarget")), Some("null")),
                        ),
                    ],
                    true,
                )?;
                (Effect::Event, TextOptions, 1)
            }
            ("FocusEvent", "relatedTarget" | "isTrusted", Get) => (Effect::Event, Empty, 0),
            ("MouseEvent", "constructor", Construct) => {
                let mut spec = vec![
                    EVENT[0],
                    EVENT[1],
                    EVENT[2],
                    ("detail", Optional(&Double, Some("0"))),
                    ("view", Optional(&Nullable(&Native("Window")), Some("null"))),
                ];
                spec.extend_from_slice(&MODIFIERS);
                spec.extend_from_slice(&[
                    ("button", Optional(&Double, Some("0"))),
                    ("buttons", Optional(&Double, Some("0"))),
                    ("clientX", Optional(&Double, Some("0"))),
                    ("clientY", Optional(&Double, Some("0"))),
                    ("movementX", Optional(&Double, Some("0"))),
                    ("movementY", Optional(&Double, Some("0"))),
                    (
                        "relatedTarget",
                        Optional(&Nullable(&Native("EventTarget")), Some("null")),
                    ),
                    ("screenX", Optional(&Double, Some("0"))),
                    ("screenY", Optional(&Double, Some("0"))),
                ]);
                fields = self.dictionary_fields("MouseEventInit", &spec, true)?;
                (Effect::Event, TextOptions, 1)
            }
            (
                "MouseEvent",
                "clientX" | "clientY" | "x" | "y" | "pageX" | "pageY" | "screenX" | "screenY"
                | "offsetX" | "offsetY" | "movementX" | "movementY" | "button" | "buttons"
                | "ctrlKey" | "shiftKey" | "altKey" | "metaKey" | "relatedTarget" | "which"
                | "isTrusted",
                Get,
            ) => (Effect::Event, Empty, 0),
            ("MouseEvent", "getModifierState", Method) => {
                fields = vec![super::Parameter::leaf(super::Conversion::Text)];
                (Effect::Event, Positional, 1)
            }
            ("PointerEvent", "constructor", Construct) => {
                let mut spec = vec![
                    EVENT[0],
                    EVENT[1],
                    EVENT[2],
                    ("detail", Optional(&Double, Some("0"))),
                    ("view", Optional(&Nullable(&Native("Window")), Some("null"))),
                ];
                spec.extend_from_slice(&MODIFIERS);
                spec.extend_from_slice(&[
                    ("button", Optional(&Double, Some("0"))),
                    ("buttons", Optional(&Double, Some("0"))),
                    ("clientX", Optional(&Double, Some("0"))),
                    ("clientY", Optional(&Double, Some("0"))),
                    ("movementX", Optional(&Double, Some("0"))),
                    ("movementY", Optional(&Double, Some("0"))),
                    (
                        "relatedTarget",
                        Optional(&Nullable(&Native("EventTarget")), Some("null")),
                    ),
                    ("screenX", Optional(&Double, Some("0"))),
                    ("screenY", Optional(&Double, Some("0"))),
                    ("height", Optional(&Double, Some("1"))),
                    ("isPrimary", FALSE),
                    ("pointerId", Optional(&Double, Some("0"))),
                    ("pointerType", Optional(&Text, Some(r#""""#))),
                    ("pressure", Optional(&Float, Some("0"))),
                    ("tangentialPressure", Optional(&Float, Some("0"))),
                    ("tiltX", Optional(&Double, None)),
                    ("tiltY", Optional(&Double, None)),
                    ("twist", Optional(&Double, Some("0"))),
                    ("width", Optional(&Double, Some("1"))),
                ]);
                fields = self.dictionary_fields("PointerEventInit", &spec, true)?;
                (Effect::Event, TextOptions, 1)
            }
            ("KeyboardEvent", "constructor", Construct) => {
                let mut spec = vec![
                    EVENT[0],
                    EVENT[1],
                    EVENT[2],
                    ("detail", Optional(&Double, Some("0"))),
                    ("view", Optional(&Nullable(&Native("Window")), Some("null"))),
                ];
                spec.extend_from_slice(&MODIFIERS);
                spec.extend_from_slice(&[
                    ("charCode", Optional(&Unsigned, Some("0"))),
                    ("code", Optional(&Text, Some(r#""""#))),
                    ("isComposing", FALSE),
                    ("key", Optional(&Text, Some(r#""""#))),
                    ("keyCode", Optional(&Unsigned, Some("0"))),
                    ("location", Optional(&Unsigned, Some("0"))),
                    ("repeat", FALSE),
                ]);
                fields = self.dictionary_fields("KeyboardEventInit", &spec, true)?;
                (Effect::Event, TextOptions, 1)
            }
            (
                "KeyboardEvent",
                "key" | "code" | "location" | "ctrlKey" | "shiftKey" | "altKey" | "metaKey"
                | "repeat" | "isComposing" | "charCode" | "keyCode" | "isTrusted",
                Get,
            ) => (Effect::Event, Empty, 0),
            ("KeyboardEvent", "getModifierState", Method) => {
                fields = vec![super::Parameter::leaf(super::Conversion::Text)];
                (Effect::Event, Positional, 1)
            }
            ("KeyboardEvent", "initKeyboardEvent", Method) => {
                let mut opt_bool = super::Parameter::leaf(super::Conversion::Boolean);
                opt_bool.flags |= super::parameters::OPTIONAL;
                let mut opt_view = super::Parameter::leaf(super::Conversion::Native);
                opt_view.flags |= super::parameters::OPTIONAL | super::parameters::NULLABLE;
                opt_view.reserved_field = self.offset("Window")?;
                let mut opt_key_id = super::Parameter::leaf(super::Conversion::Text);
                opt_key_id.flags |= super::parameters::OPTIONAL;
                opt_key_id.reserved_field = self.offset("")?;
                let mut opt_loc = super::Parameter::leaf(super::Conversion::Number);
                opt_loc.flags |= super::parameters::OPTIONAL;
                opt_loc.reserved_field = self.offset("0")?;
                fields = vec![
                    super::Parameter::leaf(super::Conversion::Text),
                    opt_bool,
                    super::Parameter {
                        kind: super::Conversion::Boolean,
                        flags: super::parameters::OPTIONAL,
                        name: super::ABSENT,
                        reserved_field: super::ABSENT,
                    },
                    opt_view,
                    opt_key_id,
                    opt_loc,
                    super::Parameter {
                        kind: super::Conversion::Boolean,
                        flags: super::parameters::OPTIONAL,
                        name: super::ABSENT,
                        reserved_field: super::ABSENT,
                    },
                    super::Parameter {
                        kind: super::Conversion::Boolean,
                        flags: super::parameters::OPTIONAL,
                        name: super::ABSENT,
                        reserved_field: super::ABSENT,
                    },
                    super::Parameter {
                        kind: super::Conversion::Boolean,
                        flags: super::parameters::OPTIONAL,
                        name: super::ABSENT,
                        reserved_field: super::ABSENT,
                    },
                    super::Parameter {
                        kind: super::Conversion::Boolean,
                        flags: super::parameters::OPTIONAL,
                        name: super::ABSENT,
                        reserved_field: super::ABSENT,
                    },
                ];
                (Effect::Event, Positional, 1)
            }
            ("WheelEvent", "constructor", Construct) => {
                let has_momentum = self
                    .package
                    .dictionary("WheelEventInit")
                    .is_some_and(|d| d.members.iter().any(|m| m.name == "momentum"));
                let mut spec = vec![
                    EVENT[0],
                    EVENT[1],
                    EVENT[2],
                    ("detail", Optional(&Double, Some("0"))),
                    ("view", Optional(&Nullable(&Native("Window")), Some("null"))),
                ];
                spec.extend_from_slice(&MODIFIERS);
                spec.extend_from_slice(&[
                    ("button", Optional(&Double, Some("0"))),
                    ("buttons", Optional(&Double, Some("0"))),
                    ("clientX", Optional(&Double, Some("0"))),
                    ("clientY", Optional(&Double, Some("0"))),
                    ("movementX", Optional(&Double, Some("0"))),
                    ("movementY", Optional(&Double, Some("0"))),
                    (
                        "relatedTarget",
                        Optional(&Nullable(&Native("EventTarget")), Some("null")),
                    ),
                    ("screenX", Optional(&Double, Some("0"))),
                    ("screenY", Optional(&Double, Some("0"))),
                    ("deltaMode", Optional(&Unsigned, Some("0"))),
                    ("deltaX", Optional(&Double, Some("0.0"))),
                    ("deltaY", Optional(&Double, Some("0.0"))),
                    ("deltaZ", Optional(&Double, Some("0.0"))),
                ]);
                if has_momentum {
                    spec.push(("momentum", FALSE));
                }
                spec.push(("wheelDeltaX", Optional(&Long, Some("0"))));
                spec.push(("wheelDeltaY", Optional(&Long, Some("0"))));
                fields = self.dictionary_fields("WheelEventInit", &spec, true)?;
                (Effect::Event, TextOptions, 1)
            }
            (
                "WheelEvent",
                "deltaX" | "deltaY" | "deltaZ" | "deltaMode" | "wheelDelta" | "wheelDeltaX"
                | "wheelDeltaY" | "momentum" | "isTrusted",
                Get,
            ) => (Effect::Event, Empty, 0),
            ("InputEvent", "constructor", Construct) => {
                fields = self.dictionary_fields(
                    "InputEventInit",
                    &[
                        EVENT[0],
                        EVENT[1],
                        EVENT[2],
                        ("detail", Optional(&Double, Some("0"))),
                        ("view", Optional(&Nullable(&Native("Window")), Some("null"))),
                        ("data", Optional(&Nullable(&Text), None)),
                        (
                            "dataTransfer",
                            Optional(&Nullable(&Native("DataTransfer")), None),
                        ),
                        ("inputType", Optional(&Text, Some(r#""""#))),
                        ("isComposing", FALSE),
                        (
                            "targetRanges",
                            Optional(&Sequence(&Native("StaticRange")), Some("[]")),
                        ),
                    ],
                    true,
                )?;
                (Effect::Event, TextOptions, 1)
            }
            (
                "InputEvent",
                "data" | "inputType" | "isComposing" | "dataTransfer" | "isTrusted",
                Get,
            ) => (Effect::Event, Empty, 0),
            ("PromiseRejectionEvent", "constructor", Construct) => {
                fields = self.fields(
                    "PromiseRejectionEventInit",
                    &[
                        EVENT[0],
                        EVENT[1],
                        EVENT[2],
                        ("promise", Promise),
                        ("reason", Optional(&AnyNull, None)),
                    ],
                )?;
                (Effect::Event, TextOptions, 2)
            }
            ("PromiseRejectionEvent", "promise" | "reason" | "isTrusted", Get) => {
                (Effect::Event, Empty, 0)
            }
            (
                "PointerEvent",
                "pointerId" | "width" | "height" | "pressure" | "tangentialPressure" | "tiltX"
                | "tiltY" | "twist" | "pointerType" | "isPrimary" | "isTrusted",
                Get,
            ) => (Effect::Event, Empty, 0),
            ("FormDataEvent", "constructor", Construct) => {
                fields = self.fields(
                    "FormDataEventInit",
                    &[
                        EVENT[0],
                        EVENT[1],
                        EVENT[2],
                        ("formData", Native("FormData")),
                    ],
                )?;
                (Effect::Event, TextOptions, 2)
            }
            ("FormDataEvent", "formData" | "isTrusted", Get) => (Effect::Event, Empty, 0),
            ("SubmitEvent", "constructor", Construct) => {
                fields = self.dictionary_fields(
                    "SubmitEventInit",
                    &[
                        EVENT[0],
                        EVENT[1],
                        EVENT[2],
                        (
                            "submitter",
                            Optional(&Nullable(&Native("HTMLElement")), Some("null")),
                        ),
                    ],
                    true,
                )?;
                (Effect::Event, TextOptions, 1)
            }
            ("SubmitEvent", "submitter" | "isTrusted", Get) => (Effect::Event, Empty, 0),
            ("PopStateEvent", "constructor", Construct) => {
                fields = self.fields(
                    "PopStateEventInit",
                    &[
                        EVENT[0],
                        EVENT[1],
                        EVENT[2],
                        ("hasUAVisualTransition", FALSE),
                        ("state", Optional(&AnyNull, Some("null"))),
                    ],
                )?;
                (Effect::Event, TextOptions, 1)
            }
            ("PopStateEvent", "state" | "hasUAVisualTransition" | "isTrusted", Get) => {
                (Effect::Event, Empty, 0)
            }
            ("HashChangeEvent", "constructor", Construct) => {
                fields = self.fields(
                    "HashChangeEventInit",
                    &[
                        EVENT[0],
                        EVENT[1],
                        EVENT[2],
                        ("newURL", Optional(&Text, None)),
                        ("oldURL", Optional(&Text, None)),
                    ],
                )?;
                (Effect::Event, TextOptions, 1)
            }
            ("HashChangeEvent", "oldURL" | "newURL" | "isTrusted", Get) => {
                (Effect::Event, Empty, 0)
            }
            ("CloseEvent", "constructor", Construct) => {
                fields = self.fields(
                    "CloseEventInit",
                    &[
                        EVENT[0],
                        EVENT[1],
                        EVENT[2],
                        ("code", Optional(&Double, None)),
                        ("reason", Optional(&Text, None)),
                        ("wasClean", OPTIONAL_FLAG),
                    ],
                )?;
                (Effect::Event, TextOptions, 1)
            }
            ("CloseEvent", "wasClean" | "code" | "reason" | "isTrusted", Get) => {
                (Effect::Event, Empty, 0)
            }
            ("MediaQueryListEvent", "constructor", Construct) => {
                fields = self.fields(
                    "MediaQueryListEventInit",
                    &[
                        EVENT[0],
                        EVENT[1],
                        EVENT[2],
                        ("matches", FALSE),
                        ("media", Optional(&Text, Some(r#""""#))),
                    ],
                )?;
                (Effect::Event, TextOptions, 1)
            }
            ("MediaQueryListEvent", "media" | "matches" | "isTrusted", Get) => {
                (Effect::Event, Empty, 0)
            }
            ("HTMLFormElement", "requestSubmit", Method) => {
                let mut sub = super::Parameter::leaf(super::Conversion::Native);
                sub.flags |= super::parameters::OPTIONAL | super::parameters::NULLABLE;
                sub.reserved_field = self.offset("HTMLElement")?;
                fields = vec![sub];
                (Effect::Forms, Positional, 0)
            }
            ("HTMLElement", "constructor", Construct) => (Effect::Super, SuperConstruct, 0),
            ("CustomElementRegistry", "constructor", Construct) => {
                (Effect::Registry, RegisterClass, 0)
            }
            ("CustomElementRegistry", "define", Method) => {
                fields = self.fields(
                    "ElementDefinitionOptions",
                    &[("extends", Optional(&Nullable(&Text), Some("null")))],
                )?;
                (Effect::Registry, RegisterClass, 2)
            }
            ("CustomElementRegistry", "get" | "whenDefined", Method) => {
                (Effect::Registry, RegistryText, 1)
            }
            ("CustomElementRegistry", "getName", Method) => (Effect::Registry, RegistryLookup, 1),
            ("CustomElementRegistry", "upgrade", Method) => (Effect::Registry, RegistryNode, 1),
            ("MutationObserver", "constructor", Construct) => (Effect::Observer, RealmFunction, 1),
            ("MutationObserver", "observe", Method) => {
                fields = self.fields(
                    "MutationObserverInit",
                    &[
                        ("attributeFilter", Optional(&Sequence(&Text), None)),
                        ("attributeOldValue", OPTIONAL_FLAG),
                        ("attributes", OPTIONAL_FLAG),
                        ("characterData", OPTIONAL_FLAG),
                        ("characterDataOldValue", OPTIONAL_FLAG),
                        ("childList", FALSE),
                        ("subtree", FALSE),
                    ],
                )?;
                (Effect::Observer, NodeOptions, 1)
            }
            ("Window" | "WorkerGlobalScope", "setTimeout" | "setInterval", Method) => {
                (Effect::Timer, Timer, 1)
            }
            ("Window" | "WorkerGlobalScope", "clearTimeout" | "clearInterval", Method) => {
                (Effect::Timer, TimerId, 0)
            }
            ("Window" | "WorkerGlobalScope", "queueMicrotask", Method) => {
                (Effect::Timer, Function, 1)
            }
            _ => return Ok(None),
        };
        slot.input = input;
        slot.required = required;
        slot.first = self.plan.parameters.len().try_into()?;
        slot.count = fields.len().try_into()?;
        self.plan.parameters.extend(fields);
        Ok(Some(effect))
    }
}
