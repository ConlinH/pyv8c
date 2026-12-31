//! DOMException state shared by constructed and thrown exceptions.
use crate::{
    Action, Object,
    protocol::service::{Argument, Param, ResultValue},
};

const DEFAULT_NAME: &str = "Error";

pub fn signature(key: &str, action: Action) -> Option<&'static [Param]> {
    match (key, action) {
        ("name" | "message" | "code", Action::Get) => Some(&[]),
        ("constructor", Action::Construct) => Some(&[
            Param::OptionalString(""),
            Param::OptionalString(DEFAULT_NAME),
        ]),
        _ => None,
    }
}

#[derive(Clone, Debug)]
pub struct DomException {
    message: String,
    name: String,
    quota_subclass: bool,
}

impl DomException {
    pub fn new(message: String, name: String) -> Self {
        Self {
            message,
            name,
            quota_subclass: false,
        }
    }

    pub fn quota_exceeded(message: String) -> Self {
        Self {
            message,
            name: "QuotaExceededError".into(),
            quota_subclass: true,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn construct(args: &[Argument]) -> Option<Self> {
        let [message, name] = args else { return None };
        Some(Self::new(
            message.text().unwrap_or_default().into(),
            name.text().unwrap_or(DEFAULT_NAME).into(),
        ))
    }

    pub fn into_object(self) -> Object {
        if self.quota_subclass {
            Object::new("QuotaExceededError", Some("DOMException"), self)
        } else {
            Object::new("DOMException", None, self)
        }
    }

    pub fn get(object: &mut Object, key: &str) -> Option<ResultValue> {
        let exception = object.borrow::<Self>("DOMException")?;
        Some(match key {
            "name" => ResultValue::Text(exception.name.clone()),
            "message" => ResultValue::Text(exception.message.clone()),
            "code" => ResultValue::Number(exception.code().into()),
            _ => return None,
        })
    }

    fn code(&self) -> u16 {
        // Web IDL retains constants 2, 6 and 16 without corresponding error names.
        match self.name.as_str() {
            "IndexSizeError" => 1,
            "HierarchyRequestError" => 3,
            "WrongDocumentError" => 4,
            "InvalidCharacterError" => 5,
            "NoModificationAllowedError" => 7,
            "NotFoundError" => 8,
            "NotSupportedError" => 9,
            "InUseAttributeError" => 10,
            "InvalidStateError" => 11,
            "SyntaxError" => 12,
            "InvalidModificationError" => 13,
            "NamespaceError" => 14,
            "InvalidAccessError" => 15,
            "TypeMismatchError" => 17,
            "SecurityError" => 18,
            "NetworkError" => 19,
            "AbortError" => 20,
            "URLMismatchError" => 21,
            "QuotaExceededError" => 22,
            "TimeoutError" => 23,
            "InvalidNodeTypeError" => 24,
            "DataCloneError" => 25,
            _ => 0,
        }
    }
}
