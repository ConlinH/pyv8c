//! Owner-thread host driver for `page.fetch(...)`. Calls the page's current
//! `globalThis.fetch(url, init)` so custom JS wrappers, page origin, cookies,
//! and CORS apply, while returning only a detached `Response` snapshot.
use super::{
    Error, Message, Operation, OperationId, Owner, Session, Shared, State, Watch,
    execution::execute,
};
use crate::{engine::TaskError, operation::Slot, platform::Clock};
use pyv8c_core::Response;
use serde::Deserialize;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Debug, Clone)]
pub enum PageFetchBody {
    Bytes(Vec<u8>),
    Text(String),
}

#[derive(Debug, Clone)]
pub struct PageFetchSpec {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<PageFetchBody>,
    pub mode: Option<String>,
    pub credentials: Option<String>,
    pub redirect: Option<String>,
}

pub(super) struct PageFetchWaiter {
    pub deadline: Instant,
    pub slot: Arc<Slot<Response>>,
    pub _watch: Option<Watch>,
}

#[derive(Deserialize)]
struct PollResult {
    #[serde(default)]
    missing: bool,
    #[serde(default)]
    done: bool,
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    status: u16,
    #[serde(default)]
    url: String,
    #[serde(default)]
    headers: Vec<[String; 2]>,
    #[serde(default)]
    body: String,
    #[serde(default)]
    error: String,
}

const REGISTRY_KEY: &str = "__pyv8c_host_fetch__";

const BASE64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(input: &[u8]) -> String {
    if input.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(BASE64_TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(BASE64_TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            BASE64_TABLE[((n >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            BASE64_TABLE[(n & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn base64_val(byte: u8) -> Option<u32> {
    match byte {
        b'A'..=b'Z' => Some(u32::from(byte - b'A')),
        b'a'..=b'z' => Some(u32::from(byte - b'a' + 26)),
        b'0'..=b'9' => Some(u32::from(byte - b'0' + 52)),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
    if input.is_empty() {
        return Ok(Vec::new());
    }
    let bytes = input.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return Err("invalid base64 length".to_owned());
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    let (chunks, _) = bytes.as_chunks::<4>();
    for (index, chunk) in chunks.iter().enumerate() {
        let is_last = (index + 1) * 4 == bytes.len();
        let a = base64_val(chunk[0]).ok_or_else(|| "invalid base64 character".to_owned())?;
        let b = base64_val(chunk[1]).ok_or_else(|| "invalid base64 character".to_owned())?;
        let pad2 = chunk[2] == b'=';
        let pad3 = chunk[3] == b'=';
        if (pad2 || pad3) && !is_last {
            return Err("invalid base64 padding position".to_owned());
        }
        if pad2 && !pad3 {
            return Err("invalid base64 padding".to_owned());
        }
        let c = if pad2 {
            0
        } else {
            base64_val(chunk[2]).ok_or_else(|| "invalid base64 character".to_owned())?
        };
        let d = if pad3 {
            0
        } else {
            base64_val(chunk[3]).ok_or_else(|| "invalid base64 character".to_owned())?
        };
        let n = (a << 18) | (b << 12) | (c << 6) | d;
        out.push(((n >> 16) & 0xff) as u8);
        if !pad2 {
            out.push(((n >> 8) & 0xff) as u8);
        }
        if !pad3 {
            out.push((n & 0xff) as u8);
        }
    }
    Ok(out)
}

fn header_value_bytes(value: String) -> Vec<u8> {
    if value.chars().all(|c| (c as u32) <= 0xff) {
        value.chars().map(|c| c as u8).collect()
    } else {
        value.into_bytes()
    }
}

fn start_script(id: OperationId, spec: &PageFetchSpec) -> String {
    let url = serde_json::to_string(&spec.url).expect("string JSON");
    let method = serde_json::to_string(&spec.method).expect("string JSON");
    let headers: Vec<[&str; 2]> = spec
        .headers
        .iter()
        .map(|(k, v)| [k.as_str(), v.as_str()])
        .collect();
    let headers = serde_json::to_string(&headers).expect("headers JSON");
    let body_text = match &spec.body {
        Some(PageFetchBody::Text(text)) => serde_json::to_string(text).expect("string JSON"),
        _ => "null".to_owned(),
    };
    let body_b64 = match &spec.body {
        Some(PageFetchBody::Bytes(bytes)) => {
            serde_json::to_string(&base64_encode(bytes)).expect("string JSON")
        }
        _ => "null".to_owned(),
    };
    let mode = serde_json::to_string(&spec.mode).expect("option JSON");
    let credentials = serde_json::to_string(&spec.credentials).expect("option JSON");
    let redirect = serde_json::to_string(&spec.redirect).expect("option JSON");
    let key = serde_json::to_string(REGISTRY_KEY).expect("string JSON");
    let op_id = id.0;

    format!(
        r#"(() => {{
  const key = Symbol.for({key});
  let map = globalThis[key];
  if (!(map instanceof Map)) {{
    map = new Map();
    Object.defineProperty(globalThis, key, {{
      value: map,
      enumerable: false,
      writable: false,
      configurable: false,
    }});
  }}
  const alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  const decodeB64 = (str) => {{
    if (!str) return new Uint8Array(0);
    const pad = str.endsWith("==") ? 2 : str.endsWith("=") ? 1 : 0;
    const out = new Uint8Array((str.length >> 2) * 3 - pad);
    let j = 0;
    for (let i = 0; i < str.length; i += 4) {{
      const a = alphabet.indexOf(str[i]);
      const b = alphabet.indexOf(str[i + 1]);
      const c = str[i + 2] === "=" ? 0 : alphabet.indexOf(str[i + 2]);
      const d = str[i + 3] === "=" ? 0 : alphabet.indexOf(str[i + 3]);
      const n = (a << 18) | (b << 12) | (c << 6) | d;
      out[j++] = (n >> 16) & 255;
      if (j < out.length) out[j++] = (n >> 8) & 255;
      if (j < out.length) out[j++] = n & 255;
    }}
    return out;
  }};
  const encodeB64 = (bytes) => {{
    if (!bytes.length) return "";
    const parts = [];
    for (let start = 0; start < bytes.length; start += 3000) {{
      const end = Math.min(start + 3000, bytes.length);
      let chunk = "";
      for (let i = start; i < end; i += 3) {{
        const b0 = bytes[i];
        const has1 = i + 1 < end;
        const has2 = i + 2 < end;
        const b1 = has1 ? bytes[i + 1] : 0;
        const b2 = has2 ? bytes[i + 2] : 0;
        const n = (b0 << 16) | (b1 << 8) | b2;
        chunk += alphabet[(n >> 18) & 63];
        chunk += alphabet[(n >> 12) & 63];
        chunk += has1 ? alphabet[(n >> 6) & 63] : "=";
        chunk += has2 ? alphabet[n & 63] : "=";
      }}
      parts.push(chunk);
    }}
    return parts.join("");
  }};
  const encodeUtf8 = (text) => {{
    if (typeof TextEncoder === "function") {{
      return new TextEncoder().encode(text);
    }}
    const out = [];
    for (let i = 0; i < text.length; i++) {{
      let code = text.charCodeAt(i);
      if (code < 0x80) {{
        out.push(code);
      }} else if (code < 0x800) {{
        out.push(0xc0 | (code >> 6), 0x80 | (code & 0x3f));
      }} else if (code >= 0xd800 && code <= 0xdbff && i + 1 < text.length) {{
        const next = text.charCodeAt(++i);
        code = 0x10000 + (((code & 0x3ff) << 10) | (next & 0x3ff));
        out.push(
          0xf0 | (code >> 18),
          0x80 | ((code >> 12) & 0x3f),
          0x80 | ((code >> 6) & 0x3f),
          0x80 | (code & 0x3f),
        );
      }} else {{
        out.push(0xe0 | (code >> 12), 0x80 | ((code >> 6) & 0x3f), 0x80 | (code & 0x3f));
      }}
    }}
    return new Uint8Array(out);
  }};
  const id = {op_id};
  const controller = typeof AbortController === "function" ? new AbortController() : null;
  const entry = {{ done: false, controller }};
  map.set(id, entry);
  const fail = (err) => {{
    if (map.get(id) !== entry) return;
    let message;
    if (err && typeof err === "object" && ("name" in err || "message" in err)) {{
      const name = err.name ? String(err.name) : "Error";
      const text = err.message ? String(err.message) : "";
      message = text ? `${{name}}: ${{text}}` : name;
    }} else {{
      message = String(err);
    }}
    map.set(id, {{ done: true, ok: false, error: message }});
  }};
  if (typeof globalThis.fetch !== "function") {{
    fail(new TypeError("globalThis.fetch is not a function"));
    return;
  }}
  const init = {{ method: {method} }};
  const headers = {headers};
  if (headers.length > 0) init.headers = headers;
  const bodyText = {body_text};
  const bodyB64 = {body_b64};
  if (bodyText !== null) init.body = bodyText;
  else if (bodyB64 !== null) init.body = decodeB64(bodyB64);
  const mode = {mode};
  if (mode !== null) init.mode = mode;
  const credentials = {credentials};
  if (credentials !== null) init.credentials = credentials;
  const redirect = {redirect};
  if (redirect !== null) init.redirect = redirect;
  if (controller) init.signal = controller.signal;
  let pending;
  try {{
    pending = globalThis.fetch({url}, init);
  }} catch (err) {{
    fail(err);
    return;
  }}
  Promise.resolve(pending).then(async (resp) => {{
    if (!resp || typeof resp !== "object") {{
      throw new TypeError("fetch did not resolve to a Response object");
    }}
    const rawStatus = Number(resp.status);
    if (!Number.isFinite(rawStatus) || rawStatus < 0 || rawStatus > 65535) {{
      throw new TypeError("Invalid fetch response status");
    }}
    const status = rawStatus | 0;
    const url = typeof resp.url === "string" ? resp.url : "";
    const pairs = [];
    if (resp.headers && typeof resp.headers.entries === "function") {{
      for (const pair of resp.headers.entries()) {{
        pairs.push([String(pair[0]), String(pair[1])]);
      }}
    }} else if (resp.headers && typeof resp.headers.forEach === "function") {{
      resp.headers.forEach((value, name) => {{
        pairs.push([String(name), String(value)]);
      }});
    }} else if (resp.headers && typeof resp.headers === "object") {{
      for (const [name, value] of Object.entries(resp.headers)) {{
        pairs.push([String(name), String(value)]);
      }}
    }}
    let bytes;
    if (typeof resp.arrayBuffer === "function") {{
      bytes = new Uint8Array(await resp.arrayBuffer());
    }} else if (typeof resp.bytes === "function") {{
      bytes = new Uint8Array(await resp.bytes());
    }} else if (typeof resp.text === "function") {{
      bytes = encodeUtf8(String(await resp.text()));
    }} else {{
      bytes = new Uint8Array(0);
    }}
    if (map.get(id) !== entry) return;
    map.set(id, {{
      done: true,
      ok: true,
      status,
      url,
      headers: pairs,
      body: encodeB64(bytes),
    }});
  }}, fail).catch(fail);
}})()"#
    )
}

fn poll_script(id: OperationId) -> String {
    let key = serde_json::to_string(REGISTRY_KEY).expect("string JSON");
    format!(
        r#"(() => {{
  const map = globalThis[Symbol.for({key})];
  const entry = map && map.get({op_id});
  if (!entry) return {{ missing: true }};
  if (!entry.done) return {{ done: false }};
  map.delete({op_id});
  if (!entry.ok) return {{ done: true, ok: false, error: entry.error }};
  return {{
    done: true,
    ok: true,
    status: entry.status,
    url: entry.url,
    headers: entry.headers,
    body: entry.body,
  }};
}})()"#,
        op_id = id.0
    )
}

fn cancel_script(id: OperationId) -> String {
    let key = serde_json::to_string(REGISTRY_KEY).expect("string JSON");
    format!(
        r#"(() => {{
  const map = globalThis[Symbol.for({key})];
  if (!map) return;
  const entry = map.get({op_id});
  map.delete({op_id});
  if (entry && entry.controller && typeof entry.controller.abort === "function") {{
    entry.controller.abort();
  }}
}})()"#,
        op_id = id.0
    )
}

pub(super) fn start(
    session: &Session,
    shared: &Shared,
    id: OperationId,
    spec: PageFetchSpec,
) -> bool {
    let mut state = shared.lock().unwrap();
    if state.pending.is_none() {
        return false;
    }
    let Some(deadline) = state.page_fetches.get(&id).map(|w| w.deadline) else {
        return true;
    };
    if Instant::now() >= deadline {
        let waiter = state.page_fetches.remove(&id);
        drop(state);
        if let Some(waiter) = waiter {
            waiter.slot.complete(Err(Error::Timeout));
        }
        return true;
    }
    let script = start_script(id, &spec);
    let (outcome, mut state) =
        execute(shared, state, session, id, || session.evaluate(&script, ""));
    let closed = state.pending.is_none();
    match outcome {
        Ok(Ok(_)) => {
            drop(state);
            if closed {
                return false;
            }
            check(session, shared)
        }
        Ok(Err(message)) => {
            let error = if closed {
                Error::Closed
            } else if Instant::now() >= deadline {
                Error::Timeout
            } else {
                Error::Failed(message)
            };
            let waiter = state.page_fetches.remove(&id);
            drop(state);
            if let Some(waiter) = waiter {
                waiter.slot.complete(Err(error));
            }
            !closed
        }
        Err(_) => {
            drop(state);
            State::stop(shared);
            false
        }
    }
}

pub(super) fn check(session: &Session, shared: &Shared) -> bool {
    let entries: Vec<(OperationId, Instant)> = {
        let state = shared.lock().unwrap();
        if state.pending.is_none() || state.page_fetches.is_empty() {
            return state.pending.is_some();
        }
        let mut items: Vec<_> = state
            .page_fetches
            .iter()
            .map(|(&id, waiter)| (id, waiter.deadline))
            .collect();
        items.sort_by_key(|(id, _)| id.0);
        items
    };
    for (id, deadline) in entries {
        let mut state = shared.lock().unwrap();
        if state.pending.is_none() {
            return false;
        }
        if !state.page_fetches.contains_key(&id) {
            continue;
        }
        if Instant::now() >= deadline {
            let waiter = state.page_fetches.remove(&id);
            if let Some(sender) = &state.pending {
                let _ = sender.send(Message::CancelPageFetch(id));
            }
            drop(state);
            if let Some(waiter) = waiter {
                waiter.slot.complete(Err(Error::Timeout));
            }
            continue;
        }
        let script = poll_script(id);
        let (outcome, mut state) = execute(shared, state, session, id, || {
            session.evaluate_json(&script, "")
        });
        let closed = state.pending.is_none();
        let settled = match outcome {
            Ok(Ok(json)) => match serde_json::from_str::<PollResult>(&json) {
                Ok(result) if result.missing => {
                    Some(Err(Error::Failed("Page fetch state was lost".to_owned())))
                }
                Ok(result) if !result.done => None,
                Ok(result) if !result.ok => Some(Err(Error::Failed(result.error))),
                Ok(result) => match base64_decode(&result.body) {
                    Ok(body) => Some(Ok(Response {
                        url: result.url,
                        status: result.status,
                        headers: result
                            .headers
                            .into_iter()
                            .map(|[k, v]| (k, header_value_bytes(v)))
                            .collect(),
                        body,
                    })),
                    Err(error) => Some(Err(Error::Failed(error))),
                },
                Err(error) => Some(Err(Error::Failed(format!(
                    "Invalid page fetch result: {error}"
                )))),
            },
            Ok(Err(message)) => Some(Err(if closed {
                Error::Closed
            } else if Instant::now() >= deadline {
                Error::Timeout
            } else {
                Error::Failed(message)
            })),
            Err(_) => {
                drop(state);
                State::stop(shared);
                return false;
            }
        };
        let waiter = if let Some(result) = settled {
            state.page_fetches.remove(&id).map(|w| (w, result))
        } else if Instant::now() >= deadline {
            if let Some(sender) = &state.pending {
                let _ = sender.send(Message::CancelPageFetch(id));
            }
            state
                .page_fetches
                .remove(&id)
                .map(|w| (w, Err(Error::Timeout)))
        } else {
            None
        };
        drop(state);
        if let Some((waiter, result)) = waiter {
            waiter.slot.complete(result);
        }
        if closed {
            return false;
        }
    }
    true
}

pub(super) fn cancel(session: &Session, shared: &Shared, clock: &Clock, id: OperationId) -> bool {
    let mut state = shared.lock().unwrap();
    if state.pending.is_none() {
        return false;
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    let Ok(ticket) = state.ticket() else {
        return false;
    };
    let Ok(watch) = State::watch(shared, clock, ticket, deadline, |shared, id| {
        shared.lock().unwrap().interrupt(id);
    }) else {
        return false;
    };
    let script = cancel_script(id);
    let (outcome, state) = execute(shared, state, session, ticket, || {
        session.run_task(Some((script.as_bytes(), "")))
    });
    let closed = state.pending.is_none();
    drop(state);
    drop(watch);
    match outcome {
        Ok(Ok(())) => !closed,
        Ok(Err(TaskError::Terminated)) if closed => false,
        Ok(Err(_)) => !closed,
        Err(_) => false,
    }
}

impl Owner {
    pub fn fetch(&self, spec: PageFetchSpec, deadline: Instant) -> Result<Response, Error> {
        self.submit_page_fetch(spec, deadline)?
            .result_ref(None)
            .cloned()
    }

    pub fn submit_page_fetch(
        &self,
        spec: PageFetchSpec,
        deadline: Instant,
    ) -> Result<Operation<Response>, Error> {
        let mut state = self.state.lock().unwrap();
        let id = state.ticket()?;
        let watch = State::watch(&self.state, &self.clock, id, deadline, |shared, id| {
            State::abort(shared, id, Error::Timeout)
        })?;
        let slot = Slot::new();
        state.page_fetches.insert(
            id,
            PageFetchWaiter {
                deadline,
                slot: slot.clone(),
                _watch: Some(watch),
            },
        );
        let sent = state.pending.as_ref().is_some_and(|send| {
            send.send(Message::StartPageFetch(id, Box::new(spec)))
                .is_ok()
        });
        drop(state);
        if !sent {
            State::abort(&self.state, id, Error::Closed);
            return Err(Error::Closed);
        }
        Ok(Operation {
            id,
            state: Arc::downgrade(&self.state),
            slot,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_roundtrip_and_validation() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_decode("").unwrap(), b"");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_decode("Zg==").unwrap(), b"f");
        assert_eq!(base64_decode("Zm8=").unwrap(), b"fo");
        assert_eq!(base64_decode("Zm9v").unwrap(), b"foo");

        let all_bytes: Vec<u8> = (0u8..=255).collect();
        let encoded = base64_encode(&all_bytes);
        assert_eq!(base64_decode(&encoded).unwrap(), all_bytes);

        assert!(base64_decode("abc").is_err());
        assert!(base64_decode("ab=c").is_err());
        assert!(base64_decode("a=cd").is_err());
        assert!(base64_decode("AA==AAAA").is_err());
        assert!(base64_decode("ab*d").is_err());
    }
}
