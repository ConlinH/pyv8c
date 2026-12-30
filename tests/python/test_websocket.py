"""WebSocket and CloseEvent public API regressions."""

import threading

import pytest

from pyv8c import Browser
from tests.support.websocket import LoopbackWsServer


def test_websocket_survives_script_timeout():
    with LoopbackWsServer() as server, Browser() as browser:
        page = browser.new_page()
        page.evaluate(f"""
            const ws = new WebSocket("ws://127.0.0.1:{server.port}/echo");
            const events = [];
            ws.onmessage = e => events.push(e.data);
            ws.onclose = e => events.push(e.code);
        """)
        page.wait_for("ws.readyState === 1", timeout=3)
        with pytest.raises(TimeoutError):
            page.evaluate("while (true) {}", timeout=0.05)
        assert page.evaluate_json("ws.readyState") == 1
        page.evaluate("ws.send('alive')")
        page.wait_for("events.length === 1", timeout=3)
        page.evaluate("ws.close(1000)")
        page.wait_for("ws.readyState === 3", timeout=3)
        assert page.evaluate_json("events") == ["alive", 1000]


def test_websocket_opening_handshake_timeout():
    with LoopbackWsServer() as server, Browser() as browser:
        page = browser.new_page()
        page.evaluate(f"""
            const ws = new WebSocket("ws://127.0.0.1:{server.port}/silent");
            const events = [];
            ws.onopen = () => events.push("open");
            ws.onerror = () => events.push("error");
            ws.onclose = e => events.push([e.code, e.wasClean, ws.readyState]);
        """)
        page.wait_for("events.length >= 2", timeout=8)
        assert page.evaluate_json("events") == ["error", [1006, False, 3]]


def test_websocket_send_queue_limits():
    with LoopbackWsServer() as server, Browser() as browser:
        page = browser.new_page()
        page.evaluate(f"""
            const url = "ws://127.0.0.1:{server.port}/echo";
            const results = [];
            for (const [data, count] of [["", 4096], [new Blob([new Uint8Array(1024*1024)]), 64]]) {{
                const ws = new WebSocket(url);
                const log = [];
                ws.onopen = () => {{
                    for (let i=0; i<count; ++i) ws.send(data);
                    log.push(ws.readyState, ws.bufferedAmount);
                    ws.send("overflow");
                    log.push(ws.readyState);
                }};
                ws.onerror = () => log.push("error");
                ws.onclose = e => results.push([...log, e.code, e.wasClean]);
            }}
        """)
        page.wait_for("results.length === 2", timeout=5)
        assert sorted(page.evaluate_json("results")) == [
            [1, 0, 2, "error", 1006, False],
            [1, 64 * 1024 * 1024, 2, "error", 1006, False],
        ]


def test_websocket_and_close_event():
    from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

    class _Server(ThreadingHTTPServer):
        request_queue_size = 128

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            if self.path == "/page":
                body = b"<!doctype html><html><body>ws</body></html>"
                ctype = "text/html; charset=utf-8"
            elif self.path == "/ws_worker.js":
                body = (
                    b"self.onmessage = e => {\n"
                    b"  const ws = new WebSocket(e.data);\n"
                    b"  ws.binaryType = 'arraybuffer';\n"
                    b"  const out = [];\n"
                    b"  ws.onopen = () => { ws.send('w-text'); ws.send(new Uint8Array([9,8,7])); };\n"
                    b"  ws.onmessage = m => {\n"
                    b"    if (typeof m.data === 'string') out.push(['t', m.data, m.origin]);\n"
                    b"    else { out.push(['b', Array.from(new Uint8Array(m.data))]); ws.close(1000, 'w-done'); }\n"
                    b"  };\n"
                    b"  ws.onclose = c => postMessage({ out, close: [c.wasClean, c.code, c.reason], state: ws.readyState });\n"
                    b"};\n"
                )
                ctype = "text/javascript"
            else:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Type", ctype)
            if self.path == "/page":
                self.send_header("Set-Cookie", "wsc=ok123; Path=/")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    with (
        LoopbackWsServer() as ws_srv,
        _Server(("127.0.0.1", 0), Handler) as http_srv,
        Browser() as browser,
    ):
        thread = threading.Thread(target=http_srv.serve_forever, daemon=True)
        thread.start()
        try:
            http_port = http_srv.server_address[1]
            base = f"http://127.0.0.1:{http_port}"
            ws_base = f"ws://127.0.0.1:{ws_srv.port}"
            with browser.new_profile() as profile:
                page = profile.new_page()
                page.goto(base + "/page")
                page.evaluate(f"""
                window.__wsResult = null;
                (async () => {{
                  const out = {{}};
                  const c0 = new CloseEvent("close");
                  const c1 = new CloseEvent("close", {{ wasClean: true, code: 70000, reason: "r", bubbles: true }});
                  out.closeEvent = [c0.wasClean, c0.code, c0.reason, c0.isTrusted, c1.wasClean, c1.code, c1.reason, c1.bubbles];
                  const err = fn => {{ try {{ fn(); return "ok"; }} catch (e) {{ return e.name; }} }};
                  out.ctor = [
                    err(() => new WebSocket()),
                    err(() => new WebSocket("ftp://example.com/")),
                    err(() => new WebSocket("ws://example.com/a#")),
                    err(() => new WebSocket("ws://example.com/", ["a", "a"])),
                    err(() => new WebSocket("ws://example.com/", [""])),
                    err(() => new WebSocket("ws://example.com/", ["a b"])),
                  ];

                  // Subprotocol negotiation + relative/http scheme resolution + echo (text, ArrayBuffer, subarray, Blob)
                  out.echo = await new Promise(resolve => {{
                    const ws = new WebSocket("http://127.0.0.1:{ws_srv.port}/proto", ["nope", "chat"]);
                    const init = [ws.url, ws.readyState, ws.binaryType, WebSocket.CONNECTING, WebSocket.OPEN, WebSocket.CLOSING, WebSocket.CLOSED];
                    ws.binaryType = "invalid";
                    const ignored = ws.binaryType;
                    const sendEarly = err(() => ws.send("x"));
                    const closeErr = [err(() => ws.close(-1)), err(() => ws.close(1001, "x".repeat(130))), err(() => ws.close(1000, "a".repeat(124)))];
                    const msgs = [];
                    ws.onopen = () => {{
                      const proto = ws.protocol;
                      const ext = ws.extensions;
                      const before = ws.bufferedAmount;
                      ws.send("hello \\u{{1F680}}");
                      const after = ws.bufferedAmount;
                      ws.send(new Uint8Array([1, 2, 3, 4]).subarray(1, 3));
                      ws.send(new Uint8Array([10, 20]).buffer);
                      ws.send(new Blob([new Uint8Array([30, 40])]));
                      ws._meta = {{ init, ignored, sendEarly, closeErr, proto, ext, before, after }};
                    }};
                    ws.onmessage = async e => {{
                      if (typeof e.data === "string") {{
                        msgs.push(["text", e.data, e.origin, e.lastEventId, e.source === null, Object.isFrozen(e.ports), e.ports.length, e.isTrusted]);
                        ws.binaryType = "arraybuffer";
                      }} else if (e.data instanceof ArrayBuffer) {{
                        const arr = Array.from(new Uint8Array(e.data));
                        msgs.push(["ab", arr]);
                        if (arr[0] === 10) ws.binaryType = "blob";
                      }} else if (e.data instanceof Blob) {{
                        const bytes = Array.from(new Uint8Array(await e.data.arrayBuffer()));
                        msgs.push(["blob", e.data.type, bytes]);
                        ws.close(1000, "done");
                        msgs.push(["sendAfterClose", err(() => ws.send("noop")), ws.readyState]);
                      }}
                    }};
                    ws.onclose = e => resolve({{ meta: ws._meta, msgs, close: [e.wasClean, e.code, e.reason, ws.readyState] }});
                  }});

                  // Origin + Cookie + Set-Cookie
                  out.cookie = await new Promise(resolve => {{
                    const ws = new WebSocket("{ws_base}/cookie");
                    let msg = null;
                    ws.onmessage = e => {{ msg = JSON.parse(e.data); ws.close(1000, "ok"); }};
                    ws.onclose = () => resolve({{ msg, docCookie: document.cookie }});
                  }});

                  // Fragmented text + interleaved Ping (verified server saw Pong)
                  out.frag = await new Promise(resolve => {{
                    const ws = new WebSocket("{ws_base}/frag-ping");
                    const got = [];
                    ws.onopen = () => ws.send("go");
                    ws.onmessage = e => {{
                      got.push(e.data);
                      if (got.length === 2) ws.close(1000, "ok");
                    }};
                    ws.onclose = e => resolve({{ got, close: [e.wasClean, e.code] }});
                  }});

                  // Subprotocol mismatch -> error then close 1006
                  out.mismatch = await new Promise(resolve => {{
                    const ws = new WebSocket("{ws_base}/mismatch", ["chat"]);
                    const ev = [];
                    ws.onerror = () => ev.push(["error", ws.readyState]);
                    ws.onclose = e => {{ ev.push(["close", e.wasClean, e.code, e.reason, ws.readyState]); resolve(ev); }};
                  }});

                  // Abrupt drop -> close 1006 without error
                  out.drop = await new Promise(resolve => {{
                    const ws = new WebSocket("{ws_base}/drop");
                    const ev = [];
                    ws.onopen = () => ws.send("bye");
                    ws.onerror = () => ev.push("error");
                    ws.onclose = e => {{ ev.push(["close", e.wasClean, e.code, e.reason]); resolve(ev); }};
                  }});

                  // Abort while CONNECTING
                  out.abort = await new Promise(resolve => {{
                    const ws = new WebSocket("{ws_base}/hang");
                    const ev = [];
                    ws.onopen = () => ev.push("open");
                    ws.onerror = () => ev.push(["error", ws.readyState]);
                    ws.onclose = e => {{ ev.push(["close", e.wasClean, e.code, e.reason, ws.readyState]); resolve(ev); }};
                    ws.close(3005, "cancel-early");
                    ev.push(["sync", ws.readyState]);
                  }});

                  // Worker WebSocket
                  out.worker = await new Promise(resolve => {{
                    const w = new Worker("/ws_worker.js");
                    w.onmessage = e => {{ w.terminate(); resolve(e.data); }};
                    w.postMessage("{ws_base}/echo");
                  }});

                  window.__wsResult = out;
                }})();
                """)
                page.wait_for("window.__wsResult !== null", timeout=15)
                res = page.evaluate_json("window.__wsResult")
                assert res["closeEvent"] == [False, 0, "", False, True, 4464, "r", True]
                assert res["ctor"] == [
                    "TypeError",
                    "SyntaxError",
                    "SyntaxError",
                    "SyntaxError",
                    "SyntaxError",
                    "SyntaxError",
                ]
                assert res["echo"]["meta"]["init"] == [
                    f"{ws_base}/proto",
                    0,
                    "blob",
                    0,
                    1,
                    2,
                    3,
                ]
                assert res["echo"]["meta"]["ignored"] == "blob"
                assert res["echo"]["meta"]["sendEarly"] == "InvalidStateError"
                assert res["echo"]["meta"]["closeErr"] == [
                    "InvalidAccessError",
                    "InvalidAccessError",
                    "SyntaxError",
                ]
                assert res["echo"]["meta"]["proto"] == "chat"
                assert res["echo"]["meta"]["ext"] == ""
                assert res["echo"]["meta"]["before"] == 0
                assert res["echo"]["meta"]["after"] == len("hello \U0001f680".encode())
                assert res["echo"]["msgs"][0] == [
                    "text",
                    "hello \U0001f680",
                    ws_base,
                    "",
                    True,
                    True,
                    0,
                    True,
                ]
                assert res["echo"]["msgs"][1] == ["ab", [2, 3]]
                assert res["echo"]["msgs"][2] == ["ab", [10, 20]]
                assert res["echo"]["msgs"][3] == ["blob", "", [30, 40]]
                assert res["echo"]["msgs"][4] == ["sendAfterClose", "ok", 2]
                assert res["echo"]["close"] == [True, 1000, "done", 3]
                assert res["cookie"]["msg"] == {"origin": base, "cookie": "wsc=ok123"}
                assert "wsc=ok123" in res["cookie"]["docCookie"]
                assert "ws_resp=from_ws" in res["cookie"]["docCookie"]
                assert res["frag"] == {"got": ["Hello", "pong:pg"], "close": [True, 1000]}
                assert res["mismatch"] == [["error", 3], ["close", False, 1006, "", 3]]
                assert res["drop"] == [["close", False, 1006, ""]]
                assert res["abort"] == [["sync", 2], ["error", 3], ["close", False, 1006, "", 3]]
                assert res["worker"] == {
                    "out": [["t", "w-text", ws_base], ["b", [9, 8, 7]]],
                    "close": [True, 1000, "w-done"],
                    "state": 3,
                }
                # Ensure open socket is torn down cleanly on navigation and close
                page.evaluate(f'window.__dangling = new WebSocket("{ws_base}/hang");')
                page.set_content("<!doctype html><html><body>done</body></html>", url=base + "/end")
                assert page.evaluate_json("document.body.textContent") == "done"
        finally:
            http_srv.shutdown()
            thread.join(timeout=2)
