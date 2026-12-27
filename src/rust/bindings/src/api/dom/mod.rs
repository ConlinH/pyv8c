pub(crate) mod collections;
pub(crate) mod custom_elements;
pub(crate) mod document;
pub(crate) mod element;
pub(crate) mod mutation_observer;
pub(crate) mod node;
pub(crate) mod shadow;
use crate::bridge::service::*;
// Blink emits the unforgeable location accessor on concrete documents too.
pub(crate) fn document_location(owner: &str, key: &str) -> bool {
    key == "location" && matches!(owner, "Document" | "HTMLDocument" | "XMLDocument")
}

#[derive(Clone, Copy)]
pub(crate) enum Handler {
    Window,
    Worker,
    Location,
    Element,
    Forms,
    CustomElements,
    Document,
    Svg,
    Canvas,
    Frames,
    Performance,
    Observer,
    Exception,
    Node,
}
pub(crate) fn link(
    owner: &str,
    key: &str,
    action: Action,
) -> Option<(crate::Target, &'static [Param])> {
    use crate::Target;
    let owner = if document_location(owner, key) {
        "Document"
    } else {
        owner
    };
    if action == Action::Get && crate::api::window::environment::supports(owner, key) {
        return Some((Target::Environment, &[]));
    }
    type Signature = fn(&str, &str, Action) -> Option<&'static [Param]>;
    const DOM: &[(Handler, Signature)] = &[
        (Handler::Window, crate::api::window::dom_signature),
        (
            Handler::Worker,
            crate::api::messaging::worker::dom_signature,
        ),
        (
            Handler::Location,
            crate::api::window::location::dom_signature,
        ),
        (Handler::Element, crate::api::dom::element::dom_signature),
        (Handler::Forms, crate::api::html::forms::dom_signature),
        (
            Handler::CustomElements,
            crate::api::dom::custom_elements::dom_signature,
        ),
        (Handler::Document, crate::api::dom::document::dom_signature),
        (Handler::Svg, crate::api::svg::dom_signature),
        (Handler::Frames, crate::api::window::frames::dom_signature),
        (Handler::Performance, crate::api::performance::dom_signature),
        (
            Handler::Observer,
            crate::api::dom::mutation_observer::dom_signature,
        ),
    ];
    for &(handler, signature) in DOM {
        if let Some(params) = signature(owner, key, action) {
            return Some((Target::Dom(handler), params));
        }
    }
    if owner == "DOMException" {
        return Some((
            Target::Dom(Handler::Exception),
            pyv8c_web::primitives::exception::signature(key, action)?,
        ));
    }
    let params = pyv8c_web::dom::tree::signature(owner, key, action)?;
    let handler = match (owner, key) {
        ("DOMTokenList" | "NamedNodeMap", _) => Handler::Element,
        ("Document", "createElement" | "createElementNS") => Handler::Document,
        ("HTMLCanvasElement", "getContext") => Handler::Canvas,
        _ => Handler::Node,
    };
    Some((Target::Dom(handler), params))
}

#[derive(Clone, Copy)]
pub(crate) struct Invocation<'a> {
    pub interface: u32,
    pub key: u32,
    pub action: Action,
    pub receiver: u64,
    pub args: &'a [Argument],
    pub window: u32,
    pub caller: u32,
    pub cache: u32,
}

impl Session {
    pub(crate) fn invoke_dom(&mut self, slot: u32, call: Invocation<'_>) -> Option<Output> {
        use Handler::*;
        let Invocation {
            interface,
            key,
            action,
            receiver,
            args,
            window,
            ..
        } = call;
        let target = self.plan.calls[slot as usize].target;
        let row = &self.plan.slots[slot as usize];
        if action == Action::Construct && matches!(target, crate::Target::Dom(Exception)) {
            let exception = DomException::construct(args)?;
            return Some(Output {
                kind: Kind::Bind,
                brand: row.owner,
                handle: self.insert(exception.into_object()),
                ..Default::default()
            });
        }
        if action == Action::Construct {
            return self.construct_node(call);
        }
        if matches!(target, crate::Target::Dom(Worker)) {
            self.messages.worker()?;
        } else if row.owner == self.plan.global {
            if window == 0 {
                return None;
            }
        } else if !crate::bridge::dispatch::bindings_receiver(self, slot, receiver, false) {
            return None;
        }
        match target {
            crate::Target::Environment
                if row.owner == self.plan.global
                    && matches!(self.plan.name(key), "innerWidth" | "innerHeight")
                    && self.dom.loading.root(window) != window =>
            {
                self.window_value(call)
            }
            crate::Target::Environment => self.environment_value(interface, key),
            crate::Target::Style => self.serve_style(
                if window != 0 {
                    self.timelines.get(&window)?.window?.1
                } else {
                    receiver
                },
                row.member,
                action,
                args,
            ),
            crate::Target::Dom(handler) => match handler {
                Window => self.window_value(call),
                Worker => self.worker_value(call),
                Location => self.location_value(call),
                Element => self.element_value(call),
                Forms => self.validity_value(call),
                CustomElements => self.registry_value(receiver),
                Document => self.document_value(call),
                Svg => self.svg_value(call),
                Canvas => self.canvas_context(receiver, args),
                Frames => self.frame_property(receiver, self.plan.name(key)),
                Performance => self.performance_value(receiver, call.key),
                Observer => self.record_property(receiver, row.member),
                Exception => {
                    let result =
                        DomException::get(self.objects.get_mut(&receiver)?, self.plan.name(key))?;
                    self.output(result)
                }
                Node => self.node_value(call),
            },
            _ => None,
        }
    }
}
