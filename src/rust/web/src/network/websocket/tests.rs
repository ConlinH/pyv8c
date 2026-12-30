use super::*;

fn server_frame(fin: bool, opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.push((if fin { 0x80 } else { 0 }) | opcode);
    let len = payload.len();
    if len < 126 {
        out.push(len as u8);
    } else if len <= u16::MAX as usize {
        out.push(126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    out.extend_from_slice(payload);
    out
}

#[test]
fn url_resolution_and_validation() {
    let r = resolve_ws_url("http://127.0.0.1:8080/echo?a=1", None).unwrap();
    assert_eq!(r.ws_url, "ws://127.0.0.1:8080/echo?a=1");
    assert_eq!(r.http_url, "http://127.0.0.1:8080/echo?a=1");
    assert_eq!(r.origin, "ws://127.0.0.1:8080");

    let s = resolve_ws_url("https://example.com:443/chat", None).unwrap();
    assert_eq!(s.ws_url, "wss://example.com/chat");
    assert_eq!(s.http_url, "https://example.com/chat");
    assert_eq!(s.origin, "wss://example.com");

    let rel = resolve_ws_url("/ws", Some("https://example.com/app/page")).unwrap();
    assert_eq!(rel.ws_url, "wss://example.com/ws");
    assert_eq!(rel.origin, "wss://example.com");

    assert!(resolve_ws_url("ftp://example.com/", None).is_err());
    assert!(resolve_ws_url("ws://example.com/a#frag", None).is_err());
    assert!(resolve_ws_url("ws://example.com/a#", None).is_err());
    assert!(resolve_ws_url("http://[invalid", None).is_err());
}

#[test]
fn protocols_close_args_and_numeric_conversions() {
    assert_eq!(
        validate_protocols(&["foo".into(), "chat.v1".into()]).unwrap(),
        vec!["foo", "chat.v1"]
    );
    assert!(validate_protocols(&["".into()]).is_err());
    assert!(validate_protocols(&["a b".into()]).is_err());
    assert!(validate_protocols(&["a,b".into()]).is_err());
    assert!(validate_protocols(&["dup".into(), "dup".into()]).is_err());

    assert!(validate_close_args(None, None).is_ok());
    assert!(validate_close_args(Some(1000), Some(&"a".repeat(123))).is_ok());
    assert!(validate_close_args(Some(3000), None).is_ok());
    assert!(validate_close_args(Some(4999), None).is_ok());
    assert_eq!(
        validate_close_args(Some(1001), None).unwrap_err().0,
        "InvalidAccessError"
    );
    assert_eq!(
        validate_close_args(Some(2999), None).unwrap_err().0,
        "InvalidAccessError"
    );
    assert_eq!(
        validate_close_args(Some(5000), None).unwrap_err().0,
        "InvalidAccessError"
    );
    assert_eq!(
        validate_close_args(Some(1000), Some(&"a".repeat(124)))
            .unwrap_err()
            .0,
        "SyntaxError"
    );
    assert_eq!(
        validate_close_args(Some(1000), Some(&"\u{00e9}".repeat(62)))
            .unwrap_err()
            .0,
        "SyntaxError"
    );

    assert_eq!(clamp_u16(-1.0), 0);
    assert_eq!(clamp_u16(f64::NAN), 0);
    assert_eq!(clamp_u16(70000.0), 65535);
    assert_eq!(clamp_u16(2.5), 2);
    assert_eq!(clamp_u16(3.5), 4);
    assert_eq!(to_u16(70000.0), 4464);
    assert_eq!(to_u16(-1.0), 65535);
    assert_eq!(to_u16(f64::INFINITY), 0);
}

#[test]
fn rfc6455_accept_key_and_framing() {
    assert_eq!(
        accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
        "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
    );
    let key = generate_key();
    assert_eq!(STANDARD.decode(&key).unwrap().len(), 16);

    let mask = [0x37, 0xfa, 0x21, 0x3d];
    let frame = encode_client_frame(Opcode::Text, b"Hello", mask);
    assert_eq!(frame[0], 0x81);
    assert_eq!(frame[1], 0x85);
    assert_eq!(&frame[2..6], &mask);
    let unmasked: Vec<u8> = frame[6..]
        .iter()
        .enumerate()
        .map(|(i, &b)| b ^ mask[i & 3])
        .collect();
    assert_eq!(unmasked, b"Hello");

    let mut dec = FrameDecoder::default();
    dec.push(&server_frame(false, 1, b"Hel"));
    dec.push(&server_frame(true, 9, b"pg"));
    dec.push(&server_frame(true, 0, b"lo"));
    assert_eq!(
        dec.next_event().unwrap(),
        Some(DecodedEvent::Ping(b"pg".to_vec()))
    );
    assert_eq!(
        dec.next_event().unwrap(),
        Some(DecodedEvent::Text("Hello".into()))
    );
    assert_eq!(dec.next_event().unwrap(), None);

    // Masked server frame is a protocol error.
    let mut bad = FrameDecoder::default();
    bad.push(&[0x81, 0x80, 1, 2, 3, 4]);
    assert_eq!(bad.next_event(), Err(DecodeError::Protocol));

    // Invalid UTF-8 text frame fails.
    let mut bad_utf8 = FrameDecoder::default();
    bad_utf8.push(&server_frame(true, 1, &[0xFF, 0xFE]));
    assert_eq!(bad_utf8.next_event(), Err(DecodeError::InvalidUtf8));

    // Close payload rules.
    assert_eq!(parse_close_payload(&[]).unwrap(), (1005, String::new()));
    assert_eq!(parse_close_payload(&[0x03]), Err(DecodeError::Protocol));
    assert_eq!(
        parse_close_payload(&encode_close_payload(Some(1000), "ok")).unwrap(),
        (1000, "ok".into())
    );
    assert_eq!(
        parse_close_payload(&1006u16.to_be_bytes()),
        Err(DecodeError::Protocol)
    );
}

#[test]
fn batched_frames_partial_headers_and_fragment_limits() {
    let mut decoder = FrameDecoder::default();
    let small = server_frame(true, 2, &[7]);
    let big = server_frame(true, 2, &vec![42; 65536]);
    let mut batch = small.repeat(2048);
    batch.extend_from_slice(&big[..3]);
    decoder.push(&batch);
    for _ in 0..2048 {
        assert_eq!(
            decoder.next_event(),
            Ok(Some(DecodedEvent::Binary(vec![7])))
        );
    }
    assert_eq!(decoder.next_event(), Ok(None));
    decoder.push(&big[3..]);
    assert_eq!(
        decoder.next_event(),
        Ok(Some(DecodedEvent::Binary(vec![42; 65536])))
    );
    decoder.push(&server_frame(false, 1, &[0xf0, 0x9f]));
    decoder.push(&server_frame(true, 0, &[0x9a, 0x80]));
    assert_eq!(
        decoder.next_event(),
        Ok(Some(DecodedEvent::Text("🚀".into())))
    );
    decoder.push(&server_frame(false, 2, &[1]));
    decoder.push(&[0x80, 127]);
    decoder.push(&(MAX_MESSAGE_SIZE as u64).to_be_bytes());
    assert_eq!(decoder.next_event(), Err(DecodeError::TooLarge));
}
