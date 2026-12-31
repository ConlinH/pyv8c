use super::{
    HTML, LiveNode, NodeId, Tree,
    arena::{CustomElementState, Document},
};
use crate::{primitives::exception::DomException, protocol::service::Argument};

pub(super) const SVG: &str = "http://www.w3.org/2000/svg";
const XMLNS: &str = "http://www.w3.org/2000/xmlns/";

fn is_pcen_char(ch: char) -> bool {
    matches!(
        ch,
        '-' | '.'
            | '0'..='9'
            | '_'
            | 'a'..='z'
            | '\u{00b7}'
            | '\u{00c0}'..='\u{00d6}'
            | '\u{00d8}'..='\u{00f6}'
            | '\u{00f8}'..='\u{037d}'
            | '\u{037f}'..='\u{1fff}'
            | '\u{200c}'..='\u{200d}'
            | '\u{203f}'..='\u{2040}'
            | '\u{2070}'..='\u{218f}'
            | '\u{2c00}'..='\u{2fef}'
            | '\u{3001}'..='\u{d7ff}'
            | '\u{f900}'..='\u{fdcf}'
            | '\u{fdf0}'..='\u{fffd}'
            | '\u{10000}'..='\u{effff}'
    )
}

pub fn is_valid_custom_element_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_lowercase() {
        return false;
    }
    if !name.contains('-') || !chars.all(is_pcen_char) {
        return false;
    }
    !matches!(
        name,
        "annotation-xml"
            | "color-profile"
            | "font-face"
            | "font-face-src"
            | "font-face-uri"
            | "font-face-format"
            | "font-face-name"
            | "missing-glyph"
    )
}

fn valid_name(name: &str) -> bool {
    let Some((&first, rest)) = name.as_bytes().split_first() else {
        return false;
    };
    if first.is_ascii_alphabetic() {
        !rest
            .iter()
            .any(|b| b.is_ascii_whitespace() || matches!(b, 0 | b'/' | b'>'))
    } else {
        (!first.is_ascii() || matches!(first, b':' | b'_'))
            && rest.iter().all(|b| {
                !b.is_ascii() || b.is_ascii_alphanumeric() || matches!(b, b':' | b'_' | b'.' | b'-')
            })
    }
}

impl Tree {
    pub fn create_element_raw(
        &mut self,
        document: NodeId,
        local: &str,
    ) -> Result<NodeId, DomException> {
        let mut n = LiveNode::new(document, 1, local, "");
        n.name.make_ascii_lowercase();
        n.namespace = HTML.into();
        n.ce_state = if is_valid_custom_element_name(&n.name) {
            CustomElementState::Undefined
        } else {
            CustomElementState::Uncustomized
        };
        Ok(self.allocate(n))
    }
    pub(super) fn create(
        &mut self,
        document: NodeId,
        key: &str,
        args: &[Argument],
    ) -> Result<NodeId, DomException> {
        let text = |i: usize| args.get(i).and_then(Argument::text).unwrap_or_default();
        let node = match key {
            "createTextNode" => LiveNode::new(document, 3, "#text", text(0)),
            "createComment" => LiveNode::new(document, 8, "#comment", text(0)),
            "createDocumentFragment" => LiveNode::new(document, 11, "#document-fragment", ""),
            _ => {
                let namespaced = key == "createElementNS";
                let name = text(usize::from(namespaced));
                let (prefix, local) = if namespaced {
                    name.split_once(':')
                        .map_or((None, name), |(p, l)| (Some(p), l))
                } else {
                    (None, name)
                };
                if !valid_name(local)
                    || prefix.is_some_and(|p| {
                        p.is_empty()
                            || p.bytes()
                                .any(|b| b.is_ascii_whitespace() || matches!(b, 0 | b'/' | b'>'))
                    })
                {
                    return Err(DomException::new(
                        format!(
                            "Failed to execute '{key}' on 'Document': The tag name provided ('{name}') is not a valid name."
                        ),
                        "InvalidCharacterError".into(),
                    ));
                }
                let ns = if namespaced { text(0) } else { HTML };
                if (prefix.is_some() && ns.is_empty())
                    || (prefix == Some("xml") && ns != "http://www.w3.org/XML/1998/namespace")
                    || ((prefix == Some("xmlns") || name == "xmlns") != (ns == XMLNS) && namespaced)
                {
                    return Err(DomException::new(
                        format!("Invalid namespace for '{name}'."),
                        "NamespaceError".into(),
                    ));
                }
                let mut n = LiveNode::new(document, 1, local, "");
                if !namespaced {
                    n.name.make_ascii_lowercase();
                }
                n.namespace = ns.into();
                n.prefix = prefix.map(str::to_owned);
                n.ce_state = if n.namespace == HTML && is_valid_custom_element_name(&n.name) {
                    CustomElementState::Undefined
                } else {
                    CustomElementState::Uncustomized
                };
                if let Some(Argument::Text(_)) = args.get(usize::from(namespaced) + 1) {
                    return Err(DomException::new(
                        "Customized built-in elements are not supported.".into(),
                        "NotSupportedError".into(),
                    ));
                }
                n
            }
        };
        Ok(self.allocate(node))
    }
    pub fn create_html_document(&mut self, title: Option<&str>) -> NodeId {
        let doc = self.new_document(Document {
            url: "about:blank".into(),
            ready: if self.rules.offline_document_loading {
                0
            } else {
                2
            },
            ..Default::default()
        });
        let mut add = |parent: NodeId, kind: u16, name: &str, text: &str| {
            let mut node = LiveNode::new(doc, kind, name, text);
            node.parent = Some(parent);
            node.position = self[parent].children.len();
            let id = self.allocate(node);
            self[parent].children.push(id);
            id
        };
        add(doc, 10, "html", "");
        let html = add(doc, 1, "html", "");
        let head = add(html, 1, "head", "");
        if let Some(text) = title {
            let t = add(head, 1, "title", "");
            add(t, 3, "#text", text);
        }
        add(html, 1, "body", "");
        doc
    }
    pub fn brand(&self, id: NodeId) -> &'static str {
        let node = &self[id];
        match node.kind {
            9 if self.documents.get(&id).is_some_and(|d| d.is_xml) => "XMLDocument",
            9 => "HTMLDocument",
            2 => "Attr",
            3 => "Text",
            8 => "Comment",
            10 => "DocumentType",
            11 if node.shadow_host.is_some() => "ShadowRoot",
            11 => "DocumentFragment",
            1 if node.failed_unknown => "HTMLUnknownElement",
            _ if node.namespace == HTML => html_brand(&node.name),
            _ if node.namespace == SVG => match node.name.as_str() {
                "svg" => "SVGSVGElement",
                "rect" => "SVGRectElement",
                "path" => "SVGPathElement",
                "g" => "SVGGElement",
                "circle" => "SVGCircleElement",
                "line" => "SVGLineElement",
                "use" => "SVGUseElement",
                "title" => "SVGTitleElement",
                "text" => "SVGTextElement",
                "a" => "SVGAElement",
                _ => "SVGElement",
            },
            _ if node.namespace == "http://www.w3.org/1998/Math/MathML" => "MathMLElement",
            _ => "Element",
        }
    }
}

fn html_brand(name: &str) -> &'static str {
    match name {
        "a" => "HTMLAnchorElement",
        "area" => "HTMLAreaElement",
        "audio" => "HTMLAudioElement",
        "base" => "HTMLBaseElement",
        "blockquote" | "q" => "HTMLQuoteElement",
        "body" => "HTMLBodyElement",
        "br" => "HTMLBRElement",
        "button" => "HTMLButtonElement",
        "canvas" => "HTMLCanvasElement",
        "caption" => "HTMLTableCaptionElement",
        "col" | "colgroup" => "HTMLTableColElement",
        "data" => "HTMLDataElement",
        "datalist" => "HTMLDataListElement",
        "del" | "ins" => "HTMLModElement",
        "details" => "HTMLDetailsElement",
        "dialog" => "HTMLDialogElement",
        "dir" => "HTMLDirectoryElement",
        "div" => "HTMLDivElement",
        "dl" => "HTMLDListElement",
        "embed" => "HTMLEmbedElement",
        "fieldset" => "HTMLFieldSetElement",
        "font" => "HTMLFontElement",
        "form" => "HTMLFormElement",
        "frame" => "HTMLFrameElement",
        "frameset" => "HTMLFrameSetElement",
        "hr" => "HTMLHRElement",
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => "HTMLHeadingElement",
        "head" => "HTMLHeadElement",
        "html" => "HTMLHtmlElement",
        "iframe" => "HTMLIFrameElement",
        "img" => "HTMLImageElement",
        "input" => "HTMLInputElement",
        "label" => "HTMLLabelElement",
        "legend" => "HTMLLegendElement",
        "li" => "HTMLLIElement",
        "link" => "HTMLLinkElement",
        "map" => "HTMLMapElement",
        "marquee" => "HTMLMarqueeElement",
        "menu" => "HTMLMenuElement",
        "meta" => "HTMLMetaElement",
        "meter" => "HTMLMeterElement",
        "object" => "HTMLObjectElement",
        "ol" => "HTMLOListElement",
        "optgroup" => "HTMLOptGroupElement",
        "option" => "HTMLOptionElement",
        "output" => "HTMLOutputElement",
        "p" => "HTMLParagraphElement",
        "param" => "HTMLParamElement",
        "picture" => "HTMLPictureElement",
        "pre" | "listing" | "xmp" => "HTMLPreElement",
        "progress" => "HTMLProgressElement",
        "script" => "HTMLScriptElement",
        "select" => "HTMLSelectElement",
        "selectedcontent" => "HTMLSelectedContentElement",
        "slot" => "HTMLSlotElement",
        "source" => "HTMLSourceElement",
        "span" => "HTMLSpanElement",
        "style" => "HTMLStyleElement",
        "table" => "HTMLTableElement",
        "tbody" | "tfoot" | "thead" => "HTMLTableSectionElement",
        "td" | "th" => "HTMLTableCellElement",
        "template" => "HTMLTemplateElement",
        "textarea" => "HTMLTextAreaElement",
        "time" => "HTMLTimeElement",
        "title" => "HTMLTitleElement",
        "tr" => "HTMLTableRowElement",
        "track" => "HTMLTrackElement",
        "ul" => "HTMLUListElement",
        "video" => "HTMLVideoElement",
        "abbr" | "acronym" | "address" | "article" | "aside" | "b" | "basefont" | "bdi" | "bdo"
        | "big" | "center" | "cite" | "code" | "dd" | "dfn" | "dt" | "em" | "figcaption"
        | "figure" | "footer" | "header" | "hgroup" | "i" | "kbd" | "main" | "mark" | "nav"
        | "nobr" | "noembed" | "noframes" | "noscript" | "plaintext" | "rb" | "rp" | "rt"
        | "rtc" | "ruby" | "s" | "samp" | "search" | "section" | "small" | "strike" | "strong"
        | "sub" | "summary" | "sup" | "tt" | "u" | "var" | "wbr" => "HTMLElement",
        _ if name.contains('-') && name.starts_with(|c: char| c.is_ascii_lowercase()) => {
            "HTMLElement"
        }
        _ => "HTMLUnknownElement",
    }
}
