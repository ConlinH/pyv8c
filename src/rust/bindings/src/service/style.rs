//! Identity and heap edges for live views. Only the DOM owns style/layout data.
use super::{Kind, Output, Services, Session, Value, graph::Edge};
use pyv8c_web::{
    Action,
    service::Argument,
    tree::{
        NodeId,
        style::{Reply, View, Viewport},
    },
};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Views {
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
impl Services {
    pub(crate) fn style_sheet_for(&self, handle: u64) -> Option<pyv8c_web::tree::style::Sheet> {
        match self.styles.objects.get(&handle)? {
            View::Sheet(_, sheet) => Some(sheet.clone()),
            _ => None,
        }
    }
    pub(crate) fn viewport(&mut self, node: NodeId) -> Option<Viewport> {
        let path = self.loading.frame_path(self.tree.document(node))?;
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
        sheet: pyv8c_web::tree::style::Sheet,
    ) -> Option<u64> {
        let view = View::Sheet(doc, sheet);
        let key = view.identity()?;
        let handle = self.insert(view.object());
        self.services.styles.identities.insert(key, handle);
        self.services.styles.objects.insert(handle, view);
        Some(handle)
    }
    pub(crate) fn expose_sheet_handle(
        &mut self,
        doc: NodeId,
        sheet: pyv8c_web::tree::style::Sheet,
    ) -> Option<(u64, u32)> {
        let view = View::Sheet(doc, sheet);
        let brand = self.class_id(view.brand())?;
        let key = view.identity()?;
        let handle = if let Some(&h) = self.services.styles.identities.get(&key) {
            h
        } else {
            let h = self.insert(view.object());
            self.services.styles.identities.insert(key, h);
            self.services.styles.objects.insert(h, view);
            h
        };
        Some((handle, brand))
    }
    fn style_reply(&mut self, receiver: u64, value: Reply) -> Option<Output> {
        let (brand, handle) = match value {
            Reply::Value(value) => return self.output(value),
            Reply::Rect(rect) => {
                let brand = self.class_id("DOMRect")?;
                let list = matches!(
                    self.services.styles.objects.get(&receiver),
                    Some(View::Rects(_))
                );
                let handle = if let Some(&id) = self.services.styles.rects.get(&receiver) {
                    id
                } else {
                    let handle = self.insert(rect.object());
                    if list {
                        self.services.styles.rects.insert(receiver, handle);
                        self.services
                            .graph
                            .retain(handle, receiver, Edge::SameObject);
                    }
                    handle
                };
                (brand, handle)
            }
            Reply::View(view) => {
                let brand = self.class_id(view.brand())?;
                let key = view.identity();
                let handle = if let Some(handle) =
                    key.and_then(|k| self.services.styles.identities.get(&k).copied())
                {
                    handle
                } else {
                    let anchor = match view.node() {
                        Some(node) => Some(self.expose(node)?.handle),
                        None => None,
                    };
                    let handle = self.insert(view.object());
                    let s = &mut self.services;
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
    pub(super) fn serve_style(
        &mut self,
        receiver: u64,
        member: u32,
        action: Action,
        args: &[Argument],
    ) -> Option<Output> {
        let key = self.plan.name(member);
        let s = &mut self.services;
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
    pub(super) fn style_supports(&self, handle: u64, name: &str) -> bool {
        self.services
            .styles
            .objects
            .get(&handle)
            .is_some_and(|v| v.supports(name))
    }
    pub(super) fn style_named(
        &mut self,
        handle: u64,
        name: &str,
        value: Option<&str>,
    ) -> Option<Output> {
        let (view, viewport) = self.services.view(handle)?;
        let result = view.named(&mut self.services.tree, name, value, viewport)?;
        self.output(result)
    }
    pub(super) fn style_index(&mut self, handle: u64, index: u32) -> Option<Output> {
        let (view, viewport) = self.services.view(handle)?;
        let value = view.item(&mut self.services.tree, index as usize, viewport)?;
        self.style_reply(handle, value)
    }
    pub(super) fn style_keys(&mut self, handle: u64, named: bool) -> Option<Output> {
        let (view, viewport) = self.services.view(handle)?;
        if !named {
            let count = view.length(&mut self.services.tree, viewport)?;
            return self.output(Value::Number(count as f64));
        }
        super::string_list(
            &mut self.services.output,
            view.names()?.iter().map(|s| s.encode_utf16()),
        )
    }
}
