"""Module Worker and EventSource (Server-Sent Events) Python regressions."""

from __future__ import annotations

import json
import socket
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from pyv8c import Browser


class _Server(ThreadingHTTPServer):
    request_queue_size = 128
    daemon_threads = True


def _unused_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def test_module_worker_full_behavior():
    cred_log: dict[str, dict[str, str]] = {}
    lock = threading.Lock()

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def _send(self, code: int, body: bytes, ctype: str, headers=()):
            self.send_response(code)
            self.send_header("Content-Type", ctype)
            self.send_header("Cache-Control", "no-store")
            self.send_header("Content-Length", str(len(body)))
            for k, v in headers:
                self.send_header(k, v)
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):
            path = self.path.split("?", 1)[0]
            if path == "/page":
                self._send(
                    200,
                    b"<!doctype html><html><body>mw</body></html>",
                    "text/html; charset=utf-8",
                    [("Set-Cookie", "mc=yes; Path=/")],
                )
            elif path == "/dep.js":
                self._send(200, b"export const v = 99;\n", "text/javascript")
            elif path == "/data.json":
                self._send(200, b'{"k":"json-ok"}', "application/json")
            elif path == "/dyn.js":
                self._send(200, b"export const d = 'dyn-ok';\n", "text/javascript")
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
                self._send(200, body, "text/javascript")
            elif path in ("/mw_cred_omit.js", "/mw_cred_same.js"):
                tag = "omit" if "omit" in path else "same"
                with lock:
                    cred_log.setdefault(tag, {})["top"] = self.headers.get("Cookie", "")
                self._send(
                    200,
                    f'import {{ depCookie }} from "./dep_cred.js?t={tag}";\n'
                    f"const dyn = await import('./dyn_cred.js?t={tag}');\n"
                    f"postMessage({{ tag: '{tag}', depCookie, dynCookie: dyn.c }});\n".encode(),
                    "text/javascript",
                )
            elif path == "/dep_cred.js":
                tag = "omit" if "omit" in self.path else "same"
                with lock:
                    cred_log.setdefault(tag, {})["dep"] = self.headers.get("Cookie", "")
                self._send(
                    200,
                    f"export const depCookie = {json.dumps(self.headers.get('Cookie', ''))};\n".encode(),
                    "text/javascript",
                )
            elif path == "/dyn_cred.js":
                tag = "omit" if "omit" in self.path else "same"
                with lock:
                    cred_log.setdefault(tag, {})["dyn"] = self.headers.get("Cookie", "")
                self._send(
                    200,
                    f"export const c = {json.dumps(self.headers.get('Cookie', ''))};\n".encode(),
                    "text/javascript",
                )
            elif path == "/mw_baddep.js":
                self._send(200, b"import './does_not_exist.js';\n", "text/javascript")
            elif path == "/mw_syntax.js":
                self._send(200, b"export const = ;\n", "text/javascript")
            elif path == "/mw_throw.js":
                self._send(200, b"throw new RangeError('mod-boom');\n", "text/javascript")
            elif path == "/mw_tla_reject.js":
                self._send(
                    200,
                    b"await Promise.reject(new TypeError('tla-boom'));\n",
                    "text/javascript",
                )
            elif path == "/mw_early.js":
                body = (
                    b"import { v } from './mw_early_dep.js';\n"
                    b"self.onmessage = e => postMessage('sync:' + e.data + ':' + v);\n"
                )
                self._send(200, body, "text/javascript")
            elif path == "/mw_early_dep.js":
                time.sleep(0.08)
                self._send(200, b"export const v = 99;\n", "text/javascript")
            elif path == "/mw_tla_early.js":
                body = (
                    b"await new Promise(r => setTimeout(r, 80));\n"
                    b"let got = false;\n"
                    b"self.onmessage = () => { got = true; };\n"
                    b"setTimeout(() => postMessage(got), 120);\n"
                )
                self._send(200, body, "text/javascript")
            elif path == "/mw_redir.js":
                self.send_response(302)
                self.send_header("Location", "/mw_final.js")
                self.send_header("Content-Length", "0")
                self.end_headers()
            elif path == "/mw_final.js":
                self._send(
                    200,
                    b"postMessage({ loc: self.location.href, meta: import.meta.url });\n",
                    "text/javascript",
                )
            elif path == "/mw_slow.js":
                time.sleep(0.5)
                self._send(200, b"postMessage('late');\n", "text/javascript")
            else:
                self._send(404, b"missing", "text/plain")

    with _Server(("127.0.0.1", 0), Handler) as srv, Browser() as browser:
        t = threading.Thread(target=srv.serve_forever, daemon=True)
        t.start()
        try:
            port = srv.server_address[1]
            other_port = _unused_port()
            base = f"http://127.0.0.1:{port}"
            page = browser.new_page()
            page.goto(f"{base}/page")

            page.evaluate(f"""
                window.__done = null;
                (async () => {{
                    const errName = fn => {{ try {{ fn(); return 'ok'; }} catch (e) {{ return e.name; }} }};
                    const out = {{}};
                    out.crossOrigin = [
                        errName(() => new Worker('http://127.0.0.1:{other_port}/c.js')),
                        errName(() => new Worker('http://127.0.0.1:{other_port}/m.js', {{ type: 'module' }})),
                    ];
                    out.main = await new Promise((resolve, reject) => {{
                        const w = new Worker('/mw_main.js', {{ type: 'module', name: 'm1' }});
                        w.onmessage = e => {{ w.terminate(); resolve(e.data); }};
                        w.onerror = e => {{ w.terminate(); reject(new Error(e.message || e.type)); }};
                    }});
                    out.credOmit = await new Promise(resolve => {{
                        const w = new Worker('/mw_cred_omit.js', {{ type: 'module', credentials: 'omit' }});
                        w.onmessage = e => {{ w.terminate(); resolve(e.data); }};
                    }});
                    out.credSame = await new Promise(resolve => {{
                        const w = new Worker('/mw_cred_same.js', {{ type: 'module', credentials: 'same-origin' }});
                        w.onmessage = e => {{ w.terminate(); resolve(e.data); }};
                    }});
                    const waitErr = url => new Promise(resolve => {{
                        const w = new Worker(url, {{ type: 'module' }});
                        w.onerror = e => {{ w.terminate(); resolve([e.type, e instanceof ErrorEvent, e.isTrusted, e.message || '']); }};
                    }});
                    out.err404 = await waitErr('/missing.js');
                    out.errBadDep = await waitErr('/mw_baddep.js');
                    out.errSyntax = await waitErr('/mw_syntax.js');
                    out.errThrow = await waitErr('/mw_throw.js');
                    out.errTla = await waitErr('/mw_tla_reject.js');
                    out.earlySync = await new Promise(resolve => {{
                        const w = new Worker('/mw_early.js', {{ type: 'module' }});
                        w.onmessage = e => {{ w.terminate(); resolve(e.data); }};
                        w.postMessage('early-sync');
                    }});
                    out.tlaEarly = await new Promise(resolve => {{
                        const w = new Worker('/mw_tla_early.js', {{ type: 'module' }});
                        w.onmessage = e => {{ w.terminate(); resolve(e.data); }};
                        w.postMessage('too-early');
                    }});
                    const blobOk = URL.createObjectURL(new Blob(
                        ['import {{ v }} from "{base}/dep.js"; postMessage([self.origin === "{base}", v]);'],
                        {{ type: 'text/javascript' }}
                    ));
                    out.blobOk = await new Promise(resolve => {{
                        const w = new Worker(blobOk, {{ type: 'module' }});
                        w.onmessage = e => {{ w.terminate(); resolve(e.data); }};
                    }});
                    const blobEmpty = URL.createObjectURL(new Blob(['postMessage(1);']));
                    out.blobEmpty = await waitErr(blobEmpty);
                    out.dataMod = await new Promise(resolve => {{
                        const w = new Worker('data:text/javascript,postMessage([self.origin,1])', {{ type: 'module' }});
                        w.onmessage = e => {{ w.terminate(); resolve(e.data); }};
                    }});
                    out.redir = await new Promise(resolve => {{
                        const w = new Worker('/mw_redir.js', {{ type: 'module' }});
                        w.onmessage = e => {{ w.terminate(); resolve(e.data); }};
                    }});
                    const slow = new Worker('/mw_slow.js', {{ type: 'module' }});
                    slow.terminate();
                    window.__done = out;
                }})();
            """)
            page.wait_for("window.__done !== null", timeout=10)
            res = page.evaluate_json("window.__done")

            assert res["crossOrigin"] == ["SecurityError", "SecurityError"]
            assert res["main"] == {
                "v": 99,
                "j": "json-ok",
                "d": "dyn-ok",
                "name": "m1",
                "origin": base,
                "meta": f"{base}/mw_main.js",
                "resolved": f"{base}/dep.js",
                "impErr": "TypeError",
                "impErrArg": "TypeError",
            }
            assert res["credOmit"] == {"tag": "omit", "depCookie": "", "dynCookie": ""}
            assert res["credSame"] == {
                "tag": "same",
                "depCookie": "mc=yes",
                "dynCookie": "mc=yes",
            }
            assert cred_log["omit"] == {"top": "", "dep": "", "dyn": ""}
            assert cred_log["same"] == {"top": "mc=yes", "dep": "mc=yes", "dyn": "mc=yes"}
            assert res["err404"][:3] == ["error", False, True]
            assert res["errBadDep"][:3] == ["error", False, True]
            assert res["errSyntax"] == ["error", False, True, ""]
            assert res["errThrow"][:3] == ["error", True, True]
            assert "mod-boom" in res["errThrow"][3]
            assert res["errTla"][:3] == ["error", True, True]
            assert "tla-boom" in res["errTla"][3]
            assert res["earlySync"] == "sync:early-sync:99"
            assert res["tlaEarly"] is False
            assert res["blobOk"] == [True, 99]
            assert res["blobEmpty"][:3] == ["error", False, True]
            assert res["dataMod"] == ["null", 1]
            assert res["redir"] == {
                "loc": f"{base}/mw_final.js",
                "meta": f"{base}/mw_final.js",
            }
        finally:
            srv.shutdown()


def test_event_source_full_behavior():
    req_log: list[tuple[str, str, dict[str, str]]] = []
    cors_options = 0
    sse_attempts = 0
    lock = threading.Lock()

    class CorsHandler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_OPTIONS(self):
            nonlocal cors_options
            with lock:
                cors_options += 1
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

    with _Server(("127.0.0.1", 0), CorsHandler) as cors_srv:
        cors_port = cors_srv.server_address[1]
        cors_base = f"http://127.0.0.1:{cors_port}"

        class MainHandler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_GET(self):
                nonlocal sse_attempts
                path = self.path.split("?", 1)[0]
                with lock:
                    req_log.append(
                        (self.command, path, {k.lower(): v for k, v in self.headers.items()})
                    )
                if path == "/page":
                    body = b"<!doctype html><html><body>sse</body></html>"
                    self.send_response(200)
                    self.send_header("Content-Type", "text/html; charset=utf-8")
                    self.send_header("Set-Cookie", "mc=yes; Path=/")
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                elif path == "/sse":
                    with lock:
                        sse_attempts += 1
                        attempt = sse_attempts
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
                    self.send_response(200)
                    self.send_header("Content-Type", "text/javascript")
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                else:
                    self.send_error(404)

        with _Server(("127.0.0.1", 0), MainHandler) as srv, Browser() as browser:
            t1 = threading.Thread(target=cors_srv.serve_forever, daemon=True)
            t2 = threading.Thread(target=srv.serve_forever, daemon=True)
            t1.start()
            t2.start()
            try:
                port = srv.server_address[1]
                base = f"http://127.0.0.1:{port}"
                refused_port = _unused_port()
                page = browser.new_page()
                page.goto(f"{base}/page")

                page.evaluate(f"""
                    window.__sse = null;
                    (async () => {{
                        const errName = fn => {{ try {{ fn(); return 'ok'; }} catch (e) {{ return e.name; }} }};
                        const out = {{}};
                        out.consts = [
                            EventSource.CONNECTING, EventSource.OPEN, EventSource.CLOSED,
                            EventSource.prototype.CONNECTING, EventSource.prototype.OPEN, EventSource.prototype.CLOSED,
                        ];
                        out.ctorErr = [
                            errName(() => new EventSource()),
                            errName(() => new EventSource('http://[bad')),
                        ];
                        out.stream = await new Promise(resolve => {{
                            const es = new EventSource('/sse#frag');
                            const init = [es.url, es.withCredentials, es.readyState];
                            const events = [];
                            let opened = 0;
                            es.onopen = e => {{
                                opened++;
                                events.push(['open', es.readyState, e.isTrusted]);
                            }};
                            es.addEventListener('custom', e => {{
                                events.push(['custom', e.data, e.origin, e.lastEventId, e.isTrusted]);
                            }});
                            es.onmessage = e => {{
                                events.push(['msg', e.data, e.origin, e.lastEventId, e.source === null, e.isTrusted]);
                                if (e.data.startsWith('reconn:')) {{
                                    es.close();
                                    resolve({{ init, events, finalState: es.readyState, cookie: document.cookie }});
                                }}
                            }};
                            es.onerror = e => {{
                                events.push(['error', es.readyState, e.isTrusted]);
                            }};
                        }});
                        out.redir = await new Promise(resolve => {{
                            const es = new EventSource('/sse_redir');
                            es.onmessage = e => {{
                                const url = es.url;
                                es.close();
                                resolve([url, e.origin, e.data]);
                            }};
                        }});
                        const fatal = url => new Promise(resolve => {{
                            const es = new EventSource(url);
                            const initState = es.readyState;
                            es.onerror = () => resolve([initState, es.readyState]);
                        }});
                        const fatalCreds = url => new Promise(resolve => {{
                            const es = new EventSource(url, {{ withCredentials: true }});
                            es.onerror = () => resolve(es.readyState);
                        }});
                        out.fatal = {{
                            s204: await fatal('/sse_204'),
                            s404: await fatal('/sse_404'),
                            mime: await fatal('/sse_mime'),
                            ftp: await fatal('ftp://example.com/sse'),
                            corsDeny: await fatal('{cors_base}/cors-deny'),
                            corsWildCred: await fatalCreds('{cors_base}/cors-wild-cred'),
                        }};
                        out.corsOk = await new Promise(resolve => {{
                            const es = new EventSource('{cors_base}/cors-ok');
                            es.onmessage = e => {{ es.close(); resolve([e.origin, e.data]); }};
                        }});
                        out.corsCred = await new Promise(resolve => {{
                            const es = new EventSource('{cors_base}/cors-cred', {{ withCredentials: true }});
                            es.onmessage = e => {{ es.close(); resolve([e.origin, e.data]); }};
                        }});
                        out.refused = await new Promise(resolve => {{
                            const es = new EventSource('http://127.0.0.1:{refused_port}/sse');
                            es.onerror = () => {{
                                const state = es.readyState;
                                es.close();
                                resolve(state);
                            }};
                        }});
                        out.worker = await new Promise(resolve => {{
                            const w = new Worker('/sse_worker.js', {{ name: 'w1' }});
                            w.onmessage = e => {{ w.terminate(); resolve(e.data); }};
                        }});
                        out.modWorker = await new Promise(resolve => {{
                            const w = new Worker('/sse_worker.js', {{ type: 'module', name: 'mw1' }});
                            w.onmessage = e => {{ w.terminate(); resolve(e.data); }};
                        }});
                        window.__sse = out;
                    }})();
                """)
                page.wait_for("window.__sse !== null", timeout=10)
                res = page.evaluate_json("window.__sse")

                assert res["consts"] == [0, 1, 2, 0, 1, 2]
                assert res["ctorErr"] == ["TypeError", "SyntaxError"]
                assert res["stream"]["init"] == [f"{base}/sse#frag", False, 0]
                assert res["stream"]["finalState"] == 2
                assert "ssec=from_sse" in res["stream"]["cookie"]
                assert res["stream"]["events"] == [
                    ["open", 1, True],
                    ["msg", "hello\n two spaces", base, "", True, True],
                    ["msg", "", base, "", True, True],
                    ["custom", "evdata", base, "", True],
                    ["msg", "first", base, "1", True, True],
                    ["msg", "second", base, "1", True, True],
                    ["error", 0, True],
                    ["open", 1, True],
                    ["msg", "reconn:3", base, "3", True, True],
                ]
                assert res["redir"] == [f"{base}/sse_redir", cors_base, f"{base}|"]
                assert res["fatal"] == {
                    "s204": [0, 2],
                    "s404": [0, 2],
                    "mime": [0, 2],
                    "ftp": [0, 2],
                    "corsDeny": [0, 2],
                    "corsWildCred": 2,
                }
                assert res["corsOk"] == [cors_base, f"{base}|"]
                assert res["corsCred"] == [cors_base, f"{base}|mc=yes; ssec=from_sse"]
                assert res["refused"] == 0
                assert res["worker"] == ["one", "w1", 2]
                assert res["modWorker"] == ["one", "mw1", 2]
                assert cors_options == 0
                sse_reqs = [h for _, p, h in req_log if p == "/sse"]
                assert len(sse_reqs) == 2
                assert sse_reqs[0]["accept"] == "text/event-stream"
                assert sse_reqs[0]["cache-control"] == "no-cache"
                assert "last-event-id" not in sse_reqs[0]
                assert sse_reqs[0]["cookie"] == "mc=yes"
                assert sse_reqs[1]["last-event-id"] == "3"
                assert "ssec=from_sse" in sse_reqs[1]["cookie"]
            finally:
                srv.shutdown()
                cors_srv.shutdown()
