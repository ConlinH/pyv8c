//! Identity and heap edges for live views. Only the DOM owns style/layout data.
use crate::bridge::service::{DomState, Kind, Output, Session, Value, graph::Edge};
use crate::runtime::objects::Cleanup;
use pyv8c_web::{
    Action,
    dom::tree::{
        NodeId,
        style::{Reply, View, Viewport},
    },
    protocol::service::Argument,
};
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct Views {
    objects: HashMap<u64, View>,
    identities: HashMap<(NodeId, &'static str, usize), u64>,
    rects: HashMap<u64, u64>,
}
impl Views {
    pub fn release(&mut self, handle: u64) {
        if let Some(view) = self.objects.remove(&handle) {
            if let Some(key) = view.identity() {
                self.identities.remove(&key);
            }
            self.rects.remove(&handle);
        }
    }
}
impl DomState {
    pub(crate) fn style_sheet_for(&self, handle: u64) -> Option<pyv8c_web::css::Sheet> {
        match self.styles.objects.get(&handle)? {
            View::Sheet(_, sheet) => Some(sheet.clone()),
            _ => None,
        }
    }
    pub(crate) fn viewport(&mut self, node: NodeId) -> Option<Viewport> {
        let path = self.loading.frame_path(self.tree.document(node))?;
        self.viewport_for_path(path)
    }
    pub(crate) fn viewport_for_path(&mut self, path: Vec<NodeId>) -> Option<Viewport> {
        let dim = |key| Some(self.env.value("Window", key)?.as_f64()? as f32);
        let mut viewport = Viewport {
            width: dim("innerWidth")?,
            height: dim("innerHeight")?,
        };
        for frame in path.into_iter().rev() {
            let b = self.tree.geometry(frame, Some(viewport))?;
            viewport = Viewport {
                width: b.content_width.round(),
                height: b.content_height.round(),
            };
        }
        Some(viewport)
    }
    fn view(&mut self, receiver: u64) -> Option<(View, Option<Viewport>)> {
        let view = self.styles.objects.get(&receiver)?.clone();
        let viewport = if view.needs_viewport() {
            self.viewport(view.node()?)
        } else {
            None
        };
        Some((view, viewport))
    }
}
impl Session {
    pub(crate) fn insert_sheet_view(
        &mut self,
        doc: NodeId,
        sheet: pyv8c_web::css::Sheet,
    ) -> Option<u64> {
        let view = View::Sheet(doc, sheet);
        let key = view.identity()?;
        let handle = self.insert_owned(Cleanup::Style, view.object());
        self.dom.styles.identities.insert(key, handle);
        self.dom.styles.objects.insert(handle, view);
        Some(handle)
    }
    pub(crate) fn expose_sheet_handle(
        &mut self,
        doc: NodeId,
        sheet: pyv8c_web::css::Sheet,
    ) -> Option<(u64, u32)> {
        let view = View::Sheet(doc, sheet);
        let brand = self.class_id(view.brand())?;
        let key = view.identity()?;
        let handle = if let Some(&h) = self.dom.styles.identities.get(&key) {
            h
        } else {
            let h = self.insert_owned(Cleanup::Style, view.object());
            self.dom.styles.identities.insert(key, h);
            self.dom.styles.objects.insert(h, view);
            h
        };
        Some((handle, brand))
    }
    fn style_reply(&mut self, receiver: u64, value: Reply) -> Option<Output> {
        let (brand, handle) = match value {
            Reply::Value(value) => return self.output(value),
            Reply::Rect(rect) => {
                let brand = self.class_id("DOMRect")?;
                let list = matches!(self.dom.styles.objects.get(&receiver), Some(View::Rects(_)));
                let handle = if let Some(&id) = self.dom.styles.rects.get(&receiver) {
                    id
                } else {
                    let handle = self.insert(rect.object());
                    if list {
                        self.dom.styles.rects.insert(receiver, handle);
                        self.dom.graph.retain(handle, receiver, Edge::SameObject);
                    }
                    handle
                };
                (brand, handle)
            }
            Reply::View(view) => {
                let brand = self.class_id(view.brand())?;
                let key = view.identity();
                let handle = if let Some(handle) =
                    key.and_then(|k| self.dom.styles.identities.get(&k).copied())
                {
                    handle
                } else {
                    let anchor = match view.node() {
                        Some(node) => Some(self.expose(node)?.handle),
                        None => None,
                    };
                    let handle = self.insert_owned(Cleanup::Style, view.object());
                    let s = &mut self.dom;
                    if let Some(anchor) = anchor {
                        let edge = if matches!(view, View::Inline(_) | View::Sheets(_)) {
                            Edge::SameObject
                        } else {
                            Edge::Retain
                        };
                        s.graph.retain(handle, anchor, edge);
                    }
                    if let Some(key) = key {
                        s.styles.identities.insert(key, handle);
                    }
                    s.styles.objects.insert(handle, view);
                    handle
                };
                (brand, handle)
            }
        };
        Some(Output {
            kind: Kind::Object,
            brand,
            handle,
            ..Default::default()
        })
    }
    pub(crate) fn serve_style(
        &mut self,
        receiver: u64,
        member: u32,
        action: Action,
        args: &[Argument],
    ) -> Option<Output> {
        let key = self.plan.name(member);
        let s = &mut self.dom;
        let value = if let Some((view, viewport)) = s.view(receiver) {
            view.invoke(&mut s.tree, key, action, args, viewport)?
        } else {
            let node = if key == "getComputedStyle" {
                let Argument::Node(id) = args.first()? else {
                    return None;
                };
                *id
            } else {
                *s.graph.nodes.get(&receiver)?
            };
            let viewport = if matches!(
                key,
                "style" | "sheet" | "styleSheets" | "disabled" | "getComputedStyle" | "matchMedia"
            ) {
                None
            } else {
                s.viewport(node)
            };
            s.tree.style_api(node, key, action, args, viewport)?
        };
        self.style_reply(receiver, value)
    }
    pub(crate) fn style_supports(&self, handle: u64, name: &str) -> bool {
        self.dom
            .styles
            .objects
            .get(&handle)
            .is_some_and(|v| v.supports(name))
    }
    pub(crate) fn style_named(
        &mut self,
        handle: u64,
        name: &str,
        value: Option<&str>,
    ) -> Option<Output> {
        let (view, viewport) = self.dom.view(handle)?;
        let result = view.named(&mut self.dom.tree, name, value, viewport)?;
        self.output(result)
    }
    pub(crate) fn style_index(&mut self, handle: u64, index: u32) -> Option<Output> {
        let (view, viewport) = self.dom.view(handle)?;
        let value = view.item(&mut self.dom.tree, index as usize, viewport)?;
        self.style_reply(handle, value)
    }
    pub(crate) fn style_keys(&mut self, handle: u64, named: bool) -> Option<Output> {
        let (view, viewport) = self.dom.view(handle)?;
        if !named {
            let count = view.length(&mut self.dom.tree, viewport)?;
            return self.output(Value::Number(count as f64));
        }
        crate::bridge::service::string_list(
            &mut self.dom.output,
            view.names()?.iter().map(|s| s.encode_utf16()),
        )
    }
}

use crate::bridge::arguments::{Arg, Input, Inputs, Return};
pub(crate) fn signature(owner: &str, key: &str, action: Action) -> Option<Inputs> {
    use Action::*;
    use Input::*;
    Some(match (owner, key, action) {
        ("CSS", "escape", Static) => &[Text],
        ("CSS", "supports", Static) => &[Text, Overload(&Text)],
        _ => return None,
    })
}
pub(crate) fn execute(owner: &str, key: &str, action: Action, args: &[Arg<'_>]) -> Option<Return> {
    match (owner, key, action) {
        ("CSS", "escape", Action::Static) => {
            let [Arg::Text(value)] = args else {
                return None;
            };
            let escaped = pyv8c_web::css::escape(&String::from_utf16_lossy(value));
            Some(Return::Text(escaped.encode_utf16().collect()))
        }
        ("CSS", "supports", Action::Static) => match args {
            [Arg::Text(prop), Arg::Missing] => {
                let text = String::from_utf16_lossy(prop);
                Some(Return::Boolean(pyv8c_web::css::supports_condition(&text)))
            }
            [Arg::Text(prop), Arg::Text(val)] => {
                let prop = String::from_utf16_lossy(prop);
                let val = String::from_utf16_lossy(val);
                Some(Return::Boolean(pyv8c_web::css::supports_pair(&prop, &val)))
            }
            _ => None,
        },
        _ => None,
    }
}
