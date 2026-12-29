use crate::api::dom::Invocation;
use crate::runtime::objects::Cleanup;
pub(crate) mod environment;
pub(crate) mod frames;
pub(crate) mod history;
pub(crate) mod location;

pub(crate) fn dom_signature(
    owner: &str,
    key: &str,
    action: pyv8c_web::Action,
) -> Option<&'static [pyv8c_web::protocol::service::Param]> {
    use pyv8c_web::Action;
    use pyv8c_web::protocol::service::Param;
    match (owner, key, action) {
        (
            "Window",
            "document" | "navigator" | "clientInformation" | "screen" | "performance"
            | "customElements" | "length" | "closed" | "frameElement" | "origin"
            | "isSecureContext" | "history" | "name" | "opener",
            Action::Get,
        ) => Some(&[]),
        ("Window", "blur" | "close" | "focus", Action::Method) => Some(&[]),
        ("Window", "name", Action::Set) => Some(&[Param::String]),
        _ => None,
    }
}

impl crate::runtime::session::Session {
    pub(crate) fn window_value(
        &mut self,
        call: Invocation<'_>,
    ) -> Option<crate::bridge::service::Output> {
        use crate::bridge::service::*;
        let Invocation {
            key,
            window,
            receiver,
            action,
            cache,
            args,
            ..
        } = call;
        let key = self.plan.name(key);
        if matches!(key, "innerWidth" | "innerHeight") && self.dom.loading.root(window) != window {
            let doc = self.timelines.get(&window)?.window?.1;
            let node = *self.dom.graph.nodes.get(&doc)?;
            let viewport = self.dom.viewport(node).unwrap_or_default();
            let dimension = if key == "innerWidth" {
                viewport.width
            } else {
                viewport.height
            };
            return self.output(Value::Number(dimension.into()));
        }
        if key == "origin" {
            let origin = self
                .dom
                .loading
                .serialized_origin(window)
                .unwrap_or("null")
                .to_owned();
            return self.output(Value::Text(origin));
        }
        if key == "isSecureContext" {
            return self.output(Value::Bool(self.dom.loading.is_secure_context(window)));
        }
        if key == "name" {
            if action == Action::Set {
                let value = args.first()?.text()?.to_owned();
                if self.dom.loading.parent(window).is_none()
                    && let Some(origin) = self.dom.loading.serialized_origin(window)
                {
                    let origin = origin.to_owned();
                    self.history.set_top_window_name(&origin, value.clone());
                }
                self.dom.loading.set_window_name(window, value);
                return self.output(Value::Undefined);
            }
            let name = self.dom.loading.window_name(window).to_owned();
            return self.output(Value::Text(name));
        }
        if key == "history" {
            let Some((_, doc_handle)) = self.timelines.get(&window).and_then(|t| t.window) else {
                return self.output(Value::Null);
            };
            let doc = *self.dom.graph.nodes.get(&doc_handle)?;
            return self.expose_history(doc, doc_handle);
        }
        if matches!(
            key,
            "length" | "closed" | "frameElement" | "opener" | "blur" | "close" | "focus"
        ) {
            return self.output(self.window_property(window, key)?);
        }
        let intrinsic = match key {
            "document" => Some(""),
            "navigator" | "clientInformation" => Some("Navigator"),
            "screen" => Some("Screen"),
            "performance" => Some("Performance"),
            "customElements" => Some("CustomElementRegistry"),
            _ => None,
        };
        self.global_singleton(intrinsic?, cache, receiver, window)
    }
    pub(crate) fn global_singleton(
        &mut self,
        brand: &'static str,
        index: u32,
        receiver: u64,
        window: u32,
    ) -> Option<crate::bridge::service::Output> {
        use crate::bridge::service::{Kind, Output};
        let mut out = Output {
            kind: Kind::Singleton,
            number: index as f64,
            ..Default::default()
        };
        if index != 0 && receiver == 0 {
            out.brand = self.class_id(brand)?;
            out.handle = if brand == "Performance" {
                let clock = self.timelines.get(&window)?.clock;
                let id = self.insert_owned(
                    Cleanup::Performance,
                    pyv8c_web::runtime::events::target_for("Performance"),
                );

                self.performance.register(id, window, clock);
                id
            } else if brand == "WorkerLocation" {
                self.insert(pyv8c_web::object::Object::placeholder(brand, false))
            } else if brand == "CustomElementRegistry" {
                self.ensure_default_registry(window)
            } else {
                let id = self.insert(pyv8c_web::runtime::environment::object(brand)?);
                if matches!(brand, "Navigator" | "WorkerNavigator") {
                    self.objects.track(id, Cleanup::Navigator);
                    self.navigator_realms.insert(id, window);
                }
                id
            };
        }
        Some(out)
    }
}
