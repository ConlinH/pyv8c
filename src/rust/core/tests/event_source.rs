use pyv8c_core::{Cancel, Session, SseConnect, SseEvent};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};

struct RequestHead {
    method: String,
    path: String,
    headers: HashMap<String, String>,
}

fn read_request(stream: &mut TcpStream) -> Option<RequestHead> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut line = String::new();
    if reader.read_line(&mut line).ok()? == 0 {
        return None;
    }
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_owned();
    let path = parts.next()?.to_owned();
    let mut headers = HashMap::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).ok()? == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    Some(RequestHead {
        method,
        path,
        headers,
    })
}

fn spawn_server(
    handler: impl Fn(RequestHead, TcpStream) + Send + Sync + 'static,
) -> (u16, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handler = Arc::new(handler);
    let thread = thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let h = handler.clone();
            thread::spawn(move || {
                let mut s = stream;
                if let Some(req) = read_request(&mut s) {
                    h(req, s);
                }
            });
        }
    });
    (port, thread)
}

#[test]
fn sse_streams_reconnects_and_tracks_headers_and_cookies() {
    let hits = Arc::new(Mutex::new(Vec::<(String, HashMap<String, String>)>::new()));
    let hits_srv = hits.clone();
    let (port, _srv) = spawn_server(move |req, mut stream| {
        let mut guard = hits_srv.lock().unwrap();
        guard.push((req.method.clone(), req.headers.clone()));
        let attempt = guard.len();
        drop(guard);
        match req.path.as_str() {
            "/stream" if attempt == 1 => {
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\n\
                     Content-Type: text/event-stream; charset=utf-8\r\n\
                     Set-Cookie: sse_c=abc; Path=/\r\n\
                     Connection: close\r\n\r\n\
                     retry: 50\n\
                     id: 7\n\
                     event: custom\n\
                     data: first\n\n"
                );
                let _ = stream.flush();
                thread::sleep(Duration::from_millis(20));
            }
            "/stream" => {
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\n\
                     Content-Type: text/event-stream\r\n\
                     Connection: close\r\n\r\n\
                     data: second\n\n"
                );
                let _ = stream.flush();
                thread::sleep(Duration::from_millis(200));
            }
            _ => {}
        }
    });

    let origin = format!("http://127.0.0.1:{port}");
    let session = Session::new().unwrap();
    let (tx, rx) = mpsc::channel();
    let handle = session
        .submit_event_source(
            SseConnect {
                url: format!("{origin}/stream"),
                origin: origin.clone(),
                with_credentials: false,
            },
            Cancel::new(),
            move |ev| {
                let _ = tx.send(ev);
            },
        )
        .unwrap();

    let ev1 = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let ev2 = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let ev3 = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let ev4 = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let ev5 = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    handle.cancel();
    session.close();

    assert_eq!(
        ev1,
        SseEvent::Open {
            origin: origin.clone()
        }
    );
    assert_eq!(
        ev2,
        SseEvent::Message {
            event_type: "custom".into(),
            data: b"first".to_vec(),
            last_event_id: "7".into(),
        }
    );
    assert_eq!(ev3, SseEvent::Reconnecting);
    assert_eq!(ev4, SseEvent::Open { origin });
    assert_eq!(
        ev5,
        SseEvent::Message {
            event_type: "message".into(),
            data: b"second".to_vec(),
            last_event_id: "7".into(),
        }
    );

    let recorded = hits.lock().unwrap();
    assert_eq!(recorded.len(), 2);
    assert_eq!(recorded[0].0, "GET");
    assert_eq!(
        recorded[0].1.get("accept").map(String::as_str),
        Some("text/event-stream")
    );
    assert_eq!(
        recorded[0].1.get("cache-control").map(String::as_str),
        Some("no-cache")
    );
    assert!(!recorded[0].1.contains_key("last-event-id"));
    assert_eq!(
        recorded[1].1.get("last-event-id").map(String::as_str),
        Some("7")
    );
    assert_eq!(
        recorded[1].1.get("cookie").map(String::as_str),
        Some("sse_c=abc")
    );
}

#[test]
fn sse_fatal_statuses_mime_and_cors_close_without_reconnect() {
    let options_seen = Arc::new(Mutex::new(0usize));
    let opts_srv = options_seen.clone();
    let (port, _srv) = spawn_server(move |req, mut stream| {
        if req.method == "OPTIONS" {
            *opts_srv.lock().unwrap() += 1;
            let _ = write!(
                stream,
                "HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\n\r\n"
            );
            return;
        }
        let response = match req.path.as_str() {
            "/204" => "HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n",
            "/404" => {
                "HTTP/1.1 404 Not Found\r\nContent-Type: text/event-stream\r\nContent-Length: 0\r\n\r\n"
            }
            "/mime" => "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\n\r\nhi",
            "/cors-deny" => {
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 0\r\n\r\n"
            }
            "/cors-wildcard" => {
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Credentials: true\r\nContent-Length: 0\r\n\r\n"
            }
            _ => "HTTP/1.1 500 Error\r\nContent-Length: 0\r\n\r\n",
        };
        let _ = stream.write_all(response.as_bytes());
    });

    let session = Session::new().unwrap();
    for (path, origin, with_creds) in [
        ("/204", format!("http://127.0.0.1:{port}"), false),
        ("/404", format!("http://127.0.0.1:{port}"), false),
        ("/mime", format!("http://127.0.0.1:{port}"), false),
        ("/cors-deny", "http://127.0.0.1:1".into(), false),
        ("/cors-wildcard", "http://127.0.0.1:1".into(), true),
        ("/stream", "ftp://example.com".into(), false),
    ] {
        let url = if path == "/stream" && origin.starts_with("ftp:") {
            "ftp://example.com/sse".to_owned()
        } else {
            format!("http://127.0.0.1:{port}{path}")
        };
        let (tx, rx) = mpsc::channel();
        let _h = session
            .submit_event_source(
                SseConnect {
                    url,
                    origin,
                    with_credentials: with_creds,
                },
                Cancel::new(),
                move |ev| {
                    let _ = tx.send(ev);
                },
            )
            .unwrap();
        let ev = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(ev, SseEvent::Closed, "expected Closed for {path}");
        assert!(rx.recv_timeout(Duration::from_millis(80)).is_err());
    }
    session.close();
    assert_eq!(*options_seen.lock().unwrap(), 0);
}

#[test]
fn sse_redirects_and_refused_reconnect() {
    let target_hits = Arc::new(Mutex::new(Vec::<String>::new()));
    let hits_b = target_hits.clone();
    let (port_b, _srv_b) = spawn_server(move |req, mut stream| {
        hits_b.lock().unwrap().push(req.path.clone());
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\n\
             Content-Type: text/event-stream\r\n\
             Access-Control-Allow-Origin: *\r\n\
             Connection: close\r\n\r\n\
             retry: 30\ndata: from-b\n\n"
        );
        let _ = stream.flush();
    });
    let (port_a, _srv_a) = spawn_server(move |req, mut stream| {
        let status = if req.path == "/301" {
            "301 Moved Permanently"
        } else {
            "302 Found"
        };
        let _ = write!(
            stream,
            "HTTP/1.1 {status}\r\n\
             Location: http://127.0.0.1:{port_b}{}\r\n\
             Access-Control-Allow-Origin: *\r\n\
             Content-Length: 0\r\n\r\n",
            req.path
        );
    });

    let session = Session::new().unwrap();
    let origin_a = format!("http://127.0.0.1:{port_a}");
    let origin_b = format!("http://127.0.0.1:{port_b}");

    // 301 updates reconnect URL permanently so second hit goes directly to port_b.
    let (tx, rx) = mpsc::channel();
    let h = session
        .submit_event_source(
            SseConnect {
                url: format!("{origin_a}/301"),
                origin: origin_a.clone(),
                with_credentials: false,
            },
            Cancel::new(),
            move |ev| {
                let _ = tx.send(ev);
            },
        )
        .unwrap();
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        SseEvent::Open {
            origin: origin_b.clone()
        }
    );
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        SseEvent::Message { .. }
    ));
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        SseEvent::Reconnecting
    );
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        SseEvent::Open { origin: origin_b }
    );
    h.cancel();

    // Closed port emits Reconnecting and cancels cleanly.
    let unused_port = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let (tx2, rx2) = mpsc::channel();
    let h2 = session
        .submit_event_source(
            SseConnect {
                url: format!("http://127.0.0.1:{unused_port}/sse"),
                origin: origin_a,
                with_credentials: false,
            },
            Cancel::new(),
            move |ev| {
                let _ = tx2.send(ev);
            },
        )
        .unwrap();
    assert_eq!(
        rx2.recv_timeout(Duration::from_secs(5)).unwrap(),
        SseEvent::Reconnecting
    );
    h2.cancel();
    session.close();
}
