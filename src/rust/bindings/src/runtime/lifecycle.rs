//! One orchestration point. Object GC, Realm retirement and session teardown are distinct.
use super::session::Session;
use crate::diagnostics::{Reporter, runtime_log};
impl Session {
    fn release_object(&mut self, id: u64) {
        use super::objects::Cleanup;
        let Some((cleanup, effects)) = self.objects.detach(id) else {
            return;
        };
        self.extensions.release(id);
        if effects {
            self.effects.release(id);
        }
        match cleanup {
            Cleanup::Value => (),
            Cleanup::Graph => {
                if let Some(node) = self.dom.node_id(id) {
                    self.observers.release_node(node);
                }
                self.dom.release_graph(id);
            }
            Cleanup::Style => self.dom.styles.release(id),
            Cleanup::Canvas => self.dom.canvases.release(id),
            Cleanup::Mutation => self.dom.release_mutation(id),
            Cleanup::LayoutObserver => self.observers.release_object(id),
            Cleanup::Storage => self.storage.release(id),
            Cleanup::Performance => self.performance.release(id),
            Cleanup::Navigator => {
                self.navigator_realms.remove(&id);
            }
            Cleanup::NavigatorSub => self.navigator.release(id),
            Cleanup::Crypto => self.crypto.release(id),
            Cleanup::Geometry => self.geometry.release(id),
            Cleanup::Registry => self.custom_elements.release(id),
            Cleanup::Message => self
                .messages
                .release_with_hub(id, &self.storage.profile.broadcast),
            Cleanup::Xhr(realm) => {
                if let Some(timeline) = self.timelines.get_mut(&realm) {
                    timeline.resources.release(id);
                }
            }
            Cleanup::WebSocket(_) => self.websockets.release(id),
            Cleanup::EventSource(_) => self.event_sources.release(id),
            Cleanup::Streams => self.streams.release(id, &mut self.script),
            Cleanup::Range => self.dom.tree.range_remove(id),
            Cleanup::Selection => {
                if let Some(scope) = self.dom.graph.selection_scopes.remove(&id) {
                    self.dom.graph.selections.remove(&scope);
                }
            }
            Cleanup::Traversal => self
                .traversal
                .release(id, &mut self.dom.tree, &mut self.script),
        }
    }
    fn retire_realm(&mut self, realm: u32) {
        runtime_log!(Reporter::for_session(self), 1, "realm.retiring", {"realm":realm});
        self.trace.reset_assignment();
        self.messages
            .retire_with_hub(realm, &self.storage.profile.broadcast);
        self.extensions.retire(realm);
        self.storage.retire(realm, &mut self.objects);
        self.performance.retire(realm);
        self.crypto.retire(realm);
        crate::api::events::retire(self, realm);
        self.input.retire(realm);
        self.custom_elements.retire(realm, &mut self.objects);
        self.observers.retire(realm);
        self.effects.retire_realm(realm);
        self.rejections.retire(realm);
        self.history_retire_realm(realm);
        self.websockets.retire_realm(realm);
        self.event_sources.retire_realm(realm);
        self.streams.retire(realm, &mut self.script);
        self.traversal
            .retire(realm, &mut self.dom.tree, &mut self.script);
        self.dom.styles.retire_realm(realm);
        self.script.retire(realm);
        self.modules.retire(realm, &mut self.dom.loading.outgoing);
        let load = &mut self.dom.loading;
        if let Some(mut t) = self.timelines.remove(&realm)
            && load.root(realm) != realm
        {
            t.resources.retire(&mut load.outgoing);
        }
        self.dom.retire(realm);
    }
}

// Profile-wide endpoints outlive individual wrappers. Disconnect any Realms
// still attached before Rust drops the Session's owned data and handles.
impl Drop for Session {
    fn drop(&mut self) {
        for &realm in self.timelines.keys() {
            self.messages
                .retire_with_hub(realm, &self.storage.profile.broadcast);
        }
    }
}
#[unsafe(no_mangle)]
extern "C" fn bindings_close_timeline(session: &mut Session, realm: u32) {
    session.retire_realm(realm);
}
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_release(s: *mut Session, id: u64) {
    if let Some(s) = unsafe { s.as_mut() } {
        s.release_object(id);
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_close(s: *mut Session) {
    if !s.is_null() {
        drop(unsafe { Box::from_raw(s) });
    }
}
