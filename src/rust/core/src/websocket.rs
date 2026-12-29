//! Asynchronous RFC 6455 WebSocket transport sharing the Profile's HTTP/TLS
//! settings, proxy, root certs, and cookie jar.
use crate::{Cancel, Session, cookies::same_site};
use anyhow::{Result, ensure};
use http::{
    Version,
    header::{CONNECTION, COOKIE, ORIGIN, SET_COOKIE, UPGRADE, USER_AGENT},
};
use pyv8c_web::network::websocket::{
    DecodeError, DecodedEvent, FrameDecoder, Opcode, accept_key, encode_client_frame,
    encode_close_payload, generate_key, mask_key,
};
use std::{
    future::poll_fn,
    io,
    pin::Pin,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    sync::mpsc,
};
use url::Url;

const CLOSE_WAIT: Duration = Duration::from_secs(5);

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
    tx: mpsc::UnboundedSender<WsCommand>,
    cancel: Cancel,
}

impl WsHandle {
    pub fn send(&self, cmd: WsCommand) -> bool {
        self.tx.send(cmd).is_ok()
    }

    pub fn cancel(&self) {
        self.cancel.cancel();
    }
}

async fn read_chunk<S: AsyncRead + Unpin>(io: &mut S, buf: &mut [u8]) -> io::Result<usize> {
    poll_fn(|cx| {
        let mut rb = ReadBuf::new(buf);
        match Pin::new(&mut *io).poll_read(cx, &mut rb) {
            std::task::Poll::Ready(Ok(())) => std::task::Poll::Ready(Ok(rb.filled().len())),
            std::task::Poll::Ready(Err(e)) => std::task::Poll::Ready(Err(e)),
            std::task::Poll::Pending => std::task::Poll::Pending,
        }
    })
    .await
}

async fn write_all<S: AsyncWrite + Unpin>(io: &mut S, data: &[u8]) -> io::Result<()> {
    let mut written = 0;
    while written < data.len() {
        let n = poll_fn(|cx| Pin::new(&mut *io).poll_write(cx, &data[written..])).await?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "failed to write WebSocket frame",
            ));
        }
        written += n;
    }
    Ok(())
}

async fn flush_io<S: AsyncWrite + Unpin>(io: &mut S) -> io::Result<()> {
    poll_fn(|cx| Pin::new(&mut *io).poll_flush(cx)).await
}

async fn send_frame<S: AsyncWrite + Unpin>(
    io: &mut S,
    opcode: Opcode,
    payload: &[u8],
) -> io::Result<()> {
    let frame = encode_client_frame(opcode, payload, mask_key());
    write_all(io, &frame).await?;
    flush_io(io).await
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
        let (tx, rx) = mpsc::unbounded_channel();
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
        mut rx: mpsc::UnboundedReceiver<WsCommand>,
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
        let local = Url::parse(&connect.origin)
            .ok()
            .is_some_and(|orig| same_site(&orig, &url));
        let key = generate_key();
        let expected_accept = accept_key(&key);
        let mut req = client
            .get(url.as_str())
            .version(Version::HTTP_11)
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

        let mut send_fut = std::pin::pin!(req.send());
        let response = loop {
            tokio::select! {
                biased;
                _ = profile.closed.cancelled() => return,
                _ = cancel.cancelled() => return,
                cmd = rx.recv() => {
                    if let Some(WsCommand::Close { .. }) = cmd {
                        fail_close(true);
                        return;
                    }
                    if cmd.is_none() {
                        return;
                    }
                }
                res = &mut send_fut => break res,
            }
        };
        let response = match response {
            Ok(resp) => resp,
            Err(_) => {
                fail_close(true);
                return;
            }
        };
        for value in response.headers().get_all(SET_COOKIE) {
            if let Ok(line) = value.to_str() {
                profile.jar.store(&url, local, line);
            }
        }
        let protocol = match validate_handshake(&response, &expected_accept, &connect.protocols) {
            Ok(proto) => proto,
            Err(_) => {
                fail_close(true);
                return;
            }
        };
        let mut io = match response.upgrade().await {
            Ok(upgraded) => upgraded,
            Err(_) => {
                fail_close(true);
                return;
            }
        };
        if profile.closed.is_cancelled() || cancel.is_cancelled() {
            return;
        }
        on_event(WsEvent::Open {
            protocol,
            extensions: String::new(),
        });

        let mut decoder = FrameDecoder::default();
        let mut buf = [0u8; 8192];
        let mut close_sent = false;
        let mut close_deadline: Option<Instant> = None;

        loop {
            let sleep_fut = async {
                match close_deadline {
                    Some(at) => tokio::time::sleep_until(at.into()).await,
                    None => std::future::pending::<()>().await,
                }
            };
            tokio::select! {
                biased;
                _ = profile.closed.cancelled() => return,
                _ = cancel.cancelled() => return,
                _ = sleep_fut => {
                    fail_close(false);
                    return;
                }
                cmd = rx.recv() => {
                    match cmd {
                        Some(WsCommand::SendText(bytes)) => {
                            if close_sent {
                                continue;
                            }
                            let len = bytes.len();
                            if send_frame(&mut io, Opcode::Text, &bytes).await.is_err() {
                                fail_close(true);
                                return;
                            }
                            on_event(WsEvent::Sent(len));
                        }
                        Some(WsCommand::SendBinary(bytes)) => {
                            if close_sent {
                                continue;
                            }
                            let len = bytes.len();
                            if send_frame(&mut io, Opcode::Binary, &bytes).await.is_err() {
                                fail_close(true);
                                return;
                            }
                            on_event(WsEvent::Sent(len));
                        }
                        Some(WsCommand::Close { code, reason }) => {
                            if close_sent {
                                continue;
                            }
                            close_sent = true;
                            let payload = encode_close_payload(code, &reason);
                            if send_frame(&mut io, Opcode::Close, &payload).await.is_err() {
                                fail_close(true);
                                return;
                            }
                            close_deadline = Some(Instant::now() + CLOSE_WAIT);
                        }
                        None => return,
                    }
                }
                read = read_chunk(&mut io, &mut buf) => {
                    let n = match read {
                        Ok(0) => {
                            fail_close(false);
                            return;
                        }
                        Ok(n) => n,
                        Err(_) => {
                            fail_close(true);
                            return;
                        }
                    };
                    decoder.push(&buf[..n]);
                    loop {
                        match decoder.next_event() {
                            Ok(None) => break,
                            Ok(Some(DecodedEvent::Text(text))) => {
                                on_event(WsEvent::Text(text.into_bytes()));
                            }
                            Ok(Some(DecodedEvent::Binary(data))) => {
                                on_event(WsEvent::Binary(data));
                            }
                            Ok(Some(DecodedEvent::Ping(data))) => {
                                if !close_sent && send_frame(&mut io, Opcode::Pong, &data).await.is_err() {
                                    fail_close(true);
                                    return;
                                }
                            }
                            Ok(Some(DecodedEvent::Pong(_))) => {}
                            Ok(Some(DecodedEvent::Close(code, reason))) => {
                                if !close_sent {
                                    let reply_payload = if code == 1005 {
                                        Vec::new()
                                    } else {
                                        encode_close_payload(Some(code), "")
                                    };
                                    let _ = send_frame(&mut io, Opcode::Close, &reply_payload).await;
                                }
                                if !profile.closed.is_cancelled() && !cancel.is_cancelled() {
                                    on_event(WsEvent::Closed {
                                        was_clean: true,
                                        code,
                                        reason,
                                    });
                                }
                                return;
                            }
                            Err(err) => {
                                let code = match err {
                                    DecodeError::Protocol => 1002,
                                    DecodeError::InvalidUtf8 => 1007,
                                    DecodeError::TooLarge => 1009,
                                };
                                let _ = send_frame(
                                    &mut io,
                                    Opcode::Close,
                                    &encode_close_payload(Some(code), ""),
                                )
                                .await;
                                fail_close(true);
                                return;
                            }
                        }
                    }
                }
            }
        }
    }
}
