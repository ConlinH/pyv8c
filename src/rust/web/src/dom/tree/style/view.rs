//! Live DOM views, independent of how each engine keeps its wrappers alive.
use super::{
    Geometry, NodeId, Tree, Viewport, cssom,
    media::MediaList,
    sheet::{Rule, Sheet},
};
use crate::{
    Action, Object,
    primitives::exception::DomException,
    protocol::service::{Argument, Param, ResultValue as V},
};

pub fn signature(owner: &str, key: &str, action: Action) -> Option<&'static [Param]> {
    use Action::*;
    use Param::*;
    Some(match (owner, key, action) {
        ("Window", "matchMedia", Method) => &[String],
        ("MediaQueryList", "matches" | "media", Get) => &[],
        ("Window", "getComputedStyle", Method) => &[Element, OptionalNullableString],
        ("HTMLElement" | "SVGElement" | "CSSStyleRule", "style", Get)
        | (
            "HTMLElement",
            "offsetParent" | "offsetWidth" | "offsetHeight" | "offsetTop" | "offsetLeft",
            Get,
        )
        | (
            "Element",
            "clientTop" | "clientLeft" | "clientWidth" | "clientHeight" | "scrollWidth"
            | "scrollHeight",
            Get,
        )
        | ("Element", "getBoundingClientRect" | "getClientRects", Method)
        | ("CSSStyleDeclaration", "cssText" | "cssFloat" | "parentRule", Get)
        | ("Document" | "ShadowRoot", "styleSheets", Get)
        | ("HTMLStyleElement" | "HTMLLinkElement", "sheet" | "disabled", Get)
        | (
            "StyleSheet",
            "type" | "ownerNode" | "href" | "title" | "disabled" | "parentStyleSheet",
            Get,
        )
        | ("CSSStyleSheet", "cssRules" | "rules" | "ownerRule", Get)
        | ("CSSRule", "cssText" | "type" | "parentRule" | "parentStyleSheet", Get)
        | ("CSSStyleRule", "selectorText", Get)
        | (
            "CSSStyleDeclaration" | "DOMRectList" | "CSSRuleList" | "StyleSheetList",
            "length",
            Get,
        ) => &[],
        (
            "CSSStyleDeclaration" | "DOMRectList" | "CSSRuleList" | "StyleSheetList",
            "item",
            Method,
        )
        | ("CSSStyleSheet", "deleteRule", Method) => &[Index],
        ("CSSStyleSheet", "removeRule", Method) => &[OptionalIndex],
        ("CSSStyleSheet", "addRule", Method) => &[
            OptionalString("undefined"),
            OptionalString("undefined"),
            OptionalIndex,
        ],
        ("HTMLElement" | "SVGElement" | "CSSStyleRule", "style", Set)
        | ("CSSStyleRule", "selectorText", Set)
        | ("CSSStyleDeclaration", "cssText", Set)
        | (
            "CSSStyleDeclaration",
            "getPropertyValue" | "getPropertyPriority" | "removeProperty",
            Method,
        ) => &[String],
        ("CSSStyleDeclaration", "cssFloat", Set) => &[NullToEmpty],
        ("CSSStyleDeclaration", "setProperty", Method) => {
            &[String, NullToEmpty, OptionalNullToEmpty]
        }
        ("CSSStyleSheet", "insertRule", Method) => &[String, OptionalIndex],
        ("StyleSheet" | "HTMLStyleElement" | "HTMLLinkElement", "disabled", Set) => &[Boolean],
        _ => return None,
    })
}

#[derive(Clone)]
pub enum View {
    Media(NodeId, std::rc::Rc<MediaList>),
    Inline(NodeId),
    Computed(NodeId, bool),
    Sheets(NodeId),
    Sheet(NodeId, Sheet),
    Rules(NodeId, Sheet),
    Rule(NodeId, Sheet, Rule),
    Declaration(NodeId, Sheet, Rule),
    Rects(Option<Geometry>),
}
pub enum Reply {
    Value(V),
    View(View),
    Rect(Geometry),
}
impl From<V> for Reply {
    fn from(value: V) -> Self {
        Self::Value(value)
    }
}
impl Geometry {
    pub fn object(self) -> Object {
        Object::new(
            "DOMRect",
            Some("DOMRectReadOnly"),
            crate::graphics::geometry::rect::Rect::new(
                self.x.into(),
                self.y.into(),
                self.width.into(),
                self.height.into(),
            ),
        )
    }
    fn metric(self, key: &str) -> Option<V> {
        let number = match key {
            "offsetParent" => return Some(self.offset_parent.map_or(V::Null, V::Node)),
            "offsetWidth" => self.offset_width,
            "offsetHeight" => self.offset_height,
            "offsetLeft" => self.offset_left,
            "offsetTop" => self.offset_top,
            "clientWidth" => self.client_width,
            "clientHeight" => self.client_height,
            "clientLeft" => self.client_left,
            "clientTop" => self.client_top,
            "scrollWidth" => self.scroll_width,
            "scrollHeight" => self.scroll_height,
            _ => return None,
        };
        Some(V::Number(number.round().into()))
    }
}
fn index(arg: &Argument) -> Option<usize> {
    match arg {
        Argument::Index(i) => Some(*i as usize),
        Argument::Missing => Some(0),
        _ => None,
    }
}
impl Tree {
    pub fn style_api(
        &mut self,
        node: NodeId,
        key: &str,
        action: Action,
        args: &[Argument],
        viewport: Option<Viewport>,
    ) -> Option<Reply> {
        Some(match key {
            "matchMedia" => Reply::View(View::Media(
                node,
                MediaList::parse(args.first()?.text()?).into(),
            )),
            "getComputedStyle" => Reply::View(View::Computed(
                node,
                args.get(1)?.text().is_some_and(|s| !s.is_empty()),
            )),
            "style" if action == Action::Set => {
                View::Inline(node).invoke(self, "cssText", action, args, None)?
            }
            "style" => Reply::View(View::Inline(node)),
            "styleSheets" => Reply::View(View::Sheets(node)),
            "sheet" => self.sheet(node).map_or(Reply::Value(V::Null), |sheet| {
                Reply::View(View::Sheet(node, sheet))
            }),
            "disabled" if self[node].name == "link" && self.sheet(node).is_none() => {
                if action == Action::Set {
                    let Argument::Bool(disabled) = args.first()? else {
                        return None;
                    };
                    self.set_attr(node, "disabled", disabled.then_some(""));
                    V::Undefined.into()
                } else {
                    V::Bool(self[node].attr("disabled").is_some()).into()
                }
            }
            "disabled" => match self.sheet(node) {
                Some(sheet) => View::Sheet(node, sheet).invoke(self, key, action, args, None)?,
                None => Reply::Value(if action == Action::Set {
                    V::Undefined
                } else {
                    V::Bool(false)
                }),
            },
            "getBoundingClientRect" => {
                Reply::Rect(self.geometry(node, viewport).unwrap_or_default())
            }
            "getClientRects" => Reply::View(View::Rects(self.geometry(node, viewport))),
            _ => Reply::Value(
                self.geometry(node, viewport)
                    .unwrap_or_default()
                    .metric(key)?,
            ),
        })
    }
}
impl View {
    pub fn object(&self) -> Object {
        match self {
            Self::Media(..) => crate::runtime::events::target_for(self.brand()),
            _ => Object::new(self.brand(), None, ()),
        }
    }
    pub fn brand(&self) -> &'static str {
        match self {
            Self::Media(..) => "MediaQueryList",
            Self::Inline(_) | Self::Computed(..) | Self::Declaration(..) => "CSSStyleDeclaration",
            Self::Sheets(_) => "StyleSheetList",
            Self::Sheet(..) => "CSSStyleSheet",
            Self::Rules(..) => "CSSRuleList",
            Self::Rule(..) => "CSSStyleRule",
            Self::Rects(_) => "DOMRectList",
        }
    }
    pub fn node(&self) -> Option<NodeId> {
        Some(match self {
            Self::Inline(n)
            | Self::Media(n, _)
            | Self::Computed(n, _)
            | Self::Sheets(n)
            | Self::Sheet(n, _)
            | Self::Rules(n, _)
            | Self::Rule(n, ..)
            | Self::Declaration(n, ..) => *n,
            Self::Rects(_) => return None,
        })
    }
    // These identities are valid only while the view owns the backing allocation.
    pub fn identity(&self) -> Option<(NodeId, &'static str, usize)> {
        let id = match self {
            Self::Inline(_) | Self::Sheets(_) => 0,
            Self::Sheet(_, s) | Self::Rules(_, s) => s.id(),
            Self::Rule(_, _, r) | Self::Declaration(_, _, r) => r.id(),
            _ => return None,
        };
        Some((self.node()?, self.brand(), id))
    }
    pub fn needs_viewport(&self) -> bool {
        matches!(self, Self::Computed(_, false) | Self::Media(..))
    }
    fn read_declaration<T>(
        &self,
        tree: &Tree,
        read: impl FnOnce(&cssom::Declaration) -> T,
    ) -> Option<T> {
        match self {
            Self::Inline(node) => Some(read(
                tree[*node]
                    .inline_style()
                    .unwrap_or(&cssom::Declaration::default()),
            )),
            Self::Declaration(_, _, rule) => Some(read(&rule.read().declaration)),
            _ => None,
        }
    }
    pub fn supports(&self, key: &str) -> bool {
        matches!(
            self,
            Self::Inline(_) | Self::Computed(..) | Self::Declaration(..)
        ) && cssom::property(key).is_some()
    }
    pub fn names(&self) -> Option<Vec<String>> {
        matches!(
            self,
            Self::Inline(_) | Self::Computed(..) | Self::Declaration(..)
        )
        .then(cssom::names)
    }
    pub fn length(&self, tree: &mut Tree, viewport: Option<Viewport>) -> Option<usize> {
        Some(match self {
            Self::Rects(rect) => usize::from(rect.is_some()),
            Self::Sheets(doc) => tree.style_nodes(*doc).count(),
            Self::Rules(_, sheet) => sheet.len(),
            Self::Computed(n, _) => tree
                .flush(*n, viewport, true)
                .and_then(|s| s.styles.get(n))
                .map_or(0, |p| p.len()),
            _ => self.read_declaration(tree, |d| d.0.len())?,
        })
    }
    pub fn item(&self, tree: &mut Tree, i: usize, viewport: Option<Viewport>) -> Option<Reply> {
        Some(match self {
            Self::Rects(rect) if i == 0 => Reply::Rect((*rect)?),
            Self::Rects(_) => return None,
            Self::Sheets(doc) => {
                let node = tree.style_nodes(*doc).nth(i)?;
                Reply::View(Self::Sheet(node, tree.sheet(node)?))
            }
            Self::Rules(n, s) => Reply::View(Self::Rule(*n, s.clone(), s.item(i)?)),
            Self::Computed(n, _) => V::Text(
                tree.flush(*n, viewport, true)?
                    .styles
                    .get(n)?
                    .keys()
                    .nth(i)?
                    .clone(),
            )
            .into(),
            _ => V::Text(self.read_declaration(tree, |d| d.0.get(i).map(|e| e.name.clone()))??)
                .into(),
        })
    }
    pub fn named(
        &self,
        tree: &mut Tree,
        name: &str,
        value: Option<&str>,
        viewport: Option<Viewport>,
    ) -> Option<V> {
        let property = cssom::property(name)?;
        self.property(tree, &property, value, "", viewport)
    }
    fn readonly() -> V {
        V::Throw(DomException::new(
            "These styles are computed, and therefore read-only.".into(),
            "NoModificationAllowedError".into(),
        ))
    }
    fn store(&self, tree: &mut Tree, d: cssom::Declaration) {
        match self {
            Self::Inline(node) => {
                tree.set_attr(*node, "style", Some(&d.source(tree.rules)));
                tree[*node].inline.0 = Box::new(d).into();
            }
            Self::Declaration(node, s, r) => {
                r.set(d);
                if s.is_constructed() {
                    if let Some(doc) = s.owner_doc() {
                        tree.clear_layout(doc);
                    }
                } else if s.contains(r) {
                    tree.invalidate_style(*node);
                }
            }
            _ => unreachable!(),
        }
    }
    fn property(
        &self,
        tree: &mut Tree,
        name: &str,
        value: Option<&str>,
        priority: &str,
        viewport: Option<Viewport>,
    ) -> Option<V> {
        if let Self::Computed(n, pseudo) = self {
            if value.is_some() {
                return Some(Self::readonly());
            }
            let v = if *pseudo {
                String::new()
            } else {
                tree.flush(*n, viewport, super::layout::needs_geometry(name))
                    .and_then(|s| s.styles.get(n))
                    .map(|p| cssom::computed(p, name))
                    .unwrap_or_default()
            };
            return Some(V::Text(v));
        }
        let Some(v) = value else {
            return self.read_declaration(tree, |d| V::Text(d.get(name, tree.rules)));
        };
        let mut d = self.read_declaration(tree, Clone::clone)?;
        if d.set(name, v, priority) {
            self.store(tree, d);
        }
        Some(V::Undefined)
    }
    pub fn invoke(
        &self,
        tree: &mut Tree,
        key: &str,
        action: Action,
        args: &[Argument],
        viewport: Option<Viewport>,
    ) -> Option<Reply> {
        let text = |i: usize| args.get(i)?.text();
        let set = action == Action::Set;
        if key == "length" {
            return Some(V::Number(self.length(tree, viewport)? as f64).into());
        }
        if key == "item" {
            return Some(
                self.item(tree, index(args.first()?)?, viewport)
                    .unwrap_or_else(|| {
                        if matches!(
                            self,
                            Self::Inline(_) | Self::Computed(..) | Self::Declaration(..)
                        ) {
                            V::Text(String::new()).into()
                        } else {
                            V::Null.into()
                        }
                    }),
            );
        }
        let value = match self {
            Self::Media(_, list) => match key {
                "media" => V::Text(list.text.clone()),
                "matches" => V::Bool(viewport.is_some_and(|v| list.matches(v, tree.media))),
                _ => return None,
            },
            Self::Inline(_) | Self::Computed(..) | Self::Declaration(..) => match key {
                "cssText" if set => {
                    if matches!(self, Self::Computed(..)) {
                        Self::readonly()
                    } else {
                        self.store(tree, cssom::Declaration::parse(text(0)?));
                        V::Undefined
                    }
                }
                "cssText" => V::Text(
                    self.read_declaration(tree, |d| d.serialize(tree.rules))
                        .unwrap_or_default(),
                ),
                "cssFloat" => self.property(tree, "float", text(0), "", viewport)?,
                "getPropertyValue" => self.property(tree, text(0)?, None, "", viewport)?,
                "getPropertyPriority" => V::Text(
                    self.read_declaration(tree, |d| {
                        d.priority(text(0).unwrap_or_default(), tree.rules)
                    })
                    .unwrap_or_default(),
                ),
                "setProperty" => self.property(
                    tree,
                    text(0)?,
                    Some(text(1).unwrap_or_default()),
                    text(2).unwrap_or_default(),
                    viewport,
                )?,
                "removeProperty" => {
                    if let Some(mut d) = self.read_declaration(tree, Clone::clone) {
                        let old = d.get(text(0)?, tree.rules);
                        if d.remove(text(0)?) {
                            self.store(tree, d);
                        }
                        V::Text(old)
                    } else {
                        Self::readonly()
                    }
                }
                "parentRule" => {
                    if let Self::Declaration(n, s, r) = self {
                        return Some(Reply::View(Self::Rule(*n, s.clone(), r.clone())));
                    } else {
                        V::Null
                    }
                }
                _ => return None,
            },
            Self::Sheet(n, s) => match key {
                "ownerNode" if tree.owns_sheet(*n, s) => V::Node(*n),
                "title" if tree.owns_sheet(*n, s) => tree[*n]
                    .attr("title")
                    .map_or(V::Null, |t| V::Text(t.into())),
                "href" => s.href().map_or(V::Null, V::Text),
                "ownerNode" | "title" | "parentStyleSheet" | "ownerRule" => V::Null,
                "type" => V::Text("text/css".into()),
                "disabled" if set => {
                    let Argument::Bool(v) = args.first()? else {
                        return None;
                    };
                    s.disable(*v);
                    if s.is_constructed() {
                        if let Some(doc) = s.owner_doc() {
                            tree.clear_layout(doc);
                        }
                    } else {
                        tree.invalidate_style(*n);
                    }
                    V::Undefined
                }
                "disabled" => V::Bool(s.disabled()),
                "cssRules" | "rules" if !s.origin_clean() => V::Throw(DomException::new(
                    "Cannot access rules of a cross-origin style sheet.".into(),
                    "SecurityError".into(),
                )),
                "cssRules" | "rules" => return Some(Reply::View(Self::Rules(*n, s.clone()))),
                "insertRule" | "deleteRule" => {
                    let result = s.edit(index(args.last()?)?, text(0));
                    if s.is_constructed() {
                        if let Some(doc) = s.owner_doc() {
                            tree.clear_layout(doc);
                        }
                    } else {
                        tree.invalidate_style(*n);
                    }
                    result
                }
                "addRule" => {
                    let selector = text(0).unwrap_or("undefined");
                    let style = text(1).unwrap_or("undefined");
                    let idx = match args.get(2) {
                        Some(Argument::Index(i)) => *i as usize,
                        _ => s.len(),
                    };
                    let result = s.edit(idx, Some(&format!("{selector} {{ {style} }}")));
                    match result {
                        V::Throw(_) => result,
                        _ => {
                            if s.is_constructed() {
                                if let Some(doc) = s.owner_doc() {
                                    tree.clear_layout(doc);
                                }
                            } else {
                                tree.invalidate_style(*n);
                            }
                            V::Number(-1.0)
                        }
                    }
                }
                "removeRule" => {
                    let idx = index(args.first().unwrap_or(&Argument::Missing))?;
                    let result = s.edit(idx, None);
                    if s.is_constructed() {
                        if let Some(doc) = s.owner_doc() {
                            tree.clear_layout(doc);
                        }
                    } else {
                        tree.invalidate_style(*n);
                    }
                    result
                }
                _ => return None,
            },
            Self::Rule(n, s, r) => match key {
                "cssText" => V::Text(r.text(tree.rules)),
                "type" => V::Number(1.0),
                "parentRule" => V::Null,
                "parentStyleSheet" if s.contains(r) => {
                    return Some(Reply::View(Self::Sheet(*n, s.clone())));
                }
                "parentStyleSheet" => V::Null,
                "selectorText" if set => {
                    if r.set_selector(text(0)?) {
                        if s.is_constructed() {
                            if let Some(doc) = s.owner_doc() {
                                tree.clear_layout(doc);
                            }
                        } else {
                            tree.invalidate_style(*n);
                        }
                    }
                    V::Undefined
                }
                "selectorText" => V::Text(r.selector()),
                "style" => {
                    let decl = Self::Declaration(*n, s.clone(), r.clone());
                    return if set {
                        decl.invoke(tree, "cssText", action, args, None)
                    } else {
                        Some(Reply::View(decl))
                    };
                }
                _ => return None,
            },
            _ => return None,
        };
        Some(value.into())
    }
}
