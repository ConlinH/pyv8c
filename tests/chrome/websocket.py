"""WebSocket & CloseEvent behavioral parity against Chrome."""

from __future__ import annotations

import base64
import hashlib
import json
import socket
import struct
import threading

from .page import PageHandler, run_probe

WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"


def _recv_exact(conn, n):
    buf = bytearray()
    while len(buf) < n:
        chunk = conn.recv(n - len(buf))
        if not chunk:
            return None
        buf.extend(chunk)
    return bytes(buf)


def _send_frame(conn, fin, opcode, payload):
    b0 = (0x80 if fin else 0) | opcode
    length = len(payload)
    if length < 126:
        header = bytes([b0, length])
    elif length <= 0xFFFF:
        header = bytes([b0, 126]) + struct.pack("!H", length)
    else:
        header = bytes([b0, 127]) + struct.pack("!Q", length)
    conn.sendall(header + payload)


def _recv_frame(conn):
    head = _recv_exact(conn, 2)
    if not head:
        return None
    opcode = head[0] & 0x0F
    masked = (head[1] & 0x80) != 0
    length = head[1] & 0x7F
    if length == 126:
        ext = _recv_exact(conn, 2)
        if not ext:
            return None
        length = struct.unpack("!H", ext)[0]
    elif length == 127:
        ext = _recv_exact(conn, 8)
        if not ext:
            return None
        length = struct.unpack("!Q", ext)[0]
    mask = _recv_exact(conn, 4) if masked else b""
    if masked and mask is None:
        return None
    data = _recv_exact(conn, length)
    if data is None:
        return None
    if masked:
        data = bytes(b ^ mask[i & 3] for i, b in enumerate(data))
    return opcode, data


class LoopbackWsServer:
    def __init__(self):
        self._sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        self._sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self._sock.bind(("127.0.0.1", 0))
        self._sock.listen(128)
        self._sock.settimeout(0.2)
        self.port = self._sock.getsockname()[1]
        self._stop = threading.Event()
        self._lock = threading.Lock()
        self._threads = []
        self._thread = threading.Thread(target=self._serve, daemon=True)

    def start(self):
        self._thread.start()

    def close(self):
        self._stop.set()
        self._thread.join(timeout=2)
        self._sock.close()
        with self._lock:
            threads = list(self._threads)
        for t in threads:
            t.join(timeout=2)

    def _serve(self):
        while not self._stop.is_set():
            try:
                conn, _ = self._sock.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            t = threading.Thread(target=self._handle, args=(conn,), daemon=True)
            with self._lock:
                self._threads.append(t)
            t.start()

    def _handle(self, conn):
        conn.settimeout(5.0)
        try:
            raw = bytearray()
            while b"\r\n\r\n" not in raw:
                chunk = conn.recv(4096)
                if not chunk:
                    return
                raw.extend(chunk)
                if len(raw) > 65536:
                    return
            header_text = raw.split(b"\r\n\r\n", 1)[0].decode("latin-1")
            lines = header_text.split("\r\n")
            path = lines[0].split(" ", 2)[1]
            headers = {}
            for line in lines[1:]:
                if ":" in line:
                    k, v = line.split(":", 1)
                    headers[k.strip().lower()] = v.strip()
            key = headers.get("sec-websocket-key", "")
            accept = base64.b64encode(hashlib.sha1((key + WS_GUID).encode()).digest()).decode()
            if path == "/hang":
                self._stop.wait(2.0)
                return
            extra = []
            if path == "/proto":
                req = [p.strip() for p in headers.get("sec-websocket-protocol", "").split(",")]
                if "chat" in req:
                    extra.append("Sec-WebSocket-Protocol: chat")
            elif path == "/mismatch":
                extra.append("Sec-WebSocket-Protocol: wrong-proto")
            elif path == "/cookie":
                extra.append("Set-Cookie: ws_resp=from_ws; Path=/")
            resp = "\r\n".join(
                [
                    "HTTP/1.1 101 Switching Protocols",
                    "Upgrade: websocket",
                    "Connection: Upgrade",
                    f"Sec-WebSocket-Accept: {accept}",
                    *extra,
                    "",
                    "",
                ]
            )
            conn.sendall(resp.encode("latin-1"))
            if path == "/drop":
                _recv_frame(conn)
                return
            if path == "/cookie":
                payload = json.dumps(
                    {"origin": headers.get("origin", ""), "cookie": headers.get("cookie", "")}
                ).encode("utf-8")
                _send_frame(conn, True, 1, payload)
            if path == "/frag-ping":
                if _recv_frame(conn) is None:
                    return
                _send_frame(conn, False, 1, b"Hel")
                _send_frame(conn, True, 9, b"pg")
                _send_frame(conn, True, 0, b"lo")
                pong = _recv_frame(conn)
                if pong and pong[0] == 10:
                    _send_frame(conn, True, 1, b"pong:" + pong[1])
                close_f = _recv_frame(conn)
                if close_f and close_f[0] == 8:
                    _send_frame(conn, True, 8, close_f[1])
                return
            while not self._stop.is_set():
                frame = _recv_frame(conn)
                if frame is None:
                    break
                op, data = frame
                if op == 8:
                    if len(data) >= 2:
                        code = struct.unpack("!H", data[:2])[0]
                        _send_frame(conn, True, 8, struct.pack("!H", code) + data[2:])
                    else:
                        _send_frame(conn, True, 8, b"")
                    break
                if op in (1, 2):
                    _send_frame(conn, True, op, data)
                elif op == 9:
                    _send_frame(conn, True, 10, data)
        except OSError:
            pass
        finally:
            conn.close()


WORKER_JS = """
self.onmessage = e => {
  const ws = new WebSocket(e.data.url);
  const wsPort = e.data.wsPort;
  ws.binaryType = "arraybuffer";
  const out = [];
  ws.onopen = () => {
    ws.send("w-text");
    ws.send(new Uint8Array([9, 8, 7]));
  };
  ws.onmessage = m => {
    if (typeof m.data === "string") {
      out.push(["t", m.data, m.origin.replace(String(wsPort), "<WS_PORT>")]);
    } else {
      out.push(["b", Array.from(new Uint8Array(m.data))]);
      ws.close(1000, "w-done");
    }
  };
  ws.onclose = c => postMessage({ out, close: [c.wasClean, c.code, c.reason], state: ws.readyState });
};
"""

SCRIPT = """(async () => {
  const cfg = await (await fetch("/config.json")).json();
  const wsBase = "ws://127.0.0.1:" + cfg.ws_port;
  const httpPort = location.port;
  const norm = s => String(s).split(String(cfg.ws_port)).join("<WS_PORT>").split(httpPort).join("<HTTP_PORT>");
  const errName = fn => { try { fn(); return "ok"; } catch (e) { return e.name; } };
  const out = {};

  const c0 = new CloseEvent("close");
  const c1 = new CloseEvent("close", { wasClean: true, code: 70000, reason: "r", bubbles: true });
  out.closeEvent = [c0.wasClean, c0.code, c0.reason, c0.bubbles, c0.cancelable, c0.composed, c0.isTrusted, c1.wasClean, c1.code, c1.reason, c1.bubbles];

  out.ctorErrors = [
    errName(() => new WebSocket()),
    errName(() => new WebSocket("http://[bad")),
    errName(() => new WebSocket("ftp://example.com/")),
    errName(() => new WebSocket("ws://example.com/a#")),
    errName(() => new WebSocket("ws://example.com/", ["dup", "dup"])),
    errName(() => new WebSocket("ws://example.com/", [""])),
    errName(() => new WebSocket("ws://example.com/", ["a b"])),
  ];

  out.echo = await new Promise(resolve => {
    const ws = new WebSocket("http://127.0.0.1:" + cfg.ws_port + "/proto", ["nope", "chat"]);
    const init = [norm(ws.url), ws.readyState, ws.protocol, ws.extensions, ws.bufferedAmount, ws.binaryType, WebSocket.CONNECTING, WebSocket.OPEN, WebSocket.CLOSING, WebSocket.CLOSED];
    ws.binaryType = "invalid";
    const ignored = ws.binaryType;
    const sendEarly = errName(() => ws.send("x"));
    const closeErr = [
      errName(() => ws.close(-1)),
      errName(() => ws.close(1001, "x".repeat(130))),
      errName(() => ws.close(1000, "a".repeat(124))),
    ];
    const msgs = [];
    let meta = null;
    ws.onopen = () => {
      const before = ws.bufferedAmount;
      ws.send("hello \\u{1F680}");
      const after = ws.bufferedAmount;
      ws.send(new Uint8Array([1, 2, 3, 4]).subarray(1, 3));
      ws.send(new Uint8Array([10, 20]).buffer);
      ws.send(new Blob([new Uint8Array([30, 40])]));
      meta = { init, ignored, sendEarly, closeErr, proto: ws.protocol, ext: ws.extensions, before, after };
    };
    ws.onmessage = async e => {
      if (typeof e.data === "string") {
        msgs.push(["text", e.data, norm(e.origin), e.lastEventId, e.source === null, Object.isFrozen(e.ports), e.ports.length, e.isTrusted]);
        ws.binaryType = "arraybuffer";
      } else if (e.data instanceof ArrayBuffer) {
        const arr = Array.from(new Uint8Array(e.data));
        msgs.push(["ab", arr]);
        if (arr[0] === 10) ws.binaryType = "blob";
      } else if (e.data instanceof Blob) {
        const bytes = Array.from(new Uint8Array(await e.data.arrayBuffer()));
        msgs.push(["blob", e.data.type, bytes]);
        ws.close(1000, "a".repeat(123));
        msgs.push(["sendAfterClose", errName(() => ws.send("noop")), ws.readyState]);
      }
    };
    ws.onclose = e => resolve({ meta, msgs, close: [e.wasClean, e.code, e.reason.length, ws.readyState] });
  });

  out.cookie = await new Promise(resolve => {
    const ws = new WebSocket(wsBase + "/cookie");
    let msg = null;
    ws.onmessage = e => {
      const parsed = JSON.parse(e.data);
      msg = { origin: norm(parsed.origin), cookie: parsed.cookie };
      ws.close(1000, "ok");
    };
    ws.onclose = () => resolve({ msg, docCookie: document.cookie });
  });

  out.frag = await new Promise(resolve => {
    const ws = new WebSocket(wsBase + "/frag-ping");
    const got = [];
    ws.onopen = () => ws.send("go");
    ws.onmessage = e => {
      got.push(e.data);
      if (got.length === 2) ws.close(1000, "ok");
    };
    ws.onclose = e => resolve({ got, close: [e.wasClean, e.code] });
  });

  out.mismatch = await new Promise(resolve => {
    const ws = new WebSocket(wsBase + "/mismatch", ["chat"]);
    const ev = [];
    ws.onerror = () => ev.push(["error", ws.readyState]);
    ws.onclose = e => { ev.push(["close", e.wasClean, e.code, e.reason, ws.readyState]); resolve(ev); };
  });

  out.drop = await new Promise(resolve => {
    const ws = new WebSocket(wsBase + "/drop");
    const ev = [];
    ws.onopen = () => ws.send("bye");
    ws.onerror = () => ev.push("error");
    ws.onclose = e => { ev.push(["close", e.wasClean, e.code, e.reason]); resolve(ev); };
  });

  out.abort = await new Promise(resolve => {
    const ws = new WebSocket(wsBase + "/hang");
    const ev = [];
    ws.onopen = () => ev.push("open");
    ws.onerror = () => ev.push(["error", ws.readyState]);
    ws.onclose = e => { ev.push(["close", e.wasClean, e.code, e.reason, ws.readyState]); resolve(ev); };
    ws.close(3005, "cancel-early");
    ev.push(["sync", ws.readyState]);
  });

  out.worker = await new Promise(resolve => {
    const w = new Worker("/ws_worker.js");
    w.onmessage = e => { w.terminate(); resolve(e.data); };
    w.postMessage({ url: wsBase + "/echo", wsPort: cfg.ws_port });
  });

  return out;
})()"""


def run(trial):
    ws_server = LoopbackWsServer()
    ws_server.start()

    class Handler(PageHandler):
        def do_GET(self):
            path = self.path.split("?", 1)[0]
            if path == "/config.json":
                self.respond(json.dumps({"ws_port": ws_server.port}).encode(), "application/json")
            elif path == "/ws_worker.js":
                self.respond(WORKER_JS.encode("utf-8"), "text/javascript")
            else:
                super().do_GET()

    try:
        return run_probe(
            trial,
            SCRIPT,
            Handler,
            page_headers=[("Set-Cookie", "wsc=ok123; Path=/")],
            timeout=20,
            attempts=160,
        )
    finally:
        ws_server.close()
