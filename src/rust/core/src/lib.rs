//! Browser services independent of V8, Python and Web IDL.
mod cookies;
mod document;
mod event_source;
mod fetch;
mod network;
mod request;
mod storage;
mod transport;
mod websocket;

pub use anyhow::Error as HttpError;
pub use cookies::{CookieJar, CookieSnapshot, PersistedCookie};
pub use document::{Document, DocumentResource, HistoryMode, Node};
pub use event_source::{SseConnect, SseEvent, SseHandle};
pub use fetch::{FetchOptions, FetchResponse};
pub use network::{Cancel, Session};
pub use pyv8c_web::network::http::diagnostic_url;
pub use pyv8c_web::runtime::environment::Environment;
pub use request::{Hook, Request, Response};
pub use storage::ProfilePersistence;
pub use transport::TransportConfig;
pub use websocket::{WsCommand, WsConnect, WsEvent, WsHandle};
