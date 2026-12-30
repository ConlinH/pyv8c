//! Streaming Server-Sent Events (EventSource) transport owned by the profile
//! runtime. Only detached bytes and plain metadata cross back to the owner.
use crate::{Cancel, FetchOptions, Request, Session};
use anyhow::{Result, ensure};
use http::header::{CONTENT_TYPE, HeaderValue, LOCATION, SET_COOKIE};
use http_body_util::BodyExt;
use pyv8c_web::network::event_source::{SseParser, is_event_stream_mime};
use std::time::Duration;
use tracing::{Instrument, instrument::WithSubscriber};
use url::Url;
use wreq::Client;

pub struct SseConnect {
    pub url: String,
    pub origin: String,
    pub with_credentials: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SseEvent {
    Open {
        origin: String,
    },
    Message {
        event_type: String,
        data: Vec<u8>,
        last_event_id: String,
    },
    Reconnecting,
    Closed,
}

pub struct SseHandle {
    cancel: Cancel,
}

impl SseHandle {
    pub fn cancel(&self) {
        self.cancel.cancel();
    }
}

enum Outcome {
    Fatal,
    Reconnect,
    Cancelled,
}

impl Session {
    pub fn submit_event_source(
        &self,
        connect: SseConnect,
        cancel: Cancel,
        reply: impl Fn(SseEvent) + Send + Sync + 'static,
    ) -> Result<SseHandle> {
        ensure!(!self.profile().closed.is_cancelled(), "profile closed");
        ensure!(!cancel.is_cancelled(), "EventSource cancelled");
        let lease = self.transport()?;
        let client = self.sse_client(&lease)?;
        let handle = lease.runtime().handle().clone();
        let session = self.clone();
        let task_cancel = cancel.clone();
        let dispatch = self.profile().dispatch.clone();
        let span = tracing::Span::current();
        handle.spawn(
            async move {
                session.run_sse(client, connect, task_cancel, reply).await;
                drop(lease);
            }
            .instrument(span)
            .with_subscriber(dispatch),
        );
        Ok(SseHandle { cancel })
    }

    async fn run_sse(
        &self,
        client: Client,
        connect: SseConnect,
        cancel: Cancel,
        reply: impl Fn(SseEvent) + Send + Sync + 'static,
    ) {
        let Ok(mut connect_url) = Url::parse(&connect.url) else {
            reply(SseEvent::Closed);
            return;
        };
        if !matches!(connect_url.scheme(), "http" | "https")
            || !connect_url.username().is_empty()
            || connect_url.password().is_some()
        {
            reply(SseEvent::Closed);
            return;
        }
        let mut parser = SseParser::new();
        loop {
            if cancel.is_cancelled() || self.profile().closed.is_cancelled() {
                break;
            }
            match self
                .connect_sse_once(
                    &client,
                    &mut connect_url,
                    &connect.origin,
                    connect.with_credentials,
                    &mut parser,
                    &cancel,
                    &reply,
                )
                .await
            {
                Outcome::Cancelled => break,
                Outcome::Fatal => {
                    reply(SseEvent::Closed);
                    break;
                }
                Outcome::Reconnect => {
                    parser.reset_connection();
                    reply(SseEvent::Reconnecting);
                    let delay = Duration::from_millis(parser.retry_ms());
                    tokio::select! {
                        biased;
                        _ = self.profile().closed.cancelled() => break,
                        _ = cancel.cancelled() => break,
                        _ = tokio::time::sleep(delay) => {}
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn connect_sse_once(
        &self,
        client: &Client,
        connect_url: &mut Url,
        origin: &str,
        with_credentials: bool,
        parser: &mut SseParser,
        cancel: &Cancel,
        reply: &(impl Fn(SseEvent) + Send + Sync + 'static),
    ) -> Outcome {
        let credentials = if with_credentials {
            "include"
        } else {
            "same-origin"
        };
        let Ok(mut options) = FetchOptions::new(origin, "cors", credentials, "follow") else {
            return Outcome::Fatal;
        };
        let mut url = connect_url.clone();
        for _hop in 0..=20 {
            if !matches!(url.scheme(), "http" | "https")
                || !url.username().is_empty()
                || url.password().is_some()
            {
                return Outcome::Fatal;
            }
            let mut http_url = url.clone();
            http_url.set_fragment(None);
            // Keep Request::headers empty so FetchOptions::prepare never sends
            // a CORS OPTIONS preflight for EventSource headers.
            let request = Request {
                url: http_url.as_str().to_owned(),
                method: "GET".into(),
                headers: Vec::new(),
                body: Vec::new(),
            };
            let mut headers = vec![
                ("accept".into(), "text/event-stream".into()),
                (
                    "user-agent".into(),
                    self.profile().environment.user_agent().into(),
                ),
                (
                    "accept-language".into(),
                    self.profile().environment.accept_language().into(),
                ),
            ];
            let prepared = tokio::select! {
                biased;
                _ = self.profile().closed.cancelled() => return Outcome::Cancelled,
                _ = cancel.cancelled() => return Outcome::Cancelled,
                res = options.prepare(
                    client,
                    &http_url,
                    &request,
                    &mut headers,
                    self.profile().hooks.as_ref(),
                ) => res,
            };
            if prepared.is_err() {
                return Outcome::Fatal;
            }
            headers.push(("cache-control".into(), "no-cache".into()));
            let last_id = parser.last_event_id();
            if !last_id.is_empty() && HeaderValue::from_bytes(last_id.as_bytes()).is_ok() {
                headers.push(("last-event-id".into(), last_id.to_owned()));
            }
            let local = options.same_site(&url);
            let creds = options.credentials();
            if creds && let Some(cookie) = self.profile().jar.header(&url, local, false) {
                headers.push(("cookie".into(), cookie));
            }
            let sent = tokio::select! {
                biased;
                _ = self.profile().closed.cancelled() => return Outcome::Cancelled,
                _ = cancel.cancelled() => return Outcome::Cancelled,
                res = request.send(
                    client,
                    http_url.as_str(),
                    headers,
                    self.profile().hooks.as_ref(),
                ) => res,
            };
            let Ok(mut response) = sent else {
                return if cancel.is_cancelled() || self.profile().closed.is_cancelled() {
                    Outcome::Cancelled
                } else {
                    Outcome::Reconnect
                };
            };
            let status = response.status().as_u16();
            if creds {
                for value in response.headers().get_all(SET_COOKIE) {
                    if let Ok(line) = value.to_str() {
                        self.profile().jar.store(&url, local, line);
                    }
                }
            }
            if options.check(response.headers()).is_err() {
                return Outcome::Fatal;
            }
            if matches!(status, 301 | 302 | 303 | 307 | 308)
                && let Some(location) = response.headers().get(LOCATION)
            {
                let Ok(loc_str) = location.to_str() else {
                    return Outcome::Fatal;
                };
                let Ok(mut next) = url.join(loc_str) else {
                    return Outcome::Fatal;
                };
                if next.fragment().is_none() {
                    next.set_fragment(url.fragment());
                }
                if options.redirect(&url, &next).is_err() {
                    return Outcome::Fatal;
                }
                if matches!(status, 301 | 308) {
                    *connect_url = next.clone();
                }
                url = next;
                continue;
            }
            if status != 200 {
                return Outcome::Fatal;
            }
            let valid_mime = response
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .is_some_and(is_event_stream_mime);
            if !valid_mime {
                return Outcome::Fatal;
            }
            reply(SseEvent::Open {
                origin: url.origin().ascii_serialization(),
            });
            loop {
                let next_frame = tokio::select! {
                    biased;
                    _ = self.profile().closed.cancelled() => return Outcome::Cancelled,
                    _ = cancel.cancelled() => return Outcome::Cancelled,
                    frame = response.frame() => frame,
                };
                match next_frame {
                    Some(Ok(frame)) => {
                        if let Ok(chunk) = frame.into_data() {
                            if chunk.is_empty() {
                                continue;
                            }
                            let Ok(messages) = parser.push(&chunk) else {
                                return Outcome::Fatal;
                            };
                            for msg in messages {
                                if cancel.is_cancelled() || self.profile().closed.is_cancelled() {
                                    return Outcome::Cancelled;
                                }
                                reply(SseEvent::Message {
                                    event_type: msg.event_type,
                                    data: msg.data.into_bytes(),
                                    last_event_id: msg.last_event_id,
                                });
                            }
                        }
                    }
                    Some(Err(_)) | None => {
                        if cancel.is_cancelled() || self.profile().closed.is_cancelled() {
                            return Outcome::Cancelled;
                        }
                        return Outcome::Reconnect;
                    }
                }
            }
        }
        Outcome::Fatal
    }
}
