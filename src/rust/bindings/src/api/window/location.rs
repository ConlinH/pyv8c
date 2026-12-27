use crate::api::dom::Invocation;
pub(crate) fn dom_signature(
    owner: &str,
    key: &str,
    action: pyv8c_web::Action,
) -> Option<&'static [pyv8c_web::protocol::service::Param]> {
    use pyv8c_web::Action;
    use pyv8c_web::protocol::service::Param;
    match (owner, key, action) {
        ("Window" | "Document", "location", Action::Get) => Some(&[]),
        ("Window" | "Document", "location", Action::Set)
        | ("Location", "href", Action::Set)
        | ("Location", "replace" | "assign", Action::Method) => Some(&[Param::UsvString]),
        (
            "WorkerLocation" | "Location",
            "origin" | "protocol" | "host" | "hostname" | "port" | "pathname" | "search" | "hash"
            | "href",
            Action::Get,
        )
        | ("WorkerLocation" | "Location", "toString", Action::Method) => Some(&[]),
        ("Location", "hash", Action::Set) => Some(&[Param::UsvString]),
        ("History", "length" | "state" | "scrollRestoration", Action::Get) => Some(&[]),
        ("History", "scrollRestoration", Action::Set) => Some(&[Param::Enum("ScrollRestoration")]),
        _ => None,
    }
}

impl crate::runtime::session::Session {
    pub(crate) fn location_value(
        &mut self,
        call: Invocation<'_>,
    ) -> Option<crate::bridge::service::Output> {
        use crate::bridge::service::*;
        let Invocation {
            interface,
            key,
            action,
            receiver,
            caller,
            window,
            args,
            ..
        } = call;
        let interface = self.plan.name(interface);
        let key = self.plan.name(key);
        if (interface == "Window" && key == "location")
            || crate::api::dom::document_location(interface, key)
        {
            let realm = if interface != "Window" {
                let doc = *self.dom.graph.nodes.get(&receiver)?;
                self.dom.loading.owner(doc).unwrap_or_default()
            } else {
                window
            };
            return if action == Action::Set {
                self.navigate_location(caller, realm, args.first()?.text()?)
            } else {
                self.location(realm)
            };
        }
        if interface == "Location" {
            let (realm, doc_node) = self.objects.get(&receiver)?.location_target()?;
            if action == Action::Set && key == "hash" {
                if self.dom.loading.document_node(realm) == Some(doc_node)
                    && let Some(url) = self.dom.location_url(realm)
                {
                    let mut address =
                        pyv8c_web::primitives::values::Address::parse(url, None).ok()?;
                    let value = args.first()?.text()?;
                    address.write("hash", value, None).ok()?;
                    let updated = String::from_utf16_lossy(&address.read("href")?);
                    self.dom.tree.set_document_url(doc_node, updated)?;
                }
                return self.output(Value::Undefined);
            }
            if action == Action::Set || matches!(key, "replace" | "assign") {
                return self.navigate_location(caller, realm, args.first()?.text()?);
            }
            let Some(url) = self
                .dom
                .location_url(realm)
                .filter(|_| self.dom.loading.document_node(realm) == Some(doc_node))
                .or_else(|| self.dom.tree.document_url(doc_node))
            else {
                return self.output(Value::Text(String::new()));
            };
            if key == "origin" {
                let origin = (self.dom.loading.document_node(realm) == Some(doc_node))
                    .then(|| self.dom.loading.serialized_origin(realm))
                    .flatten()
                    .map(str::to_owned)
                    .or_else(|| {
                        pyv8c_web::primitives::values::Address::parse(url, None)
                            .ok()
                            .and_then(|a| a.read("origin"))
                            .map(|u| String::from_utf16_lossy(&u))
                    })
                    .unwrap_or_else(|| "null".into());
                return self.output(Value::Text(origin));
            }
            let address = pyv8c_web::primitives::values::Address::parse(url, None).ok()?;
            return self.output(Value::Text(String::from_utf16_lossy(&address.read(key)?)));
        }
        if interface == "History" {
            let doc = *self.dom.graph.histories.get(&receiver)?;
            let value = match (key, action) {
                ("length", Action::Get) => Value::Number(1.0),
                ("state", Action::Get) => Value::Null,
                ("scrollRestoration", Action::Get) => {
                    Value::Text(self.dom.loading.scroll_restoration(doc).into())
                }
                ("scrollRestoration", Action::Set) => {
                    match args.first()?.text()? {
                        "auto" => self.dom.loading.set_scroll_restoration(doc, "auto"),
                        "manual" => self.dom.loading.set_scroll_restoration(doc, "manual"),
                        _ => {}
                    }
                    Value::Undefined
                }
                _ => return None,
            };
            return self.output(value);
        }
        if interface == "WorkerLocation" {
            let info = self.messages.worker()?;
            if key == "origin" {
                return self.output(Value::Text(info.origin.clone()));
            }
            let url = info.url.as_str();
            let address = pyv8c_web::primitives::values::Address::parse(url, None).ok()?;
            return self.output(Value::Text(String::from_utf16_lossy(&address.read(key)?)));
        }
        None
    }
}
