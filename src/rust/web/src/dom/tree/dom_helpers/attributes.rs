//! Helpers for Node traversal/comparison, DOMTokenList, DOMStringMap,
//! namespaced attributes, and adjacent element/text insertion.
use super::super::{MutationKind, NodeId, NsAttr, Tree};
use crate::{
    primitives::exception::DomException,
    protocol::service::{Argument, ResultValue, ResultValue::*},
};

const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";
const XMLNS_NS: &str = "http://www.w3.org/2000/xmlns/";

pub(crate) fn dom_err(name: &str, message: impl Into<String>) -> DomException {
    DomException::new(message.into(), name.into())
}

pub(crate) fn valid_xml_name(name: &str) -> bool {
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

pub(crate) fn valid_attr_name(name: &str) -> bool {
    !name.is_empty()
        && !name
            .bytes()
            .any(|b| b.is_ascii_whitespace() || matches!(b, 0 | b'/' | b'=' | b'>' | b'"' | b'\''))
}

pub(crate) fn validate_qname(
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

pub(crate) fn has_hyphen_lower(key: &str) -> bool {
    let bytes = key.as_bytes();
    bytes
        .windows(2)
        .any(|w| w[0] == b'-' && w[1].is_ascii_lowercase())
}

pub(crate) fn camel_to_data_attr(key: &str) -> String {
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

pub(crate) fn data_attr_to_camel(attr: &str) -> Option<String> {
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

pub(crate) fn validate_token(token: &str) -> Result<(), DomException> {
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

    pub(crate) fn attr_ns_invoke(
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

    pub(crate) fn attr_value_any(&self, id: NodeId, name: &str) -> Option<&str> {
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

    pub(crate) fn remove_attr_any(&mut self, id: NodeId, name: &str) {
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

    pub(crate) fn insert_adjacent_node(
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

    pub(crate) fn node_normalize(&mut self, root: NodeId) {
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

    pub(crate) fn node_is_equal(&self, a: NodeId, b: NodeId) -> bool {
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

    pub(crate) fn node_compare_position(&self, a: NodeId, b: NodeId) -> u16 {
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

    pub(crate) fn lookup_namespace_uri(&self, id: NodeId, prefix: Option<&str>) -> Option<String> {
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

    pub(crate) fn lookup_prefix(&self, id: NodeId, ns: Option<&str>) -> Option<String> {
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

    pub(crate) fn is_default_namespace(&self, id: NodeId, ns: Option<&str>) -> bool {
        let normalized = ns.filter(|s| !s.is_empty());
        let found = self.lookup_namespace_uri(id, None);
        found.as_deref() == normalized
    }
}
