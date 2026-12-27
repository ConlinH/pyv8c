//! Native Web API capabilities. No engine handles, IDL archives or page state.
use std::{any::Any, borrow::Cow};

pub mod binary;
pub mod crypto;
pub mod document;
pub mod encoding;
pub mod environment;
pub mod events;
pub mod exception;
pub mod http;
pub mod matrix;
pub mod observers;
pub mod point;
pub mod quad;
mod rect;
pub mod service;
pub mod storage;
#[cfg(test)]
mod tests;
pub mod timers;
pub mod timing;
pub mod tree;
pub mod values;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    Construct,
    Static,
    Get,
    Set,
    Method,
}

#[derive(Debug, Clone, Copy)]
pub struct Capability {
    pub interface: &'static str,
    pub member: &'static str,
    pub action: Action,
    /// Names in native argument order. Dictionary conversion reads the fields
    /// in Web IDL order first, then supplies numbers in this order.
    pub fields: &'static [&'static str],
    pub invoke: fn(Option<&mut Object>, &[f64]) -> Value,
}

/// The native type and its permitted base view are independent of JS prototypes.
#[derive(Debug)]
pub struct Object {
    interface: Cow<'static, str>,
    base: Option<&'static str>,
    data: Box<dyn Any + Send>,
}

impl Object {
    fn new<T: Any + Send>(
        interface: impl Into<Cow<'static, str>>,
        base: Option<&'static str>,
        data: T,
    ) -> Self {
        Self {
            interface: interface.into(),
            base,
            data: Box::new(data),
        }
    }

    pub fn mutation_record() -> Self {
        Self::new("MutationRecord", None, ())
    }

    pub fn mutation_observer() -> Self {
        Self::new("MutationObserver", None, ())
    }

    pub fn dom_implementation() -> Self {
        Self::new("DOMImplementation", None, ())
    }

    pub fn location(realm: u32, doc: tree::NodeId) -> Self {
        Self::new("Location", None, (realm, doc))
    }

    pub fn location_target(&self) -> Option<(u32, tree::NodeId)> {
        (self.interface() == "Location")
            .then(|| self.data.downcast_ref::<(u32, tree::NodeId)>().copied())?
    }

    pub fn host_object(interface: &'static str) -> Self {
        Self::new(interface, None, ())
    }

    pub fn host_object_with_base<T: Any + Send>(
        interface: &'static str,
        base: &'static str,
        data: T,
    ) -> Self {
        Self::new(interface, Some(base), data)
    }

    pub fn downcast_ref<T: Any>(&self) -> Option<&T> {
        self.data.downcast_ref()
    }

    /// A legal IDL constructor without a domain implementation. Its brand
    /// comes from the loaded archive, not a second static capability list.
    pub fn placeholder(interface: &str, event_target: bool) -> Self {
        if event_target {
            events::target_for(interface.to_owned())
        } else {
            Self::new(interface.to_owned(), None, ())
        }
    }

    /// Only state with structured serialization semantics may cross the clone
    /// boundary. Never copy expandos, JS identity, or a Session's live handles.
    pub fn structured_clone(&self) -> Option<Self> {
        fn copy<T: Clone + Send + 'static>(source: &Object) -> Option<Object> {
            let value = source.data.downcast_ref::<T>()?;
            Some(Object::new(
                source.interface.clone(),
                source.base,
                value.clone(),
            ))
        }
        match self.interface() {
            "File" | "Blob" => copy::<binary::Blob>(self),
            "DOMException" => copy::<exception::DomException>(self),
            "DOMPoint" | "DOMPointReadOnly" => copy::<point::Point>(self),
            "DOMRect" | "DOMRectReadOnly" => copy::<rect::Rect>(self),
            "DOMMatrix" | "DOMMatrixReadOnly" => copy::<matrix::Matrix>(self),
            "DOMQuad" => copy::<quad::Quad>(self),
            _ => None,
        }
    }

    pub fn interface(&self) -> &str {
        &self.interface
    }

    pub fn supports(&self, interface: &str) -> bool {
        self.interface == interface || self.base == Some(interface)
    }

    fn borrow<T: Any>(&mut self, interface: &str) -> Option<&mut T> {
        if !self.supports(interface) {
            return None;
        }
        self.data.downcast_mut()
    }
}

#[derive(Debug)]
pub enum Value {
    Undefined,
    Number(f64),
    Record(Vec<(&'static str, f64)>),
    Object(Object),
}

impl From<f64> for Value {
    fn from(value: f64) -> Self {
        Self::Number(value)
    }
}

impl From<Vec<(&'static str, f64)>> for Value {
    fn from(value: Vec<(&'static str, f64)>) -> Self {
        Self::Record(value)
    }
}

pub fn capabilities() -> Vec<Capability> {
    let mut entries = Vec::new();
    rect::register(&mut entries);
    point::register(&mut entries);
    entries
}
