use crate::bridge::service::*;
pub(crate) fn dom_signature(
    owner: &str,
    key: &str,
    action: pyv8c_web::Action,
) -> Option<&'static [pyv8c_web::protocol::service::Param]> {
    use pyv8c_web::Action;
    match (owner, key, action) {
        ("Document", "defaultView", Action::Get)
        | ("HTMLIFrameElement", "contentWindow" | "contentDocument", Action::Get) => Some(&[]),
        _ => None,
    }
}

impl Session {
    pub(crate) fn frame_property(&self, handle: u64, key: &str) -> Option<Output> {
        let node = *self.dom.graph.nodes.get(&handle)?;
        let load = &self.dom.loading;
        let reply = match key {
            "defaultView" => load.owner(node).map(|id| (Kind::Window, id)),
            _ => load.child(node).and_then(|c| {
                if key == "contentWindow" {
                    Some((Kind::Window, c.active))
                } else if load.same_origin(c.parent, c.active) {
                    Some((Kind::Document, c.active))
                } else {
                    None
                }
            }),
        };
        Some(reply.map_or_else(
            || Output {
                kind: Kind::Null,
                ..Default::default()
            },
            |(kind, id)| Output {
                kind,
                handle: id as u64,
                ..Default::default()
            },
        ))
    }
    pub(crate) fn window_property(&self, realm: u32, key: &str) -> Option<Value> {
        let load = &self.dom.loading;
        let value = match key {
            "opener" => Value::Null,
            // Embedded windows have no independent UI or script-opened top level.
            "blur" | "focus" | "close" => Value::Undefined,
            "length" => Value::Number(load.length(realm).into()),
            "closed" => Value::Bool(!self.timelines.contains_key(&realm)),
            "frameElement" => load
                .parent(realm)
                .filter(|&(p, _)| load.same_origin(p, realm))
                .map_or(Value::Null, |(_, n)| Value::Node(n)),
            _ => return None,
        };
        Some(value)
    }
}
