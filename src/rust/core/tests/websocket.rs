use pyv8c_core::{Cancel, Session, WsCommand, WsConnect, WsEvent};
use pyv8c_web::network::websocket::{accept_key, encode_close_payload, parse_close_payload};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    thread,
    time::Duration,
};

fn read_http_request(stream: &mut TcpStream) -> (String, Vec<(String, String)>) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    let header_end = loop {
        let n = stream.read(&mut chunk).unwrap();
        assert!(n > 0, "unexpected EOF reading handshake");
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = head.split("\r\n");
    let path = lines
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .to_owned();
    let headers = lines
        .filter_map(|line| {
            let (k, v) = line.split_once(':')?;
            Some((k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        })
        .collect();
    (path, headers)
}

fn read_client_frame(stream: &mut TcpStream) -> (u8, Vec<u8>) {
    let mut h = [0u8; 2];
    stream.read_exact(&mut h).unwrap();
    let opcode = h[0] & 0x0F;
    let masked = h[1] & 0x80 != 0;
    assert!(masked, "client frame must be masked");
    let len = match h[1] & 0x7F {
        n @ 0..=125 => n as usize,
        126 => {
            let mut ext = [0u8; 2];
            stream.read_exact(&mut ext).unwrap();
            u16::from_be_bytes(ext) as usize
        }
        127 => {
            let mut ext = [0u8; 8];
            stream.read_exact(&mut ext).unwrap();
            u64::from_be_bytes(ext) as usize
        }
        _ => unreachable!(),
    };
    let mut mask = [0u8; 4];
    stream.read_exact(&mut mask).unwrap();
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload).unwrap();
    for (i, b) in payload.iter_mut().enumerate() {
        *b ^= mask[i & 3];
    }
    (opcode, payload)
}

fn write_server_frame(stream: &mut TcpStream, fin: bool, opcode: u8, payload: &[u8]) {
    let mut out = Vec::new();
    out.push((if fin { 0x80 } else { 0 }) | opcode);
    if payload.len() < 126 {
        out.push(payload.len() as u8);
    } else {
        out.push(126);
        out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    }
    out.extend_from_slice(payload);
    stream.write_all(&out).unwrap();
    stream.flush().unwrap();
}

fn spawn_ws_server() -> (u16, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = thread::spawn(move || {
        for incoming in listener.incoming().take(7) {
            let mut stream = incoming.unwrap();
            let (path, headers) = read_http_request(&mut stream);
            let key = headers
                .iter()
                .find(|(k, _)| k == "sec-websocket-key")
                .unwrap()
                .1
                .clone();
            let accept = accept_key(&key);
            if path == "/mismatch" {
                let resp = format!(
                    "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
                );
                stream.write_all(resp.as_bytes()).unwrap();
                continue;
            }
            let extra = if path == "/proto" {
                "Sec-WebSocket-Protocol: chat\r\nSet-Cookie: ws_resp=ok1; Path=/\r\n"
            } else {
                ""
            };
            let resp = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n{extra}\r\n"
            );
            stream.write_all(resp.as_bytes()).unwrap();
            stream.flush().unwrap();

            match path.as_str() {
                "/echo" => {
                    // Send a fragmented text message with interleaved ping.
                    write_server_frame(&mut stream, false, 1, b"frag-");
                    write_server_frame(&mut stream, true, 9, b"pk");
                    write_server_frame(&mut stream, true, 0, b"ok");
                    let (op, pong) = read_client_frame(&mut stream);
                    assert_eq!((op, pong.as_slice()), (10, b"pk".as_slice()));

                    loop {
                        let (op, payload) = read_client_frame(&mut stream);
                        match op {
                            1 | 2 => write_server_frame(&mut stream, true, op, &payload),
                            8 => {
                                let (code, reason) = parse_close_payload(&payload).unwrap();
                                write_server_frame(
                                    &mut stream,
                                    true,
                                    8,
                                    &encode_close_payload(Some(code), &reason),
                                );
                                break;
                            }
                            _ => {}
                        }
                    }
                }
                "/proto" => {
                    let cookie = headers
                        .iter()
                        .find(|(k, _)| k == "cookie")
                        .map(|(_, v)| v.clone())
                        .unwrap_or_default();
                    let origin = headers
                        .iter()
                        .find(|(k, _)| k == "origin")
                        .map(|(_, v)| v.clone())
                        .unwrap_or_default();
                    let msg = format!("{origin}|{cookie}");
                    write_server_frame(&mut stream, true, 1, msg.as_bytes());
                    write_server_frame(
                        &mut stream,
                        true,
                        8,
                        &encode_close_payload(Some(1000), "done"),
                    );
                }
                "/drop" => {
                    drop(stream);
                }
                "/bad-text" => {
                    write_server_frame(&mut stream, true, 1, &[0xff]);
                    let (op, data) = read_client_frame(&mut stream);
                    assert_eq!((op, parse_close_payload(&data).unwrap().0), (8, 1007));
                }
                "/bad-after-close" => {
                    assert_eq!(read_client_frame(&mut stream).0, 8);
                    stream.write_all(&[0x88, 1, 1]).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(3)))
                        .unwrap();
                    assert_eq!(stream.read(&mut [0; 1]).unwrap(), 0, "duplicate Close");
                }
                "/hang" => {
                    thread::sleep(Duration::from_millis(500));
                }
                _ => {}
            }
        }
    });
    (port, handle)
}

#[test]
fn websocket_roundtrip_subprotocol_cookies_drop_and_cancel() {
    let (port, server) = spawn_ws_server();
    let session = Session::new().unwrap();
    session
        .cookies()
        .store_script(&format!("http://127.0.0.1:{port}/"), "c1=v1; path=/");

    // 1. Echo + fragmented text + ping/pong + binary + clean close.
    let (tx, rx) = mpsc::channel();
    let ws = session
        .submit_websocket(
            WsConnect {
                http_url: format!("http://127.0.0.1:{port}/echo"),
                origin: format!("http://127.0.0.1:{port}"),
                protocols: vec![],
            },
            Cancel::new(),
            move |ev| {
                let _ = tx.send(ev);
            },
        )
        .unwrap();
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        WsEvent::Open {
            protocol: String::new(),
            extensions: String::new(),
        }
    );
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        WsEvent::Text(b"frag-ok".to_vec())
    );
    assert!(ws.send(WsCommand::SendText(b"hi".to_vec())));
    assert!(ws.send(WsCommand::SendBinary(vec![1, 2, 3])));
    let mut got_text = false;
    let mut got_bin = false;
    let mut sent_total = 0usize;
    while !(got_text && got_bin && sent_total == 5) {
        match rx.recv_timeout(Duration::from_secs(5)).unwrap() {
            WsEvent::Sent(n) => sent_total += n,
            WsEvent::Text(b) => {
                assert_eq!(b, b"hi");
                got_text = true;
            }
            WsEvent::Binary(b) => {
                assert_eq!(b, vec![1, 2, 3]);
                got_bin = true;
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }
    assert!(ws.send(WsCommand::Close {
        code: Some(1000),
        reason: "bye".into(),
    }));
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        WsEvent::Closed {
            was_clean: true,
            code: 1000,
            reason: "bye".into(),
        }
    );

    // 2. Subprotocol + request Cookie/Origin + Set-Cookie persistence.
    let (tx, rx) = mpsc::channel();
    let _ws2 = session
        .submit_websocket(
            WsConnect {
                http_url: format!("http://127.0.0.1:{port}/proto"),
                origin: format!("http://127.0.0.1:{port}"),
                protocols: vec!["foo".into(), "chat".into()],
            },
            Cancel::new(),
            move |ev| {
                let _ = tx.send(ev);
            },
        )
        .unwrap();
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        WsEvent::Open {
            protocol: "chat".into(),
            extensions: String::new(),
        }
    );
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        WsEvent::Text(format!("http://127.0.0.1:{port}|c1=v1").into_bytes())
    );
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        WsEvent::Closed {
            was_clean: true,
            code: 1000,
            reason: "done".into(),
        }
    );
    assert!(
        session
            .cookie(&format!("http://127.0.0.1:{port}/"))
            .contains("ws_resp=ok1")
    );

    // 3. Subprotocol mismatch -> Error + Closed(1006).
    let (tx, rx) = mpsc::channel();
    let _ws3 = session
        .submit_websocket(
            WsConnect {
                http_url: format!("http://127.0.0.1:{port}/mismatch"),
                origin: format!("http://127.0.0.1:{port}"),
                protocols: vec!["needed".into()],
            },
            Cancel::new(),
            move |ev| {
                let _ = tx.send(ev);
            },
        )
        .unwrap();
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        WsEvent::Error
    );
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        WsEvent::Closed {
            was_clean: false,
            code: 1006,
            reason: String::new(),
        }
    );

    // 4. Abrupt drop -> Closed(1006) without Error.
    let (tx, rx) = mpsc::channel();
    let _ws4 = session
        .submit_websocket(
            WsConnect {
                http_url: format!("http://127.0.0.1:{port}/drop"),
                origin: format!("http://127.0.0.1:{port}"),
                protocols: vec![],
            },
            Cancel::new(),
            move |ev| {
                let _ = tx.send(ev);
            },
        )
        .unwrap();
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        WsEvent::Open {
            protocol: String::new(),
            extensions: String::new(),
        }
    );
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        WsEvent::Closed {
            was_clean: false,
            code: 1006,
            reason: String::new(),
        }
    );

    // Wire failures are not the close status exposed to JS.
    for path in ["bad-text", "bad-after-close"] {
        let (tx, rx) = mpsc::channel();
        let handle = session
            .submit_websocket(
                WsConnect {
                    http_url: format!("http://127.0.0.1:{port}/{path}"),
                    origin: format!("http://127.0.0.1:{port}"),
                    protocols: vec![],
                },
                Cancel::new(),
                move |ev| {
                    let _ = tx.send(ev);
                },
            )
            .unwrap();
        let next = || rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(next(), WsEvent::Open { .. }));
        if path == "bad-after-close" {
            assert!(handle.send(WsCommand::Close {
                code: Some(1000),
                reason: String::new()
            }));
        }
        assert_eq!(next(), WsEvent::Error);
        assert_eq!(
            next(),
            WsEvent::Closed {
                was_clean: false,
                code: 1006,
                reason: String::new()
            }
        );
    }

    // 5. Cancel suppresses subsequent events.
    let (tx, rx) = mpsc::channel();
    let cancel = Cancel::new();
    let ws5 = session
        .submit_websocket(
            WsConnect {
                http_url: format!("http://127.0.0.1:{port}/hang"),
                origin: format!("http://127.0.0.1:{port}"),
                protocols: vec![],
            },
            cancel.clone(),
            move |ev| {
                let _ = tx.send(ev);
            },
        )
        .unwrap();
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        WsEvent::Open {
            protocol: String::new(),
            extensions: String::new(),
        }
    );
    ws5.cancel();
    assert!(rx.recv_timeout(Duration::from_millis(150)).is_err());

    server.join().unwrap();
}
