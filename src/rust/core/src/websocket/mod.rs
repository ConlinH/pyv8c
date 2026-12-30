//! Asynchronous RFC 6455 WebSocket transport sharing the Profile's HTTP/TLS
//! settings, proxy, root certs, and cookie jar.
use crate::{Cancel, Session, cookies::same_site};
use anyhow::{Result, ensure};
use http::header::{CONNECTION, COOKIE, ORIGIN, SET_COOKIE, UPGRADE, USER_AGENT};
use pyv8c_web::network::websocket::{
    MAX_MESSAGE_SIZE, MAX_PENDING_SENDS, accept_key, generate_key,
};
use std::time::Duration;
use tokio::sync::mpsc;
use url::Url;

mod stream;

const OPENING_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug)]
pub struct WsConnect {
    pub http_url: String,
    pub origin: String,
    pub protocols: Vec<String>,
}

#[derive(Clone, Debug)]
pub enum WsCommand {
    SendText(Vec<u8>),
    SendBinary(Vec<u8>),
    Close { code: Option<u16>, reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WsEvent {
    Open {
        protocol: String,
        extensions: String,
    },
    Text(Vec<u8>),
    Binary(Vec<u8>),
    Sent(usize),
    Error,
    Closed {
        was_clean: bool,
        code: u16,
        reason: String,
    },
}

pub struct WsHandle {
    tx: mpsc::Sender<WsCommand>,
    cancel: Cancel,
}

impl WsHandle {
    pub fn send(&self, cmd: WsCommand) -> bool {
        // JS admission counts outstanding sends (including in-flight writes).
        // Reserve one more slot for close; never block an owner thread.
        if let WsCommand::SendText(bytes) | WsCommand::SendBinary(bytes) = &cmd
            && (bytes.len() > MAX_MESSAGE_SIZE || self.tx.capacity() <= 1)
        {
            return false;
        }
        self.tx.try_send(cmd).is_ok()
    }

    pub fn cancel(&self) {
        self.cancel.cancel();
    }
}

fn validate_handshake(
    response: &wreq::Response,
    expected_accept: &str,
    requested_protocols: &[String],
) -> Result<String> {
    ensure!(response.status().as_u16() == 101, "expected HTTP 101");
    let headers = response.headers();
    let upgrade_ok = headers
        .get(UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
    ensure!(upgrade_ok, "missing Upgrade: websocket");
    let conn_ok = headers
        .get_all(CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|tok| tok.trim().eq_ignore_ascii_case("upgrade"));
    ensure!(conn_ok, "missing Connection: Upgrade");
    let accept_ok = headers
        .get("sec-websocket-accept")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim() == expected_accept);
    ensure!(accept_ok, "invalid Sec-WebSocket-Accept");
    let ext_values: Vec<_> = headers.get_all("sec-websocket-extensions").iter().collect();
    if let Some(ext) = ext_values.first() {
        ensure!(
            ext.to_str().is_ok_and(|s| s.trim().is_empty()) && ext_values.len() == 1,
            "unexpected Sec-WebSocket-Extensions"
        );
    }
    let proto_values: Vec<_> = headers.get_all("sec-websocket-protocol").iter().collect();
    if requested_protocols.is_empty() {
        ensure!(proto_values.is_empty(), "unexpected Sec-WebSocket-Protocol");
        Ok(String::new())
    } else {
        ensure!(proto_values.len() == 1, "missing Sec-WebSocket-Protocol");
        let chosen = proto_values[0].to_str()?.trim().to_owned();
        ensure!(
            requested_protocols.iter().any(|p| p == &chosen),
            "unmatched Sec-WebSocket-Protocol"
        );
        Ok(chosen)
    }
}

impl Session {
    pub fn submit_websocket(
        &self,
        connect: WsConnect,
        cancel: Cancel,
        on_event: impl Fn(WsEvent) + Send + Sync + 'static,
    ) -> Result<WsHandle> {
        let profile = self.profile();
        ensure!(!profile.closed.is_cancelled(), "profile closed");
        ensure!(!cancel.is_cancelled(), "websocket cancelled");
        let lease = self.transport()?;
        let client = self.ws_client(&lease)?;
        let handle = lease.runtime().handle().clone();
        let session = self.clone();
        let dispatch = profile.dispatch.clone();
        let (tx, rx) = mpsc::channel(MAX_PENDING_SENDS + 1);
        let ws_handle = WsHandle {
            tx,
            cancel: cancel.clone(),
        };
        use tracing::instrument::WithSubscriber;
        handle.spawn(
            async move {
                session
                    .run_websocket(client, connect, cancel, rx, on_event)
                    .await;
                drop(lease);
            }
            .with_subscriber(dispatch),
        );
        Ok(ws_handle)
    }

    async fn run_websocket(
        &self,
        client: wreq::Client,
        connect: WsConnect,
        cancel: Cancel,
        mut rx: mpsc::Receiver<WsCommand>,
        on_event: impl Fn(WsEvent) + Send + Sync + 'static,
    ) {
        let profile = self.profile();
        let fail_close = |emit_error: bool| {
            if !profile.closed.is_cancelled() && !cancel.is_cancelled() {
                if emit_error {
                    on_event(WsEvent::Error);
                }
                on_event(WsEvent::Closed {
                    was_clean: false,
                    code: 1006,
                    reason: String::new(),
                });
            }
        };

        let Ok(url) = Url::parse(&connect.http_url) else {
            fail_close(true);
            return;
        };
        if !matches!(url.scheme(), "http" | "https")
            || !url.has_host()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            fail_close(true);
            return;
        }
        // An h2-only TLS policy cannot perform an RFC 6455 upgrade. Reject
        // only the secure connection, leaving plain ws and HTTPS unaffected.
        if url.scheme() == "https" && !profile.config.supports_wss() {
            fail_close(true);
            return;
        }
        let local = Url::parse(&connect.origin)
            .ok()
            .is_some_and(|orig| same_site(&orig, &url));
        let key = generate_key();
        let expected_accept = accept_key(&key);
        let mut req = client
            .get(url.as_str())
            .header(UPGRADE, "websocket")
            .header(CONNECTION, "Upgrade")
            .header("sec-websocket-key", &key)
            .header("sec-websocket-version", "13")
            .header(USER_AGENT, profile.environment.user_agent());
        if !connect.origin.is_empty() {
            req = req.header(ORIGIN, &connect.origin);
        }
        if !connect.protocols.is_empty() {
            req = req.header("sec-websocket-protocol", connect.protocols.join(", "));
        }
        if let Some(cookie) = profile.jar.header(&url, local, false) {
            req = req.header(COOKIE, cookie);
        }

        // One budget for the HTTP request and upgrade, never the open stream.
        let handshake = async {
            let response = req.send().await?;
            for value in response.headers().get_all(SET_COOKIE) {
                if let Ok(line) = value.to_str() {
                    profile.jar.store(&url, local, line);
                }
            }
            let protocol = validate_handshake(&response, &expected_accept, &connect.protocols)?;
            Ok::<_, anyhow::Error>((response.upgrade().await?, protocol))
        };
        let mut handshake = std::pin::pin!(handshake);
        let deadline = tokio::time::Instant::now() + OPENING_TIMEOUT;
        let (io, protocol) = loop {
            tokio::select! {
                biased;
                _ = profile.closed.cancelled() => return,
                _ = cancel.cancelled() => return,
                _ = tokio::time::sleep_until(deadline) => {
                    fail_close(true);
                    return;
                }
                cmd = rx.recv() => match cmd {
                    None => return,
                    Some(WsCommand::Close { .. }) => {
                        fail_close(true);
                        return;
                    }
                    Some(_) => continue,
                },
                result = &mut handshake => match result {
                    Ok(open) => break open,
                    Err(_) => {
                        fail_close(true);
                        return;
                    }
                },
            }
        };
        if profile.closed.is_cancelled() || cancel.is_cancelled() {
            return;
        }
        on_event(WsEvent::Open {
            protocol,
            extensions: String::new(),
        });

        match stream::run(io, rx, &on_event, &profile.closed, &cancel).await {
            Ok(Some(event)) => on_event(event),
            Ok(None) => fail_close(false),
            Err(_) => fail_close(true),
        }
    }
}
