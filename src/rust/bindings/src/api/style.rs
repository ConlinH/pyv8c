//! Identity and heap edges for live views. Only the DOM owns style/layout data.
use crate::bridge::commands::{Command, Op, create_cmd, dispatch_event_cmd};
use crate::bridge::service::{DomState, Kind, Output, Session, Value, graph::Edge};
use crate::runtime::objects::Cleanup;
use pyv8c_web::{
    Action,
    dom::tree::{
        NodeId,
        style::{Reply, View, Viewport},
    },
    protocol::service::Argument,
    runtime::layout_observers::Dependencies,
};
use std::collections::HashMap;

pub(crate) struct TrackedMediaQuery {
    pub(crate) handle: u64,
    pub(crate) realm: u32,
    pub(crate) doc: NodeId,
    pub(crate) list: std::rc::Rc<pyv8c_web::dom::tree::style::MediaList>,
    pub(crate) last_matches: bool,
    pub(crate) deps: Dependencies,
    pub(crate) top_viewport: Viewport,
    pub(crate) retained_on_doc: bool,
}

#[derive(Default)]
pub(crate) struct Views {
    objects: HashMap<u64, View>,
    identities: HashMap<(NodeId, &'static str, usize), u64>,
    rects: HashMap<(u64, usize), u64>,
    pub(crate) media_queries: Vec<TrackedMediaQuery>,
}
impl Views {
    pub fn release(&mut self, handle: u64) {
        if let Some(view) = self.objects.remove(&handle) {
            if let Some(key) = view.identity() {
                self.identities.remove(&key);
            }
            self.rects.retain(|&(list_h, _), _| list_h != handle);
        }
        self.media_queries.retain(|entry| entry.handle != handle);
    }
    pub fn retire_realm(&mut self, realm: u32) {
        self.media_queries.retain(|entry| entry.realm != realm);
    }
    pub fn media_query_refresh(&self, handle: u64, target: &pyv8c_web::object::Object) -> bool {
        let Some(entry) = self.media_queries.iter().find(|e| e.handle == handle) else {
            return false;
        };
        let has = pyv8c_web::runtime::events::has_change_listener(target);
        has != entry.retained_on_doc
    }
    pub fn insert_rect_list(
        &mut self,
        handle: u64,
        rects: Vec<pyv8c_web::dom::tree::style::Geometry>,
    ) {
        self.objects.insert(handle, View::Rects(rects));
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
    pub(crate) fn top_viewport(&self) -> Option<Viewport> {
        let dim = |key| Some(self.env.value("Window", key)?.as_f64()? as f32);
        Some(Viewport {
            width: dim("innerWidth")?,
            height: dim("innerHeight")?,
        })
    }
    pub(crate) fn track_media_query(
        &mut self,
        handle: u64,
        doc: NodeId,
        list: std::rc::Rc<pyv8c_web::dom::tree::style::MediaList>,
    ) {
        let Some(realm) = self.loading.owner(doc) else {
            return;
        };
        let mut deps = Dependencies::default();
        deps.watch(&self.tree, doc);
        let path = self.loading.frame_path(doc).unwrap_or_default();
        for &frame in &path {
            deps.watch(&self.tree, self.tree.document(frame));
        }
        let top_viewport = self.top_viewport().unwrap_or_default();
        let viewport = self.viewport_for_path(path);
        let last_matches = viewport.is_some_and(|v| self.tree.media_list_matches(&list, v));
        self.styles.media_queries.push(TrackedMediaQuery {
            handle,
            realm,
            doc,
            list,
            last_matches,
            deps,
            top_viewport,
            retained_on_doc: false,
        });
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
                let index = 0usize;
                let handle =
                    if list && let Some(&id) = self.dom.styles.rects.get(&(receiver, index)) {
                        id
                    } else {
                        let handle = self.insert(rect.object());
                        if list {
                            self.dom.styles.rects.insert((receiver, index), handle);
                            self.dom.graph.retain(handle, receiver, Edge::SameObject);
                        }
                        handle
                    };
                (brand, handle)
            }
            Reply::View(view) => {
                let brand = self.class_id(view.brand())?;
                let key = view.identity();
                let media_info = if let View::Media(doc, ref list) = view {
                    Some((doc, list.clone()))
                } else {
                    None
                };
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
                    if let Some((doc, list)) = media_info {
                        s.track_media_query(handle, doc, list);
                    }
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
        if let Reply::Rect(rect) = value {
            let brand = self.class_id("DOMRect")?;
            let rect_handle =
                if let Some(&id) = self.dom.styles.rects.get(&(handle, index as usize)) {
                    id
                } else {
                    let id = self.insert(rect.object());
                    self.dom.styles.rects.insert((handle, index as usize), id);
                    self.dom.graph.retain(id, handle, Edge::SameObject);
                    id
                };
            return Some(Output {
                kind: Kind::Object,
                brand,
                handle: rect_handle,
                ..Default::default()
            });
        }
        self.style_reply(handle, value)
    }
    pub(crate) fn media_query_related(
        &mut self,
        owner: u64,
    ) -> Option<crate::bridge::effects::Output> {
        let idx = self
            .dom
            .styles
            .media_queries
            .iter()
            .position(|e| e.handle == owner)?;
        let target = self.objects.get(&owner)?;
        let want = pyv8c_web::runtime::events::has_change_listener(target);
        let entry = &self.dom.styles.media_queries[idx];
        if want == entry.retained_on_doc {
            return None;
        }
        let doc = entry.doc;
        let doc_handle = self.dom.graph.pins.get(&doc).copied()?;
        self.dom.styles.media_queries[idx].retained_on_doc = want;
        let op = if want { Op::Link } else { Op::Unlink };
        Some(
            self.effects
                .store_commands(vec![Command::new(op, doc_handle, owner)]),
        )
    }
    pub(crate) fn has_dirty_media_queries(&self, realm: u32) -> bool {
        let top = self.dom.top_viewport().unwrap_or_default();
        self.dom.styles.media_queries.iter().any(|entry| {
            entry.realm == realm
                && (entry.top_viewport != top || entry.deps.changed(&self.dom.tree))
        })
    }
    pub(crate) fn poll_media_queries(&mut self, realm: u32) -> Option<u64> {
        let top = self.dom.top_viewport().unwrap_or_default();
        let dirty: Vec<usize> = self
            .dom
            .styles
            .media_queries
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                entry.realm == realm
                    && (entry.top_viewport != top || entry.deps.changed(&self.dom.tree))
            })
            .map(|(i, _)| i)
            .collect();
        if dirty.is_empty() {
            return None;
        }
        let time_stamp = self
            .timelines
            .get(&realm)
            .and_then(|t| t.clock.read("now"))
            .unwrap_or(0.0);
        let mut cmds = Vec::new();
        let mql_event_brand = self.class_id("MediaQueryListEvent")?;
        for idx in dirty {
            let (handle, doc, list, prev) = {
                let entry = &self.dom.styles.media_queries[idx];
                (
                    entry.handle,
                    entry.doc,
                    entry.list.clone(),
                    entry.last_matches,
                )
            };
            if !self.dom.tree.contains_id(doc) {
                continue;
            }
            let path = self.dom.loading.frame_path(doc).unwrap_or_default();
            let mut next_deps = Dependencies::default();
            next_deps.watch(&self.dom.tree, doc);
            for &frame in &path {
                next_deps.watch(&self.dom.tree, self.dom.tree.document(frame));
            }
            let viewport = self.dom.viewport_for_path(path);
            let now_matches = viewport.is_some_and(|v| self.dom.tree.media_list_matches(&list, v));
            let entry = &mut self.dom.styles.media_queries[idx];
            entry.deps = next_deps;
            entry.top_viewport = top;
            if now_matches != prev {
                entry.last_matches = now_matches;
                let media_u16: Vec<u16> = list.text_str().encode_utf16().collect();
                let ev = pyv8c_web::runtime::events::media_query_list_event(
                    &"change".encode_utf16().collect::<Vec<_>>(),
                    false,
                    false,
                    false,
                    time_stamp,
                    media_u16,
                    now_matches,
                );
                let ev_handle = self.insert(ev);
                cmds.push(create_cmd(mql_event_brand, ev_handle));
                cmds.push(dispatch_event_cmd(handle, ev_handle));
            }
        }
        if cmds.is_empty() {
            None
        } else {
            Some(self.effects.queue_task(realm, cmds))
        }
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
