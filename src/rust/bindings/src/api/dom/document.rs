use crate::api::dom::Invocation;
pub(crate) fn dom_signature(
    owner: &str,
    key: &str,
    action: pyv8c_web::Action,
) -> Option<&'static [pyv8c_web::protocol::service::Param]> {
    use pyv8c_web::Action;
    use pyv8c_web::protocol::service::Param;
    match (owner, key, action) {
        ("Document", "cookie", Action::Set) => Some(&[Param::String]),
        (
            "Document",
            "cookie" | "domain" | "referrer" | "hidden" | "visibilityState" | "activeElement",
            Action::Get,
        )
        | ("Document", "hasFocus", Action::Method) => Some(&[]),
        _ => None,
    }
}

impl crate::runtime::session::Session {
    pub(crate) fn document_value(
        &mut self,
        call: Invocation<'_>,
    ) -> Option<crate::bridge::service::Output> {
        use crate::bridge::service::*;
        let Invocation {
            interface,
            key,
            receiver,
            action,
            args,
            ..
        } = call;
        let interface = self.plan.name(interface);
        let key = self.plan.name(key);
        if interface == "Document"
            && matches!(key, "createElement" | "createElementNS")
            && action == Action::Method
        {
            let doc = *self.dom.graph.nodes.get(&receiver)?;
            let (ns_html, raw_name) = if key == "createElement" {
                (true, args.first()?.text())
            } else {
                let ns = match args.first() {
                    Some(Argument::Text(s)) => s.as_str(),
                    _ => "",
                };
                (ns == "http://www.w3.org/1999/xhtml", args.get(1)?.text())
            };
            if ns_html
                && let Some(raw_name) = raw_name
                && !raw_name.contains(':')
            {
                let lower = if key == "createElement" {
                    raw_name.to_ascii_lowercase()
                } else {
                    raw_name.to_owned()
                };
                if let Some((reg, entry)) = self.custom_element_lookup_for_doc(doc, &lower) {
                    return Some(Output {
                        kind: Kind::Construct,
                        brand: entry as u32,
                        handle: reg,
                        ..Default::default()
                    });
                }
            }
        }
        if matches!(interface, "Document" | "HTMLDocument")
            && matches!(
                key,
                "domain" | "referrer" | "hidden" | "visibilityState" | "hasFocus"
            )
        {
            let doc = *self.dom.graph.nodes.get(&receiver)?;
            let active = self.dom.loading.owner(doc).is_some();
            return match key {
                "domain" => self.output(Value::Text(
                    self.dom.loading.document_domain(&self.dom.tree, doc),
                )),
                "referrer" => self.output(Value::Text(self.dom.loading.document_referrer(doc))),
                "hidden" => self.output(Value::Bool(!active)),
                "visibilityState" => self.output(Value::Text(
                    if active { "visible" } else { "hidden" }.into(),
                )),
                "hasFocus" => self.output(Value::Bool(active)),
                _ => None,
            };
        }
        if interface == "Document" && key == "cookie" {
            let svc = &mut self.dom;
            let document = *svc.graph.nodes.get(&receiver)?;
            // Use the mounted document's effective URL, never a mutable base
            // element or the caller's URL. Blank/srcdoc inherit it from the
            // creator. Offline documents and detached clones have no owner.
            let Some(owner) = svc.loading.owner(document) else {
                return self.output(if action == Action::Set {
                    Value::Undefined
                } else {
                    Value::Text(String::new())
                });
            };
            let url = svc.loading.origin(owner)?;
            if url == "null" {
                if svc.loading.root(owner) == owner
                    && svc.tree.document_url(document) == Some("about:blank")
                {
                    return self.output(if action == Action::Set {
                        Value::Undefined
                    } else {
                        Value::Text(String::new())
                    });
                }
                return self.output(Value::Throw(DomException::new(
                    "Cookies are unavailable for this origin".into(),
                    "SecurityError".into(),
                )));
            }
            if action == Action::Set {
                let cookie = args.first()?.text()?;
                self.storage.profile.set_cookie(url, cookie)?;
                return self.output(Value::Undefined);
            }
            self.storage.profile.cookies(url, &mut svc.output)?;
            return Some(Output {
                kind: Kind::String,
                ptr: svc.output.as_ptr(),
                len: svc.output.len(),
                ..Default::default()
            });
        }
        self.node_value(call)
    }
}
