//! Minimal HTML fragment serializer and parser for innerHTML, outerHTML,
//! and insertAdjacentHTML. Runs purely inside `pyv8c-web` with no new deps.
use super::{HTML, LiveNode, NodeId, Tree, create::SVG};

const MATHML: &str = "http://www.w3.org/1998/Math/MathML";

pub(super) fn is_void(name: &str) -> bool {
    matches!(
        name,
        "area"
            | "base"
            | "basefont"
            | "bgsound"
            | "br"
            | "col"
            | "embed"
            | "frame"
            | "hr"
            | "img"
            | "input"
            | "keygen"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn is_raw_text_parent(name: &str) -> bool {
    matches!(
        name,
        "style" | "script" | "xmp" | "iframe" | "noembed" | "noframes" | "plaintext" | "noscript"
    )
}

fn is_raw_or_rcdata(name: &str) -> bool {
    matches!(
        name,
        "script"
            | "style"
            | "textarea"
            | "title"
            | "xmp"
            | "iframe"
            | "noembed"
            | "noframes"
            | "plaintext"
    )
}

fn escape_text(input: &str, out: &mut String, attr: bool) {
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '\u{00a0}' => out.push_str("&nbsp;"),
            '"' if attr => out.push_str("&quot;"),
            '<' if !attr => out.push_str("&lt;"),
            '>' if !attr => out.push_str("&gt;"),
            other => out.push(other),
        }
    }
}

fn serialize_node(tree: &Tree, id: NodeId, out: &mut String) {
    let node = &tree[id];
    match node.kind {
        1 => {
            let tag = if matches!(node.namespace.as_str(), HTML | SVG | MATHML) {
                node.name.clone()
            } else {
                node.qualified()
            };
            out.push('<');
            out.push_str(&tag);
            for (k, v) in &node.attrs {
                out.push(' ');
                out.push_str(k);
                out.push_str("=\"");
                escape_text(v, out, true);
                out.push('"');
            }
            for attr in &node.ns_attrs {
                out.push(' ');
                out.push_str(&attr.qualified());
                out.push_str("=\"");
                escape_text(&attr.value, out, true);
                out.push('"');
            }
            out.push('>');
            if node.namespace == HTML && is_void(&node.name) {
                return;
            }
            for &child in &node.children {
                serialize_node(tree, child, out);
            }
            out.push_str("</");
            out.push_str(&tag);
            out.push('>');
        }
        3 => {
            let raw = node.parent.is_some_and(|p| {
                let parent = &tree[p];
                parent.kind == 1 && parent.namespace == HTML && is_raw_text_parent(&parent.name)
            });
            if raw {
                out.push_str(&node.text);
            } else {
                escape_text(&node.text, out, false);
            }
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
                serialize_node(tree, child, out);
            }
        }
        _ => {}
    }
}

pub(super) fn serialize_inner_html(tree: &Tree, id: NodeId) -> String {
    let mut out = String::new();
    for &child in &tree[id].children {
        serialize_node(tree, child, &mut out);
    }
    out
}

pub(super) fn serialize_outer_html(tree: &Tree, id: NodeId) -> String {
    let mut out = String::new();
    serialize_node(tree, id, &mut out);
    out
}

pub(super) fn decode_char_ref(entity: &str) -> Option<char> {
    if let Some(hex) = entity
        .strip_prefix("#x")
        .or_else(|| entity.strip_prefix("#X"))
    {
        let code = u32::from_str_radix(hex, 16).ok()?;
        return Some(decode_numeric(code));
    }
    if let Some(dec) = entity.strip_prefix('#') {
        let code = dec.parse::<u32>().ok()?;
        return Some(decode_numeric(code));
    }
    match entity {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some('\u{00a0}'),
        _ => None,
    }
}

fn decode_numeric(code: u32) -> char {
    match code {
        0 | 0xd800..=0xdfff | 0x11_0000.. => '\u{fffd}',
        0x80 => '\u{20ac}',
        0x82 => '\u{201a}',
        0x83 => '\u{0192}',
        0x84 => '\u{201e}',
        0x85 => '\u{2026}',
        0x86 => '\u{2020}',
        0x87 => '\u{2021}',
        0x88 => '\u{02c6}',
        0x89 => '\u{2030}',
        0x8a => '\u{0160}',
        0x8b => '\u{2039}',
        0x8c => '\u{0152}',
        0x8e => '\u{017d}',
        0x91 => '\u{2018}',
        0x92 => '\u{2019}',
        0x93 => '\u{201c}',
        0x94 => '\u{201d}',
        0x95 => '\u{2022}',
        0x96 => '\u{2013}',
        0x97 => '\u{2014}',
        0x98 => '\u{02dc}',
        0x99 => '\u{2122}',
        0x9a => '\u{0161}',
        0x9b => '\u{203a}',
        0x9c => '\u{0153}',
        0x9e => '\u{017e}',
        0x9f => '\u{0178}',
        other => char::from_u32(other).unwrap_or('\u{fffd}'),
    }
}

fn decode_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 1..];
        if let Some(semi) = after.find(';')
            && semi > 0
            && semi <= 12
            && let Some(ch) = decode_char_ref(&after[..semi])
        {
            out.push(ch);
            rest = &after[semi + 1..];
            continue;
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn svg_tag_case(lower: &str) -> &str {
    match lower {
        "lineargradient" => "linearGradient",
        "radialgradient" => "radialGradient",
        "clippath" => "clipPath",
        "foreignobject" => "foreignObject",
        "textpath" => "textPath",
        "fegaussianblur" => "feGaussianBlur",
        "feoffset" => "feOffset",
        "feblend" => "feBlend",
        "fecolormatrix" => "feColorMatrix",
        "feflood" => "feFlood",
        "femerge" => "feMerge",
        "femergenode" => "feMergeNode",
        "defs" => "defs",
        other => other,
    }
}

fn svg_attr_case(lower: &str) -> &str {
    match lower {
        "viewbox" => "viewBox",
        "preserveaspectratio" => "preserveAspectRatio",
        "gradientunits" => "gradientUnits",
        "gradienttransform" => "gradientTransform",
        "patternunits" => "patternUnits",
        "clippathunits" => "clipPathUnits",
        "stddeviation" => "stdDeviation",
        other => other,
    }
}

fn closes_paragraph(tag: &str) -> bool {
    matches!(
        tag,
        "address"
            | "article"
            | "aside"
            | "blockquote"
            | "details"
            | "dialog"
            | "div"
            | "dl"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "footer"
            | "form"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "header"
            | "hgroup"
            | "hr"
            | "main"
            | "nav"
            | "ol"
            | "p"
            | "pre"
            | "section"
            | "table"
            | "ul"
    )
}

fn find_raw_end(input: &str, start: usize, tag: &str) -> Option<(usize, usize)> {
    let bytes = input.as_bytes();
    let tag_bytes = tag.as_bytes();
    let mut i = start;
    while i + 2 + tag_bytes.len() <= bytes.len() {
        if bytes[i] == b'<'
            && bytes[i + 1] == b'/'
            && bytes[i + 2..i + 2 + tag_bytes.len()].eq_ignore_ascii_case(tag_bytes)
        {
            let mut end = i + 2 + tag_bytes.len();
            if end == bytes.len() {
                return Some((i, end));
            }
            let next = bytes[end];
            if matches!(next, b'>' | b'/' | b' ' | b'\t' | b'\n' | b'\r' | 0x0c) {
                while end < bytes.len() && bytes[end] != b'>' {
                    end += 1;
                }
                if end < bytes.len() {
                    return Some((i, end + 1));
                }
            }
        }
        i += 1;
    }
    None
}

fn parse_attrs(raw: &str, foreign_svg: bool) -> (Vec<(String, String)>, bool) {
    let bytes = raw.as_bytes();
    let mut i = 0;
    let mut attrs: Vec<(String, String)> = Vec::new();
    let mut self_closing = false;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        if bytes[i] == b'/' {
            self_closing = true;
            i += 1;
            continue;
        }
        let name_start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && !matches!(bytes[i], b'=' | b'/')
        {
            i += 1;
        }
        if i == name_start {
            i += 1;
            continue;
        }
        let lower = raw[name_start..i].to_ascii_lowercase();
        let name = if foreign_svg {
            svg_attr_case(&lower).to_owned()
        } else {
            lower
        };
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let value = if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && matches!(bytes[i], b'"' | b'\'') {
                let quote = bytes[i];
                i += 1;
                let vstart = i;
                while i < bytes.len() && bytes[i] != quote {
                    i += 1;
                }
                let val = decode_entities(&raw[vstart..i]);
                if i < bytes.len() {
                    i += 1;
                }
                val
            } else {
                let vstart = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                decode_entities(&raw[vstart..i])
            }
        } else {
            String::new()
        };
        if !attrs.iter().any(|(k, _)| k == &name) {
            attrs.push((name, value));
        }
    }
    (attrs, self_closing)
}

fn find_tag_end(raw: &str, start: usize) -> Option<usize> {
    let bytes = raw.as_bytes();
    let mut i = start;
    let mut quote = 0u8;
    while i < bytes.len() {
        let b = bytes[i];
        if quote != 0 {
            if b == quote {
                quote = 0;
            }
        } else if matches!(b, b'"' | b'\'') {
            quote = b;
        } else if b == b'>' {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn attach_node(tree: &mut Tree, roots: &mut Vec<NodeId>, stack: &[NodeId], id: NodeId) {
    if let Some(&parent) = stack.last() {
        let pos = tree[parent].children.len();
        tree[id].parent = Some(parent);
        tree[id].position = pos;
        tree[parent].children.push(id);
    } else {
        roots.push(id);
    }
}

fn maybe_close_implicit(tree: &Tree, stack: &mut Vec<NodeId>, incoming: &str) {
    let top_name = |s: &[NodeId]| s.last().map(|&id| tree[id].name.as_str());
    let top_html = |s: &[NodeId]| s.last().is_some_and(|&id| tree[id].namespace == HTML);
    if !top_html(stack) {
        return;
    }
    if closes_paragraph(incoming)
        && let Some(pos) = stack
            .iter()
            .rposition(|&id| tree[id].namespace == HTML && tree[id].name == "p")
    {
        let blocked = stack[pos + 1..].iter().any(|&id| {
            tree[id].namespace == HTML && matches!(tree[id].name.as_str(), "table" | "button")
        });
        if !blocked {
            stack.truncate(pos);
        }
    }
    match incoming {
        "li" if top_name(stack) == Some("li") => {
            stack.pop();
        }
        "dt" | "dd" if matches!(top_name(stack), Some("dt" | "dd")) => {
            stack.pop();
        }
        "option" if top_name(stack) == Some("option") => {
            stack.pop();
        }
        "optgroup" if matches!(top_name(stack), Some("option" | "optgroup")) => {
            while matches!(top_name(stack), Some("option" | "optgroup")) && top_html(stack) {
                stack.pop();
            }
        }
        "td" | "th" if matches!(top_name(stack), Some("td" | "th")) => {
            stack.pop();
        }
        "tr" => {
            while matches!(top_name(stack), Some("td" | "th" | "tr")) && top_html(stack) {
                stack.pop();
            }
        }
        "thead" | "tbody" | "tfoot" => {
            while matches!(
                top_name(stack),
                Some("td" | "th" | "tr" | "thead" | "tbody" | "tfoot")
            ) && top_html(stack)
            {
                stack.pop();
            }
        }
        _ => {}
    }
}

pub(super) fn parse_html_document(tree: &mut Tree, url: String, html: &str) -> NodeId {
    let doc = tree.new_document(super::arena::Document {
        url,
        content_type: "text/html".into(),
        is_xml: false,
        ready: 2,
        ..Default::default()
    });
    let mut pos = 0usize;
    let bytes = html.as_bytes();
    // Skip leading ASCII whitespace and comments before optional DOCTYPE.
    while pos < bytes.len() {
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if html[pos..].starts_with("<!--") {
            let body_start = pos + 4;
            let (comment, next_pos) = if html[body_start..].starts_with('>') {
                ("", body_start + 1)
            } else if html[body_start..].starts_with("->") {
                ("", body_start + 2)
            } else if let Some(end) = html[body_start..].find("-->") {
                (&html[body_start..body_start + end], body_start + end + 3)
            } else {
                (&html[body_start..], bytes.len())
            };
            let id = tree.allocate(LiveNode::new(doc, 8, "#comment", comment));
            let p = tree[doc].children.len();
            tree[id].parent = Some(doc);
            tree[id].position = p;
            tree[doc].children.push(id);
            pos = next_pos;
            continue;
        }
        if html[pos..].len() >= 9 && html[pos..pos + 9].eq_ignore_ascii_case("<!doctype") {
            let after = pos + 9;
            let end = find_tag_end(html, after).unwrap_or(bytes.len());
            let name = html[after..end]
                .split_ascii_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            let dt = tree.allocate(LiveNode::new(doc, 10, &name, ""));
            let p = tree[doc].children.len();
            tree[dt].parent = Some(doc);
            tree[dt].position = p;
            tree[doc].children.push(dt);
            pos = if end < bytes.len() {
                end + 1
            } else {
                bytes.len()
            };
            continue;
        }
        break;
    }

    let html_el = tree.allocate(LiveNode::new(doc, 1, "html", ""));
    tree[html_el].parent = Some(doc);
    tree[html_el].position = tree[doc].children.len();
    tree[doc].children.push(html_el);

    let head_el = tree.allocate(LiveNode::new(doc, 1, "head", ""));
    tree[head_el].parent = Some(html_el);
    tree[head_el].position = 0;
    tree[html_el].children.push(head_el);

    let body_el = tree.allocate(LiveNode::new(doc, 1, "body", ""));
    tree[body_el].parent = Some(html_el);
    tree[body_el].position = 1;
    tree[html_el].children.push(body_el);

    let nodes = parse_html_fragment(tree, doc, Some(body_el), &html[pos..]);
    let mut in_body = false;
    for node in nodes {
        let is_html_tag = tree[node].kind == 1 && tree[node].namespace == HTML;
        if is_html_tag && tree[node].name == "html" {
            let attrs = std::mem::take(&mut tree[node].attrs);
            for (k, v) in attrs {
                if !tree[html_el].attrs.iter().any(|(ek, _)| ek == &k) {
                    tree[html_el].attrs.push((k, v));
                }
            }
            let children = std::mem::take(&mut tree[node].children);
            for child in children {
                let c_html = tree[child].kind == 1 && tree[child].namespace == HTML;
                if c_html && tree[child].name == "head" {
                    let h_attrs = std::mem::take(&mut tree[child].attrs);
                    for (k, v) in h_attrs {
                        if !tree[head_el].attrs.iter().any(|(ek, _)| ek == &k) {
                            tree[head_el].attrs.push((k, v));
                        }
                    }
                    let h_children = std::mem::take(&mut tree[child].children);
                    for hc in h_children {
                        let p = tree[head_el].children.len();
                        tree[hc].parent = Some(head_el);
                        tree[hc].position = p;
                        tree[head_el].children.push(hc);
                    }
                } else if c_html && tree[child].name == "body" {
                    in_body = true;
                    let b_attrs = std::mem::take(&mut tree[child].attrs);
                    for (k, v) in b_attrs {
                        if !tree[body_el].attrs.iter().any(|(ek, _)| ek == &k) {
                            tree[body_el].attrs.push((k, v));
                        }
                    }
                    let b_children = std::mem::take(&mut tree[child].children);
                    for bc in b_children {
                        let p = tree[body_el].children.len();
                        tree[bc].parent = Some(body_el);
                        tree[bc].position = p;
                        tree[body_el].children.push(bc);
                    }
                } else if !in_body
                    && c_html
                    && matches!(
                        tree[child].name.as_str(),
                        "title" | "meta" | "link" | "style" | "base"
                    )
                {
                    let p = tree[head_el].children.len();
                    tree[child].parent = Some(head_el);
                    tree[child].position = p;
                    tree[head_el].children.push(child);
                } else {
                    in_body = true;
                    let p = tree[body_el].children.len();
                    tree[child].parent = Some(body_el);
                    tree[child].position = p;
                    tree[body_el].children.push(child);
                }
            }
            continue;
        }
        if is_html_tag && tree[node].name == "head" {
            let h_attrs = std::mem::take(&mut tree[node].attrs);
            for (k, v) in h_attrs {
                if !tree[head_el].attrs.iter().any(|(ek, _)| ek == &k) {
                    tree[head_el].attrs.push((k, v));
                }
            }
            let h_children = std::mem::take(&mut tree[node].children);
            for hc in h_children {
                let p = tree[head_el].children.len();
                tree[hc].parent = Some(head_el);
                tree[hc].position = p;
                tree[head_el].children.push(hc);
            }
            continue;
        }
        if is_html_tag && tree[node].name == "body" {
            in_body = true;
            let b_attrs = std::mem::take(&mut tree[node].attrs);
            for (k, v) in b_attrs {
                if !tree[body_el].attrs.iter().any(|(ek, _)| ek == &k) {
                    tree[body_el].attrs.push((k, v));
                }
            }
            let b_children = std::mem::take(&mut tree[node].children);
            for bc in b_children {
                let p = tree[body_el].children.len();
                tree[bc].parent = Some(body_el);
                tree[bc].position = p;
                tree[body_el].children.push(bc);
            }
            continue;
        }
        if !in_body
            && is_html_tag
            && matches!(
                tree[node].name.as_str(),
                "title" | "meta" | "link" | "style" | "base"
            )
        {
            let p = tree[head_el].children.len();
            tree[node].parent = Some(head_el);
            tree[node].position = p;
            tree[head_el].children.push(node);
        } else if tree[node].kind == 3 && !in_body && tree[node].text.trim().is_empty() {
            // Ignore leading whitespace-only text before content elements.
        } else {
            in_body = true;
            let p = tree[body_el].children.len();
            tree[node].parent = Some(body_el);
            tree[node].position = p;
            tree[body_el].children.push(node);
        }
    }
    doc
}

pub(super) fn parse_html_fragment(
    tree: &mut Tree,
    doc: NodeId,
    context: Option<NodeId>,
    html: &str,
) -> Vec<NodeId> {
    if html.is_empty() {
        return Vec::new();
    }
    if let Some(ctx) = context
        && tree[ctx].kind == 1
        && tree[ctx].namespace == HTML
        && is_raw_or_rcdata(&tree[ctx].name)
    {
        let text = if matches!(tree[ctx].name.as_str(), "textarea" | "title") {
            decode_entities(html)
        } else {
            html.to_owned()
        };
        return vec![tree.alloc_text(doc, &text)];
    }

    let mut roots: Vec<NodeId> = Vec::new();
    let mut stack: Vec<NodeId> = Vec::new();
    let initial_ns = context
        .filter(|&c| tree[c].kind == 1)
        .map(|c| tree[c].namespace.clone())
        .unwrap_or_else(|| HTML.to_owned());
    let mut pos = 0usize;
    let bytes = html.as_bytes();

    while pos < bytes.len() {
        let Some(rel_lt) = html[pos..].find('<') else {
            let text = decode_entities(&html[pos..]);
            if !text.is_empty() {
                let id = tree.alloc_text(doc, &text);
                attach_node(tree, &mut roots, &stack, id);
            }
            break;
        };
        let lt = pos + rel_lt;
        if lt > pos {
            let text = decode_entities(&html[pos..lt]);
            if !text.is_empty() {
                let id = tree.alloc_text(doc, &text);
                attach_node(tree, &mut roots, &stack, id);
            }
        }
        if html[lt..].starts_with("<!--") {
            let body_start = lt + 4;
            let (comment, next_pos) = if html[body_start..].starts_with('>') {
                ("", body_start + 1)
            } else if html[body_start..].starts_with("->") {
                ("", body_start + 2)
            } else if let Some(end) = html[body_start..].find("-->") {
                (&html[body_start..body_start + end], body_start + end + 3)
            } else {
                (&html[body_start..], bytes.len())
            };
            let id = tree.allocate(LiveNode::new(doc, 8, "#comment", comment));
            attach_node(tree, &mut roots, &stack, id);
            pos = next_pos;
            continue;
        }
        if html[lt..].starts_with("<!") || html[lt..].starts_with("<?") {
            if let Some(gt) = find_tag_end(html, lt + 2) {
                pos = gt + 1;
            } else {
                pos = bytes.len();
            }
            continue;
        }
        if lt + 1 < bytes.len() && bytes[lt + 1] == b'/' {
            let Some(gt) = find_tag_end(html, lt + 2) else {
                break;
            };
            let end_name = html[lt + 2..gt].trim().to_ascii_lowercase();
            if let Some(idx) = stack
                .iter()
                .rposition(|&id| tree[id].name.eq_ignore_ascii_case(&end_name))
            {
                stack.truncate(idx);
            }
            pos = gt + 1;
            continue;
        }
        if lt + 1 >= bytes.len() || !bytes[lt + 1].is_ascii_alphabetic() {
            let id = tree.alloc_text(doc, "<");
            attach_node(tree, &mut roots, &stack, id);
            pos = lt + 1;
            continue;
        }
        let Some(gt) = find_tag_end(html, lt + 1) else {
            let text = decode_entities(&html[lt..]);
            let id = tree.alloc_text(doc, &text);
            attach_node(tree, &mut roots, &stack, id);
            break;
        };
        let inside = &html[lt + 1..gt];
        let name_end = inside
            .bytes()
            .position(|b| b.is_ascii_whitespace() || b == b'/')
            .unwrap_or(inside.len());
        let lower = inside[..name_end].to_ascii_lowercase();
        let current_ns = stack
            .last()
            .map_or(initial_ns.as_str(), |&id| tree[id].namespace.as_str());
        let (ns, tag_name) = if lower == "svg" {
            (SVG, "svg".to_owned())
        } else if lower == "math" {
            (MATHML, "math".to_owned())
        } else if current_ns == SVG {
            (SVG, svg_tag_case(&lower).to_owned())
        } else if current_ns == MATHML {
            (MATHML, lower.clone())
        } else {
            (HTML, lower.clone())
        };
        let (attrs, self_closing) = parse_attrs(&inside[name_end..], ns == SVG);
        if ns == HTML {
            maybe_close_implicit(tree, &mut stack, &tag_name);
        }
        let mut node = LiveNode::new(doc, 1, &tag_name, "");
        node.namespace = ns.to_owned();
        node.attrs = attrs;
        node.ce_state = if ns == HTML && super::create::is_valid_custom_element_name(&tag_name) {
            super::arena::CustomElementState::Undefined
        } else {
            super::arena::CustomElementState::Uncustomized
        };
        if ns == HTML && tag_name == "script" {
            node.started = true;
        }
        let elem = tree.allocate(node);
        attach_node(tree, &mut roots, &stack, elem);
        pos = gt + 1;
        if ns == HTML && is_raw_or_rcdata(&tag_name) {
            if let Some((raw_end, next_pos)) = find_raw_end(html, pos, &tag_name) {
                let raw_slice = &html[pos..raw_end];
                if !raw_slice.is_empty() {
                    let content = if matches!(tag_name.as_str(), "textarea" | "title") {
                        decode_entities(raw_slice)
                    } else {
                        raw_slice.to_owned()
                    };
                    let text_id = tree.alloc_text(doc, &content);
                    let p = tree[elem].children.len();
                    tree[text_id].parent = Some(elem);
                    tree[text_id].position = p;
                    tree[elem].children.push(text_id);
                }
                pos = next_pos;
            } else if pos < bytes.len() {
                let content = if matches!(tag_name.as_str(), "textarea" | "title") {
                    decode_entities(&html[pos..])
                } else {
                    html[pos..].to_owned()
                };
                let text_id = tree.alloc_text(doc, &content);
                tree[text_id].parent = Some(elem);
                tree[text_id].position = 0;
                tree[elem].children.push(text_id);
                pos = bytes.len();
            }
            continue;
        }
        let stays_closed = (ns == HTML && is_void(&tag_name)) || (ns != HTML && self_closing);
        if !stays_closed {
            stack.push(elem);
        }
    }
    roots
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_and_parses_html_fragments() {
        let mut tree = Tree::default();
        let doc = tree.create_html_document(None);
        let body = tree.section(doc, false).unwrap();

        let nodes = parse_html_fragment(
            &mut tree,
            doc,
            Some(body),
            "<p>a &amp; &lt;b&gt;<br><p>next</p><!--c--><svg viewBox=\"0 0 10 10\"><linearGradient id=\"g\"/></svg>",
        );
        assert_eq!(nodes.len(), 4);
        assert_eq!(tree[nodes[0]].name, "p");
        assert_eq!(tree[nodes[1]].name, "p");
        assert_eq!(tree[nodes[2]].kind, 8);
        assert_eq!(tree[nodes[3]].namespace, SVG);
        assert_eq!(tree[nodes[3]].attr("viewBox"), Some("0 0 10 10"));
        assert_eq!(tree[tree[nodes[3]].children[0]].name, "linearGradient");
        assert_eq!(
            serialize_outer_html(&tree, nodes[0]),
            "<p>a &amp; &lt;b&gt;<br></p>"
        );
        assert_eq!(
            serialize_outer_html(&tree, nodes[3]),
            "<svg viewBox=\"0 0 10 10\"><linearGradient id=\"g\"></linearGradient></svg>"
        );

        let script_nodes = parse_html_fragment(
            &mut tree,
            doc,
            Some(body),
            "<script>const x = 1 < 2;</script>",
        );
        assert_eq!(script_nodes.len(), 1);
        assert!(tree[script_nodes[0]].started);
        assert_eq!(
            serialize_outer_html(&tree, script_nodes[0]),
            "<script>const x = 1 < 2;</script>"
        );
    }
}
