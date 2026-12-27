//! Link callback shapes and ordered option fields once per IDL plan. JS
//! references remain with the engine; only the converted values cross back.
use super::{Action, Builder, Result, Slot};
use crate::data::Input::{self, *};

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

impl Builder<'_> {
    pub(super) fn effect_parameters(
        &mut self,
        slot: &mut Slot,
        owner: &str,
        key: &str,
        action: Action,
    ) -> Result<bool> {
        use Action::*;
        use EffectInput::*;
        let mut fields = Vec::new();
        let (input, required) = match (owner, key, action) {
            ("AbortController", "constructor", Construct)
            | ("AbortController" | "Request", "signal", Get)
            | ("AbortSignal", "reason" | "aborted", Get)
            | ("AbortSignal", "throwIfAborted", Method) => (Empty, 0),
            ("AbortController", "abort", Method) | ("AbortSignal", "abort", Static) => (Value, 0),
            ("AbortSignal", "any", Static) => {
                let mut field = super::Parameter::leaf(super::Conversion::Native);
                field.reserved_field = self.offset("AbortSignal")?;
                fields.push(field);
                (NativeSequence, 1)
            }
            ("AbortSignal", "timeout", Static) => (Scalar, 1),
            (
                "Window" | "HTMLElement" | "Document",
                "onload" | "onerror" | "onreset" | "onclick" | "ondblclick" | "oncontextmenu"
                | "onmousedown" | "onmouseup" | "onmousemove" | "onmouseover" | "onmouseout"
                | "onmouseenter" | "onmouseleave" | "onpointerdown" | "onpointerup"
                | "onpointermove" | "onpointerover" | "onpointerout" | "onpointerenter"
                | "onpointerleave" | "onfocus" | "onblur" | "oninput" | "onchange" | "onsubmit",
                Get | Set,
            )
            | ("ShadowRoot", "onslotchange", Get | Set)
            | ("Performance", "onresourcetimingbufferfull", Get | Set)
            | ("Document", "onreadystatechange", Get | Set)
            | ("AbortSignal", "onabort", Get | Set)
            | ("XMLHttpRequest", "onreadystatechange", Get | Set)
            | (
                "XMLHttpRequestEventTarget",
                "onabort" | "onerror" | "onload" | "onloadend" | "onloadstart" | "onprogress"
                | "ontimeout",
                Get | Set,
            ) => (if action == Set { Handler } else { Empty }, 0),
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
                (TextOptions, 1)
            }
            ("ProgressEvent", "lengthComputable" | "loaded" | "total" | "isTrusted", Get) => {
                (Empty, 0)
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
            | ("Worker" | "WorkerGlobalScope", "onerror", Get | Set) => {
                (if action == Set { Handler } else { Empty }, 0)
            }
            (
                "MessageEvent",
                "data" | "ports" | "source" | "origin" | "lastEventId" | "isTrusted",
                Get,
            ) => (Empty, 0),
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
                (TextOptions, 1)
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
                (Positional, 1)
            }
            ("EventTarget", "constructor", Construct) => (Empty, 0),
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
                (CallbackOptions, 2)
            }
            ("EventTarget", "removeEventListener", Method) => {
                fields = self.fields("EventListenerOptions", &[("capture", FALSE)])?;
                (CallbackOptions, 2)
            }
            ("EventTarget", "dispatchEvent", Method) => (Wrapped, 1),
            ("Event", "constructor", Construct) => {
                fields = self.fields("EventInit", &EVENT)?;
                (TextOptions, 1)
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
                (TextOptions, 1)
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
                (TextOptions, 1)
            }
            ("Event", "initEvent", Method) => {
                fields = vec![
                    super::Parameter::leaf(super::Conversion::Text),
                    super::Parameter::leaf(super::Conversion::Boolean),
                    super::Parameter::leaf(super::Conversion::Boolean),
                ];
                (Positional, 1)
            }
            ("CustomEvent", "initCustomEvent", Method) => {
                fields = vec![
                    super::Parameter::leaf(super::Conversion::Text),
                    super::Parameter::leaf(super::Conversion::Boolean),
                    super::Parameter::leaf(super::Conversion::Boolean),
                    super::Parameter::leaf(super::Conversion::AnyNull),
                ];
                (Positional, 1)
            }
            ("Event", "cancelBubble" | "returnValue", Set) => (Flag, 0),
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
            )
            | ("MutationObserver", "disconnect" | "takeRecords", Method)
            | (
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
            )
            | ("HTMLElement", "click" | "blur", Method) => (Empty, 0),
            ("HTMLElement", "focus", Method) => {
                fields =
                    self.dictionary_fields("FocusOptions", &[("preventScroll", FALSE)], true)?;
                (Empty, 0)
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
                (TextOptions, 1)
            }
            ("UIEvent", "view" | "detail" | "which" | "isTrusted", Get) => (Empty, 0),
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
                (TextOptions, 1)
            }
            ("FocusEvent", "relatedTarget" | "isTrusted", Get) => (Empty, 0),
            ("MouseEvent", "constructor", Construct) => {
                fields = self.dictionary_fields(
                    "MouseEventInit",
                    &[
                        EVENT[0],
                        EVENT[1],
                        EVENT[2],
                        ("detail", Optional(&Double, Some("0"))),
                        ("view", Optional(&Nullable(&Native("Window")), Some("null"))),
                        ("altKey", FALSE),
                        ("ctrlKey", FALSE),
                        ("metaKey", FALSE),
                        ("shiftKey", FALSE),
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
                    ],
                    true,
                )?;
                (TextOptions, 1)
            }
            (
                "MouseEvent",
                "clientX" | "clientY" | "x" | "y" | "pageX" | "pageY" | "screenX" | "screenY"
                | "offsetX" | "offsetY" | "movementX" | "movementY" | "button" | "buttons"
                | "ctrlKey" | "shiftKey" | "altKey" | "metaKey" | "relatedTarget" | "which"
                | "isTrusted",
                Get,
            ) => (Empty, 0),
            ("MouseEvent", "getModifierState", Method) => {
                fields = vec![super::Parameter::leaf(super::Conversion::Text)];
                (Positional, 1)
            }
            ("PointerEvent", "constructor", Construct) => {
                fields = self.dictionary_fields(
                    "PointerEventInit",
                    &[
                        EVENT[0],
                        EVENT[1],
                        EVENT[2],
                        ("detail", Optional(&Double, Some("0"))),
                        ("view", Optional(&Nullable(&Native("Window")), Some("null"))),
                        ("altKey", FALSE),
                        ("ctrlKey", FALSE),
                        ("metaKey", FALSE),
                        ("shiftKey", FALSE),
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
                    ],
                    true,
                )?;
                (TextOptions, 1)
            }
            (
                "PointerEvent",
                "pointerId" | "width" | "height" | "pressure" | "tangentialPressure" | "tiltX"
                | "tiltY" | "twist" | "pointerType" | "isPrimary" | "isTrusted",
                Get,
            ) => (Empty, 0),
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
                (TextOptions, 2)
            }
            ("FormDataEvent", "formData" | "isTrusted", Get) => (Empty, 0),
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
                (TextOptions, 1)
            }
            ("SubmitEvent", "submitter" | "isTrusted", Get) => (Empty, 0),
            ("HTMLFormElement", "requestSubmit", Method) => {
                let mut sub = super::Parameter::leaf(super::Conversion::Native);
                sub.flags |= super::parameters::OPTIONAL | super::parameters::NULLABLE;
                sub.reserved_field = self.offset("HTMLElement")?;
                fields = vec![sub];
                (Positional, 0)
            }
            ("HTMLElement", "constructor", Construct) => (SuperConstruct, 0),
            ("CustomElementRegistry", "constructor", Construct) => (RegisterClass, 0),
            ("CustomElementRegistry", "define", Method) => {
                fields = self.fields(
                    "ElementDefinitionOptions",
                    &[("extends", Optional(&Nullable(&Text), Some("null")))],
                )?;
                (RegisterClass, 2)
            }
            ("CustomElementRegistry", "get" | "whenDefined", Method) => (RegistryText, 1),
            ("CustomElementRegistry", "getName", Method) => (RegistryLookup, 1),
            ("CustomElementRegistry", "upgrade", Method) => (RegistryNode, 1),
            ("MutationObserver", "constructor", Construct) => (RealmFunction, 1),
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
                (NodeOptions, 1)
            }
            ("Window" | "WorkerGlobalScope", "setTimeout" | "setInterval", Method) => (Timer, 1),
            ("Window" | "WorkerGlobalScope", "clearTimeout" | "clearInterval", Method) => {
                (TimerId, 0)
            }
            ("Window" | "WorkerGlobalScope", "queueMicrotask", Method) => (Function, 1),
            _ => return Ok(false),
        };
        slot.input = input;
        slot.required = required;
        slot.first = self.plan.parameters.len().try_into()?;
        slot.count = fields.len().try_into()?;
        self.plan.parameters.extend(fields);
        Ok(true)
    }
}
