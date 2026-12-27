pub(crate) mod binary;
pub(crate) mod canvas;
pub(crate) mod crypto;
pub(crate) mod dom;
pub(crate) mod encoding;
pub(crate) mod events;
pub(crate) mod fetch;
pub(crate) mod form_data;
pub(crate) mod geometry;
pub(crate) mod html;
pub(crate) mod input;
pub(crate) mod messaging;
pub(crate) mod performance;
pub(crate) mod storage;
pub(crate) mod style;
pub(crate) mod svg;
pub(crate) mod timers;
pub(crate) mod url;
pub(crate) mod window;

use crate::bridge::arguments::{Action, Arg, Inputs, Return, Session};
// One declaration binds each signature to its executor. Only linking scans
// the signatures; evaluation dispatches on the stored enum, without a registry.
macro_rules! domains {
    (($session:ident, $owner:ident, $key:ident, $action:ident, $receiver:ident, $realm:ident, $args:ident);
     $($variant:ident => $($module:ident)::+ ($($arg:ident),*)),+ $(,)?) => {
        #[derive(Copy, Clone)]
        pub(crate) enum Domain { Clone, Publish, Worker, Messaging, $($variant),+ }

        pub(crate) fn link(owner: &str, key: &str, action: Action) -> Option<(Domain, Inputs)> {
            if let Some(pair) = messaging::signature(owner, key, action) { return Some(pair); }
            $(if let Some(input) = $($module)::+::signature(owner, key, action) {
                return Some((Domain::$variant, input));
            })+
            None
        }
        impl Domain {
            #[allow(clippy::too_many_arguments)]
            pub(crate) fn execute(
                self, $session: &mut Session, $owner: &str, $key: &str, $action: Action,
                $receiver: u64, $realm: u32, $args: &[Arg<'_>],
            ) -> Option<Return> {
                match self {
                    Self::Clone | Self::Publish => None, // handled by the graph adapter
                    Self::Worker if $key == "importScripts" => messaging::import_scripts($session, $realm, $args),
                    Self::Worker => messaging::create($session, $realm, $args),
                    Self::Messaging => messaging::operation($session, $owner, $key, $action, $receiver, $realm, $args),
                    $(Self::$variant => $($module)::+::execute($($arg),*)),+
                }
            }
            pub(crate) fn module(self) -> &'static str {
                match self {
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
    Element => dom::element(session, owner, key, action, receiver, args),
    Css => style(owner, key, action, args),
    Files => html::files(session, owner, key, action, receiver, args),
    Performance => performance(session, owner, key, action, receiver, realm, args),
    Crypto => crypto(session, owner, key, action, receiver, realm, args),
    FormData => form_data(session, key, action, receiver, args),
    Shadow => dom::shadow(session, owner, key, action, receiver, realm, args),
    Xhr => fetch::xhr(session, key, action, receiver, realm, args),
}
