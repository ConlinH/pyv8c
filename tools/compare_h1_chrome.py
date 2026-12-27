"""Compare H1 navigation, load-state, URL, and origin behavior against real headed Chrome.

Launches the local macOS Google Chrome binary directly with a temporary profile and
no remote debugging port, no headless flag, no --enable-automation, and no Playwright.
Chrome posts staged lifecycle snapshots back to the local loopback HTTP server, then
pyv8c runs the same staged HTTP fixture serially for comparison.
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
from urllib.parse import parse_qs, urlsplit

from pyv8c import Browser

CHROME_CANDIDATES = (
    Path("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
    Path("/Applications/Google Chrome Canary.app/Contents/MacOS/Google Chrome Canary"),
)


def find_chrome() -> Path:
    for candidate in CHROME_CANDIDATES:
        if candidate.is_file():
            return candidate
    raise FileNotFoundError("Local Google Chrome binary not found")


def build_page_html(report_to_server: bool) -> bytes:
    if report_to_server:
        reporter = (
            "function __report(stage){"
            "fetch('/report?stage='+encodeURIComponent(stage),{"
            "method:'POST',"
            "headers:{'Content-Type':'application/json'},"
            "body:JSON.stringify({"
            "url:document.URL,"
            "origin:window.origin,"
            "readyState:document.readyState,"
            "trace:[...window.trace],"
            "hasAfter:document.getElementById('after')!==null,"
            "webdriver:navigator.webdriver"
            "})});}"
        )
        on_commit = "__report('staged_commit');"
        on_dcl = "__report('staged_dcl');"
        on_load = "__report('staged_load');"
    else:
        reporter = ""
        on_commit = ""
        on_dcl = ""
        on_load = ""
    return (
        "<!doctype html><html><head><title>H1</title>"
        f"<script>window.trace=['inline:'+document.readyState];{reporter}{on_commit}</script>"
        "<script src='/slow-blocking.js'></script>"
        "<script src='/defer.js' defer></script>"
        "<script src='/slow-async.js' async></script>"
        "<script>"
        f"document.addEventListener('DOMContentLoaded',()=>{{trace.push('dcl:'+document.readyState);{on_dcl}}});"
        f"window.addEventListener('load',()=>{{trace.push('load:'+document.readyState);{on_load}}});"
        "</script></head><body><div id='after'>ok</div></body></html>"
    ).encode("utf-8")


def start_fixture():
    state: dict = {
        "chrome_reporting": False,
        "blocking_entered": threading.Event(),
        "blocking_release": threading.Event(),
        "async_entered": threading.Event(),
        "async_release": threading.Event(),
        "reports": {},
        "report_events": {
            "staged_commit": threading.Event(),
            "staged_dcl": threading.Event(),
            "staged_load": threading.Event(),
        },
        "lock": threading.Lock(),
    }

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            parsed = urlsplit(self.path)
            if parsed.path != "/report":
                self.send_error(404)
                return
            stage = parse_qs(parsed.query).get("stage", [""])[0]
            if stage not in state["report_events"]:
                self.send_error(400)
                return
            length = int(self.headers.get("Content-Length", "0"))
            payload = json.loads(self.rfile.read(length).decode("utf-8"))
            with state["lock"]:
                state["reports"][stage] = payload
            state["report_events"][stage].set()
            self.send_response(204)
            self.end_headers()

        def do_GET(self):
            if self.path == "/start":
                self.send_response(302)
                self.send_header("Location", "/page?from=redirect")
                self.end_headers()
                return
            if self.path == "/page?from=redirect":
                body = build_page_html(state["chrome_reporting"])
                content_type = "text/html"
            elif self.path == "/slow-blocking.js":
                state["blocking_entered"].set()
                state["blocking_release"].wait(10)
                body = b"trace.push('blocking:'+document.readyState)"
                content_type = "text/javascript"
            elif self.path == "/defer.js":
                body = b"trace.push('defer:'+document.readyState)"
                content_type = "text/javascript"
            elif self.path == "/slow-async.js":
                state["async_entered"].set()
                state["async_release"].wait(10)
                body = b"trace.push('async:'+document.readyState)"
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


def reset_fixture(state: dict) -> None:
    for key in ("blocking_entered", "blocking_release", "async_entered", "async_release"):
        state[key].clear()
    for event in state["report_events"].values():
        event.clear()
    with state["lock"]:
        state["reports"].clear()


def release_fixture(state: dict) -> None:
    state["blocking_release"].set()
    state["async_release"].set()


PYV8C_SNAPSHOT_EXPR = (
    "JSON.stringify({"
    "url: document.URL,"
    "readyState: document.readyState,"
    "trace: window.trace || null,"
    "hasAfter: document.getElementById('after') !== null"
    "})"
)


def run_chrome(base: str, state: dict) -> dict:
    chrome = find_chrome()
    version = subprocess.check_output([str(chrome), "--version"], text=True).strip()
    profile_dir = Path(tempfile.mkdtemp(prefix="pyv8c-h1-chrome-"))
    reset_fixture(state)
    state["chrome_reporting"] = True
    proc = subprocess.Popen(
        [
            str(chrome),
            f"--user-data-dir={profile_dir}",
            "--no-first-run",
            "--no-default-browser-check",
            "--window-size=1024,720",
            f"{base}/start",
        ],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        assert state["blocking_entered"].wait(15), "Chrome did not request /slow-blocking.js"
        assert state["report_events"]["staged_commit"].wait(15), "Chrome did not report commit"
        state["blocking_release"].set()
        assert state["async_entered"].wait(15), "Chrome did not request /slow-async.js"
        assert state["report_events"]["staged_dcl"].wait(15), "Chrome did not report DCL"
        state["async_release"].set()
        assert state["report_events"]["staged_load"].wait(15), "Chrome did not report load"
        with state["lock"]:
            reports = dict(state["reports"])
        return {
            "browser": version,
            "webdriver": reports["staged_commit"]["webdriver"],
            **reports,
        }
    finally:
        state["chrome_reporting"] = False
        release_fixture(state)
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=5)
        shutil.rmtree(profile_dir, ignore_errors=True)


def pyv8c_snapshot(page) -> dict:
    snap = json.loads(page.evaluate(PYV8C_SNAPSHOT_EXPR))
    snap["host_url"] = page.url
    snap["origin"] = page.origin
    snap["host_origin"] = page.origin
    return snap


def run_pyv8c(base: str, state: dict) -> dict:
    state["chrome_reporting"] = False
    results: dict = {}
    with Browser() as browser:
        with browser.new_profile() as profile:
            with profile.new_page() as page:
                # 1. Initial about:blank.
                page.wait_for_load_state("load", timeout=5)
                results["initial_blank"] = pyv8c_snapshot(page)

                # 2. Redirect + staged commit -> domcontentloaded -> load.
                reset_fixture(state)
                try:
                    final = page.goto(f"{base}/start", timeout=10, wait_until="commit")
                    assert final == page.url
                    assert state["blocking_entered"].wait(10)
                    results["staged_commit"] = pyv8c_snapshot(page)
                    state["blocking_release"].set()
                    page.wait_for_load_state("domcontentloaded", timeout=10)
                    assert state["async_entered"].wait(10)
                    results["staged_dcl"] = pyv8c_snapshot(page)
                    state["async_release"].set()
                    page.wait_for_load_state("load", timeout=10)
                    results["staged_load"] = pyv8c_snapshot(page)
                finally:
                    release_fixture(state)

                # 3. Direct wait_until="domcontentloaded" continuation to load.
                reset_fixture(state)
                state["blocking_release"].set()
                try:
                    final = page.goto(f"{base}/start", timeout=10, wait_until="domcontentloaded")
                    assert final == page.url
                    assert state["async_entered"].wait(10)
                    results["direct_dcl"] = pyv8c_snapshot(page)
                    state["async_release"].set()
                    page.wait_for_load_state("load", timeout=10)
                    results["direct_load"] = pyv8c_snapshot(page)
                finally:
                    release_fixture(state)

                # 4. Top-level navigation back to about:blank.
                final = page.goto("about:blank", timeout=10, wait_until="load")
                assert final == "about:blank"
                results["nav_blank"] = pyv8c_snapshot(page)
            assert page.closed
        assert profile.closed
    assert browser.closed
    return results


def compare_stage(name: str, chrome_snap: dict, pyv8c_snap: dict) -> list[str]:
    diffs: list[str] = []
    for key in ("url", "origin", "readyState", "trace", "hasAfter"):
        if chrome_snap.get(key) != pyv8c_snap.get(key):
            diffs.append(
                f"{name}.{key}: chrome={chrome_snap.get(key)!r} pyv8c={pyv8c_snap.get(key)!r}"
            )
    if pyv8c_snap.get("host_url") != chrome_snap.get("url"):
        diffs.append(
            f"{name}.host_url: chrome={chrome_snap.get('url')!r} pyv8c={pyv8c_snap.get('host_url')!r}"
        )
    if pyv8c_snap.get("host_origin") != chrome_snap.get("origin"):
        diffs.append(
            f"{name}.host_origin: chrome={chrome_snap.get('origin')!r} pyv8c={pyv8c_snap.get('host_origin')!r}"
        )
    return diffs


def main() -> int:
    server, thread, base, state = start_fixture()
    try:
        chrome = run_chrome(base, state)
        pyv8c = run_pyv8c(base, state)
    finally:
        release_fixture(state)
        server.shutdown()
        server.server_close()
        thread.join()

    diffs: list[str] = []
    for stage in ("staged_commit", "staged_dcl", "staged_load"):
        if chrome[stage].get("webdriver") is not False:
            diffs.append(
                f"chrome.{stage}.webdriver: expected False, got {chrome[stage].get('webdriver')!r}"
            )
        diffs.extend(compare_stage(stage, chrome[stage], pyv8c[stage]))

    diffs.extend(compare_stage("direct_dcl", chrome["staged_dcl"], pyv8c["direct_dcl"]))
    diffs.extend(compare_stage("direct_load", chrome["staged_load"], pyv8c["direct_load"]))

    expected_blank = {
        "url": "about:blank",
        "origin": "null",
        "readyState": "complete",
        "trace": None,
        "hasAfter": False,
        "host_url": "about:blank",
        "host_origin": "null",
    }
    for stage in ("initial_blank", "nav_blank"):
        if pyv8c[stage] != expected_blank:
            diffs.append(f"pyv8c.{stage}: expected {expected_blank!r}, got {pyv8c[stage]!r}")

    report = {"chrome": chrome, "pyv8c": pyv8c, "diffs": diffs, "passed": not diffs}
    print(json.dumps(report, ensure_ascii=False, indent=2))
    return 0 if not diffs else 1


if __name__ == "__main__":
    sys.exit(main())
