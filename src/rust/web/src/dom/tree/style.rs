//! Document-owned CSSOM and layout. Wrappers keep node identities, never a copy
//! of computed style. Both geometry and resolved values use the same flush.
mod cascade;
mod cssom;
mod layout;
mod media;
mod sheet;
pub(super) mod values;
mod view;
pub use cssom::{escape, supports_condition, supports_pair};
pub(super) use media::Device;
pub use media::MediaList;
pub use sheet::Sheet;
pub use view::{Reply, View, signature};

use super::{NodeId, Tree};
use std::collections::{BTreeMap, HashMap};
type Properties = BTreeMap<String, String>;

#[derive(Default, Clone, Copy, PartialEq)]
pub struct Viewport {
    pub width: f32,
    pub height: f32,
}

#[derive(Default, Copy, Clone)]
pub struct Geometry {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub offset_left: f32,
    pub offset_top: f32,
    pub offset_width: f32,
    pub offset_height: f32,
    pub content_width: f32,
    pub content_height: f32,
    pub client_width: f32,
    pub client_height: f32,
    pub client_left: f32,
    pub client_top: f32,
    pub scroll_width: f32,
    pub scroll_height: f32,
    pub border_width: f32,
    pub border_height: f32,
    pub padding_left: f32,
    pub padding_top: f32,
    pub vertical_writing_mode: bool,
    pub offset_parent: Option<NodeId>,
}
// A CSSOM mutation keeps declaration order, while parsing a new attribute
// groups !important entries last. Do not feed reflected text back into CSSOM.
#[derive(Default, Clone)]
pub(super) struct InlineStyle(std::cell::OnceCell<Box<cssom::Declaration>>);
impl super::LiveNode {
    fn inline_style(&self) -> Option<&cssom::Declaration> {
        let source = self.attr("style")?;
        Some(
            self.inline
                .0
                .get_or_init(|| Box::new(cssom::Declaration::parse(source))),
        )
    }
}
struct Snapshot {
    viewport: Viewport,
    styles: HashMap<NodeId, Properties>,
    // None means a style-only read has run the cascade but not the solver.
    boxes: Option<HashMap<NodeId, Geometry>>,
    hit_order: Vec<NodeId>,
}
#[derive(Default)]
pub(super) struct State {
    current: Option<Box<Snapshot>>,
    sheets: HashMap<NodeId, Sheet>,
    layout_version: u64,
}
impl State {
    fn invalidate(&mut self) {
        self.current = None;
        self.layout_version = self.layout_version.wrapping_add(1);
    }
}
impl Tree {
    pub(super) fn invalidate_style(&mut self, id: NodeId) {
        let doc = self[id].document;
        // An observer may have measured a detached node before the first snapshot.
        // Without a snapshot advance the version cheaply, without walking ancestors.
        if self
            .documents
            .get(&doc)
            .is_some_and(|d| d.style.current.is_none() || self.connected(id))
        {
            self.clear_layout(doc);
        }
    }
    pub(super) fn invalidate_sheet(&mut self, id: NodeId) {
        self.invalidate_style(id);
        let doc = self[id].document;
        let sheet = match self[id].kind {
            3 => self[id].parent,
            1 => Some(id),
            _ => None,
        }
        .filter(|&n| self[n].name == "style");
        let Some(document) = self.documents.get_mut(&doc) else {
            return;
        };
        if let Some(sheet) = sheet {
            document.style.sheets.remove(&sheet);
        }
    }
    pub fn clear_layout(&mut self, document: NodeId) {
        if let Some(doc) = self.documents.get_mut(&document) {
            doc.style.invalidate();
        }
    }
    pub fn layout_version(&self, document: NodeId) -> u64 {
        self.documents
            .get(&document)
            .map_or(0, |d| d.style.layout_version)
    }
    fn flush(
        &mut self,
        id: NodeId,
        viewport: Option<Viewport>,
        geometry: bool,
    ) -> Option<&Snapshot> {
        let viewport = viewport?;
        let doc = self[id].document;
        let cached = &self.documents.get(&doc)?.style.current;
        let mut snapshot = if cached.as_ref().is_none_or(|s| s.viewport != viewport) {
            if !self.connected(id) {
                return None;
            }
            // A CSSOM wrapper and a new cascade read the very same parsed rules,
            // including style elements inside connected shadow roots.
            let missing: Vec<_> = self
                .shadow_including_subtree(doc)
                .filter(|&n| {
                    (self[n].name == "style" && self[n].kind == 1)
                        && !self.documents[&doc].style.sheets.contains_key(&n)
                })
                .collect();
            for id in missing {
                self.sheet(id);
            }
            Box::new(Snapshot {
                viewport,
                styles: cascade::compute(self, doc, viewport),
                boxes: None,
                hit_order: Vec::new(),
            })
        } else if geometry && cached.as_ref()?.boxes.is_none() {
            self.documents.get_mut(&doc)?.style.current.take()?
        } else {
            return self.documents.get(&doc)?.style.current.as_deref();
        };
        if geometry {
            let (boxes, hit_order) = layout::solve(self, doc, viewport, &mut snapshot.styles);
            snapshot.boxes = Some(boxes);
            snapshot.hit_order = hit_order;
        }
        Some(self.documents.get_mut(&doc)?.style.current.insert(snapshot))
    }
    pub fn geometry(&mut self, id: NodeId, viewport: Option<Viewport>) -> Option<Geometry> {
        self.flush(id, viewport, true)?
            .boxes
            .as_ref()?
            .get(&id)
            .copied()
    }
    pub fn computed_style_prop(
        &mut self,
        id: NodeId,
        viewport: Option<Viewport>,
        name: &str,
    ) -> Option<String> {
        self.flush(id, viewport, layout::needs_geometry(name))?
            .styles
            .get(&id)?
            .get(name)
            .cloned()
    }
    fn hit_eligible(styles: &HashMap<NodeId, Properties>, id: NodeId) -> bool {
        let Some(s) = styles.get(&id) else {
            return false;
        };
        let get = |k: &str| s.get(k).map_or("", String::as_str);
        get("display") != "none"
            && !matches!(get("visibility"), "hidden" | "collapse")
            && get("pointer-events") != "none"
    }
    pub fn hit_test_deep(
        &mut self,
        doc: NodeId,
        x: f64,
        y: f64,
        viewport: Option<Viewport>,
    ) -> Option<NodeId> {
        let vp = viewport?;
        if !x.is_finite()
            || !y.is_finite()
            || x < 0.0
            || y < 0.0
            || x >= f64::from(vp.width)
            || y >= f64::from(vp.height)
        {
            return None;
        }
        let html = self.element(doc);
        let snap = self.flush(doc, viewport, true)?;
        let boxes = snap.boxes.as_ref()?;
        for &id in snap.hit_order.iter().rev() {
            if !Self::hit_eligible(&snap.styles, id) {
                continue;
            }
            let Some(g) = boxes.get(&id) else {
                continue;
            };
            if g.width <= 0.0 || g.height <= 0.0 {
                continue;
            }
            let bx = f64::from(g.x);
            let by = f64::from(g.y);
            if x >= bx && x < bx + f64::from(g.width) && y >= by && y < by + f64::from(g.height) {
                return Some(id);
            }
        }
        html.filter(|&id| Self::hit_eligible(&snap.styles, id))
    }
    pub fn elements_from_point(
        &mut self,
        scope: NodeId,
        x: f64,
        y: f64,
        viewport: Option<Viewport>,
    ) -> Vec<NodeId> {
        let Some(vp) = viewport else {
            return Vec::new();
        };
        if !x.is_finite()
            || !y.is_finite()
            || x < 0.0
            || y < 0.0
            || x >= f64::from(vp.width)
            || y >= f64::from(vp.height)
        {
            return Vec::new();
        }
        let doc = self[scope].document;
        let html = self.element(doc);
        let Some(snap) = self.flush(doc, viewport, true) else {
            return Vec::new();
        };
        let Some(boxes) = snap.boxes.as_ref() else {
            return Vec::new();
        };
        let mut raw_hits = Vec::new();
        for &id in snap.hit_order.iter().rev() {
            if !Self::hit_eligible(&snap.styles, id) {
                continue;
            }
            let Some(g) = boxes.get(&id) else {
                continue;
            };
            if g.width <= 0.0 || g.height <= 0.0 {
                continue;
            }
            let bx = f64::from(g.x);
            let by = f64::from(g.y);
            if x >= bx && x < bx + f64::from(g.width) && y >= by && y < by + f64::from(g.height) {
                raw_hits.push(id);
            }
        }
        if let Some(h) = html
            && Self::hit_eligible(&snap.styles, h)
        {
            raw_hits.push(h);
        }
        let mut out = Vec::with_capacity(raw_hits.len());
        for hit in raw_hits {
            let retargeted = self.retarget_node(hit, scope);
            if !out.contains(&retargeted) {
                out.push(retargeted);
            }
        }
        out
    }
    pub fn element_from_point(
        &mut self,
        scope: NodeId,
        x: f64,
        y: f64,
        viewport: Option<Viewport>,
    ) -> Option<NodeId> {
        self.elements_from_point(scope, x, y, viewport)
            .into_iter()
            .next()
    }
    pub(super) fn is_scroll_container(
        &mut self,
        id: NodeId,
        viewport: Option<Viewport>,
        vertical: bool,
    ) -> Option<bool> {
        let key = if vertical { "overflow-y" } else { "overflow-x" };
        let val = self
            .flush(id, viewport, true)?
            .styles
            .get(&id)?
            .get(key)
            .map(String::as_str)
            .unwrap_or("visible");
        Some(matches!(val, "auto" | "scroll" | "hidden" | "clip"))
    }
    pub fn is_scroll_container_any(&mut self, id: NodeId, viewport: Option<Viewport>) -> bool {
        let Some(styles) = self
            .flush(id, viewport, true)
            .and_then(|s| s.styles.get(&id))
        else {
            return false;
        };
        ["overflow-x", "overflow-y"].iter().any(|k| {
            styles
                .get(*k)
                .is_some_and(|v| matches!(v.as_str(), "auto" | "scroll" | "hidden" | "clip"))
        })
    }
    pub fn is_node_visible_for_io(
        &mut self,
        id: NodeId,
        viewport: Option<Viewport>,
        ancestors: &[NodeId],
    ) -> bool {
        if !self.contains_id(id) || !self.connected(id) {
            return false;
        }
        let Some(snap) = self.flush(id, viewport, true) else {
            return false;
        };
        for node in ancestors {
            let Some(styles) = snap.styles.get(node) else {
                return false;
            };
            let get = |k: &str| styles.get(k).map_or("", String::as_str);
            if get("display") == "none"
                || matches!(get("visibility"), "hidden" | "collapse")
                || get("opacity")
                    .parse::<f32>()
                    .is_ok_and(|opacity| opacity < 1.)
            {
                return false;
            }
        }
        true
    }
    pub fn tree_depth(&self, id: NodeId) -> usize {
        if !self.contains_id(id) || !self.connected(id) {
            return 0;
        }
        self.shadow_including_ancestors(id).len()
    }
}
