"""Module Worker behavioral parity against Chrome."""

from __future__ import annotations

import json
import socket
import threading
import time

from .page import PageHandler, run_probe


def _unused_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


SCRIPT = """(async () => {
  const cfg = await (await fetch("/config.json")).json();
  const base = location.origin;
  const port = location.port;
  const norm = s => String(s).split(port).join("<PORT>");
  const errName = fn => { try { fn(); return "ok"; } catch (e) { return e.name; } };
  const out = {};

  out.crossOrigin = [
    errName(() => new Worker("http://127.0.0.1:" + cfg.other_port + "/c.js")),
    errName(() => new Worker("http://127.0.0.1:" + cfg.other_port + "/m.js", { type: "module" })),
  ];

  out.main = await new Promise((resolve, reject) => {
    const w = new Worker("/mw_main.js", { type: "module", name: "m1" });
    w.onmessage = e => { w.terminate(); resolve(e.data); };
    w.onerror = e => { w.terminate(); reject(new Error(e.message || e.type)); };
  });
  out.main.meta = norm(out.main.meta);
  out.main.resolved = norm(out.main.resolved);
  out.main.origin = norm(out.main.origin);

  out.credOmit = await new Promise(resolve => {
    const w = new Worker("/mw_cred_omit.js", { type: "module", credentials: "omit" });
    w.onmessage = e => { w.terminate(); resolve(e.data); };
  });
  out.credSame = await new Promise(resolve => {
    const w = new Worker("/mw_cred_same.js", { type: "module", credentials: "same-origin" });
    w.onmessage = e => { w.terminate(); resolve(e.data); };
  });

  const waitErr = url => new Promise(resolve => {
    const w = new Worker(url, { type: "module" });
    w.onerror = e => {
      w.terminate();
      resolve([e.type, e instanceof ErrorEvent, e.isTrusted, e.message || ""]);
    };
  });
  out.err404 = await waitErr("/missing.js");
  out.errBadDep = await waitErr("/mw_baddep.js");
  out.errSyntax = await waitErr("/mw_syntax.js");
  out.errThrow = await waitErr("/mw_throw.js");
  out.errTla = await waitErr("/mw_tla_reject.js");

  out.earlySync = await new Promise(resolve => {
    const w = new Worker("/mw_early.js", { type: "module" });
    w.onmessage = e => { w.terminate(); resolve(e.data); };
    w.postMessage("early-sync");
  });

  out.tlaEarly = await new Promise(resolve => {
    const w = new Worker("/mw_tla_early.js", { type: "module" });
    w.onmessage = e => { w.terminate(); resolve(e.data); };
    w.postMessage("too-early");
  });

  const blobOk = URL.createObjectURL(new Blob(
    ['import { v } from "' + base + '/dep.js"; postMessage([self.origin === "' + base + '", v]);'],
    { type: "text/javascript" }
  ));
  out.blobOk = await new Promise(resolve => {
    const w = new Worker(blobOk, { type: "module" });
    w.onmessage = e => { w.terminate(); resolve(e.data); };
  });

  const blobEmpty = URL.createObjectURL(new Blob(["postMessage(1);"]));
  out.blobEmpty = await waitErr(blobEmpty);

  out.dataMod = await new Promise(resolve => {
    const w = new Worker("data:text/javascript,postMessage([self.origin,1])", { type: "module" });
    w.onmessage = e => { w.terminate(); resolve(e.data); };
  });

  out.redir = await new Promise(resolve => {
    const w = new Worker("/mw_redir.js", { type: "module" });
    w.onmessage = e => { w.terminate(); resolve(e.data); };
  });
  out.redir.loc = norm(out.redir.loc);
  out.redir.meta = norm(out.redir.meta);

  out.creds = await (await fetch("/creds.json")).json();
  return out;
})()"""


def run(trial):
    cred_log: dict[str, dict[str, str]] = {}
    lock = threading.Lock()
    other_port = _unused_port()

    class Handler(PageHandler):
        def do_GET(self):
            path = self.path.split("?", 1)[0]
            if path == "/config.json":
                self.respond(json.dumps({"other_port": other_port}).encode(), "application/json")
            elif path == "/creds.json":
                with lock:
                    data = json.dumps(cred_log).encode()
                self.respond(data, "application/json")
            elif path == "/dep.js":
                self.respond(b"export const v = 99;\n", "text/javascript")
            elif path == "/data.json":
                self.respond(b'{"k":"json-ok"}', "application/json")
            elif path == "/dyn.js":
                self.respond(b"export const d = 'dyn-ok';\n", "text/javascript")
            elif path == "/mw_main.js":
                body = (
                    b'import { v } from "./dep.js";\n'
                    b'import j from "./data.json" with { type: "json" };\n'
                    b"const dyn = await import('./dyn.js');\n"
                    b"const resolved = import.meta.resolve('./dep.js');\n"
                    b"let impErr = 'ok';\n"
                    b"try { importScripts(); } catch (e) { impErr = e.name; }\n"
                    b"let impErrArg = 'ok';\n"
                    b"try { importScripts('/dep.js'); } catch (e) { impErrArg = e.name; }\n"
                    b"postMessage({ v, j: j.k, d: dyn.d, name: self.name, origin: self.origin, "
                    b"meta: import.meta.url, resolved, impErr, impErrArg });\n"
                )
                self.respond(body, "text/javascript")
            elif path in ("/mw_cred_omit.js", "/mw_cred_same.js"):
                tag = "omit" if "omit" in path else "same"
                with lock:
                    cred_log.setdefault(tag, {})["top"] = self.headers.get("Cookie", "")
                body = (
                    f'import {{ depCookie }} from "./dep_cred.js?t={tag}";\n'
                    f"const dyn = await import('./dyn_cred.js?t={tag}');\n"
                    f"postMessage({{ tag: '{tag}', depCookie, dynCookie: dyn.c }});\n"
                ).encode()
                self.respond(body, "text/javascript")
            elif path == "/dep_cred.js":
                tag = "omit" if "omit" in self.path else "same"
                with lock:
                    cred_log.setdefault(tag, {})["dep"] = self.headers.get("Cookie", "")
                cookie = json.dumps(self.headers.get("Cookie", ""))
                self.respond(f"export const depCookie = {cookie};\n".encode(), "text/javascript")
            elif path == "/dyn_cred.js":
                tag = "omit" if "omit" in self.path else "same"
                with lock:
                    cred_log.setdefault(tag, {})["dyn"] = self.headers.get("Cookie", "")
                cookie = json.dumps(self.headers.get("Cookie", ""))
                self.respond(f"export const c = {cookie};\n".encode(), "text/javascript")
            elif path == "/mw_baddep.js":
                self.respond(b"import './does_not_exist.js';\n", "text/javascript")
            elif path == "/mw_syntax.js":
                self.respond(b"export const = ;\n", "text/javascript")
            elif path == "/mw_throw.js":
                self.respond(b"throw new RangeError('mod-boom');\n", "text/javascript")
            elif path == "/mw_tla_reject.js":
                self.respond(
                    b"await Promise.reject(new TypeError('tla-boom'));\n",
                    "text/javascript",
                )
            elif path == "/mw_early.js":
                body = (
                    b"import { v } from './mw_early_dep.js';\n"
                    b"self.onmessage = e => postMessage('sync:' + e.data + ':' + v);\n"
                )
                self.respond(body, "text/javascript")
            elif path == "/mw_early_dep.js":
                time.sleep(0.08)
                self.respond(b"export const v = 99;\n", "text/javascript")
            elif path == "/mw_tla_early.js":
                body = (
                    b"await new Promise(r => setTimeout(r, 80));\n"
                    b"let got = false;\n"
                    b"self.onmessage = () => { got = true; };\n"
                    b"setTimeout(() => postMessage(got), 120);\n"
                )
                self.respond(body, "text/javascript")
            elif path == "/mw_redir.js":
                self.send_response(302)
                self.send_header("Location", "/mw_final.js")
                self.send_header("Content-Length", "0")
                self.end_headers()
            elif path == "/mw_final.js":
                self.respond(
                    b"postMessage({ loc: self.location.href, meta: import.meta.url });\n",
                    "text/javascript",
                )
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
