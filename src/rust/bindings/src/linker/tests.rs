use super::*;
use std::{ffi::CStr, path::Path};

#[test]
fn realm_plans_link_native_slots_without_owning_the_archive() -> Result<()> {
    for (version, count, workers) in [("145.0.7632.162", 896, 256), ("154.0.8030.0", 917, 271)] {
        let archive =
            Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../../idls/{version}.zip"));
        let package = IdlPackage::load(archive)?;
        parameters::check_dom_signatures(&package)?;
        // The Window coverage audit also verifies that inherited instance
        // rows reuse ancestor-owned slots without duplicating actions.
        let coverage = coverage::coverage(&package)?;
        assert_eq!(
            coverage["actions"].as_object().unwrap().len(),
            coverage["counts"]
                .as_object()
                .unwrap()
                .values()
                .map(|count| count.as_u64().unwrap() as usize)
                .sum::<usize>()
        );
        let status = coverage::find(&package, "Response.status")?;
        assert_eq!(
            status["actions"]["Window:Response:prototype:status:get"]["implementation"]["bindings"],
            "src/rust/bindings/src/api/fetch/response.rs"
        );
        let doc_all = coverage::find(&package, "Document.all")?;
        assert_eq!(
            doc_all["actions"]["Window:Document:prototype:all:get"]["implementation"]["web"],
            "src/rust/web/src/dom/tree/mod.rs"
        );
        let add_listener = coverage::find(&package, "EventTarget.addEventListener")?;
        assert_eq!(
            add_listener["actions"]["Window:EventTarget:prototype:addEventListener:call"]["implementation"]
                ["bindings"],
            "src/rust/bindings/src/api/events/target.rs"
        );
        let worker = link(&package, Realm::DedicatedWorker)?;
        assert_eq!(worker.interfaces.len(), workers);
        assert!(worker.inherits(worker.global, worker.classes["WorkerGlobalScope"]));
        assert!(!worker.classes.contains_key("Window"));
        assert!(!worker.classes.contains_key("Document"));
        let worker_name = |offset: u32| {
            CStr::from_bytes_until_nul(&worker.strings[offset as usize..])
                .unwrap()
                .to_str()
                .unwrap()
        };
        let worker_member = |owner: &str, key: &str| {
            let id = worker.classes[owner];
            let item = &worker.interfaces[id as usize];
            worker.members[item.first as usize..(item.first + item.count) as usize]
                .iter()
                .find(|m| worker_name(m.name) == key)
                .unwrap()
        };
        assert_eq!(
            worker.slots[worker_member("WorkerGlobalScope", "self").slot as usize].kind,
            GLOBAL_THIS
        );
        assert_eq!(
            worker.slots[worker_member("WorkerGlobalScope", "fetch").slot as usize].kind,
            DATA
        );
        assert_eq!(
            worker.slots[worker_member("WorkerGlobalScope", "atob").slot as usize].kind,
            DATA
        );
        assert_eq!(
            worker.slots[worker_member("WorkerGlobalScope", "location").slot as usize].kind,
            SERVICE
        );
        assert_eq!(
            worker.slots[worker_member("DedicatedWorkerGlobalScope", "name").slot as usize].kind,
            SERVICE
        );
        assert_eq!(
            worker.slots[worker_member("WorkerGlobalScope", "importScripts").slot as usize].kind,
            DATA
        );
        assert_eq!(
            worker.slots[worker_member("DedicatedWorkerGlobalScope", "requestAnimationFrame").slot
                as usize]
                .kind,
            DATA
        );
        assert_eq!(
            worker.slots
                [worker_member("DedicatedWorkerGlobalScope", "cancelAnimationFrame").slot as usize]
                .kind,
            DATA
        );
        assert_eq!(
            worker.slots
                [worker.interfaces[worker.classes["PromiseRejectionEvent"] as usize].slot as usize]
                .kind,
            CALLBACK
        );
        for key in ["onunhandledrejection", "onrejectionhandled"] {
            assert_eq!(
                worker.slots[worker_member("WorkerGlobalScope", key).slot as usize].kind,
                CALLBACK
            );
        }
        assert_eq!(
            worker.slots[worker.interfaces[worker.classes["EventSource"] as usize].slot as usize]
                .kind,
            DATA
        );
        for (key, expected) in [
            ("url", DATA),
            ("withCredentials", DATA),
            ("readyState", DATA),
            ("close", DATA),
            ("onopen", CALLBACK),
            ("onmessage", CALLBACK),
            ("onerror", CALLBACK),
        ] {
            assert_eq!(
                worker.slots[worker_member("EventSource", key).slot as usize].kind,
                expected,
                "worker EventSource.{key}"
            );
        }
        for key in ["CONNECTING", "OPEN", "CLOSED"] {
            let _ = worker_member("EventSource", key);
        }
        for key in [
            "digest",
            "generateKey",
            "importKey",
            "exportKey",
            "sign",
            "verify",
            "encrypt",
            "decrypt",
            "deriveBits",
            "deriveKey",
            "wrapKey",
            "unwrapKey",
        ] {
            assert_eq!(
                worker.slots[worker_member("SubtleCrypto", key).slot as usize].kind,
                DATA,
                "worker SubtleCrypto.{key}"
            );
        }
        for key in ["type", "extractable", "algorithm", "usages"] {
            assert_eq!(
                worker.slots[worker_member("CryptoKey", key).slot as usize].kind,
                DATA,
                "worker CryptoKey.{key}"
            );
        }
        for (iface, key) in [
            ("ReadableStream", "locked"),
            ("ReadableStream", "cancel"),
            ("ReadableStream", "getReader"),
            ("ReadableStream", "pipeThrough"),
            ("ReadableStream", "pipeTo"),
            ("ReadableStream", "tee"),
            ("ReadableStream", "values"),
            ("ReadableStreamDefaultReader", "closed"),
            ("ReadableStreamDefaultReader", "read"),
            ("ReadableStreamDefaultReader", "cancel"),
            ("ReadableStreamDefaultReader", "releaseLock"),
            ("ReadableStreamDefaultController", "desiredSize"),
            ("ReadableStreamDefaultController", "close"),
            ("ReadableStreamDefaultController", "enqueue"),
            ("ReadableStreamDefaultController", "error"),
            ("ReadableStreamBYOBReader", "closed"),
            ("ReadableStreamBYOBReader", "read"),
            ("ReadableStreamBYOBReader", "cancel"),
            ("ReadableStreamBYOBReader", "releaseLock"),
            ("ReadableByteStreamController", "byobRequest"),
            ("ReadableByteStreamController", "desiredSize"),
            ("ReadableByteStreamController", "close"),
            ("ReadableByteStreamController", "enqueue"),
            ("ReadableByteStreamController", "error"),
            ("ReadableStreamBYOBRequest", "view"),
            ("ReadableStreamBYOBRequest", "respond"),
            ("ReadableStreamBYOBRequest", "respondWithNewView"),
            ("WritableStream", "locked"),
            ("WritableStream", "abort"),
            ("WritableStream", "close"),
            ("WritableStream", "getWriter"),
            ("WritableStreamDefaultWriter", "closed"),
            ("WritableStreamDefaultWriter", "desiredSize"),
            ("WritableStreamDefaultWriter", "ready"),
            ("WritableStreamDefaultWriter", "abort"),
            ("WritableStreamDefaultWriter", "close"),
            ("WritableStreamDefaultWriter", "releaseLock"),
            ("WritableStreamDefaultWriter", "write"),
            ("WritableStreamDefaultController", "signal"),
            ("WritableStreamDefaultController", "error"),
            ("TransformStream", "readable"),
            ("TransformStream", "writable"),
            ("TransformStreamDefaultController", "desiredSize"),
            ("TransformStreamDefaultController", "enqueue"),
            ("TransformStreamDefaultController", "error"),
            ("TransformStreamDefaultController", "terminate"),
            ("ByteLengthQueuingStrategy", "highWaterMark"),
            ("ByteLengthQueuingStrategy", "size"),
            ("CountQueuingStrategy", "highWaterMark"),
            ("CountQueuingStrategy", "size"),
            ("TextEncoderStream", "encoding"),
            ("TextEncoderStream", "readable"),
            ("TextEncoderStream", "writable"),
            ("TextDecoderStream", "encoding"),
            ("TextDecoderStream", "fatal"),
            ("TextDecoderStream", "ignoreBOM"),
            ("TextDecoderStream", "readable"),
            ("TextDecoderStream", "writable"),
            ("CompressionStream", "readable"),
            ("CompressionStream", "writable"),
            ("DecompressionStream", "readable"),
            ("DecompressionStream", "writable"),
            ("Blob", "stream"),
            ("Response", "body"),
            ("Request", "body"),
        ] {
            assert_eq!(
                worker.slots[worker_member(iface, key).slot as usize].kind,
                SCRIPT,
                "worker {iface}.{key}"
            );
        }
        for ctor_iface in [
            "ReadableStream",
            "ReadableStreamDefaultReader",
            "ReadableStreamBYOBReader",
            "WritableStream",
            "WritableStreamDefaultWriter",
            "TransformStream",
            "ByteLengthQueuingStrategy",
            "CountQueuingStrategy",
            "TextEncoderStream",
            "TextDecoderStream",
            "CompressionStream",
            "DecompressionStream",
        ] {
            assert_eq!(
                worker.slots[worker.interfaces[worker.classes[ctor_iface] as usize].slot as usize]
                    .kind,
                SCRIPT,
                "worker {ctor_iface}.constructor"
            );
        }
        let worker_alias = worker_member("ReadableStream", "Symbol(Symbol.asyncIterator)");
        assert_eq!(worker_alias.kind, Install::Alias as u32);
        assert_eq!(
            worker_name(worker_alias.value),
            "values",
            "worker ReadableStream asyncIterator alias"
        );
        assert_eq!(
            worker.slots[worker.interfaces[worker.classes["WebSocket"] as usize].slot as usize]
                .kind,
            DATA
        );
        for key in [
            "url",
            "readyState",
            "bufferedAmount",
            "extensions",
            "protocol",
            "binaryType",
            "send",
            "close",
        ] {
            assert_eq!(
                worker.slots[worker_member("WebSocket", key).slot as usize].kind,
                DATA,
                "worker WebSocket.{key}"
            );
        }
        for key in ["onopen", "onmessage", "onerror", "onclose"] {
            assert_eq!(
                worker.slots[worker_member("WebSocket", key).slot as usize].kind,
                CALLBACK,
                "worker WebSocket.{key}"
            );
        }
        for key in ["CONNECTING", "OPEN", "CLOSING", "CLOSED"] {
            assert!(
                worker_member("WebSocket", key).slot != ABSENT
                    || worker.interfaces[worker.classes["WebSocket"] as usize].first != ABSENT
            );
            let _ = worker_member("WebSocket", key);
        }
        assert_eq!(
            worker.slots[worker.interfaces[worker.classes["CloseEvent"] as usize].slot as usize]
                .kind,
            CALLBACK
        );
        for key in ["wasClean", "code", "reason", "isTrusted"] {
            assert_eq!(
                worker.slots[worker_member("CloseEvent", key).slot as usize].kind,
                CALLBACK,
                "worker CloseEvent.{key}"
            );
        }
        let plan = link(&package, Realm::Window)?;
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        for call in plan.calls.iter().chain(&worker.calls) {
            if let Some(entry) = coverage::implementation(call.target) {
                for field in ["bindings", "web"] {
                    if let Some(rel) = entry.get(field).and_then(|v| v.as_str()) {
                        assert!(
                            repo_root.join(rel).is_file(),
                            "coverage implementation {field} path missing: {rel}"
                        );
                    }
                }
            }
        }
        for iface_name in [
            "BroadcastChannel",
            "NamedNodeMap",
            "Attr",
            "FileList",
            "MessageEvent",
        ] {
            assert!(
                plan.classes.contains_key(iface_name),
                "missing {iface_name}"
            );
        }
        let channel = plan.classes["MessageChannel"];
        let interface = &plan.interfaces[channel as usize];
        assert_eq!(plan.slots[interface.slot as usize].kind, DATA);
        let channel_members =
            &plan.members[interface.first as usize..(interface.first + interface.count) as usize];
        for member in channel_members
            .iter()
            .filter(|member| ["port1", "port2"].contains(&plan.name(member.name)))
        {
            assert_eq!(plan.slots[member.slot as usize].kind, DATA);
        }
        assert_eq!(plan.interfaces.len(), count + 1);
        assert_eq!(
            plan.interfaces[plan.classes["DeprecatedStorageQuota"] as usize].shape,
            3
        );
        assert_eq!(plan.slots.len(), plan.calls.len());
        assert!(
            plan.slots
                .iter()
                .zip(&plan.calls)
                .all(|(slot, call)| match call.target {
                    crate::Target::Native(_) => matches!(slot.kind, NATIVE | DICTIONARY),
                    crate::Target::Data(_) => slot.kind == DATA,
                    crate::Target::Script => slot.kind == SCRIPT,
                    crate::Target::Effect(_) => slot.kind == CALLBACK,
                    crate::Target::Dom(_) | crate::Target::Environment | crate::Target::Style =>
                        slot.kind == SERVICE,
                    crate::Target::General =>
                        !matches!(slot.kind, NATIVE | DICTIONARY | DATA | SERVICE | CALLBACK),
                })
        );
        assert_eq!(
            plan.calls
                .iter()
                .filter(|call| matches!(call.target, crate::Target::Native(_)))
                .count(),
            pyv8c_web::capabilities().len()
        );
        assert!(
            plan.interfaces
                .iter()
                .enumerate()
                .all(|(i, t)| t.parent == ABSENT || (t.parent as usize) < i)
        );
        let name = |offset: u32| {
            CStr::from_bytes_until_nul(&plan.strings[offset as usize..])
                .unwrap()
                .to_str()
                .unwrap()
        };
        let interface = |key: &str| {
            plan.interfaces
                .iter()
                .find(|v| name(v.name) == key)
                .unwrap()
        };
        let member = |owner: &str, key: &str| {
            let ty = interface(owner);
            plan.members[ty.first as usize..(ty.first + ty.count) as usize]
                .iter()
                .find(|m| name(m.name) == key)
                .unwrap()
        };
        for key in ["window", "self", "frames", "top", "parent"] {
            assert_eq!(
                plan.slots[member("Window", key).slot as usize].kind,
                GLOBAL_THIS
            );
        }
        assert_eq!(
            plan.slots[interface("EventTarget").slot as usize].kind,
            CALLBACK
        );
        assert_eq!(
            plan.slots[member("DOMPointReadOnly", "matrixTransform").slot as usize].kind,
            DATA
        );
        for (iface, key, expected) in [
            ("CSS", "escape", DATA),
            ("CSS", "supports", DATA),
            ("DOMMatrix", "invertSelf", DATA),
            ("DOMMatrix", "a", DATA),
            ("DOMMatrixReadOnly", "inverse", DATA),
            ("DOMMatrixReadOnly", "toJSON", DATA),
            ("DOMQuad", "fromRect", DATA),
            ("CanvasGradient", "addColorStop", DATA),
            ("ImageData", "data", DATA),
            ("CanvasRenderingContext2D", "createLinearGradient", DATA),
            ("CanvasRenderingContext2D", "getImageData", DATA),
            ("CanvasRenderingContext2D", "putImageData", DATA),
            ("CanvasRenderingContext2D", "setTransform", DATA),
            ("SVGGraphicsElement", "getCTM", DATA),
            ("SVGGraphicsElement", "getScreenCTM", DATA),
            ("SVGSVGElement", "viewBox", SERVICE),
            ("SVGAnimatedRect", "baseVal", SERVICE),
            ("Element", "scrollTop", DATA),
            ("StyleSheet", "title", SERVICE),
            ("CSSStyleSheet", "addRule", SERVICE),
            ("CSSStyleSheet", "removeRule", SERVICE),
            ("Element", "attachShadow", DATA),
            ("Element", "shadowRoot", SERVICE),
            ("Element", "slot", SERVICE),
            ("Element", "assignedSlot", SERVICE),
            ("Text", "assignedSlot", SERVICE),
            ("ShadowRoot", "host", SERVICE),
            ("ShadowRoot", "mode", SERVICE),
            ("ShadowRoot", "delegatesFocus", SERVICE),
            ("ShadowRoot", "slotAssignment", SERVICE),
            ("ShadowRoot", "clonable", SERVICE),
            ("ShadowRoot", "serializable", SERVICE),
            ("ShadowRoot", "innerHTML", SERVICE),
            ("ShadowRoot", "styleSheets", SERVICE),
            ("ShadowRoot", "adoptedStyleSheets", DATA),
            ("ShadowRoot", "onslotchange", CALLBACK),
            ("ShadowRoot", "activeElement", SERVICE),
            ("HTMLSlotElement", "name", SERVICE),
            ("HTMLSlotElement", "assign", DATA),
            ("HTMLSlotElement", "assignedNodes", DATA),
            ("HTMLSlotElement", "assignedElements", DATA),
            ("CSSStyleSheet", "replaceSync", DATA),
            ("CSSStyleSheet", "replace", DATA),
            ("Document", "adoptedStyleSheets", DATA),
            ("Window", "customElements", SERVICE),
            ("CustomElementRegistry", "define", CALLBACK),
            ("CustomElementRegistry", "get", CALLBACK),
            ("CustomElementRegistry", "getName", CALLBACK),
            ("CustomElementRegistry", "whenDefined", CALLBACK),
            ("CustomElementRegistry", "upgrade", CALLBACK),
            ("FormDataEvent", "formData", CALLBACK),
            ("SubmitEvent", "submitter", CALLBACK),
            ("HTMLFormElement", "requestSubmit", CALLBACK),
            ("HTMLFormElement", "submit", CALLBACK),
            ("HTMLFormElement", "checkValidity", CALLBACK),
            ("HTMLFormElement", "reportValidity", CALLBACK),
            ("HTMLInputElement", "validity", SERVICE),
            ("HTMLInputElement", "willValidate", SERVICE),
            ("HTMLInputElement", "validationMessage", SERVICE),
            ("HTMLInputElement", "setCustomValidity", SERVICE),
            ("HTMLInputElement", "checkValidity", CALLBACK),
            ("HTMLInputElement", "reportValidity", CALLBACK),
            ("ValidityState", "valid", SERVICE),
            ("HTMLElement", "click", CALLBACK),
            ("HTMLElement", "focus", CALLBACK),
            ("HTMLElement", "blur", CALLBACK),
            ("HTMLElement", "onclick", CALLBACK),
            ("HTMLElement", "onmousedown", CALLBACK),
            ("HTMLElement", "onpointerdown", CALLBACK),
            ("HTMLElement", "onfocus", CALLBACK),
            ("HTMLElement", "onblur", CALLBACK),
            ("Document", "activeElement", SERVICE),
            ("Document", "elementFromPoint", DATA),
            ("Document", "elementsFromPoint", DATA),
            ("ShadowRoot", "elementFromPoint", DATA),
            ("ShadowRoot", "elementsFromPoint", DATA),
            ("UIEvent", "detail", CALLBACK),
            ("FocusEvent", "relatedTarget", CALLBACK),
            ("MouseEvent", "clientX", CALLBACK),
            ("MouseEvent", "getModifierState", CALLBACK),
            ("PointerEvent", "pointerId", CALLBACK),
            ("PointerEvent", "getCoalescedEvents", DATA),
            ("PointerEvent", "getPredictedEvents", DATA),
            ("Window", "requestAnimationFrame", DATA),
            ("Window", "cancelAnimationFrame", DATA),
            ("Window", "webkitRequestAnimationFrame", DATA),
            ("Window", "webkitCancelAnimationFrame", DATA),
            ("ResizeObserver", "observe", DATA),
            ("ResizeObserver", "unobserve", DATA),
            ("ResizeObserver", "disconnect", DATA),
            ("ResizeObserverEntry", "target", DATA),
            ("ResizeObserverEntry", "contentRect", DATA),
            ("ResizeObserverEntry", "borderBoxSize", DATA),
            ("ResizeObserverEntry", "contentBoxSize", DATA),
            ("ResizeObserverEntry", "devicePixelContentBoxSize", DATA),
            ("ResizeObserverSize", "inlineSize", DATA),
            ("ResizeObserverSize", "blockSize", DATA),
            ("IntersectionObserver", "root", DATA),
            ("IntersectionObserver", "rootMargin", DATA),
            ("IntersectionObserver", "scrollMargin", DATA),
            ("IntersectionObserver", "thresholds", DATA),
            ("IntersectionObserver", "delay", DATA),
            ("IntersectionObserver", "trackVisibility", DATA),
            ("IntersectionObserver", "observe", DATA),
            ("IntersectionObserver", "unobserve", DATA),
            ("IntersectionObserver", "disconnect", DATA),
            ("IntersectionObserver", "takeRecords", DATA),
            ("IntersectionObserverEntry", "time", DATA),
            ("IntersectionObserverEntry", "rootBounds", DATA),
            ("IntersectionObserverEntry", "boundingClientRect", DATA),
            ("IntersectionObserverEntry", "intersectionRect", DATA),
            ("IntersectionObserverEntry", "isIntersecting", DATA),
            ("IntersectionObserverEntry", "isVisible", DATA),
            ("IntersectionObserverEntry", "intersectionRatio", DATA),
            ("IntersectionObserverEntry", "target", DATA),
            ("History", "length", DATA),
            ("History", "state", DATA),
            ("History", "scrollRestoration", SERVICE),
            ("History", "pushState", DATA),
            ("History", "replaceState", DATA),
            ("History", "back", DATA),
            ("History", "forward", DATA),
            ("History", "go", DATA),
            ("Location", "href", SERVICE),
            ("Location", "protocol", SERVICE),
            ("Location", "host", SERVICE),
            ("Location", "hostname", SERVICE),
            ("Location", "port", SERVICE),
            ("Location", "pathname", SERVICE),
            ("Location", "search", SERVICE),
            ("Location", "hash", SERVICE),
            ("Location", "assign", SERVICE),
            ("Location", "replace", SERVICE),
            ("Location", "reload", SERVICE),
            ("PopStateEvent", "state", CALLBACK),
            ("PopStateEvent", "hasUAVisualTransition", CALLBACK),
            ("PopStateEvent", "isTrusted", CALLBACK),
            ("HashChangeEvent", "oldURL", CALLBACK),
            ("HashChangeEvent", "newURL", CALLBACK),
            ("HashChangeEvent", "isTrusted", CALLBACK),
            ("Window", "onpopstate", CALLBACK),
            ("Window", "onhashchange", CALLBACK),
            ("HTMLBodyElement", "onpopstate", CALLBACK),
            ("HTMLBodyElement", "onhashchange", CALLBACK),
            ("HTMLFrameSetElement", "onpopstate", CALLBACK),
            ("HTMLFrameSetElement", "onhashchange", CALLBACK),
            ("KeyboardEvent", "key", CALLBACK),
            ("KeyboardEvent", "code", CALLBACK),
            ("KeyboardEvent", "location", CALLBACK),
            ("KeyboardEvent", "repeat", CALLBACK),
            ("KeyboardEvent", "isComposing", CALLBACK),
            ("KeyboardEvent", "charCode", CALLBACK),
            ("KeyboardEvent", "keyCode", CALLBACK),
            ("KeyboardEvent", "ctrlKey", CALLBACK),
            ("KeyboardEvent", "shiftKey", CALLBACK),
            ("KeyboardEvent", "altKey", CALLBACK),
            ("KeyboardEvent", "metaKey", CALLBACK),
            ("KeyboardEvent", "getModifierState", CALLBACK),
            ("KeyboardEvent", "initKeyboardEvent", CALLBACK),
            ("WheelEvent", "deltaX", CALLBACK),
            ("WheelEvent", "deltaY", CALLBACK),
            ("WheelEvent", "deltaZ", CALLBACK),
            ("WheelEvent", "deltaMode", CALLBACK),
            ("WheelEvent", "wheelDelta", CALLBACK),
            ("WheelEvent", "wheelDeltaX", CALLBACK),
            ("WheelEvent", "wheelDeltaY", CALLBACK),
            ("InputEvent", "data", CALLBACK),
            ("InputEvent", "inputType", CALLBACK),
            ("InputEvent", "isComposing", CALLBACK),
            ("InputEvent", "dataTransfer", CALLBACK),
            ("InputEvent", "getTargetRanges", DATA),
            ("PromiseRejectionEvent", "promise", CALLBACK),
            ("PromiseRejectionEvent", "reason", CALLBACK),
            ("PromiseRejectionEvent", "isTrusted", CALLBACK),
            ("Window", "onkeydown", CALLBACK),
            ("Window", "onkeyup", CALLBACK),
            ("Window", "onkeypress", CALLBACK),
            ("Window", "onwheel", CALLBACK),
            ("Window", "onbeforeinput", CALLBACK),
            ("Window", "onunhandledrejection", CALLBACK),
            ("Window", "onrejectionhandled", CALLBACK),
            ("HTMLElement", "onkeydown", CALLBACK),
            ("HTMLElement", "onkeyup", CALLBACK),
            ("HTMLElement", "onkeypress", CALLBACK),
            ("HTMLElement", "onwheel", CALLBACK),
            ("HTMLElement", "onbeforeinput", CALLBACK),
            ("Document", "onkeydown", CALLBACK),
            ("Document", "onkeyup", CALLBACK),
            ("Document", "onkeypress", CALLBACK),
            ("Document", "onwheel", CALLBACK),
            ("Document", "onbeforeinput", CALLBACK),
            ("HTMLBodyElement", "onunhandledrejection", CALLBACK),
            ("HTMLBodyElement", "onrejectionhandled", CALLBACK),
            ("HTMLFrameSetElement", "onunhandledrejection", CALLBACK),
            ("HTMLFrameSetElement", "onrejectionhandled", CALLBACK),
            ("WebSocket", "url", DATA),
            ("WebSocket", "readyState", DATA),
            ("WebSocket", "bufferedAmount", DATA),
            ("WebSocket", "extensions", DATA),
            ("WebSocket", "protocol", DATA),
            ("WebSocket", "binaryType", DATA),
            ("WebSocket", "send", DATA),
            ("WebSocket", "close", DATA),
            ("WebSocket", "onopen", CALLBACK),
            ("WebSocket", "onmessage", CALLBACK),
            ("WebSocket", "onerror", CALLBACK),
            ("WebSocket", "onclose", CALLBACK),
            ("EventSource", "url", DATA),
            ("EventSource", "withCredentials", DATA),
            ("EventSource", "readyState", DATA),
            ("EventSource", "close", DATA),
            ("EventSource", "onopen", CALLBACK),
            ("EventSource", "onmessage", CALLBACK),
            ("EventSource", "onerror", CALLBACK),
            ("SubtleCrypto", "digest", DATA),
            ("SubtleCrypto", "generateKey", DATA),
            ("SubtleCrypto", "importKey", DATA),
            ("SubtleCrypto", "exportKey", DATA),
            ("SubtleCrypto", "sign", DATA),
            ("SubtleCrypto", "verify", DATA),
            ("SubtleCrypto", "encrypt", DATA),
            ("SubtleCrypto", "decrypt", DATA),
            ("SubtleCrypto", "deriveBits", DATA),
            ("SubtleCrypto", "deriveKey", DATA),
            ("SubtleCrypto", "wrapKey", DATA),
            ("SubtleCrypto", "unwrapKey", DATA),
            ("CryptoKey", "type", DATA),
            ("CryptoKey", "extractable", DATA),
            ("CryptoKey", "algorithm", DATA),
            ("CryptoKey", "usages", DATA),
            ("ReadableStream", "locked", SCRIPT),
            ("ReadableStream", "cancel", SCRIPT),
            ("ReadableStream", "getReader", SCRIPT),
            ("ReadableStream", "pipeThrough", SCRIPT),
            ("ReadableStream", "pipeTo", SCRIPT),
            ("ReadableStream", "tee", SCRIPT),
            ("ReadableStream", "values", SCRIPT),
            ("ReadableStreamDefaultReader", "closed", SCRIPT),
            ("ReadableStreamDefaultReader", "read", SCRIPT),
            ("ReadableStreamDefaultReader", "cancel", SCRIPT),
            ("ReadableStreamDefaultReader", "releaseLock", SCRIPT),
            ("ReadableStreamDefaultController", "desiredSize", SCRIPT),
            ("ReadableStreamDefaultController", "close", SCRIPT),
            ("ReadableStreamDefaultController", "enqueue", SCRIPT),
            ("ReadableStreamDefaultController", "error", SCRIPT),
            ("ReadableStreamBYOBReader", "closed", SCRIPT),
            ("ReadableStreamBYOBReader", "read", SCRIPT),
            ("ReadableStreamBYOBReader", "cancel", SCRIPT),
            ("ReadableStreamBYOBReader", "releaseLock", SCRIPT),
            ("ReadableByteStreamController", "byobRequest", SCRIPT),
            ("ReadableByteStreamController", "desiredSize", SCRIPT),
            ("ReadableByteStreamController", "close", SCRIPT),
            ("ReadableByteStreamController", "enqueue", SCRIPT),
            ("ReadableByteStreamController", "error", SCRIPT),
            ("ReadableStreamBYOBRequest", "view", SCRIPT),
            ("ReadableStreamBYOBRequest", "respond", SCRIPT),
            ("ReadableStreamBYOBRequest", "respondWithNewView", SCRIPT),
            ("WritableStream", "locked", SCRIPT),
            ("WritableStream", "abort", SCRIPT),
            ("WritableStream", "close", SCRIPT),
            ("WritableStream", "getWriter", SCRIPT),
            ("WritableStreamDefaultWriter", "closed", SCRIPT),
            ("WritableStreamDefaultWriter", "desiredSize", SCRIPT),
            ("WritableStreamDefaultWriter", "ready", SCRIPT),
            ("WritableStreamDefaultWriter", "abort", SCRIPT),
            ("WritableStreamDefaultWriter", "close", SCRIPT),
            ("WritableStreamDefaultWriter", "releaseLock", SCRIPT),
            ("WritableStreamDefaultWriter", "write", SCRIPT),
            ("WritableStreamDefaultController", "signal", SCRIPT),
            ("WritableStreamDefaultController", "error", SCRIPT),
            ("TransformStream", "readable", SCRIPT),
            ("TransformStream", "writable", SCRIPT),
            ("TransformStreamDefaultController", "desiredSize", SCRIPT),
            ("TransformStreamDefaultController", "enqueue", SCRIPT),
            ("TransformStreamDefaultController", "error", SCRIPT),
            ("TransformStreamDefaultController", "terminate", SCRIPT),
            ("ByteLengthQueuingStrategy", "highWaterMark", SCRIPT),
            ("ByteLengthQueuingStrategy", "size", SCRIPT),
            ("CountQueuingStrategy", "highWaterMark", SCRIPT),
            ("CountQueuingStrategy", "size", SCRIPT),
            ("TextEncoderStream", "encoding", SCRIPT),
            ("TextEncoderStream", "readable", SCRIPT),
            ("TextEncoderStream", "writable", SCRIPT),
            ("TextDecoderStream", "encoding", SCRIPT),
            ("TextDecoderStream", "fatal", SCRIPT),
            ("TextDecoderStream", "ignoreBOM", SCRIPT),
            ("TextDecoderStream", "readable", SCRIPT),
            ("TextDecoderStream", "writable", SCRIPT),
            ("CompressionStream", "readable", SCRIPT),
            ("CompressionStream", "writable", SCRIPT),
            ("DecompressionStream", "readable", SCRIPT),
            ("DecompressionStream", "writable", SCRIPT),
            ("Blob", "stream", SCRIPT),
            ("Response", "body", SCRIPT),
            ("Request", "body", SCRIPT),
            ("CloseEvent", "wasClean", CALLBACK),
            ("CloseEvent", "code", CALLBACK),
            ("CloseEvent", "reason", CALLBACK),
            ("CloseEvent", "isTrusted", CALLBACK),
        ] {
            assert_eq!(
                plan.slots[member(iface, key).slot as usize].kind,
                expected,
                "{iface}.{key}"
            );
        }
        let wheel_ty = interface("WheelEvent");
        let has_momentum = plan.members
            [wheel_ty.first as usize..(wheel_ty.first + wheel_ty.count) as usize]
            .iter()
            .any(|m| name(m.name) == "momentum");
        assert_eq!(has_momentum, version == "154.0.8030.0");
        for iface_name in [
            "PopStateEvent",
            "HashChangeEvent",
            "KeyboardEvent",
            "WheelEvent",
            "InputEvent",
            "PromiseRejectionEvent",
            "CloseEvent",
        ] {
            assert_eq!(
                plan.slots[interface(iface_name).slot as usize].kind,
                CALLBACK,
                "{iface_name}.constructor"
            );
        }
        let rs_alias = member("ReadableStream", "Symbol(Symbol.asyncIterator)");
        assert_eq!(rs_alias.kind, Install::Alias as u32);
        assert_eq!(
            name(rs_alias.value),
            "values",
            "ReadableStream asyncIterator alias"
        );
        for ctor_iface in [
            "ReadableStream",
            "ReadableStreamDefaultReader",
            "ReadableStreamBYOBReader",
            "WritableStream",
            "WritableStreamDefaultWriter",
            "TransformStream",
            "ByteLengthQueuingStrategy",
            "CountQueuingStrategy",
            "TextEncoderStream",
            "TextDecoderStream",
            "CompressionStream",
            "DecompressionStream",
        ] {
            assert_eq!(
                plan.slots[interface(ctor_iface).slot as usize].kind,
                SCRIPT,
                "{ctor_iface}.constructor"
            );
        }
        assert_eq!(plan.slots[interface("WebSocket").slot as usize].kind, DATA);
        for key in ["CONNECTING", "OPEN", "CLOSING", "CLOSED"] {
            let _ = member("WebSocket", key);
        }
        assert_eq!(
            plan.slots[interface("EventSource").slot as usize].kind,
            DATA
        );
        for key in ["CONNECTING", "OPEN", "CLOSED"] {
            let _ = member("EventSource", key);
        }
        assert_eq!(
            plan.slots[interface("HTMLElement").slot as usize].kind,
            CALLBACK
        );
        assert_eq!(
            plan.slots[interface("ResizeObserver").slot as usize].kind,
            DATA
        );
        assert_eq!(
            plan.slots[interface("IntersectionObserver").slot as usize].kind,
            DATA
        );
        let doc_ty = interface("Document");
        let has_registry = plan.members
            [doc_ty.first as usize..(doc_ty.first + doc_ty.count) as usize]
            .iter()
            .any(|m| name(m.name) == "customElementRegistry");
        assert_eq!(has_registry, version == "154.0.8030.0");
        let factory = &plan.slots[member("DOMRect", "fromRect").slot as usize];
        assert_eq!(factory.kind, DICTIONARY);
        let fields = &plan.args[factory.first as usize..(factory.first + factory.count) as usize];
        assert_eq!(
            fields
                .iter()
                .map(|a| (name(a.name), a.index))
                .collect::<Vec<_>>(),
            [("height", 3), ("width", 2), ("x", 0), ("y", 1)]
        );
        let point = &plan.slots[interface("DOMPoint").slot as usize];
        assert_eq!(plan.args[point.first as usize + 3].default_value, 1.0);
    }
    Ok(())
}
