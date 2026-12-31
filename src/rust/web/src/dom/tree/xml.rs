//! Minimal XML 1.0 + Namespaces parser for `DOMParser.parseFromString` and
//! namespace-aware serializer for `XMLSerializer.serializeToString`.
use super::{
    HTML, LiveNode, NodeId, NsAttr, Tree,
    arena::Document,
    html::{decode_char_ref, is_void},
};
use std::collections::HashMap;

const XMLNS: &str = "http://www.w3.org/2000/xmlns/";
const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";

fn is_name_start(ch: char) -> bool {
    ch.is_ascii_alphabetic()
        || ch == '_'
        || ch == ':'
        || ('\u{C0}'..='\u{D6}').contains(&ch)
        || ('\u{D8}'..='\u{F6}').contains(&ch)
        || ('\u{F8}'..='\u{2FF}').contains(&ch)
        || ('\u{370}'..='\u{37D}').contains(&ch)
        || ('\u{37F}'..='\u{1FFF}').contains(&ch)
        || ('\u{200C}'..='\u{200D}').contains(&ch)
        || ('\u{2070}'..='\u{218F}').contains(&ch)
        || ('\u{2C00}'..='\u{2FEF}').contains(&ch)
        || ('\u{3001}'..='\u{D7FF}').contains(&ch)
        || ('\u{F900}'..='\u{FDCF}').contains(&ch)
        || ('\u{FDF0}'..='\u{FFFD}').contains(&ch)
        || ('\u{10000}'..='\u{EFFFF}').contains(&ch)
}

fn is_name_char(ch: char) -> bool {
    is_name_start(ch)
        || ch.is_ascii_digit()
        || matches!(ch, '-' | '.' | '\u{B7}')
        || ('\u{0300}'..='\u{036F}').contains(&ch)
        || ('\u{203F}'..='\u{2040}').contains(&ch)
}

fn decode_xml_text(input: &str) -> Result<String, &'static str> {
    if !input.contains('&') {
        return Ok(input.to_owned());
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 1..];
        let Some(semi) = after.find(';') else {
            return Err("Unterminated entity reference.");
        };
        let entity = &after[..semi];
        if entity.is_empty() {
            return Err("Empty entity reference.");
        }
        let ch = if entity.starts_with('#') {
            decode_char_ref(entity).ok_or("Invalid character reference.")?
        } else {
            match entity {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                _ => return Err("Undefined entity reference."),
            }
        };
        out.push(ch);
        rest = &after[semi + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

struct XmlScope {
    default_ns: String,
    prefixes: HashMap<String, String>,
}

impl Default for XmlScope {
    fn default() -> Self {
        let mut prefixes = HashMap::new();
        prefixes.insert("xml".into(), XML_NS.into());
        prefixes.insert("xmlns".into(), XMLNS.into());
        Self {
            default_ns: String::new(),
            prefixes,
        }
    }
}

struct XmlParser<'a> {
    input: &'a str,
    pos: usize,
    doc: NodeId,
    scopes: Vec<XmlScope>,
    stack: Vec<(NodeId, String)>, // (node_id, raw_qname)
    root_elem: Option<NodeId>,
    saw_root: bool,
}

impl<'a> XmlParser<'a> {
    fn new(input: &'a str, doc: NodeId) -> Self {
        let input = input.strip_prefix('\u{feff}').unwrap_or(input);
        Self {
            input,
            pos: 0,
            doc,
            scopes: vec![XmlScope::default()],
            stack: Vec::new(),
            root_elem: None,
            saw_root: false,
        }
    }

    fn rest(&self) -> &'a str {
        &self.input[self.pos..]
    }

    fn skip_ws(&mut self) {
        let trimmed = self.rest().trim_start_matches([' ', '\t', '\n', '\r']);
        self.pos = self.input.len() - trimmed.len();
    }

    fn parse_name(&mut self) -> Result<&'a str, &'static str> {
        let start = self.pos;
        let mut chars = self.rest().chars();
        let Some(first) = chars.next() else {
            return Err("Unexpected end of input while reading name.");
        };
        if !is_name_start(first) {
            return Err("Invalid XML name.");
        }
        let mut end = start + first.len_utf8();
        for ch in chars {
            if !is_name_char(ch) {
                break;
            }
            end += ch.len_utf8();
        }
        self.pos = end;
        Ok(&self.input[start..end])
    }

    fn parse_attr_value(&mut self) -> Result<String, &'static str> {
        let quote = self
            .rest()
            .chars()
            .next()
            .filter(|&c| c == '"' || c == '\'')
            .ok_or("Expected quote in attribute value.")?;
        self.pos += 1;
        let start = self.pos;
        let mut end = start;
        for ch in self.rest().chars() {
            if ch == quote {
                let raw = &self.input[start..end];
                if raw.contains('<') {
                    return Err("'<' is not allowed in attribute values.");
                }
                self.pos = end + 1;
                return decode_xml_text(raw);
            }
            end += ch.len_utf8();
        }
        Err("Unterminated attribute value.")
    }

    fn resolve_prefix(&self, prefix: &str) -> Option<String> {
        for scope in self.scopes.iter().rev() {
            if let Some(ns) = scope.prefixes.get(prefix) {
                return Some(ns.clone());
            }
        }
        None
    }

    fn current_default_ns(&self) -> String {
        self.scopes
            .last()
            .map(|s| s.default_ns.clone())
            .unwrap_or_default()
    }

    fn attach(tree: &mut Tree, parent: NodeId, id: NodeId) {
        let pos = tree[parent].children.len();
        tree[id].parent = Some(parent);
        tree[id].position = pos;
        tree[parent].children.push(id);
    }

    fn parse_all(&mut self, tree: &mut Tree) -> Result<(), &'static str> {
        while self.pos < self.input.len() {
            if self.stack.is_empty() {
                self.skip_ws();
                if self.pos >= self.input.len() {
                    break;
                }
            }
            if !self.rest().starts_with('<') {
                let rel = self.rest().find('<').unwrap_or(self.rest().len());
                let raw = &self.input[self.pos..self.pos + rel];
                self.pos += rel;
                if raw.contains("]]>") {
                    return Err("']]>' is not allowed in character data.");
                }
                let text = decode_xml_text(raw)?;
                if self.stack.is_empty() {
                    if !text.chars().all(|c| matches!(c, ' ' | '\t' | '\n' | '\r')) {
                        return Err("Unexpected character data at document level.");
                    }
                } else {
                    let parent = self.stack.last().unwrap().0;
                    let tid = tree.alloc_text(self.doc, &text);
                    Self::attach(tree, parent, tid);
                }
                continue;
            }
            if self.rest().starts_with("<!--") {
                self.pos += 4;
                let Some(end) = self.rest().find("-->") else {
                    return Err("Unterminated comment.");
                };
                let comment = &self.input[self.pos..self.pos + end];
                if comment.contains("--") {
                    return Err("'--' is not allowed inside comments.");
                }
                self.pos += end + 3;
                let parent = self.stack.last().map_or(self.doc, |(id, _)| *id);
                let cid = tree.allocate(LiveNode::new(self.doc, 8, "#comment", comment));
                Self::attach(tree, parent, cid);
                continue;
            }
            if self.rest().starts_with("<![CDATA[") {
                if self.stack.is_empty() {
                    return Err("CDATA section outside root element.");
                }
                self.pos += 9;
                let Some(end) = self.rest().find("]]>") else {
                    return Err("Unterminated CDATA section.");
                };
                let text = &self.input[self.pos..self.pos + end];
                self.pos += end + 3;
                let parent = self.stack.last().unwrap().0;
                let tid = tree.alloc_text(self.doc, text);
                Self::attach(tree, parent, tid);
                continue;
            }
            if self.rest().starts_with("<?") {
                let is_start = self.pos == 0;
                self.pos += 2;
                let target = self.parse_name()?;
                let Some(end) = self.rest().find("?>") else {
                    return Err("Unterminated processing instruction.");
                };
                let data = self.rest()[..end].trim_start_matches([' ', '\t', '\n', '\r']);
                self.pos += end + 2;
                if target.eq_ignore_ascii_case("xml") {
                    if !is_start || self.saw_root || !self.stack.is_empty() {
                        return Err("XML declaration must be at the start of the document.");
                    }
                    continue;
                }
                let parent = self.stack.last().map_or(self.doc, |(id, _)| *id);
                let pi = tree.allocate(LiveNode::new(self.doc, 7, target, data));
                Self::attach(tree, parent, pi);
                continue;
            }
            if self.rest().starts_with("<!DOCTYPE") {
                if self.saw_root || !self.stack.is_empty() {
                    return Err("DOCTYPE must appear before the root element.");
                }
                self.pos += 9;
                self.skip_ws();
                let name = self.parse_name()?;
                let mut depth = 0usize;
                let mut quote = 0u8;
                let bytes = self.input.as_bytes();
                while self.pos < bytes.len() {
                    let b = bytes[self.pos];
                    self.pos += 1;
                    if quote != 0 {
                        if b == quote {
                            quote = 0;
                        }
                    } else if matches!(b, b'"' | b'\'') {
                        quote = b;
                    } else if b == b'[' {
                        depth += 1;
                    } else if b == b']' && depth > 0 {
                        depth -= 1;
                    } else if b == b'>' && depth == 0 {
                        let dt = tree.allocate(LiveNode::new(self.doc, 10, name, ""));
                        Self::attach(tree, self.doc, dt);
                        break;
                    }
                }
                continue;
            }
            if self.rest().starts_with("</") {
                self.pos += 2;
                let name = self.parse_name()?;
                self.skip_ws();
                if !self.rest().starts_with('>') {
                    return Err("Expected '>' in closing tag.");
                }
                self.pos += 1;
                let Some((_, open_name)) = self.stack.pop() else {
                    return Err("Unexpected closing tag.");
                };
                if open_name != name {
                    return Err("Mismatched closing tag.");
                }
                self.scopes.pop();
                continue;
            }
            self.parse_start_tag(tree)?;
        }
        if !self.stack.is_empty() {
            return Err("Unclosed element.");
        }
        if !self.saw_root {
            return Err("Empty XML document.");
        }
        Ok(())
    }

    fn parse_start_tag(&mut self, tree: &mut Tree) -> Result<(), &'static str> {
        if self.stack.is_empty() && self.saw_root {
            return Err("Extra content at the end of the document.");
        }
        self.pos += 1; // '<'
        let raw_name = self.parse_name()?;
        let mut raw_attrs: Vec<(&'a str, String)> = Vec::new();
        let mut self_closing = false;
        loop {
            let before = self.pos;
            self.skip_ws();
            if self.rest().starts_with("/>") {
                self.pos += 2;
                self_closing = true;
                break;
            }
            if self.rest().starts_with('>') {
                self.pos += 1;
                break;
            }
            if self.pos == before {
                return Err("Expected whitespace between attributes.");
            }
            let attr_name = self.parse_name()?;
            self.skip_ws();
            if !self.rest().starts_with('=') {
                return Err("Expected '=' after attribute name.");
            }
            self.pos += 1;
            self.skip_ws();
            let val = self.parse_attr_value()?;
            raw_attrs.push((attr_name, val));
        }

        let mut scope = XmlScope {
            default_ns: self.current_default_ns(),
            prefixes: HashMap::new(),
        };
        let mut ns_attrs = Vec::new();
        let mut attrs = Vec::new();
        let mut seen_qnames = std::collections::HashSet::new();
        for &(aname, ref aval) in &raw_attrs {
            if !seen_qnames.insert(aname) {
                return Err("Duplicate attribute name.");
            }
            if aname == "xmlns" {
                scope.default_ns = aval.clone();
                ns_attrs.push(NsAttr {
                    namespace: XMLNS.into(),
                    prefix: None,
                    local: "xmlns".into(),
                    value: aval.clone(),
                });
            } else if let Some(prefix) = aname.strip_prefix("xmlns:") {
                if prefix.is_empty() {
                    return Err("Empty namespace prefix declaration.");
                }
                scope.prefixes.insert(prefix.into(), aval.clone());
                ns_attrs.push(NsAttr {
                    namespace: XMLNS.into(),
                    prefix: Some("xmlns".into()),
                    local: prefix.into(),
                    value: aval.clone(),
                });
            }
        }
        self.scopes.push(scope);

        let (elem_prefix, elem_local) = match raw_name.split_once(':') {
            Some((p, l)) if !p.is_empty() && !l.is_empty() && !l.contains(':') => (Some(p), l),
            Some(_) => return Err("Invalid qualified element name."),
            None => (None, raw_name),
        };
        let elem_ns = if let Some(p) = elem_prefix {
            self.resolve_prefix(p).ok_or("Unbound namespace prefix.")?
        } else {
            self.current_default_ns()
        };

        let mut seen_expanded = std::collections::HashSet::new();
        for (aname, aval) in raw_attrs {
            if aname == "xmlns" || aname.starts_with("xmlns:") {
                continue;
            }
            if let Some((p, l)) = aname.split_once(':') {
                if p.is_empty() || l.is_empty() || l.contains(':') {
                    return Err("Invalid qualified attribute name.");
                }
                let ns = self
                    .resolve_prefix(p)
                    .ok_or("Unbound attribute namespace prefix.")?;
                if !seen_expanded.insert((ns.clone(), l.to_owned())) {
                    return Err("Duplicate expanded attribute name.");
                }
                ns_attrs.push(NsAttr {
                    namespace: ns,
                    prefix: Some(p.into()),
                    local: l.into(),
                    value: aval,
                });
            } else {
                if !seen_expanded.insert((String::new(), aname.to_owned())) {
                    return Err("Duplicate expanded attribute name.");
                }
                attrs.push((aname.to_owned(), aval));
            }
        }

        let mut node = LiveNode::new(self.doc, 1, elem_local, "");
        node.namespace = elem_ns;
        node.prefix = elem_prefix.map(str::to_owned);
        node.attrs = attrs;
        node.ns_attrs = ns_attrs;
        node.started = node.namespace == HTML && node.name == "script";
        let id = tree.allocate(node);
        let parent = self.stack.last().map_or(self.doc, |(pid, _)| *pid);
        Self::attach(tree, parent, id);
        if self.root_elem.is_none() {
            self.root_elem = Some(id);
            self.saw_root = true;
        }
        if self_closing {
            self.scopes.pop();
        } else {
            self.stack.push((id, raw_name.to_owned()));
        }
        Ok(())
    }
}

pub(super) fn parse_xml_document(
    tree: &mut Tree,
    url: String,
    source: &str,
    content_type: &str,
) -> NodeId {
    let doc = tree.new_document(Document {
        url,
        content_type: content_type.to_owned(),
        is_xml: true,
        ready: 2,
        ..Default::default()
    });
    let mut parser = XmlParser::new(source, doc);
    if let Err(reason) = parser.parse_all(tree) {
        let mut err_el = LiveNode::new(doc, 1, "parsererror", "");
        err_el.namespace = HTML.into();
        let err_id = tree.allocate(err_el);
        let msg_id = tree.alloc_text(doc, reason);
        tree[msg_id].parent = Some(err_id);
        tree[msg_id].position = 0;
        tree[err_id].children.push(msg_id);
        if let Some(root) = parser.root_elem {
            let p = tree[root].children.len();
            tree[err_id].parent = Some(root);
            tree[err_id].position = p;
            tree[root].children.push(err_id);
        } else {
            let mut html = LiveNode::new(doc, 1, "html", "");
            html.namespace = HTML.into();
            let html_id = tree.allocate(html);
            let mut body = LiveNode::new(doc, 1, "body", "");
            body.namespace = HTML.into();
            let body_id = tree.allocate(body);
            tree[html_id].parent = Some(doc);
            tree[html_id].position = tree[doc].children.len();
            tree[doc].children.push(html_id);
            tree[body_id].parent = Some(html_id);
            tree[body_id].position = 0;
            tree[html_id].children.push(body_id);
            tree[err_id].parent = Some(body_id);
            tree[err_id].position = 0;
            tree[body_id].children.push(err_id);
        }
    }
    doc
}

fn escape_xml_text(input: &str, out: &mut String) {
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            other => out.push(other),
        }
    }
}

fn escape_xml_attr(input: &str, out: &mut String) {
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            other => out.push(other),
        }
    }
}

struct SerializerScope {
    default_ns: String,
    prefixes: HashMap<String, String>,
}

fn lookup_prefix(scopes: &[SerializerScope], prefix: &str) -> Option<String> {
    for s in scopes.iter().rev() {
        if let Some(ns) = s.prefixes.get(prefix) {
            return Some(ns.clone());
        }
    }
    None
}

fn serialize_xml_node(
    tree: &Tree,
    id: NodeId,
    scopes: &mut Vec<SerializerScope>,
    out: &mut String,
) {
    let node = &tree[id];
    match node.kind {
        1 => {
            let parent_default = scopes
                .last()
                .map(|s| s.default_ns.clone())
                .unwrap_or_default();
            let mut next_scope = SerializerScope {
                default_ns: parent_default.clone(),
                prefixes: HashMap::new(),
            };
            let qname = node.qualified();
            out.push('<');
            out.push_str(&qname);

            let mut explicit_default = false;
            for attr in &node.ns_attrs {
                if attr.namespace == XMLNS {
                    if attr.prefix.is_none() && attr.local == "xmlns" {
                        explicit_default = true;
                        next_scope.default_ns = attr.value.clone();
                    } else if attr.prefix.as_deref() == Some("xmlns") {
                        next_scope
                            .prefixes
                            .insert(attr.local.clone(), attr.value.clone());
                    }
                }
            }
            // Synthesize default xmlns when an unprefixed element switches namespaces.
            if node.prefix.is_none() && !explicit_default && node.namespace != next_scope.default_ns
            {
                out.push_str(" xmlns=\"");
                escape_xml_attr(&node.namespace, out);
                out.push('"');
                next_scope.default_ns = node.namespace.clone();
            }
            // Synthesize xmlns:prefix when a prefixed element's prefix is unbound or changed.
            if let Some(ref prefix) = node.prefix {
                let bound = next_scope
                    .prefixes
                    .get(prefix)
                    .cloned()
                    .or_else(|| lookup_prefix(scopes, prefix));
                if bound.as_deref() != Some(node.namespace.as_str()) {
                    out.push_str(" xmlns:");
                    out.push_str(prefix);
                    out.push_str("=\"");
                    escape_xml_attr(&node.namespace, out);
                    out.push('"');
                    next_scope
                        .prefixes
                        .insert(prefix.clone(), node.namespace.clone());
                }
            }
            for (k, v) in &node.attrs {
                out.push(' ');
                out.push_str(k);
                out.push_str("=\"");
                escape_xml_attr(v, out);
                out.push('"');
            }
            for attr in &node.ns_attrs {
                out.push(' ');
                out.push_str(&attr.qualified());
                out.push_str("=\"");
                escape_xml_attr(&attr.value, out);
                out.push('"');
            }
            if node.children.is_empty() {
                if node.namespace == HTML {
                    if is_void(&node.name) {
                        out.push_str(" />");
                    } else {
                        out.push_str("></");
                        out.push_str(&qname);
                        out.push('>');
                    }
                } else {
                    out.push_str("/>");
                }
                return;
            }
            out.push('>');
            scopes.push(next_scope);
            for &child in &node.children {
                serialize_xml_node(tree, child, scopes, out);
            }
            scopes.pop();
            out.push_str("</");
            out.push_str(&qname);
            out.push('>');
        }
        3 => escape_xml_text(&node.text, out),
        7 => {
            out.push_str("<?");
            out.push_str(&node.name);
            out.push(' ');
            out.push_str(&node.text);
            out.push_str("?>");
        }
        8 => {
            out.push_str("<!--");
            out.push_str(&node.text);
            out.push_str("-->");
        }
        10 => {
            out.push_str("<!DOCTYPE ");
            out.push_str(&node.name);
            out.push('>');
        }
        9 | 11 => {
            for &child in &node.children {
                serialize_xml_node(tree, child, scopes, out);
            }
        }
        _ => {}
    }
}

pub(super) fn serialize_xml(tree: &Tree, id: NodeId) -> String {
    let mut out = String::new();
    let mut scopes = vec![SerializerScope {
        default_ns: String::new(),
        prefixes: HashMap::from([
            ("xml".into(), XML_NS.into()),
            ("xmlns".into(), XMLNS.into()),
        ]),
    }];
    serialize_xml_node(tree, id, &mut scopes, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::tree::html::parse_html_document;

    #[test]
    fn parses_html_and_xml_documents_and_matches_chrome_serializer() {
        let mut tree = Tree::default();
        let hdoc = parse_html_document(
            &mut tree,
            "https://example.test/".into(),
            "<!doctype html><div id=\"a\">hi &amp; <b>bold</b></div>",
        );
        assert!(!tree.is_xml_document(hdoc));
        assert_eq!(
            serialize_xml(&tree, hdoc),
            "<!DOCTYPE html><html xmlns=\"http://www.w3.org/1999/xhtml\"><head></head><body><div id=\"a\">hi &amp; <b>bold</b></div></body></html>"
        );

        let xdoc = parse_xml_document(
            &mut tree,
            "https://example.test/".into(),
            "<root xmlns=\"urn:x\"><item k=\"1\">v</item></root>",
            "application/xml",
        );
        assert!(tree.is_xml_document(xdoc));
        assert_eq!(
            serialize_xml(&tree, xdoc),
            "<root xmlns=\"urn:x\"><item k=\"1\">v</item></root>"
        );

        let sdoc = parse_xml_document(
            &mut tree,
            "https://example.test/".into(),
            "<svg xmlns=\"http://www.w3.org/2000/svg\"><rect width=\"10\"/></svg>",
            "image/svg+xml",
        );
        assert_eq!(
            serialize_xml(&tree, sdoc),
            "<svg xmlns=\"http://www.w3.org/2000/svg\"><rect width=\"10\"/></svg>"
        );

        let bad = parse_xml_document(
            &mut tree,
            "https://example.test/".into(),
            "<root><unclosed></root>",
            "text/xml",
        );
        let root = tree[bad].children[0];
        assert_eq!(tree[root].name, "root");
        let err = tree.subtree(bad).find(|&id| tree[id].name == "parsererror");
        assert!(err.is_some());
        assert_eq!(tree[err.unwrap()].namespace, HTML);
    }
}
