use super::super::{HTML, LiveNode, MutationKind, NodeId, NsAttr, Tree};
use super::attributes::*;
use crate::primitives::exception::DomException;
use crate::protocol::service::{Argument, ResultValue, ResultValue::*};
use std::collections::HashSet;
impl Tree {
    pub fn class_tokens(&self, id: NodeId) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        if let Some(raw) = self[id].attr("class") {
            for token in raw.split_ascii_whitespace() {
                if seen.insert(token) {
                    out.push(token.to_owned());
                }
            }
        }
        out
    }

    pub fn class_list_invoke(
        &mut self,
        id: NodeId,
        key: &str,
        write: bool,
        args: &[Argument],
    ) -> Option<ResultValue> {
        if !self.contains_id(id) {
            return None;
        }
        match key {
            "length" => Some(Number(self.class_tokens(id).len() as f64)),
            "value" if write => {
                self.set_attr(id, "class", Some(args.first()?.text()?));
                Some(Undefined)
            }
            "value" | "toString" => {
                Some(Text(self[id].attr("class").unwrap_or_default().to_owned()))
            }
            "item" => {
                let Argument::Index(index) = *args.first()? else {
                    return None;
                };
                Some(
                    self.class_tokens(id)
                        .into_iter()
                        .nth(index as usize)
                        .map_or(Null, Text),
                )
            }
            "contains" => {
                let needle = args.first()?.text()?;
                let found = self[id]
                    .attr("class")
                    .is_some_and(|raw| raw.split_ascii_whitespace().any(|t| t == needle));
                Some(Bool(found))
            }
            "add" => {
                let mut inputs = Vec::with_capacity(args.len());
                for arg in args {
                    let token = arg.text()?;
                    if let Err(err) = validate_token(token) {
                        return Some(Throw(err));
                    }
                    inputs.push(token);
                }
                let mut tokens = self.class_tokens(id);
                for token in inputs {
                    if !tokens.iter().any(|t| t == token) {
                        tokens.push(token.to_owned());
                    }
                }
                if !tokens.is_empty() || self[id].attr("class").is_some() {
                    let joined = tokens.join(" ");
                    self.set_attr(id, "class", Some(&joined));
                }
                Some(Undefined)
            }
            "remove" => {
                let mut inputs = Vec::with_capacity(args.len());
                for arg in args {
                    let token = arg.text()?;
                    if let Err(err) = validate_token(token) {
                        return Some(Throw(err));
                    }
                    inputs.push(token);
                }
                let mut tokens = self.class_tokens(id);
                tokens.retain(|t| !inputs.contains(&t.as_str()));
                if self[id].attr("class").is_some() {
                    let joined = tokens.join(" ");
                    self.set_attr(id, "class", Some(&joined));
                }
                Some(Undefined)
            }
            "toggle" => {
                let token = args.first()?.text()?;
                if let Err(err) = validate_token(token) {
                    return Some(Throw(err));
                }
                let force = match args.get(1) {
                    Some(Argument::Bool(flag)) => Some(*flag),
                    _ => None,
                };
                let mut tokens = self.class_tokens(id);
                let present = tokens.iter().any(|t| t == token);
                let result = match (present, force) {
                    (true, Some(true)) => true,
                    (true, _) => {
                        tokens.retain(|t| t != token);
                        false
                    }
                    (false, Some(false)) => false,
                    (false, _) => {
                        tokens.push(token.to_owned());
                        true
                    }
                };
                let joined = tokens.join(" ");
                self.set_attr(id, "class", Some(&joined));
                Some(Bool(result))
            }
            "replace" => {
                let token = args.first()?.text()?;
                let new_token = args.get(1)?.text()?;
                if let Err(err) = validate_token(token).and_then(|()| validate_token(new_token)) {
                    return Some(Throw(err));
                }
                let mut tokens = self.class_tokens(id);
                let Some(pos) = tokens.iter().position(|t| t == token) else {
                    return Some(Bool(false));
                };
                if token != new_token {
                    if let Some(existing) = tokens.iter().position(|t| t == new_token) {
                        let first = pos.min(existing);
                        let second = pos.max(existing);
                        tokens[first] = new_token.to_owned();
                        tokens.remove(second);
                    } else {
                        tokens[pos] = new_token.to_owned();
                    }
                }
                let joined = tokens.join(" ");
                self.set_attr(id, "class", Some(&joined));
                Some(Bool(true))
            }
            _ => None,
        }
    }

    pub fn dataset_get(&self, id: NodeId, key: &str) -> Option<String> {
        if has_hyphen_lower(key) {
            return None;
        }
        let attr = camel_to_data_attr(key);
        self[id].attr(&attr).map(str::to_owned)
    }

    pub fn dataset_set(&mut self, id: NodeId, key: &str, value: &str) -> Result<(), DomException> {
        if has_hyphen_lower(key) {
            return Err(dom_err(
                "SyntaxError",
                format!(
                    "Failed to set a named property '{key}' on 'DOMStringMap': '{key}' is not a valid property name."
                ),
            ));
        }
        let attr = camel_to_data_attr(key);
        if !valid_xml_name(&attr) || !valid_attr_name(&attr) {
            return Err(dom_err(
                "InvalidCharacterError",
                format!(
                    "Failed to set a named property '{key}' on 'DOMStringMap': '{attr}' is not a valid attribute name."
                ),
            ));
        }
        self.set_attr(id, &attr, Some(value));
        Ok(())
    }

    pub fn dataset_delete(&mut self, id: NodeId, key: &str) {
        if has_hyphen_lower(key) {
            return;
        }
        let attr = camel_to_data_attr(key);
        self.set_attr(id, &attr, None);
    }

    pub fn dataset_keys(&self, id: NodeId) -> Vec<String> {
        self[id]
            .attrs
            .iter()
            .filter_map(|(k, _)| data_attr_to_camel(k))
            .collect()
    }

    pub(crate) fn alloc_text(&mut self, doc: NodeId, text: &str) -> NodeId {
        self.allocate(LiveNode::new(doc, 3, "#text", text))
    }

    pub fn attr_count(&self, elem: NodeId) -> usize {
        self[elem].attrs.len() + self[elem].ns_attrs.len()
    }

    pub(crate) fn find_attr_node(&self, elem: NodeId, ns: &str, local: &str) -> Option<NodeId> {
        self.attr_nodes.get(&elem)?.iter().copied().find(|&id| {
            let a = &self[id];
            a.namespace == ns && a.name == local
        })
    }

    pub(crate) fn sync_attr_node(&mut self, elem: NodeId, ns: &str, local: &str, value: &str) {
        if let Some(attr_id) = self.find_attr_node(elem, ns, local) {
            value.clone_into(&mut self[attr_id].text);
        }
    }

    pub(crate) fn detach_attr_node(&mut self, elem: NodeId, ns: &str, local: &str) {
        let Some(pos) = self.attr_nodes.get(&elem).and_then(|list| {
            list.iter().position(|&id| {
                let a = &self[id];
                a.namespace == ns && a.name == local
            })
        }) else {
            return;
        };
        let (attr_id, empty) = {
            let list = self
                .attr_nodes
                .get_mut(&elem)
                .expect("attr_nodes entry exists");
            let attr_id = list.remove(pos);
            (attr_id, list.is_empty())
        };
        if empty {
            self.attr_nodes.remove(&elem);
        }
        self[attr_id].owner_element = None;
        self.moved.push(attr_id);
    }

    fn materialize_attr_by_parts(
        &mut self,
        elem: NodeId,
        ns: &str,
        prefix: Option<&str>,
        local: &str,
        value: &str,
    ) -> NodeId {
        if let Some(existing) = self.find_attr_node(elem, ns, local) {
            return existing;
        }
        let doc = self[elem].document;
        let mut node = LiveNode::new(doc, 2, local, value);
        node.namespace = ns.to_owned();
        node.prefix = prefix.map(str::to_owned);
        node.owner_element = Some(elem);
        let id = self.allocate(node);
        self.attr_nodes.entry(elem).or_default().push(id);
        id
    }

    pub fn materialize_attr(&mut self, elem: NodeId, index: u32) -> Option<NodeId> {
        let idx = index as usize;
        let node = &self[elem];
        if let Some((k, v)) = node.attrs.get(idx) {
            let (k, v) = (k.clone(), v.clone());
            return Some(self.materialize_attr_by_parts(elem, "", None, &k, &v));
        }
        let ns_idx = idx.checked_sub(node.attrs.len())?;
        let attr = node.ns_attrs.get(ns_idx)?.clone();
        Some(self.materialize_attr_by_parts(
            elem,
            &attr.namespace,
            attr.prefix.as_deref(),
            &attr.local,
            &attr.value,
        ))
    }

    pub fn create_attribute(
        &mut self,
        doc: NodeId,
        local_name: &str,
    ) -> Result<NodeId, DomException> {
        if !valid_attr_name(local_name) {
            return Err(dom_err(
                "InvalidCharacterError",
                format!(
                    "Failed to execute 'createAttribute' on 'Document': The name provided ('{local_name}') is not a valid name."
                ),
            ));
        }
        let name = local_name.to_ascii_lowercase();
        let mut node = LiveNode::new(doc, 2, &name, "");
        node.namespace = String::new();
        Ok(self.allocate(node))
    }

    pub fn create_attribute_ns(
        &mut self,
        doc: NodeId,
        namespace: Option<&str>,
        qname: &str,
    ) -> Result<NodeId, DomException> {
        let (prefix, local) = validate_qname(qname, namespace)?;
        let ns = namespace.unwrap_or_default();
        let mut node = LiveNode::new(doc, 2, &local, "");
        node.namespace = ns.to_owned();
        node.prefix = prefix;
        Ok(self.allocate(node))
    }

    pub fn get_attr_node(&mut self, elem: NodeId, raw_name: &str) -> Option<NodeId> {
        let lookup = if self[elem].namespace == HTML {
            raw_name.to_ascii_lowercase()
        } else {
            raw_name.to_owned()
        };
        if let Some((_, v)) = self[elem].attrs.iter().find(|(k, _)| k == &lookup) {
            let v = v.clone();
            return Some(self.materialize_attr_by_parts(elem, "", None, &lookup, &v));
        }
        let found = self[elem]
            .ns_attrs
            .iter()
            .find(|a| a.qualified() == raw_name || a.qualified() == lookup)
            .cloned()?;
        Some(self.materialize_attr_by_parts(
            elem,
            &found.namespace,
            found.prefix.as_deref(),
            &found.local,
            &found.value,
        ))
    }

    pub fn get_attr_node_ns(
        &mut self,
        elem: NodeId,
        namespace: Option<&str>,
        local: &str,
    ) -> Option<NodeId> {
        let ns = namespace.unwrap_or_default();
        if ns.is_empty() {
            let v = self[elem].attr(local)?.to_owned();
            return Some(self.materialize_attr_by_parts(elem, "", None, local, &v));
        }
        let found = self[elem]
            .ns_attrs
            .iter()
            .find(|a| a.namespace == ns && a.local == local)
            .cloned()?;
        Some(self.materialize_attr_by_parts(
            elem,
            &found.namespace,
            found.prefix.as_deref(),
            &found.local,
            &found.value,
        ))
    }

    pub fn set_attr_node(
        &mut self,
        elem: NodeId,
        attr_id: NodeId,
    ) -> Result<Option<NodeId>, DomException> {
        if self[attr_id].kind != 2 {
            return Err(dom_err("TypeError", "Expected an Attr node."));
        }
        if let Some(owner) = self[attr_id].owner_element {
            if owner == elem {
                return Ok(Some(attr_id));
            }
            return Err(dom_err(
                "InUseAttributeError",
                "The attribute is already in use by another element.",
            ));
        }
        let ns = self[attr_id].namespace.clone();
        let prefix = self[attr_id].prefix.clone();
        let local = self[attr_id].name.clone();
        let value = self[attr_id].text.clone();
        let old = if ns.is_empty() {
            if let Some(old_val) = self[elem].attr(&local).map(str::to_owned) {
                let old_id = if let Some(existing) = self.find_attr_node(elem, "", &local) {
                    self.detach_attr_node(elem, "", &local);
                    existing
                } else {
                    let mut detached = LiveNode::new(self[elem].document, 2, &local, &old_val);
                    detached.namespace = String::new();
                    self.allocate(detached)
                };
                self.set_attr(elem, &local, Some(&value));
                Some(old_id)
            } else {
                self.set_attr(elem, &local, Some(&value));
                None
            }
        } else {
            let idx = self[elem]
                .ns_attrs
                .iter()
                .position(|a| a.namespace == ns && a.local == local);
            if let Some(i) = idx {
                let old_attr = self[elem].ns_attrs[i].clone();
                let old_id = if let Some(existing) = self.find_attr_node(elem, &ns, &local) {
                    self.detach_attr_node(elem, &ns, &local);
                    existing
                } else {
                    let mut detached =
                        LiveNode::new(self[elem].document, 2, &old_attr.local, &old_attr.value);
                    detached.namespace = old_attr.namespace;
                    detached.prefix = old_attr.prefix;
                    self.allocate(detached)
                };
                if self.collecting {
                    self.record(
                        elem,
                        MutationKind::Attributes {
                            name: local.clone(),
                            old_value: Some(old_attr.value),
                        },
                    );
                }
                self[elem].ns_attrs[i].value = value;
                self[elem].ns_attrs[i].prefix = prefix;
                self.invalidate_style(elem);
                self.attributes = self.attributes.wrapping_add(1);
                Some(old_id)
            } else {
                if self.collecting {
                    self.record(
                        elem,
                        MutationKind::Attributes {
                            name: local.clone(),
                            old_value: None,
                        },
                    );
                }
                self[elem].ns_attrs.push(NsAttr {
                    namespace: ns,
                    prefix,
                    local,
                    value,
                });
                self.invalidate_style(elem);
                self.attributes = self.attributes.wrapping_add(1);
                None
            }
        };
        self[attr_id].owner_element = Some(elem);
        self[attr_id].document = self[elem].document;
        self.attr_nodes.entry(elem).or_default().push(attr_id);
        self.moved.push(attr_id);
        Ok(old)
    }

    pub fn remove_attr_node(
        &mut self,
        elem: NodeId,
        attr_id: NodeId,
    ) -> Result<NodeId, DomException> {
        if self[attr_id].owner_element != Some(elem) {
            return Err(dom_err(
                "NotFoundError",
                "The node provided is owned by another element.",
            ));
        }
        let ns = self[attr_id].namespace.clone();
        let local = self[attr_id].name.clone();
        if ns.is_empty() {
            self.set_attr(elem, &local, None);
        } else if let Some(pos) = self[elem]
            .ns_attrs
            .iter()
            .position(|a| a.namespace == ns && a.local == local)
        {
            let removed = self[elem].ns_attrs.remove(pos);
            if self.collecting {
                self.record(
                    elem,
                    MutationKind::Attributes {
                        name: removed.local,
                        old_value: Some(removed.value),
                    },
                );
            }
            self.detach_attr_node(elem, &ns, &local);
            self.invalidate_style(elem);
            self.attributes = self.attributes.wrapping_add(1);
        }
        Ok(attr_id)
    }

    pub fn remove_named_item(
        &mut self,
        elem: NodeId,
        raw_name: &str,
    ) -> Result<NodeId, DomException> {
        let Some(attr_id) = self.get_attr_node(elem, raw_name) else {
            return Err(dom_err(
                "NotFoundError",
                format!("No item with name '{raw_name}' was found."),
            ));
        };
        self.remove_attr_node(elem, attr_id)
    }

    pub fn remove_named_item_ns(
        &mut self,
        elem: NodeId,
        namespace: Option<&str>,
        local: &str,
    ) -> Result<NodeId, DomException> {
        let Some(attr_id) = self.get_attr_node_ns(elem, namespace, local) else {
            return Err(dom_err(
                "NotFoundError",
                format!("No item with local name '{local}' was found."),
            ));
        };
        self.remove_attr_node(elem, attr_id)
    }

    pub fn set_attr_node_value(&mut self, attr_id: NodeId, value: &str) {
        value.clone_into(&mut self[attr_id].text);
        let Some(elem) = self[attr_id].owner_element else {
            return;
        };
        let ns = self[attr_id].namespace.clone();
        let local = self[attr_id].name.clone();
        if ns.is_empty() {
            self.set_attr(elem, &local, Some(value));
        } else if let Some(i) = self[elem]
            .ns_attrs
            .iter()
            .position(|a| a.namespace == ns && a.local == local)
        {
            if self.collecting {
                let old_value = Some(self[elem].ns_attrs[i].value.clone());
                self.record(
                    elem,
                    MutationKind::Attributes {
                        name: local,
                        old_value,
                    },
                );
            }
            value.clone_into(&mut self[elem].ns_attrs[i].value);
            self.invalidate_style(elem);
            self.attributes = self.attributes.wrapping_add(1);
        }
    }
}
