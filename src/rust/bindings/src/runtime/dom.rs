use crate::api::{canvas::context as canvas, dom::mutation_observer as observer, style};
use crate::bridge::service::*;
use crate::document as loading;
#[derive(Default)]
pub(crate) struct DomState {
    pub(crate) env: Environment,
    pub(crate) tree: Tree,
    pub(crate) styles: style::Views,
    pub(crate) canvases: canvas::Contexts,
    pub(crate) loading: loading::Loading,
    pub(crate) graph: Graph,
    pub(crate) mutations: observer::State,
    pub(crate) microtask_events: std::collections::HashMap<
        u32,
        std::collections::VecDeque<(u64, &'static std::ffi::CStr, bool)>,
    >,
    pub(crate) output: Vec<u16>,
}
impl DomState {
    pub fn new(rules: pyv8c_web::dom::tree::DomRules) -> Self {
        let mut dom = Self {
            tree: Tree::new(rules),
            ..Self::default()
        };
        dom.tree.set_media_environment(&dom.env);
        dom
    }
    pub(crate) fn base_uri(&self, handle: u64) -> Option<String> {
        Some(self.tree.base_uri(*self.graph.nodes.get(&handle)?))
    }
    pub(crate) fn clear_links(&mut self) {
        self.graph.links.clear();
    }
    pub(crate) fn node_id(&self, handle: u64) -> Option<pyv8c_web::dom::tree::NodeId> {
        self.graph.nodes.get(&handle).copied()
    }
    pub(crate) fn document_token(&self, realm: u32) -> Option<u32> {
        self.loading.token(realm)
    }
    pub fn release_mutation(&mut self, handle: u64) {
        self.mutations.records.remove(&handle);
        self.mutations.observers.release(handle);
        self.tree
            .set_collecting(self.mutations.observers.collecting());
    }
    pub fn release_graph(&mut self, handle: u64) {
        if let Some(&node) = self.graph.nodes.get(&handle) {
            self.mutations.observers.forget_target(node);
            self.tree
                .set_collecting(self.mutations.observers.collecting());
        }
        self.graph.release(&mut self.tree, handle);
    }
}
