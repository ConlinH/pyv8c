pub(crate) mod collections;
pub(crate) mod custom_elements;
pub(crate) mod document;
pub(crate) mod element;
pub(crate) mod mutation_observer;
pub(crate) mod node;
pub(crate) mod parsing;
pub(crate) mod range;
pub(crate) mod shadow;
pub(crate) mod traversal;
use crate::bridge::service::*;
// Blink emits the unforgeable location accessor on concrete documents too.
pub(crate) fn document_location(owner: &str, key: &str) -> bool {
    key == "location" && matches!(owner, "Document" | "HTMLDocument" | "XMLDocument")
}

// Derive the service lookup and the coverage path from the same declaration.
// Canvas, generic nodes and exceptions get their signatures from web.
macro_rules! handlers {
    ($($variant:ident => $($path:ident)::+),+ $(,)?) => {
        #[derive(Clone, Copy)]
        pub(crate) enum Handler { $($variant,)+ Canvas, Exception, Node }
        impl Handler {
            pub(crate) fn module(self) -> &'static str {
                match self {
                    $(Self::$variant => stringify!($($path)::+),)+
                    Self::Canvas => "canvas::context",
                    Self::Exception => "dom",
                    Self::Node => "dom::node",
                }
            }
        }
        const DOM: &[(Handler, Signature)] = &[
            $((Handler::$variant, crate::api::$($path)::+::dom_signature)),+
        ];
    }
}
type Signature = fn(&str, &str, Action) -> Option<&'static [Param]>;
handlers! {
    Window => window,
    Worker => messaging::worker,
    Location => window::location,
    Plugins => navigator,
    Element => dom::element,
    Forms => html::forms,
    CustomElements => dom::custom_elements,
    Document => dom::document,
    Svg => svg,
    Frames => window::frames,
    Performance => performance,
    Observer => dom::mutation_observer,
}

pub(crate) fn link(
    owner: &str,
    key: &str,
    action: Action,
) -> anyhow::Result<Option<(crate::Target, &'static [Param])>> {
    use crate::Target;
    let owner = if document_location(owner, key) {
        "Document"
    } else {
        owner
    };

    let specific = crate::linker::unique(
        owner,
        key,
        action,
        DOM.iter().map(|&(handler, signature)| {
            (
                handler.module(),
                signature(owner, key, action).map(|params| (Target::Dom(handler), params)),
            )
        }),
    )?;
    let env = (action == Action::Get && crate::api::window::environment::supports(owner, key))
        .then_some((Target::Environment, &[] as &'static [Param]));
    let exception = (owner == "DOMException")
        .then(|| pyv8c_web::primitives::exception::signature(key, action))
        .flatten()
        .map(|params| (Target::Dom(Handler::Exception), params));
    let tree = pyv8c_web::dom::tree::signature(owner, key, action).map(|params| {
        let handler = match (owner, key) {
            ("DOMTokenList" | "NamedNodeMap", _) => Handler::Element,
            ("Document", "createElement" | "createElementNS") => Handler::Document,
            ("HTMLCanvasElement", "getContext") => Handler::Canvas,
            _ => Handler::Node,
        };
        (Target::Dom(handler), params)
    });
    crate::linker::unique(
        owner,
        key,
        action,
        [
            ("environment", env),
            ("dom", specific),
            ("exception", exception),
            ("tree", tree),
        ],
    )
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
                Plugins => self.plugin_value(call),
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
