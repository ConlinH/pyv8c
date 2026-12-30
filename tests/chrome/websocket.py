"""WebSocket & CloseEvent behavioral parity against Chrome."""

from __future__ import annotations

import json

from tests.support.websocket import INVALID_FRAMES, LoopbackWsServer

from .page import PageHandler, run_probe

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
    const ctx = document.createElement("canvas").getContext("2d");
    const xhr = new XMLHttpRequest();
    const setter = (obj, key, value) => {
      obj[key] = value;
      let reads = 0;
      const invalid = errName(() => obj[key] = {toString() { ++reads; return "invalid"; }});
      const thrown = errName(() => obj[key] = {toString() { throw new RangeError(); }});
      return [invalid, reads, thrown, errName(() => obj[key] = Symbol()), obj[key]];
    };
    out.setters = [
      setter(ws, "binaryType", "arraybuffer"),
      setter(ctx, "imageSmoothingQuality", "high"),
      setter(xhr, "responseType", "json"),
      errName(() => document.createElement("div").attachShadow({mode: "invalid"})),
    ];
    ws.binaryType = "blob";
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

  out.invalid = {};
  for (const name of cfg.invalid) {
    out.invalid[name] = await new Promise(resolve => {
      const ws = new WebSocket(wsBase + "/invalid/" + name);
      const ev = [];
      ws.onopen = () => ws.send("go");
      ws.onerror = () => ev.push(["error", ws.readyState]);
      ws.onclose = e => {
        ev.push([e.type, e.wasClean, e.code, e.reason, ws.readyState, e.isTrusted]);
        resolve(ev);
      };
    });
  }

  out.drop = await new Promise(resolve => {
    const ws = new WebSocket(wsBase + "/drop");
    const ev = [];
    ws.onopen = () => ws.send("bye");
    ws.onerror = () => ev.push("error");
    ws.onclose = e => { ev.push(["close", e.wasClean, e.code, e.reason]); resolve(ev); };
  });

  out.bufferedAfterClose = await new Promise(resolve => {
    const ws = new WebSocket(wsBase + "/echo");
    const counts = [];
    const measure = () => {
      const before = ws.bufferedAmount;
      ws.send("abc");
      ws.send(new Uint8Array([0, 1, 2]).subarray(1));
      ws.send(new Blob(["x"]));
      counts.push([ws.readyState, before, ws.bufferedAmount]);
    };
    ws.onopen = () => { ws.close(1000); measure(); };
    ws.onclose = () => { measure(); resolve(counts); };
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
    class Handler(PageHandler):
        def do_GET(self):
            path = self.path.split("?", 1)[0]
            if path == "/config.json":
                self.respond(
                    json.dumps(
                        {"ws_port": ws_server.port, "invalid": list(INVALID_FRAMES)}
                    ).encode(),
                    "application/json",
                )
            elif path == "/ws_worker.js":
                self.respond(WORKER_JS.encode("utf-8"), "text/javascript")
            else:
                super().do_GET()

    with LoopbackWsServer() as ws_server:
        return run_probe(
            trial,
            SCRIPT,
            Handler,
            page_headers=[("Set-Cookie", "wsc=ok123; Path=/")],
            timeout=20,
            attempts=160,
        )
