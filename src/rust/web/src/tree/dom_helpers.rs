//! Helpers for Node traversal/comparison, DOMTokenList, DOMStringMap,
//! namespaced attributes, and adjacent element/text insertion.
use super::{LiveNode, MutationKind, NodeId, NsAttr, Tree};
use crate::{
    exception::DomException,
    service::{Argument, ResultValue, ResultValue::*},
};
use std::collections::HashSet;

const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";
const XMLNS_NS: &str = "http://www.w3.org/2000/xmlns/";

fn dom_err(name: &str, message: impl Into<String>) -> DomException {
    DomException::new(message.into(), name.into())
}

fn valid_xml_name(name: &str) -> bool {
    let Some((&first, rest)) = name.as_bytes().split_first() else {
        return false;
    };
    let valid_start =
        !first.is_ascii() || first.is_ascii_alphabetic() || matches!(first, b':' | b'_');
    if !valid_start {
        return false;
    }
    rest.iter().all(|&b| {
        !b.is_ascii() || b.is_ascii_alphanumeric() || matches!(b, b':' | b'_' | b'.' | b'-')
    })
}

fn valid_attr_name(name: &str) -> bool {
    !name.is_empty()
        && !name
            .bytes()
            .any(|b| b.is_ascii_whitespace() || matches!(b, 0 | b'/' | b'=' | b'>' | b'"' | b'\''))
}

fn validate_qname(
    name: &str,
    namespace: Option<&str>,
) -> Result<(Option<String>, String), DomException> {
    if !valid_attr_name(name) {
        return Err(dom_err(
            "InvalidCharacterError",
            format!("'{name}' is not a valid attribute name."),
        ));
    }
    let (prefix, local) = match name.split_once(':') {
        Some((p, l)) => (Some(p), l),
        None => (None, name),
    };
    if prefix.is_some_and(str::is_empty) || local.is_empty() {
        return Err(dom_err(
            "InvalidCharacterError",
            format!("'{name}' is not a valid qualified name."),
        ));
    }
    let ns = namespace.filter(|s| !s.is_empty());
    if prefix.is_some() && ns.is_none() {
        return Err(dom_err(
            "NamespaceError",
            format!("Namespace is required for prefixed attribute '{name}'."),
        ));
    }
    if prefix == Some("xml") && ns != Some(XML_NS) {
        return Err(dom_err(
            "NamespaceError",
            "Prefix 'xml' must use the XML namespace.",
        ));
    }
    if (prefix == Some("xmlns") || name == "xmlns") != (ns == Some(XMLNS_NS)) {
        return Err(dom_err(
            "NamespaceError",
            "Attribute 'xmlns' must match the XMLNS namespace.",
        ));
    }
    Ok((prefix.map(str::to_owned), local.to_owned()))
}

fn has_hyphen_lower(key: &str) -> bool {
    let bytes = key.as_bytes();
    bytes
        .windows(2)
        .any(|w| w[0] == b'-' && w[1].is_ascii_lowercase())
}

fn camel_to_data_attr(key: &str) -> String {
    let mut out = String::with_capacity(key.len() + 8);
    out.push_str("data-");
    for ch in key.chars() {
        if ch.is_ascii_uppercase() {
            out.push('-');
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

fn data_attr_to_camel(attr: &str) -> Option<String> {
    let tail = attr.strip_prefix("data-")?;
    let mut out = String::with_capacity(tail.len());
    let mut chars = tail.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '-'
            && let Some(&next) = chars.peek()
            && next.is_ascii_lowercase()
        {
            out.push(next.to_ascii_uppercase());
            chars.next();
            continue;
        }
        out.push(ch);
    }
    Some(out)
}

fn validate_token(token: &str) -> Result<(), DomException> {
    if token.is_empty() {
        return Err(dom_err(
            "SyntaxError",
            "The token provided must not be empty.",
        ));
    }
    if token.bytes().any(|b| b.is_ascii_whitespace()) {
        return Err(dom_err(
            "InvalidCharacterError",
            format!("The token provided ('{token}') contains HTML space characters."),
        ));
    }
    Ok(())
}

impl Tree {
    pub fn attribute_names(&self, id: NodeId) -> Vec<String> {
        let node = &self[id];
        let mut names = Vec::with_capacity(node.attrs.len() + node.ns_attrs.len());
        for (k, _) in &node.attrs {
            names.push(k.clone());
        }
        for attr in &node.ns_attrs {
            names.push(attr.qualified());
        }
        names
    }

    pub(super) fn attr_ns_invoke(
        &mut self,
        id: NodeId,
        key: &str,
        args: &[Argument],
    ) -> Option<ResultValue> {
        let ns_opt = match args.first()? {
            Argument::Null => None,
            Argument::Text(s) if s.is_empty() => None,
            Argument::Text(s) => Some(s.as_str()),
            _ => return None,
        };
        match key {
            "getAttributeNS" | "hasAttributeNS" => {
                let local = args.get(1)?.text()?;
                let value = match ns_opt {
                    None => self[id].attr(local),
                    Some(ns) => self[id]
                        .ns_attrs
                        .iter()
                        .find(|a| a.namespace == ns && a.local == local)
                        .map(|a| a.value.as_str()),
                };
                Some(if key == "hasAttributeNS" {
                    Bool(value.is_some())
                } else {
                    value.map_or(Null, |s| Text(s.to_owned()))
                })
            }
            "removeAttributeNS" => {
                let local = args.get(1)?.text()?;
                match ns_opt {
                    None => self.set_attr(id, local, None),
                    Some(ns) => {
                        if let Some(pos) = self[id]
                            .ns_attrs
                            .iter()
                            .position(|a| a.namespace == ns && a.local == local)
                        {
                            let removed = self[id].ns_attrs.remove(pos);
                            if self.collecting {
                                self.record(
                                    id,
                                    MutationKind::Attributes {
                                        name: removed.local.clone(),
                                        old_value: Some(removed.value),
                                    },
                                );
                            }
                            self.detach_attr_node(id, ns, &removed.local);
                            self.invalidate_style(id);
                            self.attributes = self.attributes.wrapping_add(1);
                        }
                    }
                }
                Some(Undefined)
            }
            "setAttributeNS" => {
                let name = args.get(1)?.text()?;
                let value = args.get(2)?.text()?;
                let (prefix, local) = match validate_qname(name, ns_opt) {
                    Ok(pair) => pair,
                    Err(e) => return Some(Throw(e)),
                };
                match ns_opt {
                    None => {
                        self.set_attr(id, &local, Some(value));
                    }
                    Some(ns) => {
                        let ns = ns.to_owned();
                        let index = self[id]
                            .ns_attrs
                            .iter()
                            .position(|a| a.namespace == ns && a.local == local);
                        if self.collecting {
                            let old_value = index.map(|i| self[id].ns_attrs[i].value.clone());
                            self.record(
                                id,
                                MutationKind::Attributes {
                                    name: local.clone(),
                                    old_value,
                                },
                            );
                        }
                        if let Some(i) = index {
                            self[id].ns_attrs[i].value = value.to_owned();
                            self[id].ns_attrs[i].prefix = prefix.clone();
                            self.sync_attr_node(id, &ns, &local, value);
                            if let Some(attr_id) = self.find_attr_node(id, &ns, &local) {
                                self[attr_id].prefix = prefix;
                            }
                        } else {
                            self[id].ns_attrs.push(NsAttr {
                                namespace: ns,
                                prefix,
                                local,
                                value: value.to_owned(),
                            });
                        }
                        self.invalidate_style(id);
                        self.attributes = self.attributes.wrapping_add(1);
                    }
                }
                Some(Undefined)
            }
            _ => None,
        }
    }

    pub(super) fn attr_value_any(&self, id: NodeId, name: &str) -> Option<&str> {
        self[id].attr(name).or_else(|| {
            self[id]
                .ns_attrs
                .iter()
                .find(|a| match &a.prefix {
                    Some(p) => {
                        name.len() == p.len() + 1 + a.local.len()
                            && name.starts_with(p.as_str())
                            && name.as_bytes()[p.len()] == b':'
                            && name.ends_with(a.local.as_str())
                    }
                    None => name == a.local,
                })
                .map(|a| a.value.as_str())
        })
    }

    pub(super) fn remove_attr_any(&mut self, id: NodeId, name: &str) {
        if self[id].attr(name).is_some() {
            self.set_attr(id, name, None);
            return;
        }
        if let Some(pos) = self[id].ns_attrs.iter().position(|a| a.qualified() == name) {
            let removed = self[id].ns_attrs.remove(pos);
            if self.collecting {
                self.record(
                    id,
                    MutationKind::Attributes {
                        name: removed.local.clone(),
                        old_value: Some(removed.value),
                    },
                );
            }
            self.detach_attr_node(id, &removed.namespace, &removed.local);
            self.invalidate_style(id);
            self.attributes = self.attributes.wrapping_add(1);
        }
    }

    pub(super) fn insert_adjacent_node(
        &mut self,
        id: NodeId,
        position: &str,
        node_to_insert: NodeId,
        method: &str,
    ) -> Result<Option<NodeId>, DomException> {
        let pos = position.to_ascii_lowercase();
        let target = match pos.as_str() {
            "beforebegin" => {
                let Some(parent) = self[id].parent else {
                    return Ok(None);
                };
                self.mutate(
                    parent,
                    "insertBefore",
                    &[Argument::Node(node_to_insert), Argument::Node(id)],
                )?;
                return Ok(Some(node_to_insert));
            }
            "afterbegin" => {
                let first = self[id].children.first().copied();
                let args = match first {
                    Some(f) => vec![Argument::Node(node_to_insert), Argument::Node(f)],
                    None => vec![Argument::Node(node_to_insert), Argument::Null],
                };
                self.mutate(id, "insertBefore", &args)?;
                return Ok(Some(node_to_insert));
            }
            "beforeend" => {
                self.mutate(id, "appendChild", &[Argument::Node(node_to_insert)])?;
                return Ok(Some(node_to_insert));
            }
            "afterend" => {
                let Some(parent) = self[id].parent else {
                    return Ok(None);
                };
                let next = self[parent].children.get(self[id].position + 1).copied();
                let args = match next {
                    Some(n) => vec![Argument::Node(node_to_insert), Argument::Node(n)],
                    None => vec![Argument::Node(node_to_insert), Argument::Null],
                };
                self.mutate(parent, "insertBefore", &args)?;
                return Ok(Some(node_to_insert));
            }
            _ => {
                return Err(dom_err(
                    "SyntaxError",
                    format!(
                        "Failed to execute '{method}' on 'Element': The value provided ('{position}') is not one of 'beforeBegin', 'afterBegin', 'beforeEnd', or 'afterEnd'."
                    ),
                ));
            }
        };
        #[allow(unreachable_code)]
        Ok(target)
    }

    pub(super) fn node_normalize(&mut self, root: NodeId) {
        let mut stack = vec![root];
        while let Some(parent) = stack.pop() {
            if !matches!(self[parent].kind, 1 | 9 | 11) {
                continue;
            }
            let mut i = 0;
            while i < self[parent].children.len() {
                let child = self[parent].children[i];
                if self[child].kind == 3 {
                    if self[child].text.is_empty() {
                        self.mutate(parent, "removeChild", &[Argument::Node(child)])
                            .ok();
                        continue;
                    }
                    let mut combined = self[child].text.clone();
                    let mut absorbed = Vec::new();
                    let mut j = i + 1;
                    while j < self[parent].children.len() {
                        let next = self[parent].children[j];
                        if self[next].kind != 3 {
                            break;
                        }
                        combined.push_str(&self[next].text);
                        absorbed.push(next);
                        j += 1;
                    }
                    if !absorbed.is_empty() {
                        self.replace_text(child, &combined);
                        for extra in absorbed {
                            self.mutate(parent, "removeChild", &[Argument::Node(extra)])
                                .ok();
                        }
                    }
                }
                i += 1;
            }
            let children = self[parent].children.clone();
            stack.extend(children.into_iter().rev());
        }
    }

    pub(super) fn node_is_equal(&self, a: NodeId, b: NodeId) -> bool {
        let mut stack = vec![(a, b)];
        while let Some((x, y)) = stack.pop() {
            let nx = &self[x];
            let ny = &self[y];
            if nx.kind != ny.kind || nx.children.len() != ny.children.len() {
                return false;
            }
            match nx.kind {
                10 if nx.name != ny.name => return false,
                2 => {
                    if nx.namespace != ny.namespace
                        || nx.prefix != ny.prefix
                        || nx.name != ny.name
                        || nx.text != ny.text
                    {
                        return false;
                    }
                }
                1 => {
                    if nx.namespace != ny.namespace
                        || nx.prefix != ny.prefix
                        || nx.name != ny.name
                        || nx.attrs.len() != ny.attrs.len()
                        || nx.ns_attrs.len() != ny.ns_attrs.len()
                    {
                        return false;
                    }
                    if !nx
                        .attrs
                        .iter()
                        .all(|(k, v)| ny.attrs.iter().any(|(ok, ov)| ok == k && ov == v))
                    {
                        return false;
                    }
                    if !nx.ns_attrs.iter().all(|a| ny.ns_attrs.contains(a)) {
                        return false;
                    }
                }
                3 | 8 if nx.text != ny.text => return false,
                _ => {}
            }
            for (&cx, &cy) in nx.children.iter().zip(&ny.children) {
                stack.push((cx, cy));
            }
        }
        true
    }

    pub(super) fn node_compare_position(&self, a: NodeId, b: NodeId) -> u16 {
        const DISCONNECTED: u16 = 1;
        const PRECEDING: u16 = 2;
        const FOLLOWING: u16 = 4;
        const CONTAINS: u16 = 8;
        const CONTAINED_BY: u16 = 16;
        const IMPL_SPECIFIC: u16 = 32;

        if a == b {
            return 0;
        }
        let path_a: Vec<NodeId> = std::iter::successors(Some(a), |&n| self[n].parent).collect();
        let path_b: Vec<NodeId> = std::iter::successors(Some(b), |&n| self[n].parent).collect();
        if path_a.last() != path_b.last() {
            let order = if self.compare_disconnected(a, b) {
                PRECEDING
            } else {
                FOLLOWING
            };
            return DISCONNECTED | IMPL_SPECIFIC | order;
        }
        if path_a.contains(&b) {
            return CONTAINS | PRECEDING;
        }
        if path_b.contains(&a) {
            return CONTAINED_BY | FOLLOWING;
        }
        let mut ia = path_a.len();
        let mut ib = path_b.len();
        while ia > 0 && ib > 0 && path_a[ia - 1] == path_b[ib - 1] {
            ia -= 1;
            ib -= 1;
        }
        let pos_a = self[path_a[ia - 1]].position;
        let pos_b = self[path_b[ib - 1]].position;
        if pos_a < pos_b { FOLLOWING } else { PRECEDING }
    }

    fn element_for_ns_lookup(&self, id: NodeId) -> Option<NodeId> {
        match self[id].kind {
            1 => Some(id),
            9 => self.element(id),
            10 | 11 => None,
            _ => self[id].parent.filter(|&p| self[p].kind == 1),
        }
    }

    pub(super) fn lookup_namespace_uri(&self, id: NodeId, prefix: Option<&str>) -> Option<String> {
        let prefix = prefix.filter(|p| !p.is_empty());
        let start = self.element_for_ns_lookup(id)?;
        let mut current = Some(start);
        while let Some(elem) = current {
            let node = &self[elem];
            if !node.namespace.is_empty() && node.prefix.as_deref() == prefix {
                return Some(node.namespace.clone());
            }
            if let Some(p) = prefix {
                if let Some(attr) = node.ns_attrs.iter().find(|a| {
                    a.namespace == XMLNS_NS && a.prefix.as_deref() == Some("xmlns") && a.local == p
                }) {
                    return (!attr.value.is_empty()).then(|| attr.value.clone());
                }
                let qname = format!("xmlns:{p}");
                if let Some(val) = node.attr(&qname) {
                    return (!val.is_empty()).then(|| val.to_owned());
                }
            } else {
                if let Some(attr) = node
                    .ns_attrs
                    .iter()
                    .find(|a| a.namespace == XMLNS_NS && a.prefix.is_none() && a.local == "xmlns")
                {
                    return (!attr.value.is_empty()).then(|| attr.value.clone());
                }
                if let Some(val) = node.attr("xmlns") {
                    return (!val.is_empty()).then(|| val.to_owned());
                }
            }
            current = node.parent.filter(|&p| self[p].kind == 1);
        }
        None
    }

    pub(super) fn lookup_prefix(&self, id: NodeId, ns: Option<&str>) -> Option<String> {
        let ns = ns.filter(|s| !s.is_empty())?;
        let start = self.element_for_ns_lookup(id)?;
        let mut current = Some(start);
        while let Some(elem) = current {
            let node = &self[elem];
            if node.namespace == ns
                && let Some(prefix) = &node.prefix
            {
                return Some(prefix.clone());
            }
            for attr in &node.ns_attrs {
                if attr.namespace == XMLNS_NS
                    && attr.prefix.as_deref() == Some("xmlns")
                    && attr.value == ns
                {
                    return Some(attr.local.clone());
                }
            }
            for (k, v) in &node.attrs {
                if v == ns
                    && let Some(local) = k.strip_prefix("xmlns:")
                    && !local.is_empty()
                {
                    return Some(local.to_owned());
                }
            }
            current = node.parent.filter(|&p| self[p].kind == 1);
        }
        None
    }

    pub(super) fn is_default_namespace(&self, id: NodeId, ns: Option<&str>) -> bool {
        let normalized = ns.filter(|s| !s.is_empty());
        let found = self.lookup_namespace_uri(id, None);
        found.as_deref() == normalized
    }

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

    pub(super) fn alloc_text(&mut self, doc: NodeId, text: &str) -> NodeId {
        self.allocate(LiveNode::new(doc, 3, "#text", text))
    }

    pub fn attr_count(&self, elem: NodeId) -> usize {
        self[elem].attrs.len() + self[elem].ns_attrs.len()
    }

    fn find_attr_node(&self, elem: NodeId, ns: &str, local: &str) -> Option<NodeId> {
        self.attr_nodes.get(&elem)?.iter().copied().find(|&id| {
            let a = &self[id];
            a.namespace == ns && a.name == local
        })
    }

    pub(super) fn sync_attr_node(&mut self, elem: NodeId, ns: &str, local: &str, value: &str) {
        if let Some(attr_id) = self.find_attr_node(elem, ns, local) {
            value.clone_into(&mut self[attr_id].text);
        }
    }

    pub(super) fn detach_attr_node(&mut self, elem: NodeId, ns: &str, local: &str) {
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
        let lookup = if self[elem].namespace == super::HTML {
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

#[cfg(test)]
mod attr_tests {
    use super::*;

    #[test]
    fn attr_nodes_sync_replace_and_reject_in_use() {
        let mut tree = Tree::default();
        let doc = tree.create_html_document(None);
        let el = tree
            .create(doc, "createElement", &[Argument::Text("div".into())])
            .unwrap();
        let el2 = tree
            .create(doc, "createElement", &[Argument::Text("span".into())])
            .unwrap();
        tree.set_attr(el, "id", Some("v1"));
        let a = tree.get_attr_node(el, "ID").unwrap();
        assert_eq!(tree[a].name, "id");
        assert_eq!(tree[a].text, "v1");
        assert_eq!(tree[a].owner_element, Some(el));
        tree.set_attr_node_value(a, "v2");
        assert_eq!(tree[el].attr("id"), Some("v2"));
        tree.set_attr(el, "id", Some("v3"));
        assert_eq!(tree[a].text, "v3");
        assert_eq!(
            tree.set_attr_node(el2, a).unwrap_err().name(),
            "InUseAttributeError"
        );
        assert_eq!(tree.set_attr_node(el, a).unwrap(), Some(a));
        let a2 = tree.create_attribute(doc, "ID").unwrap();
        let replaced = tree.set_attr_node(el, a2).unwrap();
        assert_eq!(replaced, Some(a));
        assert_eq!(tree[a].owner_element, None);
        assert_eq!(tree[a].text, "v3");
        assert_eq!(tree[a2].owner_element, Some(el));
        assert_eq!(
            tree.remove_attr_node(el, a).unwrap_err().name(),
            "NotFoundError"
        );
        let ns_a = tree
            .create_attribute_ns(doc, Some("http://example.com/ns"), "p:foo")
            .unwrap();
        tree.set_attr_node_value(ns_a, "nsv");
        assert_eq!(tree.set_attr_node(el, ns_a).unwrap(), None);
        assert_eq!(
            tree.get_attr_node_ns(el, Some("http://example.com/ns"), "foo"),
            Some(ns_a)
        );
        assert_eq!(
            tree.remove_named_item_ns(el, Some("http://example.com/ns"), "foo")
                .unwrap(),
            ns_a
        );
        assert_eq!(tree[ns_a].owner_element, None);
        assert_eq!(
            tree.create_attribute(doc, "a b").unwrap_err().name(),
            "InvalidCharacterError"
        );
    }
}
