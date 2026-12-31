pub(crate) mod binary;
pub(crate) mod canvas;
pub(crate) mod crypto;
pub(crate) mod dom;
pub(crate) mod encoding;
pub(crate) mod event_source;
pub(crate) mod events;
pub(crate) mod fetch;
pub(crate) mod form_data;
pub(crate) mod geometry;
pub(crate) mod html;
pub(crate) mod input;
pub(crate) mod messaging;
pub(crate) mod navigator;
pub(crate) mod observers;
pub(crate) mod performance;
pub(crate) mod storage;
pub(crate) mod streams;
pub(crate) mod style;
pub(crate) mod svg;
pub(crate) mod timers;
pub(crate) mod url;
pub(crate) mod websocket;
pub(crate) mod window;

use crate::bridge::arguments::{Action, Arg, Inputs, Return, Session};
/// A simple member declares its conversion and noncapturing executor in one
/// match arm. The installed plan borrows a static descriptor.
pub(crate) struct Member {
    module: &'static str,
    inputs: Inputs,
    invoke: fn(&mut Session, u64, u32, &[Arg<'_>]) -> Option<Return>,
}

macro_rules! members {
    ($($pattern:pat => ($inputs:expr, $invoke:expr)),+ $(,)?) => {
        #[deny(unreachable_patterns)]
        pub(crate) fn member(owner: &str, key: &str, action: pyv8c_web::Action) -> Option<&'static $crate::api::Member> {
            match (owner, key, action) {
                $($pattern => Some(&$crate::api::Member {
                    module: module_path!(),
                    inputs: $inputs,
                    invoke: $invoke,
                }),)+
                _ => None,
            }
        }
    };
}
pub(crate) use members;

// One declaration binds each signature to its executor. Only linking scans
// the signatures; evaluation dispatches on the stored enum, without a registry.
macro_rules! domains {
    (($session:ident, $owner:ident, $key:ident, $action:ident, $receiver:ident, $realm:ident, $args:ident);
     members: [$($($direct:ident)::+),+];
     $($variant:ident => $($module:ident)::+ ($($arg:ident),*)),+ $(,)?) => {
        #[derive(Copy, Clone)]
        pub(crate) enum Domain { Direct(&'static Member), Clone, Publish, Worker, Messaging, $($variant),+ }

        pub(crate) fn link(owner: &str, key: &str, action: Action) -> anyhow::Result<Option<(Domain, Inputs)>> {
            crate::linker::unique(owner, key, action, [
                ("messaging", messaging::signature(owner, key, action)),
                $((stringify!($($direct)::+), $($direct)::+::member(owner, key, action)
                    .map(|m| (Domain::Direct(m), m.inputs))),)+
                $((stringify!($($module)::+), $($module)::+::signature(owner, key, action)
                    .map(|input| (Domain::$variant, input))),)+
            ])
        }
        impl Domain {
            #[allow(clippy::too_many_arguments)]
            pub(crate) fn execute(
                self, $session: &mut Session, $owner: &str, $key: &str, $action: Action,
                $receiver: u64, $realm: u32, $args: &[Arg<'_>],
            ) -> Option<Return> {
                match self {
                    Self::Direct(member) => (member.invoke)($session, $receiver, $realm, $args),
                    Self::Clone | Self::Publish => None, // handled by the graph adapter
                    Self::Worker if $key == "importScripts" => messaging::import_scripts($session, $realm, $args),
                    Self::Worker => messaging::create($session, $realm, $args),
                    Self::Messaging => messaging::operation($session, $owner, $key, $action, $receiver, $realm, $args),
                    $(Self::$variant => $($module)::+::execute($($arg),*)),+
                }
            }
            pub(crate) fn module(self) -> &'static str {
                match self {
                    Self::Direct(m) => m.module.strip_prefix(concat!(module_path!(), "::")).unwrap_or(m.module),
                    Self::Clone | Self::Publish => "messaging::transfer",
                    Self::Worker | Self::Messaging => "messaging::worker",
                    $(Self::$variant => stringify!($($module)::+)),+
                }
            }
        }
    };
}

domains! {
    (session, owner, key, action, receiver, realm, args);
    members: [dom::element, fetch::response, fetch::request];
    Url => url(session, owner, key, action, receiver, realm, args),
    Canvas => canvas::drawing(session, owner, key, action, receiver, args),
    Geometry => geometry(session, owner, key, action, receiver, args),
    Svg => svg(session, owner, key, action, receiver, args),
    Storage => storage(session, owner, key, realm, receiver, args),
    Binary => binary(session, owner, key, action, receiver, args),
    Headers => fetch::headers(session, key, receiver, args),
    Request => fetch::request(session, key, receiver, realm, args),
    Response => fetch::response(session, key, action, receiver, realm, args),
    Http => fetch(session, owner, key, action, receiver, realm, args),
    Encoding => encoding(session, owner, key, action, receiver, args),
    Css => style(owner, key, action, args),
    Files => html::files(session, owner, key, action, receiver, args),
    Performance => performance(session, owner, key, action, receiver, realm, args),
    Observers => observers(session, owner, key, action, receiver, realm, args),
    Crypto => crypto(session, owner, key, action, receiver, realm, args),
    Navigator => navigator(session, key, receiver),
    FormData => form_data(session, key, action, receiver, args),
    Shadow => dom::shadow(session, owner, key, action, receiver, realm, args),
    Parsing => dom::parsing(session, owner, key, action, receiver, realm, args),
    Range => dom::range(session, owner, key, action, receiver, realm, args),
    Xhr => fetch::xhr(session, key, action, receiver, realm, args),
    WebSocket => websocket(session, key, action, receiver, realm, args),
    EventSource => event_source(session, key, action, receiver, realm, args),
    History => window::history(session, key, action, receiver, args),
}
