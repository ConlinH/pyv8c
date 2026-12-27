//! One orchestration point. Object GC, Realm retirement and session teardown are distinct.
use super::session::Session;
use crate::diagnostics::{Reporter, runtime_log};
impl Session {
    fn release_object(&mut self, id: u64) {
        let removed = self.objects.remove(&id);
        self.dom.release(id);
        self.storage.release(id);
        self.performance.release(id);
        self.navigator_realms.remove(&id);
        self.crypto.release(id);
        self.geometry.release(id);
        self.effects.release(id);
        self.custom_elements.release(id);
        self.messages
            .release_with_hub(id, &self.storage.profile.broadcast);
        if let Some(obj) = removed
            && obj.interface() == "XMLHttpRequest"
        {
            for timeline in self.timelines.values_mut() {
                timeline.resources.release(id);
            }
        }
    }
    fn retire_realm(&mut self, realm: u32) {
        runtime_log!(Reporter::for_session(self), 1, "realm.retiring", {"realm":realm});
        self.messages
            .retire_with_hub(realm, &self.storage.profile.broadcast);
        self.storage.retire(realm, &mut self.objects);
        self.performance.retire(realm);
        self.crypto.retire(realm);
        crate::api::events::retire(self, realm);
        self.input.retire(realm);
        self.custom_elements.retire(realm, &mut self.objects);
        self.modules.retire(realm, &mut self.dom.loading.outgoing);
        let load = &mut self.dom.loading;
        if let Some(mut t) = self.timelines.remove(&realm)
            && load.root(realm) != realm
        {
            t.resources.retire(&mut load.outgoing);
        }
        self.dom.retire(realm);
    }
    fn close_session(&mut self) {
        let hub = self.storage.profile.broadcast.clone();
        let realms: Vec<u32> = self.timelines.keys().copied().collect();
        for realm in realms {
            self.messages.retire_with_hub(realm, &hub);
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
        let mut session = unsafe { Box::from_raw(s) };
        session.close_session();
    }
}
