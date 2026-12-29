"""Fetch parameters, bodies, cookies, CORS and wrappers across two origins."""

from __future__ import annotations

import json
import threading
from http.server import BaseHTTPRequestHandler

from pyv8c import NativeError

from . import fixture

BINARY_BYTES = bytes([0x00, 0x01, 0x7F, 0x80, 0xFE, 0xFF])


def make_page_html(origin_b: str) -> bytes:
    script = f"""<!doctype html><html><head><title>Network</title></head><body>ok<script>
const ORIGIN_B = {json.dumps(origin_b)};
const BINARY_BYTES = new Uint8Array([{", ".join(str(b) for b in BINARY_BYTES)}]);

function toHex(buf) {{
  return Array.from(new Uint8Array(buf), b => b.toString(16).padStart(2, "0")).join("");
}}

async function run() {{
  // 1. Query params (existing + spaces + unicode + duplicates).
  const params = new URLSearchParams([["q", "a b"], ["tag", "x"], ["tag", "y"], ["u", "中文"]]);
  const rParams = await fetch("/echo?existing=1&" + params.toString());
  const dParams = await rParams.json();

  // 2. JSON POST default Content-Type vs explicit text/plain.
  const rJsonDefault = await fetch("/echo", {{
    method: "POST",
    headers: [["content-type", "application/json"]],
    body: JSON.stringify({{ a: 1 }}),
  }});
  const dJsonDefault = await rJsonDefault.json();

  const rJsonExplicit = await fetch("/echo", {{
    method: "POST",
    headers: [["Content-Type", "text/plain"]],
    body: JSON.stringify({{ a: 1 }}),
  }});
  const dJsonExplicit = await rJsonExplicit.json();

  // 3. Binary request & response.
  const rBin = await fetch("/binary", {{ method: "POST", body: BINARY_BYTES }});
  const binHex = toHex(await rBin.arrayBuffer());
  const binReqHex = rBin.headers.get("x-received-hex");

  // 4. Error JSON (422) & invalid JSON parse error.
  const rErr = await fetch("/err-json");
  const dErr = {{ status: rErr.status, ok: rErr.ok, json: await rErr.json() }};
  const rBad = await fetch("/bad-json");
  let badJsonFailed = false;
  try {{ await rBad.json(); }} catch (_e) {{ badJsonFailed = true; }}

  // 5. Cookies: HttpOnly hidden from document.cookie, sent on wire.
  await fetch("/set-cookies");
  const docCookie = document.cookie;
  const rCookieEcho = await fetch("/echo");
  const wireCookie = (await rCookieEcho.json()).cookie;

  // 6. Cross-origin CORS allow (with exposed/hidden headers), deny, no-cors opaque.
  const rCorsAllow = await fetch(ORIGIN_B + "/cors-allow");
  const corsAllow = {{
    status: rCorsAllow.status,
    ok: rCorsAllow.ok,
    json: await rCorsAllow.json(),
    exposed: rCorsAllow.headers.get("x-exposed"),
    hidden: rCorsAllow.headers.get("x-hidden"),
  }};

  let corsDenyFailed = false;
  try {{ await fetch(ORIGIN_B + "/cors-deny"); }} catch (_e) {{ corsDenyFailed = true; }}

  const rOpaque = await fetch(ORIGIN_B + "/cors-deny", {{ mode: "no-cors" }});
  const opaqueBuf = await rOpaque.arrayBuffer();
  const opaque = {{
    status: rOpaque.status,
    ok: rOpaque.ok,
    bodyLen: opaqueBuf.byteLength,
    headerCount: Array.from(rOpaque.headers.entries()).length,
    url: rOpaque.url,
  }};

  // 7. Custom window.fetch wrapper.
  window.__fetchCalls = 0;
  const origFetch = window.fetch.bind(window);
  window.fetch = (url, init = {{}}) => {{
    window.__fetchCalls += 1;
    const headers = new Headers(init.headers || []);
    headers.set("X-Wrapped", "yes-" + window.__fetchCalls);
    return origFetch(url, {{ ...init, headers }});
  }};
  const rWrap = await window.fetch("/echo");
  const wrapped = {{
    header: (await rWrap.json()).wrapped,
    calls: window.__fetchCalls,
  }};

  const report = {{
    webdriver: navigator.webdriver,
    paramsPath: dParams.path,
    jsonDefault: {{ status: rJsonDefault.status, ok: rJsonDefault.ok, contentType: dJsonDefault.contentType, body: JSON.parse(dJsonDefault.body) }},
    jsonExplicit: {{ status: rJsonExplicit.status, ok: rJsonExplicit.ok, contentType: dJsonExplicit.contentType, body: JSON.parse(dJsonExplicit.body) }},
    binary: {{ status: rBin.status, ok: rBin.ok, reqHex: binReqHex, respHex: binHex }},
    errJson: dErr,
    badJsonFailed,
    cookies: {{ docCookie, wireCookie }},
    corsAllow,
    corsDenyFailed,
    opaque,
    wrapped,
  }};
  await origFetch("/report", {{
    method: "POST",
    headers: {{ "Content-Type": "application/json" }},
    body: JSON.stringify(report),
  }});
}}

run().catch(err => {{
  fetch("/report", {{
    method: "POST",
    headers: {{ "Content-Type": "application/json" }},
    body: JSON.stringify({{ fatal: String(err) }}),
  }});
}});
</script></body></html>"""
    return script.encode("utf-8")


def handlers():
    state: dict = {"report": None, "event": threading.Event(), "lock": threading.Lock()}

    def make_handler(cross_origin: bool, peer=None):
        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def _send(self, status: int, body: bytes, headers: list[tuple[str, str]] | None = None):
                self.send_response(status)
                for key, value in headers or []:
                    self.send_header(key, value)
                self.send_header("Content-Length", str(len(body)))
                self.send_header("Cache-Control", "no-store")
                self.end_headers()
                if body:
                    self.wfile.write(body)

            def do_OPTIONS(self):
                if cross_origin and self.path == "/cors-allow":
                    origin = self.headers.get("Origin", "*")
                    self._send(
                        204,
                        b"",
                        [
                            ("Access-Control-Allow-Origin", origin),
                            ("Access-Control-Allow-Methods", "GET, POST, OPTIONS"),
                            ("Access-Control-Allow-Headers", "Content-Type"),
                        ],
                    )
                    return
                self._send(403, b"forbidden")

            def do_GET(self):
                if not cross_origin and self.path == "/page":
                    self._send(
                        200,
                        make_page_html(peer),
                        [("Content-Type", "text/html; charset=utf-8")],
                    )
                elif not cross_origin and self.path.startswith("/echo"):
                    payload = json.dumps(
                        {
                            "path": self.path,
                            "cookie": self.headers.get("Cookie", ""),
                            "wrapped": self.headers.get("X-Wrapped", ""),
                        }
                    ).encode("utf-8")
                    self._send(200, payload, [("Content-Type", "application/json")])
                elif not cross_origin and self.path == "/set-cookies":
                    self._send(
                        200,
                        b"set",
                        [
                            ("Content-Type", "text/plain"),
                            ("Set-Cookie", "regular=abc; Path=/"),
                            ("Set-Cookie", "secret=xyz; Path=/; HttpOnly"),
                        ],
                    )
                elif not cross_origin and self.path == "/err-json":
                    self._send(
                        422,
                        json.dumps({"error": "bad", "code": 422}).encode("utf-8"),
                        [("Content-Type", "application/json")],
                    )
                elif not cross_origin and self.path == "/bad-json":
                    self._send(200, b"{invalid", [("Content-Type", "application/json")])
                elif cross_origin and self.path == "/cors-allow":
                    origin = self.headers.get("Origin", "*")
                    self._send(
                        200,
                        b'{"cors":"ok"}',
                        [
                            ("Content-Type", "application/json"),
                            ("Access-Control-Allow-Origin", origin),
                            ("Access-Control-Expose-Headers", "X-Exposed"),
                            ("X-Exposed", "visible"),
                            ("X-Hidden", "secret"),
                        ],
                    )
                elif cross_origin and self.path == "/cors-deny":
                    self._send(200, b"nope", [("Content-Type", "text/plain")])
                else:
                    self._send(404, b"not found")

            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0"))
                body = self.rfile.read(length)
                if not cross_origin and self.path == "/report":
                    with state["lock"]:
                        state["report"] = json.loads(body.decode("utf-8"))
                    state["event"].set()
                    self._send(204, b"")
                elif not cross_origin and self.path == "/echo":
                    payload = json.dumps(
                        {
                            "path": self.path,
                            "contentType": self.headers.get("Content-Type", ""),
                            "body": body.decode("utf-8", errors="replace"),
                            "cookie": self.headers.get("Cookie", ""),
                            "wrapped": self.headers.get("X-Wrapped", ""),
                        }
                    ).encode("utf-8")
                    self._send(200, payload, [("Content-Type", "application/json")])
                elif not cross_origin and self.path == "/binary":
                    self._send(
                        200,
                        BINARY_BYTES,
                        [
                            ("Content-Type", "application/octet-stream"),
                            ("X-Received-Hex", body.hex()),
                        ],
                    )
                else:
                    self._send(404, b"not found")

        return Handler

    return make_handler, state


def run_pyv8c(origin_a: str, origin_b: str) -> dict:
    with fixture.browser() as browser:
        with browser.new_profile() as profile:
            with profile.new_page() as page:
                page.set_content("<!doctype html><body>ok</body></html>", url=origin_a + "/page")

                r_params = page.fetch(
                    "/echo?existing=1",
                    params=[("q", "a b"), ("tag", "x"), ("tag", "y"), ("u", "中文")],
                )
                d_params = r_params.json()

                r_json_default = page.fetch("/echo", method="POST", json={"a": 1})
                d_json_default = r_json_default.json()

                r_json_explicit = page.fetch(
                    "/echo",
                    method="POST",
                    headers={"Content-Type": "text/plain"},
                    json={"a": 1},
                )
                d_json_explicit = r_json_explicit.json()

                r_bin = page.fetch("/binary", method="POST", body=BINARY_BYTES)
                bin_headers = {k.lower(): v.decode("latin-1") for k, v in r_bin.headers}

                r_err = page.fetch("/err-json")
                d_err = {"status": r_err.status, "ok": r_err.ok, "json": r_err.json()}
                r_bad = page.fetch("/bad-json")
                try:
                    r_bad.json()
                    bad_json_failed = False
                except json.JSONDecodeError:
                    bad_json_failed = True

                assert page.fetch("/set-cookies").ok
                doc_cookie = page.evaluate("document.cookie")
                wire_cookie = page.fetch("/echo").json()["cookie"]
                host_cookie_header = profile.cookies.header_for(origin_a + "/")
                script_cookie_header = profile.cookies.header_for(
                    origin_a + "/", include_http_only=False
                )

                r_cors_allow = page.fetch(origin_b + "/cors-allow")
                cors_headers = {k.lower(): v.decode("latin-1") for k, v in r_cors_allow.headers}
                cors_allow = {
                    "status": r_cors_allow.status,
                    "ok": r_cors_allow.ok,
                    "json": r_cors_allow.json(),
                    "exposed": cors_headers.get("x-exposed"),
                    "hidden": cors_headers.get("x-hidden"),
                }

                try:
                    page.fetch(origin_b + "/cors-deny")
                    cors_deny_failed = False
                except NativeError:
                    cors_deny_failed = True

                r_opaque = page.fetch(origin_b + "/cors-deny", mode="no-cors")
                opaque = {
                    "status": r_opaque.status,
                    "ok": r_opaque.ok,
                    "bodyLen": len(r_opaque.body),
                    "headerCount": len(r_opaque.headers),
                    "url": r_opaque.url,
                }

                page.evaluate(
                    """
                    window.__fetchCalls = 0;
                    const origFetch = window.fetch.bind(window);
                    window.fetch = (url, init = {}) => {
                      window.__fetchCalls += 1;
                      const headers = new Headers(init.headers || []);
                      headers.set("X-Wrapped", "yes-" + window.__fetchCalls);
                      return origFetch(url, { ...init, headers });
                    };
                    """
                )
                r_wrap = page.fetch("/echo")
                r_req_bypass = page.request(origin_a + "/echo")
                wrapped = {
                    "header": r_wrap.json()["wrapped"],
                    "calls": page.evaluate_json("window.__fetchCalls"),
                }
                cleared = profile.cookies.clear()

                return {
                    "paramsPath": d_params["path"],
                    "jsonDefault": {
                        "status": r_json_default.status,
                        "ok": r_json_default.ok,
                        "contentType": d_json_default["contentType"],
                        "body": json.loads(d_json_default["body"]),
                    },
                    "jsonExplicit": {
                        "status": r_json_explicit.status,
                        "ok": r_json_explicit.ok,
                        "contentType": d_json_explicit["contentType"],
                        "body": json.loads(d_json_explicit["body"]),
                    },
                    "binary": {
                        "status": r_bin.status,
                        "ok": r_bin.ok,
                        "reqHex": bin_headers.get("x-received-hex"),
                        "respHex": r_bin.body.hex(),
                    },
                    "errJson": d_err,
                    "badJsonFailed": bad_json_failed,
                    "cookies": {"docCookie": doc_cookie, "wireCookie": wire_cookie},
                    "corsAllow": cors_allow,
                    "corsDenyFailed": cors_deny_failed,
                    "opaque": opaque,
                    "wrapped": wrapped,
                    "_hostChecks": {
                        "hostCookieHeader": host_cookie_header,
                        "scriptCookieHeader": script_cookie_header,
                        "requestBypassWrapped": r_req_bypass.json()["wrapped"],
                        "cleared": cleared,
                        "remainingAfterClear": len(profile.cookies.get(origin_a + "/")),
                    },
                }


def run(trial):
    make_handler, state = handlers()
    with (
        trial.serve(make_handler(True)) as other,
        trial.serve(make_handler(False, fixture.origin(other))) as server,
    ):
        base = fixture.origin(server)
        chrome = trial.observe(fixture.capture, base + "/page", state)
        pyv8c = run_pyv8c(base, fixture.origin(other))

    diffs: list[str] = []
    if chrome.get("webdriver") is not False:
        diffs.append(f"chrome.webdriver: expected False, got {chrome.get('webdriver')!r}")
    if "fatal" in chrome:
        diffs.append(f"chrome fatal: {chrome['fatal']}")
    for key in (
        "paramsPath",
        "jsonDefault",
        "jsonExplicit",
        "binary",
        "errJson",
        "badJsonFailed",
        "cookies",
        "corsAllow",
        "corsDenyFailed",
        "opaque",
        "wrapped",
    ):
        if chrome.get(key) != pyv8c.get(key):
            diffs.append(f"{key}: chrome={chrome.get(key)!r} pyv8c={pyv8c.get(key)!r}")
    hc = pyv8c["_hostChecks"]
    if "secret=xyz" not in hc["hostCookieHeader"] or "secret=xyz" in hc["scriptCookieHeader"]:
        diffs.append(f"HttpOnly boundary mismatch: {hc!r}")
    if hc["requestBypassWrapped"] != "":
        diffs.append(f"page.request should bypass window.fetch wrapper: {hc!r}")
    if hc["cleared"] != 2 or hc["remainingAfterClear"] != 0:
        diffs.append(f"cookie clear mismatch: {hc!r}")

    return fixture.report(chrome, pyv8c, diffs)
