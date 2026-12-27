"""Compare H2 behavior against real headed local Chrome (zero CDP / zero automation).

Launches /Applications/Google Chrome.app/Contents/MacOS/Google Chrome directly with a
temporary profile and no remote debugging port, no headless flag, no --enable-automation,
and no Playwright. Chrome loads /dir/page.html and posts results back to /report; pyv8c
injects the exact same HTML via set_content(..., url=...) without requesting /dir/page.html.
"""

from __future__ import annotations

import json
import shutil
import subprocess
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from pyv8c import Browser, NativeError

CHROME_CANDIDATES = (
    Path("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
    Path("/Applications/Google Chrome Canary.app/Contents/MacOS/Google Chrome Canary"),
)


def find_chrome() -> Path:
    for candidate in CHROME_CANDIDATES:
        if candidate.is_file():
            return candidate
    raise FileNotFoundError("Local Google Chrome binary not found")


SHARED_HTML = (
    "<!doctype html><html><head><title>H2</title>"
    "<script>window.trace=['inline'];window.ready=false;</script>"
    "<script src='rel.js'></script>"
    "<script defer src='./defer.js'></script>"
    "</head><body><div id='root'></div></body></html>"
)

CHROME_REPORT_SNIPPET = (
    "<script>"
    "function __runReport(){"
    "  if(!window.ready || !document.querySelector(\"#root > #late[data-state='ready']\")){"
    "    setTimeout(__runReport, 5); return;"
    "  }"
    "  const truthy = {};"
    "  for (const [k, v] of [['false',false],['zero',0],['negZero',-0],['empty',''],['null',null],['undef',undefined],['nan',NaN],['strFalse','false'],['num',1],['obj',{}]]) {"
    "    truthy[k] = Boolean(v);"
    "  }"
    "  let selectorError = null;"
    "  try { document.querySelector('div['); } catch (e) { selectorError = e.name; }"
    "  let circularError = null;"
    "  try { const a = {}; a.self = a; JSON.stringify(a); } catch (e) { circularError = e.name; }"
    "  const payload = {n: 42, f: 1.5, s: 'ok', t: true, fa: false, empty: null, arr: [1, undefined, null]};"
    "  fetch('/report', {"
    "    method: 'POST',"
    "    headers: {'Content-Type': 'application/json'},"
    "    body: JSON.stringify({"
    "      webdriver: navigator.webdriver,"
    "      url: document.URL,"
    "      origin: window.origin,"
    "      trace: window.trace,"
    "      payload: JSON.parse(JSON.stringify(payload)),"
    "      undefStringify: JSON.stringify(undefined) === undefined,"
    "      nullStringify: JSON.stringify(null),"
    "      truthy,"
    "      selectorError,"
    "      circularError,"
    "    }),"
    "  });"
    "}"
    "window.addEventListener('load', __runReport);"
    "</script>"
)


def start_fixture():
    state: dict = {
        "requested": [],
        "report": None,
        "report_event": threading.Event(),
        "lock": threading.Lock(),
    }

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            if self.path != "/report":
                self.send_error(404)
                return
            length = int(self.headers.get("Content-Length", "0"))
            payload = json.loads(self.rfile.read(length).decode("utf-8"))
            with state["lock"]:
                state["report"] = payload
            state["report_event"].set()
            self.send_response(204)
            self.end_headers()

        def do_GET(self):
            with state["lock"]:
                state["requested"].append(self.path)
            if self.path == "/dir/page.html":
                html = SHARED_HTML.replace("</body>", CHROME_REPORT_SNIPPET + "</body>")
                body = html.encode("utf-8")
                content_type = "text/html"
            elif self.path == "/dir/rel.js":
                body = (
                    b"window.trace.push('rel');"
                    b"setTimeout(() => {"
                    b"  const el = document.createElement('div');"
                    b"  el.id = 'late';"
                    b"  el.setAttribute('data-state', 'ready');"
                    b"  document.getElementById('root').appendChild(el);"
                    b"  window.ready = true;"
                    b"}, 20);"
                )
                content_type = "text/javascript"
            elif self.path == "/dir/defer.js":
                body = b"window.trace.push('defer');"
                content_type = "text/javascript"
            else:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Type", content_type)
            self.send_header("Cache-Control", "no-store")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    return server, thread, f"http://127.0.0.1:{server.server_port}", state


def run_chrome(base: str, state: dict) -> dict:
    chrome = find_chrome()
    version = subprocess.check_output([str(chrome), "--version"], text=True).strip()
    profile_dir = Path(tempfile.mkdtemp(prefix="pyv8c-h2-chrome-"))
    with state["lock"]:
        state["requested"].clear()
        state["report"] = None
    state["report_event"].clear()
    proc = subprocess.Popen(
        [
            str(chrome),
            f"--user-data-dir={profile_dir}",
            "--no-first-run",
            "--no-default-browser-check",
            "--window-size=1024,720",
            f"{base}/dir/page.html",
        ],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        assert state["report_event"].wait(15), "Chrome did not post H2 report"
        with state["lock"]:
            return {"browser": version, **state["report"]}
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=5)
        shutil.rmtree(profile_dir, ignore_errors=True)


def run_pyv8c(base: str, state: dict) -> dict:
    with state["lock"]:
        state["requested"].clear()
    target_url = f"{base}/dir/page.html"
    with Browser() as browser:
        with browser.new_profile() as profile:
            with profile.new_page() as page:
                page.set_content(SHARED_HTML, url=target_url, timeout=10, wait_until="load")
                page.wait_for("window.ready", timeout=10)
                page.wait_for_selector("#root > #late[data-state='ready']", timeout=10)
                with state["lock"]:
                    requested = list(state["requested"])
                payload = page.evaluate_json(
                    "({n: 42, f: 1.5, s: 'ok', t: true, fa: false, empty: null, arr: [1, undefined, null]})"
                )
                null_value = page.evaluate_json("null")
                try:
                    page.evaluate_json("undefined")
                    undef_failed = False
                except NativeError:
                    undef_failed = True
                try:
                    page.evaluate_json("(() => { const a = {}; a.self = a; return a; })()")
                    circular_error = None
                except NativeError as error:
                    circular_error = "TypeError" if "circular" in str(error).lower() else str(error)
                try:
                    page.wait_for_selector("div[", timeout=5)
                    selector_error = None
                except NativeError as error:
                    selector_error = "SyntaxError" if "SyntaxError" in str(error) else str(error)

                truthy = {}
                for k, expr in (
                    ("false", "false"),
                    ("zero", "0"),
                    ("negZero", "-0"),
                    ("empty", "''"),
                    ("null", "null"),
                    ("undef", "undefined"),
                    ("nan", "NaN"),
                    ("strFalse", "'false'"),
                    ("num", "1"),
                    ("obj", "({})"),
                ):
                    try:
                        page.wait_for(expr, timeout=0.03)
                        truthy[k] = True
                    except TimeoutError:
                        truthy[k] = False

                return {
                    "url": page.url,
                    "origin": page.origin,
                    "requested": requested,
                    "trace": page.evaluate_json("window.trace"),
                    "payload": payload,
                    "undefStringify": undef_failed,
                    "nullStringify": "null" if null_value is None else repr(null_value),
                    "truthy": truthy,
                    "selectorError": selector_error,
                    "circularError": circular_error,
                    "recovered": page.evaluate_json("1 + 2"),
                }


def main() -> int:
    server, thread, base, state = start_fixture()
    try:
        chrome = run_chrome(base, state)
        pyv8c = run_pyv8c(base, state)
    finally:
        server.shutdown()
        server.server_close()
        thread.join()

    diffs: list[str] = []
    if chrome.get("webdriver") is not False:
        diffs.append(f"chrome.webdriver: expected False, got {chrome.get('webdriver')!r}")
    if "/dir/page.html" in pyv8c["requested"]:
        diffs.append("pyv8c requested /dir/page.html over HTTP during set_content")
    for rel in ("/dir/rel.js", "/dir/defer.js"):
        if rel not in pyv8c["requested"]:
            diffs.append(f"pyv8c did not request relative resource {rel}")
    for key in (
        "url",
        "origin",
        "trace",
        "payload",
        "undefStringify",
        "nullStringify",
        "truthy",
        "selectorError",
        "circularError",
    ):
        if chrome.get(key) != pyv8c.get(key):
            diffs.append(f"{key}: chrome={chrome.get(key)!r} pyv8c={pyv8c.get(key)!r}")
    if pyv8c["recovered"] != 3:
        diffs.append(f"pyv8c.recovered: expected 3, got {pyv8c['recovered']!r}")

    report = {"chrome": chrome, "pyv8c": pyv8c, "diffs": diffs, "passed": not diffs}
    print(json.dumps(report, ensure_ascii=False, indent=2))
    return 0 if not diffs else 1


if __name__ == "__main__":
    sys.exit(main())
