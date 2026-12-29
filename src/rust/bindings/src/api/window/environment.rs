//! Resolve only Profile-owned properties, never IDL visibility.
use pyv8c_web::runtime::environment::Environment;
use serde_json::Value;

fn source(interface: &str) -> &str {
    if interface == "WorkerNavigator" {
        "Navigator"
    } else {
        interface
    }
}
pub fn supports(interface: &str, key: &str) -> bool {
    Environment::supports(source(interface), key)
}
pub fn value<'a>(env: &'a Environment, interface: &str, key: &str) -> Option<&'a Value> {
    env.value(source(interface), key)
}

impl crate::runtime::session::Session {
    pub(crate) fn environment_value(
        &mut self,
        interface: u32,
        key: u32,
    ) -> Option<crate::bridge::service::Output> {
        use crate::bridge::service::*;
        let value = value(
            &self.dom.env,
            self.plan.name(interface),
            self.plan.name(key),
        )?;
        let result = match value {
            serde_json::Value::String(s) => {
                let buf = &mut self.dom.output;
                buf.clear();
                buf.extend(s.encode_utf16());
                return Some(Output {
                    kind: Kind::String,
                    ptr: buf.as_ptr(),
                    len: buf.len(),
                    ..Default::default()
                });
            }
            // The environment schema accepts null only for an unknown battery duration.
            serde_json::Value::Null => Value::Number(f64::INFINITY),
            serde_json::Value::Bool(b) => Value::Bool(*b),
            serde_json::Value::Number(n) => Value::Number(n.as_f64()?),
            serde_json::Value::Array(a) => {
                return string_list(
                    &mut self.dom.output,
                    a.iter()
                        .map(|v| v.as_str().expect("validated language tag").encode_utf16()),
                );
            }
            _ => return None,
        };
        self.output(result)
    }
}
use crate::diagnostics::{Failure, Reporter};

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_environment(
    s: &mut Session,
    bytes: *const u8,
    len: usize,
    profile: Option<&crate::api::storage::Profile>,
) -> bool {
    Reporter::for_session(s)
        .run("environment", || {
            if len == 0 {
                if let Some(profile) = profile {
                    s.storage.profile = profile.clone();
                }
                return Ok(());
            }
            if bytes.is_null() || len > isize::MAX as usize {
                return Err(Failure::Input("environment buffer"));
            }
            s.dom.env = serde_json::from_slice(unsafe { std::slice::from_raw_parts(bytes, len) })
                .map_err(|_| Failure::Input("environment JSON"))?;
            s.dom.tree.set_media_environment(&s.dom.env);
            if let Some(profile) = profile {
                s.storage.profile = profile.clone();
            }
            Ok(())
        })
        .is_some()
}

use crate::runtime::session::Session;
