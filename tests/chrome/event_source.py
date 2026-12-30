"""EventSource (Server-Sent Events) behavioral parity against Chrome."""

from __future__ import annotations

import json
import socket
import threading
import time
from http.server import BaseHTTPRequestHandler

from .page import PageHandler, run_probe


def _unused_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


SCRIPT = """(async () => {
  const cfg = await (await fetch("/config.json")).json();
  const corsBase = "http://127.0.0.1:" + cfg.cors_port;
  const httpPort = location.port;
  const norm = s => String(s).split(String(cfg.cors_port)).join("<CORS_PORT>").split(httpPort).join("<PORT>");
  const errName = fn => { try { fn(); return "ok"; } catch (e) { return e.name; } };
  const out = {};

  out.consts = [
    EventSource.CONNECTING, EventSource.OPEN, EventSource.CLOSED,
    EventSource.prototype.CONNECTING, EventSource.prototype.OPEN, EventSource.prototype.CLOSED,
  ];
  out.ctorErr = [
    errName(() => new EventSource()),
    errName(() => new EventSource("http://[bad")),
  ];

  out.stream = await new Promise(resolve => {
    const es = new EventSource("/sse#frag");
    const init = [norm(es.url), es.withCredentials, es.readyState];
    const events = [];
    es.onopen = e => events.push(["open", es.readyState, e.isTrusted]);
    es.addEventListener("custom", e => {
      events.push(["custom", e.data, norm(e.origin), e.lastEventId, e.isTrusted]);
    });
    es.onmessage = e => {
      events.push(["msg", e.data, norm(e.origin), e.lastEventId, e.source === null, e.isTrusted]);
      if (e.data.startsWith("reconn:")) {
        es.close();
        resolve({ init, events, finalState: es.readyState, cookie: document.cookie });
      }
    };
    es.onerror = e => events.push(["error", es.readyState, e.isTrusted]);
  });

  out.redir = await new Promise(resolve => {
    const es = new EventSource("/sse_redir");
    es.onmessage = e => {
      const url = norm(es.url);
      es.close();
      resolve([url, norm(e.origin), norm(e.data)]);
    };
  });

  const fatal = url => new Promise(resolve => {
    const es = new EventSource(url);
    const initState = es.readyState;
    es.onerror = () => resolve([initState, es.readyState]);
  });
  const fatalCreds = url => new Promise(resolve => {
    const es = new EventSource(url, { withCredentials: true });
    es.onerror = () => resolve(es.readyState);
  });
  out.fatal = {
    s204: await fatal("/sse_204"),
    s404: await fatal("/sse_404"),
    mime: await fatal("/sse_mime"),
    ftp: await fatal("ftp://example.com/sse"),
    corsDeny: await fatal(corsBase + "/cors-deny"),
    corsWildCred: await fatalCreds(corsBase + "/cors-wild-cred"),
  };

  out.corsOk = await new Promise(resolve => {
    const es = new EventSource(corsBase + "/cors-ok");
    es.onmessage = e => { es.close(); resolve([norm(e.origin), norm(e.data)]); };
  });
  out.corsCred = await new Promise(resolve => {
    const es = new EventSource(corsBase + "/cors-cred", { withCredentials: true });
    es.onmessage = e => { es.close(); resolve([norm(e.origin), norm(e.data)]); };
  });

  out.refused = await new Promise(resolve => {
    const es = new EventSource("http://127.0.0.1:" + cfg.refused_port + "/sse");
    es.onerror = () => {
      const state = es.readyState;
      es.close();
      resolve(state);
    };
  });

  out.worker = await new Promise(resolve => {
    const w = new Worker("/sse_worker.js", { name: "w1" });
    w.onmessage = e => { w.terminate(); resolve(e.data); };
  });

  out.serverChecks = await (await fetch("/checks.json")).json();
  return out;
})()"""


def run(trial):
    state = {"cors_options": 0, "sse_attempts": 0, "sse_reqs": []}
    lock = threading.Lock()
    refused_port = _unused_port()

    class CorsHandler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_OPTIONS(self):
            with lock:
                state["cors_options"] += 1
            self.send_response(405)
            self.end_headers()

        def do_GET(self):
            origin = self.headers.get("Origin", "")
            cookie = self.headers.get("Cookie", "")
            path = self.path.split("?", 1)[0]
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream; charset=utf-8")
            if path == "/cors-ok":
                self.send_header("Access-Control-Allow-Origin", "*")
            elif path == "/cors-cred":
                self.send_header("Access-Control-Allow-Origin", origin)
                self.send_header("Access-Control-Allow-Credentials", "true")
            elif path == "/cors-wild-cred":
                self.send_header("Access-Control-Allow-Origin", "*")
                self.send_header("Access-Control-Allow-Credentials", "true")
            body = f"data: {origin}|{cookie}\n\n".encode()
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    with trial.serve(CorsHandler) as cors_server:
        cors_port = cors_server.server_port
        cors_base = f"http://127.0.0.1:{cors_port}"

        class Handler(PageHandler):
            def do_GET(self):
                path = self.path.split("?", 1)[0]
                if path == "/page":
                    with lock:
                        state["cors_options"] = 0
                        state["sse_attempts"] = 0
                        state["sse_reqs"].clear()
                    super().do_GET()
                elif path == "/config.json":
                    self.respond(
                        json.dumps({"cors_port": cors_port, "refused_port": refused_port}).encode(),
                        "application/json",
                    )
                elif path == "/checks.json":
                    with lock:
                        payload = {
                            "corsOptions": state["cors_options"],
                            "sseReqs": list(state["sse_reqs"]),
                        }
                    self.respond(json.dumps(payload).encode(), "application/json")
                elif path == "/sse":
                    with lock:
                        state["sse_attempts"] += 1
                        attempt = state["sse_attempts"]
                        state["sse_reqs"].append(
                            {
                                "accept": self.headers.get("Accept", ""),
                                "cacheControl": self.headers.get("Cache-Control", ""),
                                "lastEventId": self.headers.get("Last-Event-ID", ""),
                                "cookie": self.headers.get("Cookie", ""),
                            }
                        )
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream; charset=utf-8")
                    self.send_header("Cache-Control", "no-store")
                    if attempt == 1:
                        self.send_header("Set-Cookie", "ssec=from_sse; Path=/")
                    self.send_header("Connection", "close")
                    self.end_headers()
                    if attempt == 1:
                        self.wfile.write(
                            b"\xef\xbb\xbfretry: 40\r\n"
                            b": comment\r"
                            b"data: hello\n"
                            b"data:  two spaces\r\n\r\n"
                            b"data\n\n"
                            b"event: custom\ndata: evdata\n\n"
                            b"id: 1\ndata: first\n\n"
                            b"id: bad\x00id\ndata: second\n\n"
                            b"id: 3\n\n"
                        )
                        self.wfile.flush()
                    else:
                        last_id = self.headers.get("Last-Event-ID", "")
                        self.wfile.write(f"data: reconn:{last_id}\n\n".encode())
                        self.wfile.flush()
                        time.sleep(0.1)
                elif path == "/sse_redir":
                    self.send_response(302)
                    self.send_header("Location", f"{cors_base}/cors-ok")
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                elif path == "/sse_204":
                    self.send_response(204)
                    self.end_headers()
                elif path == "/sse_404":
                    self.send_response(404)
                    self.send_header("Content-Type", "text/event-stream")
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                elif path == "/sse_mime":
                    body = b"data: nope\n\n"
                    self.send_response(200)
                    self.send_header("Content-Type", "text/plain")
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                elif path == "/sse_close_test":
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.send_header("Connection", "close")
                    self.end_headers()
                    self.wfile.write(b"data: one\n\ndata: two\n\n")
                    self.wfile.flush()
                elif path == "/sse_worker.js":
                    body = (
                        b"const es = new EventSource('/sse_close_test');\n"
                        b"es.onmessage = e => { es.close(); postMessage([e.data, self.name, es.readyState]); };\n"
                    )
                    self.respond(body, "text/javascript")
                else:
                    super().do_GET()

        return run_probe(
            trial,
            SCRIPT,
            Handler,
            page_headers=[("Set-Cookie", "mc=yes; Path=/")],
            timeout=20,
            attempts=160,
        )
