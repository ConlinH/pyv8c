use crate::api::dom::Invocation;
use crate::bridge::arguments::*;
pub(crate) fn dom_signature(
    owner: &str,
    key: &str,
    action: pyv8c_web::Action,
) -> Option<&'static [pyv8c_web::protocol::service::Param]> {
    use pyv8c_web::Action;
    use pyv8c_web::protocol::service::Param;
    match (owner, key, action) {
        ("Element", "classList" | "attributes", Action::Get)
        | ("HTMLElement" | "SVGElement" | "MathMLElement", "dataset", Action::Get) => Some(&[]),
        ("Element", "classList", Action::Set) => Some(&[Param::String]),
        _ => None,
    }
}

pub(crate) fn signature(owner: &str, key: &str, action: Action) -> Option<Inputs> {
    use Action::*;
    use Input::*;
    Some(match (owner, key, action) {
        ("Element", "getAttributeNames", Method) => &[],
        ("Element", "scrollTop" | "scrollLeft", Get) => &[],
        ("Element", "scrollTop" | "scrollLeft", Set) => &[UnrestrictedDouble],
        ("DOMTokenList", "supports", Method) => &[Text],
        ("HTMLScriptElement", "supports", Static) => &[Text],
        _ => return None,
    })
}

pub(crate) fn execute(
    session: &mut Session,
    owner: &str,
    key: &str,
    action: Action,
    receiver: u64,
    args: &[Arg<'_>],
) -> Option<Return> {
    match (owner, key, action) {
        ("Element", "getAttributeNames", Action::Method) => {
            Some(Return::Strings(session.dom.attribute_names(receiver)?))
        }
        ("Element", "scrollTop" | "scrollLeft", Action::Get) => Some(Return::Number(
            session.dom.scroll_offset(receiver, key == "scrollTop")?,
        )),
        ("Element", "scrollTop" | "scrollLeft", Action::Set) => {
            let [Arg::Number(value)] = args else {
                return None;
            };
            session
                .dom
                .set_scroll_offset(receiver, key == "scrollTop", *value)?;
            Some(Return::Undefined)
        }
        ("DOMTokenList", "supports", Action::Method) => {
            if !session.dom.has_class_list(receiver) {
                return None;
            }
            Some(Return::TypeError("DOMTokenList has no supported tokens."))
        }
        ("HTMLScriptElement", "supports", Action::Static) => {
            let [Arg::Text(value)] = args else {
                return None;
            };
            let supported = value.iter().copied().eq("classic".encode_utf16())
                || value.iter().copied().eq("module".encode_utf16())
                || value.iter().copied().eq("importmap".encode_utf16());
            Some(Return::Boolean(supported))
        }
        _ => None,
    }
}

impl crate::runtime::session::Session {
    pub(crate) fn element_value(
        &mut self,
        call: Invocation<'_>,
    ) -> Option<crate::bridge::service::Output> {
        use crate::bridge::service::*;
        let Invocation {
            interface,
            key,
            action,
            receiver,
            args,
            ..
        } = call;
        let interface = self.plan.name(interface);
        let key = self.plan.name(key);
        if interface == "DOMTokenList" {
            let node = *self.dom.graph.class_lists.get(&receiver)?;
            let value = self
                .dom
                .tree
                .class_list_invoke(node, key, action == Action::Set, args)?;
            return self.output(value);
        }
        if key == "classList" {
            let node = *self.dom.graph.nodes.get(&receiver)?;
            if action == Action::Set {
                let value = self.dom.tree.class_list_invoke(node, "value", true, args)?;
                return self.output(value);
            }
            return self.expose_class_list(node, receiver);
        }
        if key == "attributes" && interface == "Element" {
            let node = *self.dom.graph.nodes.get(&receiver)?;
            return self.expose_named_map(node, receiver);
        }
        if interface == "NamedNodeMap" {
            let elem = *self.dom.graph.named_maps.get(&receiver)?;
            let value = match key {
                "length" => Value::Number(self.dom.tree.attr_count(elem) as f64),
                "item" => {
                    let Argument::Index(i) = *args.first()? else {
                        return None;
                    };
                    self.dom
                        .tree
                        .materialize_attr(elem, i)
                        .map_or(Value::Null, Value::Node)
                }
                "getNamedItem" => self
                    .dom
                    .tree
                    .get_attr_node(elem, args.first()?.text()?)
                    .map_or(Value::Null, Value::Node),
                "getNamedItemNS" => {
                    let ns = match args.first()? {
                        Argument::Null => None,
                        Argument::Text(s) => Some(s.as_str()),
                        _ => return None,
                    };
                    self.dom
                        .tree
                        .get_attr_node_ns(elem, ns, args.get(1)?.text()?)
                        .map_or(Value::Null, Value::Node)
                }
                "setNamedItem" | "setNamedItemNS" => {
                    let Argument::Node(attr_id) = *args.first()? else {
                        return None;
                    };
                    match self.dom.tree.set_attr_node(elem, attr_id) {
                        Ok(old) => old.map_or(Value::Null, Value::Node),
                        Err(e) => Value::Throw(e),
                    }
                }
                "removeNamedItem" => {
                    match self.dom.tree.remove_named_item(elem, args.first()?.text()?) {
                        Ok(id) => Value::Node(id),
                        Err(e) => Value::Throw(e),
                    }
                }
                "removeNamedItemNS" => {
                    let ns = match args.first()? {
                        Argument::Null => None,
                        Argument::Text(s) => Some(s.as_str()),
                        _ => return None,
                    };
                    match self
                        .dom
                        .tree
                        .remove_named_item_ns(elem, ns, args.get(1)?.text()?)
                    {
                        Ok(id) => Value::Node(id),
                        Err(e) => Value::Throw(e),
                    }
                }
                _ => return None,
            };
            return self.output(value);
        }
        if key == "dataset" {
            let node = *self.dom.graph.nodes.get(&receiver)?;
            return self.expose_dataset(node, receiver);
        }
        None
    }
}

impl crate::runtime::dom::DomState {
    pub(crate) fn scroll_offset(&mut self, handle: u64, vertical: bool) -> Option<f64> {
        let node = *self.graph.nodes.get(&handle)?;
        let viewport = self.viewport(node);
        Some(self.tree.scroll_offset(node, viewport, vertical))
    }
    pub(crate) fn set_scroll_offset(
        &mut self,
        handle: u64,
        vertical: bool,
        value: f64,
    ) -> Option<()> {
        let node = *self.graph.nodes.get(&handle)?;
        let viewport = self.viewport(node);
        self.tree.set_scroll_offset(node, viewport, vertical, value);
        Some(())
    }
    pub(crate) fn attribute_names(&self, handle: u64) -> Option<Vec<String>> {
        let node = *self.graph.nodes.get(&handle)?;
        Some(self.tree.attribute_names(node))
    }
    pub(crate) fn has_class_list(&self, handle: u64) -> bool {
        self.graph.class_lists.contains_key(&handle)
    }
}
