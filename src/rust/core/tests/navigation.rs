use anyhow::Result;
use pyv8c_core::{Cancel, Document, DocumentResource, Environment, Session};
use pyv8c_web::dom::document::Snapshot;
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

#[test]
fn redirect_script_snapshot_and_private_profile() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let origin = format!("http://{}", listener.local_addr()?);
    let server = thread::spawn(move || -> Result<()> {
        for path in ["/start", "/dir/page", "/scripts/b.js"] {
            let (mut connection, _) = listener.accept()?;
            connection.set_read_timeout(Some(Duration::from_secs(5)))?;
            let headers = BufReader::new(&mut connection)
                .lines()
                .map_while(Result::ok)
                .take_while(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n")
                .to_ascii_lowercase();
            assert!(headers.starts_with(&format!("get {path} ")));
            assert!(headers.contains("user-agent: test-agent"));
            assert!(headers.lines().any(|line| line == "accept-language: fr-ca"));
            if path == "/start" {
                write!(
                    connection,
                    "HTTP/1.1 302 Found\r\nLocation: /dir/page\r\nSet-Cookie: visible=yes; Path=/\r\nSet-Cookie: hidden=yes; HttpOnly; Path=/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )?;
                continue;
            }
            assert!(headers.contains("cookie: visible=yes; hidden=yes"));
            let body = if path.ends_with(".js") {
                "external()"
            } else {
                r#"<!doctype html><title> A &amp;  B </title><base href="/scripts/"><b id="hit">one<!--skip--><i>two</i></b><script>inline()</script><script defer src="b.js"></script><template><script>inert()</script></template>"#
            };
            write!(
                connection,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )?;
        }
        Ok(())
    });
    let env = Environment::new(
        "145.0.7632.162",
        Some(r#"{"navigator":{"user_agent":"test-agent"}}"#),
        Some(r#"{"navigator":{"language":"fr-CA"}}"#),
    )?;
    let session = Session::with_environment(env)?;
    let doc = Document::load(
        &session,
        &format!("{origin}/start"),
        Instant::now() + Duration::from_secs(10),
        &Cancel::new(),
    )?;
    assert_eq!(doc.status, 200);
    assert_eq!(doc.url, format!("{origin}/dir/page"));
    let mut tree: Snapshot = serde_json::from_slice(&doc.snapshot())?;
    assert!(tree.is_valid());
    assert_eq!(session.cookie(&tree.url), "visible=yes");
    assert_eq!(tree.title(), "A & B");
    assert_eq!(
        tree.text_content(tree.get_element_by_id("hit").unwrap()),
        "onetwo"
    );
    tree.nodes[0].children.push(0);
    assert!(!tree.is_valid());
    let scripts: Vec<_> = doc
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, node)| node.name == "script")
        .collect();
    assert_eq!(scripts.len(), 2);
    assert_eq!(doc.text_content(scripts[0].0 as u32), "inline()");
    let external = scripts[1].1;
    assert_eq!(external.attr("src"), Some("b.js"));
    assert!(external.attr("defer").is_some());
    let (send, receive) = mpsc::channel();
    session.submit_resource(
        DocumentResource::Script(format!("{origin}/scripts/b.js")),
        &doc.url,
        Instant::now() + Duration::from_secs(5),
        Cancel::new(),
        move |result| {
            send.send(result).unwrap();
        },
    )?;
    let asset = receive.recv_timeout(Duration::from_secs(3))??.response;
    assert_eq!(asset.body, b"external()");
    server.join().unwrap()?;
    let blank = Document::load(
        &session,
        "about:blank",
        Instant::now() + Duration::from_secs(5),
        &Cancel::new(),
    )?;
    assert!(
        blank.is_valid()
            && session.cookie(&blank.url).is_empty()
            && !blank.nodes.iter().any(|n| n.name == "script")
    );
    assert_eq!(session.clone().cookie(&origin), "visible=yes");
    assert_eq!(Session::new()?.cookie(&origin), "");
    Ok(())
}

#[test]
fn cancellation_and_close_wake_pending_navigation() -> Result<()> {
    let session = Session::new()?;
    for reason in ["navigation cancelled", "profile closed"] {
        let server = TcpListener::bind("127.0.0.1:0")?;
        let url = format!("http://{}/slow", server.local_addr()?);
        let op = Cancel::new();
        let (tx, rx) = mpsc::channel();
        Document::submit(
            &session,
            url,
            Instant::now() + Duration::from_secs(10),
            op.clone(),
            move |result| {
                tx.send(result).ok();
            },
        )?;
        let (_pending, _) = server.accept()?;
        if reason == "profile closed" {
            session.close();
        } else {
            op.cancel();
        }
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(3))?
                .unwrap_err()
                .to_string(),
            reason
        );
    }
    let err = Document::load(
        &Session::new()?,
        "https://invalid.local/",
        Instant::now(),
        &Cancel::new(),
    )
    .unwrap_err();
    assert_eq!(err.to_string(), "navigation timed out");
    Ok(())
}
