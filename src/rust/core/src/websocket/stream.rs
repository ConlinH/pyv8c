//! Open stream only. The session owns cancellation and emits the terminal events.
use super::{Cancel, WsCommand, WsEvent};
use pyv8c_web::network::websocket::{
    DecodeError, DecodedEvent, FrameDecoder, Opcode, encode_client_frame, encode_close_payload,
    mask_key,
};
use std::{io, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::mpsc,
    time::Instant,
};

const CLOSE_WAIT: Duration = Duration::from_secs(5);
const WRITE_WAIT: Duration = Duration::from_secs(30);

async fn send_frame<S: AsyncWrite + Unpin>(
    io: &mut S,
    opcode: Opcode,
    payload: &[u8],
) -> io::Result<()> {
    let frame = encode_client_frame(opcode, payload, mask_key());
    tokio::time::timeout(WRITE_WAIT, async {
        io.write_all(&frame).await?;
        io.flush().await
    })
    .await?
}

pub(super) async fn run(
    io: impl AsyncRead + AsyncWrite + Unpin,
    rx: mpsc::Receiver<WsCommand>,
    emit: &impl Fn(WsEvent),
    closed: &Cancel,
    cancel: &Cancel,
) -> io::Result<Option<WsEvent>> {
    // Cover the entire exchange, including writes and flushes to a stalled peer.
    tokio::select! {
        biased;
        _ = closed.cancelled() => Ok(None),
        _ = cancel.cancelled() => Ok(None),
        result = exchange(io, rx, emit) => result,
    }
}

async fn exchange(
    mut io: impl AsyncRead + AsyncWrite + Unpin,
    mut rx: mpsc::Receiver<WsCommand>,
    emit: &impl Fn(WsEvent),
) -> io::Result<Option<WsEvent>> {
    let mut decoder = FrameDecoder::default();
    let mut buf = [0u8; 8192];
    let mut close_deadline = None;
    loop {
        let deadline = async {
            match close_deadline {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        // Do not bias the selection toward a perpetually full command queue.
        let n = tokio::select! {
            _ = deadline => return Ok(None),
            cmd = rx.recv(), if close_deadline.is_none() => {
                let (opcode, payload) = match cmd {
                    Some(WsCommand::SendText(bytes)) => (Opcode::Text, bytes),
                    Some(WsCommand::SendBinary(bytes)) => (Opcode::Binary, bytes),
                    Some(WsCommand::Close { code, reason }) => {
                        send_frame(&mut io, Opcode::Close, &encode_close_payload(code, &reason)).await?;
                        close_deadline = Some(Instant::now() + CLOSE_WAIT);
                        continue;
                    }
                    None => return Ok(None),
                };
                send_frame(&mut io, opcode, &payload).await?;
                emit(WsEvent::Sent(payload.len()));
                continue;
            }
            read = io.read(&mut buf) => read?,
        };
        if n == 0 {
            return Ok(None);
        }
        decoder.push(&buf[..n]);
        loop {
            match decoder.next_event() {
                Ok(None) => break,
                Ok(Some(DecodedEvent::Text(text))) => emit(WsEvent::Text(text.into_bytes())),
                Ok(Some(DecodedEvent::Binary(data))) => emit(WsEvent::Binary(data)),
                Ok(Some(DecodedEvent::Ping(data))) if close_deadline.is_none() => {
                    send_frame(&mut io, Opcode::Pong, &data).await?;
                }
                Ok(Some(DecodedEvent::Ping(_) | DecodedEvent::Pong(_))) => {}
                Ok(Some(DecodedEvent::Close(code, reason))) => {
                    if close_deadline.is_none() {
                        let reply = encode_close_payload((code != 1005).then_some(code), &reason);
                        send_frame(&mut io, Opcode::Close, &reply).await?;
                    }
                    return Ok(Some(WsEvent::Closed {
                        was_clean: true,
                        code,
                        reason,
                    }));
                }
                Err(err) => {
                    // Wire diagnostic only. No valid peer close was received, so
                    // script sees abnormal closure (1006) regardless of this reply.
                    if close_deadline.is_none() {
                        let code = match err {
                            DecodeError::Protocol => 1002,
                            DecodeError::InvalidUtf8 => 1007,
                            DecodeError::TooLarge => 1009,
                        };
                        let reply = encode_close_payload(Some(code), "");
                        let _ = tokio::time::timeout(
                            CLOSE_WAIT,
                            send_frame(&mut io, Opcode::Close, &reply),
                        )
                        .await;
                    }
                    return Err(io::ErrorKind::InvalidData.into());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancellation_interrupts_pending_write() {
        for close_profile in [false, true] {
            let (io, mut peer) = tokio::io::duplex(2);
            let (tx, rx) = mpsc::channel(1);
            tx.try_send(WsCommand::SendBinary(vec![1; 32])).unwrap();
            let closed = Cancel::new();
            let cancel = Cancel::new();
            let emit = |ev| panic!("unexpected event {ev:?}");
            let stop = async {
                // Even after reading these bytes, the full frame cannot fit.
                peer.read_exact(&mut [0; 2]).await.unwrap();
                if close_profile {
                    closed.cancel()
                } else {
                    cancel.cancel()
                }
            };
            let check = async {
                let (result, ()) = tokio::join!(run(io, rx, &emit, &closed, &cancel), stop);
                assert_eq!(result.unwrap(), None);
                assert!(tx.is_closed());
            };
            tokio::time::timeout(Duration::from_secs(3), check)
                .await
                .unwrap();
        }
    }
}
