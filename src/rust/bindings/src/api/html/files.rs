use crate::bridge::arguments::*;
use crate::runtime::objects::Cleanup;
pub(crate) fn signature(owner: &str, key: &str, action: Action) -> Option<Inputs> {
    use Action::*;
    use Input::*;
    Some(match (owner, key, action) {
        ("HTMLInputElement", "files", Get) | ("FileList", "length", Get) => &[],
        ("HTMLInputElement", "files", Set) => &[Nullable(&Native("FileList"))],
        ("FileList", "item", Method) => &[Unsigned],
        _ => return None,
    })
}
pub(crate) fn execute(
    session: &mut Session,
    owner: &str,
    key: &str,
    action: Action,
    receiver: u64,
    args: &[Arg<'_>],
) -> Option<Return> {
    match (owner, key, action) {
        ("HTMLInputElement", "files", Action::Get) => {
            let node = session.dom.node_id(receiver)?;
            if !session.dom.is_file_input(node) {
                return Some(Return::Null);
            }
            let generation = session.dom.file_list_gen(node);
            if let Some((handle, saved_gen)) = session.dom.cached_file_list(node)
                && saved_gen == generation
                && session.objects.contains_key(&handle)
            {
                return Some(Return::SameObject(handle));
            }
            let handle = session.insert_owned(Cleanup::Graph, Object::host_object("FileList"));
            session
                .dom
                .set_file_list(node, handle, generation, Vec::new());
            Some(Return::SameObject(handle))
        }
        ("HTMLInputElement", "files", Action::Set) => {
            let node = session.dom.node_id(receiver)?;
            let [Arg::Handle(id)] = args else {
                return None;
            };
            if session.dom.is_file_input(node) {
                if *id == 0 {
                    session.dom.replace_file_list(node, Vec::new());
                } else if let Some(blobs) = session.dom.file_list(*id) {
                    let cloned = blobs.to_vec();
                    session.dom.replace_file_list(node, cloned);
                }
            }
            Some(Return::Undefined)
        }
        ("FileList", "length", Action::Get) => {
            Some(Return::Number(session.dom.file_list(receiver)?.len() as f64))
        }
        ("FileList", "item", Action::Method) => {
            let [Arg::Number(n)] = args else {
                return None;
            };
            let idx = n.trunc().rem_euclid(4_294_967_296.0) as usize;
            let Some(blob) = session.dom.file_list(receiver)?.get(idx).cloned() else {
                return Some(Return::Null);
            };
            Some(Return::Object(session.insert(blob.into_object())))
        }
        _ => None,
    }
}

impl crate::runtime::dom::DomState {
    pub(crate) fn is_file_input(&self, node: pyv8c_web::dom::tree::NodeId) -> bool {
        self.tree.is_html_tag(node, "input") && self.tree.input_type(node) == "file"
    }
    pub(crate) fn file_list_gen(&self, node: pyv8c_web::dom::tree::NodeId) -> u64 {
        self.tree.file_list_gen(node)
    }
    pub(crate) fn cached_file_list(
        &self,
        node: pyv8c_web::dom::tree::NodeId,
    ) -> Option<(u64, u64)> {
        self.graph.input_files.get(&node).copied()
    }
    pub(crate) fn set_file_list(
        &mut self,
        node: pyv8c_web::dom::tree::NodeId,
        handle: u64,
        generation: u64,
        blobs: Vec<pyv8c_web::primitives::binary::Blob>,
    ) {
        self.graph.file_lists.insert(handle, blobs);
        self.graph.input_files.insert(node, (handle, generation));
    }
    pub(crate) fn file_list(&self, handle: u64) -> Option<&[pyv8c_web::primitives::binary::Blob]> {
        self.graph.file_lists.get(&handle).map(Vec::as_slice)
    }
    pub(crate) fn replace_file_list(
        &mut self,
        node: pyv8c_web::dom::tree::NodeId,
        blobs: Vec<pyv8c_web::primitives::binary::Blob>,
    ) {
        if let Some(&(handle, _)) = self.graph.input_files.get(&node)
            && let Some(slot) = self.graph.file_lists.get_mut(&handle)
        {
            *slot = blobs;
        }
    }
}
