//! Weak IDs are scoped to the originating Navigator. V8 heap edges, not the
//! lifetime of the active document, keep previously exposed collections alive.
use crate::api::dom::Invocation;
use crate::bridge::arguments::{Inputs, Return};
use crate::bridge::service::{Action, Argument, Kind, Output, Param, Session, Value, string_list};
use crate::runtime::{graph::Edge, objects::Cleanup};
use pyv8c_web::{
    Object,
    runtime::{events::target_for, plugins::Entry},
};
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Child {
    Collection(Entry),
    Connection,
    Battery,
    Quota,
}
impl Child {
    fn brand(self) -> &'static str {
        match self {
            Self::Collection(Entry::Plugins) => "PluginArray",
            Self::Collection(Entry::MimeTypes) => "MimeTypeArray",
            Self::Collection(Entry::Plugin(_)) => "Plugin",
            Self::Collection(Entry::Mime(..)) => "MimeType",
            Self::Connection => "NetworkInformation",
            Self::Battery => "BatteryManager",
            Self::Quota => "DeprecatedStorageQuota",
        }
    }
}

#[derive(Default)]
pub(crate) struct State {
    wrappers: HashMap<(u32, Child), u64>,
    owners: HashMap<u64, (u32, Child)>,
}
impl State {
    pub(crate) fn release(&mut self, id: u64) {
        if let Some(key) = self.owners.remove(&id)
            && self.wrappers.get(&key) == Some(&id)
        {
            self.wrappers.remove(&key);
        }
    }
    fn entry(&self, id: u64) -> Option<(u32, Entry)> {
        let &(realm, Child::Collection(item)) = self.owners.get(&id)? else {
            return None;
        };
        Some((realm, item))
    }
    pub(crate) fn is_list(&self, id: u64) -> bool {
        matches!(
            self.entry(id),
            Some((_, Entry::Plugins | Entry::MimeTypes | Entry::Plugin(_)))
        )
    }
}

pub(crate) fn signature(owner: &str, key: &str, action: Action) -> Option<Inputs> {
    match (owner, key, action) {
        ("Navigator" | "WorkerNavigator", "connection", Action::Get)
        | ("Navigator", "webkitPersistentStorage" | "webkitTemporaryStorage", Action::Get)
        | ("Navigator", "getBattery", Action::Method) => Some(&[]),
        _ => None,
    }
}

pub(crate) fn execute(session: &mut Session, key: &str, receiver: u64) -> Option<Return> {
    let child = match key {
        "connection" => Child::Connection,
        "getBattery" => Child::Battery,
        "webkitPersistentStorage" | "webkitTemporaryStorage" => Child::Quota,
        _ => return None,
    };
    let realm = session.navigator_realms.get(&receiver).copied()?;
    // The ordinary IDL Promise return path resolves the native wrapper.
    Some(Return::SameObject(
        session.navigator_handle(realm, child, true),
    ))
}

pub(crate) fn dom_signature(owner: &str, key: &str, action: Action) -> Option<&'static [Param]> {
    use Action::*;
    Some(match (owner, key, action) {
        ("Navigator", "plugins" | "mimeTypes" | "pdfViewerEnabled", Get)
        | ("PluginArray" | "MimeTypeArray" | "Plugin", "length", Get)
        | ("Plugin", "name" | "filename" | "description", Get)
        | ("MimeType", "type" | "suffixes" | "description" | "enabledPlugin", Get) => &[],
        ("PluginArray" | "MimeTypeArray" | "Plugin", "item", Method) => &[Param::Index],
        ("PluginArray" | "MimeTypeArray" | "Plugin", "namedItem", Method) => &[Param::String],
        ("PluginArray", "refresh", Method) => &[Param::DefaultFalse],
        _ => return None,
    })
}

impl Session {
    fn navigator_handle(&mut self, realm: u32, child: Child, stable: bool) -> u64 {
        let key = (realm, child);
        if stable && let Some(&id) = self.navigator.wrappers.get(&key) {
            return id;
        }
        let object = match child {
            Child::Collection(_) | Child::Quota => Object::host_object(child.brand()),
            _ => target_for(child.brand()),
        };
        let id = self.insert_owned(Cleanup::NavigatorSub, object);
        self.navigator.owners.insert(id, key);
        if stable {
            self.navigator.wrappers.insert(key, id);
        }
        id
    }
    fn plugin_object(
        &mut self,
        realm: u32,
        receiver: u64,
        item: Entry,
        stable: bool,
    ) -> Option<Output> {
        let child = Child::Collection(item);
        let brand = self.class_id(child.brand())?;
        let handle = self.navigator_handle(realm, child, stable);
        if stable {
            self.dom.graph.retain(handle, receiver, Edge::SameObject);
        } else {
            self.dom.graph.retain(handle, receiver, Edge::Retain);
        }
        Some(Output {
            kind: Kind::Object,
            brand,
            handle,
            ..Default::default()
        })
    }
    pub(crate) fn plugin_keys(&mut self, receiver: u64, names: bool) -> Option<Output> {
        let (_, list) = self.navigator.entry(receiver)?;
        let plugins = self.dom.env.plugins();
        if names {
            string_list(
                &mut self.dom.output,
                plugins.names(list).map(str::encode_utf16),
            )
        } else {
            self.output(Value::Number(plugins.len(list) as f64))
        }
    }
    pub(crate) fn plugin_item(
        &mut self,
        receiver: u64,
        key: &Argument,
        read: bool,
    ) -> Option<Output> {
        let (realm, list) = self.navigator.entry(receiver)?;
        let plugins = self.dom.env.plugins();
        let index = match key {
            Argument::Index(i) => *i as usize,
            Argument::Text(name) => plugins.names(list).position(|n| n == name)?,
            _ => return None,
        };
        let item = plugins.item(list, index)?;
        if !read {
            return Some(Output::default());
        }
        // Blink creates a new DOMMimeType on every Plugin lookup. The global
        // MimeTypeArray and PluginArray instead return stable entries.
        self.plugin_object(realm, receiver, item, !matches!(list, Entry::Plugin(_)))
    }
    pub(crate) fn plugin_value(&mut self, call: Invocation<'_>) -> Option<Output> {
        let receiver = call.receiver;
        let key = self.plan.name(call.key);
        match key {
            "plugins" | "mimeTypes" => {
                let realm = *self.navigator_realms.get(&receiver)?;
                let list = if key == "plugins" {
                    Entry::Plugins
                } else {
                    Entry::MimeTypes
                };
                self.plugin_object(realm, receiver, list, true)
            }
            "pdfViewerEnabled" => self.output(Value::Bool(self.dom.env.plugins().pdf_enabled())),
            "length" => self.plugin_keys(receiver, false),
            "refresh" => self.output(Value::Undefined), // Immutable Profile snapshot.
            "item" | "namedItem" => self
                .plugin_item(receiver, call.args.first()?, true)
                .or_else(|| self.output(Value::Null)),
            "enabledPlugin" => {
                let (realm, Entry::Mime(p, _)) = self.navigator.entry(receiver)? else {
                    return None;
                };
                if !self.timelines.contains_key(&realm) {
                    return self.output(Value::Null);
                }
                let plugin = Child::Collection(Entry::Plugin(p));
                let brand = self.class_id(plugin.brand())?;
                let handle = self.navigator_handle(realm, plugin, true);
                self.dom.graph.retain(receiver, handle, Edge::Retain);
                Some(Output {
                    kind: Kind::Object,
                    brand,
                    handle,
                    ..Default::default()
                })
            }
            _ => {
                let (_, entry) = self.navigator.entry(receiver)?;
                let text = self.dom.env.plugins().field(entry, key);
                self.output(Value::Text(text.into()))
            }
        }
    }
}
