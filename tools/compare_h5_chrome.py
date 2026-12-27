"""Compare H5 (Profile persistence of Cookies and localStorage) against real headed Google Chrome."""

import http.server
import json
import shutil
import subprocess
import tempfile
import threading
import time
from pathlib import Path

from pyv8c.sync_api import Browser

CHROME_BIN = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"

LOGIN_HTML = r"""<!doctype html><html><head><meta charset="utf-8"><title>h5-login</title></head><body>
<script>
window.addEventListener("load", () => {
  document.cookie = "vis=stored; Path=/; Max-Age=3600";
  document.cookie = "js_sess=temp; Path=/";
  localStorage.setItem("ascii", "hello");
  localStorage.setItem("unicode", "你好世界");
  sessionStorage.setItem("tab", "ephemeral");
  if (location.search.includes("chrome")) {
    fetch("/done", { method: "POST", body: JSON.stringify({ step: "login", webdriver: navigator.webdriver }) });
  }
});
</script></body></html>"""

PROBE_HTML = r"""<!doctype html><html><head><meta charset="utf-8"><title>h5-probe</title></head><body>
<script>
window.__h5Probe = () => ({
  cookie: document.cookie,
  lsAscii: localStorage.getItem("ascii"),
  lsUnicode: localStorage.getItem("unicode"),
  ssTab: sessionStorage.getItem("tab"),
});
if (location.search.includes("chrome")) {
  window.addEventListener("load", () => {
    fetch("/done", { method: "POST", body: JSON.stringify({ step: "probe", webdriver: navigator.webdriver, ...window.__h5Probe() }) });
  });
}
</script></body></html>"""


def compare(path, a, b, diffs):
    if type(a) is not type(b):
        diffs.append({"path": path, "chrome": a, "pyv8c": b})
    elif isinstance(a, dict):
        if set(a) != set(b):
            diffs.append({"path": path, "chrome": sorted(a), "pyv8c": sorted(b)})
            return
        for k in a:
            compare(f"{path}.{k}" if path else k, a[k], b[k], diffs)
    elif isinstance(a, list):
        if len(a) != len(b):
            diffs.append({"path": path, "chrome": a, "pyv8c": b})
            return
        for i, (x, y) in enumerate(zip(a, b, strict=True)):
            compare(f"{path}[{i}]", x, y, diffs)
    elif a != b:
        diffs.append({"path": path, "chrome": a, "pyv8c": b})


def cookie_map(header: str) -> dict[str, str]:
    pairs = {}
    for part in header.split(";"):
        part = part.strip()
        if not part or "=" not in part:
            continue
        k, v = part.split("=", 1)
        pairs[k] = v
    return dict(sorted(pairs.items()))


def run_chrome(url: str, user_data: str, done: threading.Event, result: dict, settle: float):
    done.clear()
    proc = subprocess.Popen(
        [
            CHROME_BIN,
            f"--user-data-dir={user_data}",
            "--no-first-run",
            "--no-default-browser-check",
            url,
        ],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        assert done.wait(30), f"Chrome did not report back for {url}"
        if settle > 0:
            time.sleep(settle)
    finally:
        proc.terminate()
        try:
            proc.wait(10)
        except subprocess.TimeoutExpired:
            proc.kill()
    return dict(result["data"])


def main():
    done = threading.Event()
    latest: dict = {"data": {}}
    probe_headers: list[str] = []

    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            path = self.path.split("?", 1)[0]
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            if path == "/login":
                self.send_header("Set-Cookie", "sid=secret; Path=/; HttpOnly; Max-Age=3600")
                self.send_header("Set-Cookie", "sess=temp; Path=/")
                self.send_header(
                    "Set-Cookie", "expired=gone; Path=/; Expires=Thu, 01 Jan 1970 00:00:00 GMT"
                )
                body = LOGIN_HTML.encode()
            elif path == "/probe":
                probe_headers.append(self.headers.get("Cookie", ""))
                body = PROBE_HTML.encode()
            else:
                body = b""
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_POST(self):
            n = int(self.headers.get("Content-Length", "0"))
            latest["data"] = json.loads(self.rfile.read(n))
            self.send_response(204)
            self.end_headers()
            done.set()

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    base = f"http://127.0.0.1:{server.server_address[1]}"
    threading.Thread(target=server.serve_forever, daemon=True).start()

    chrome_dir = tempfile.mkdtemp(prefix="chrome-h5-")
    pyv8c_dir = tempfile.mkdtemp(prefix="pyv8c-h5-")
    try:
        ver = subprocess.check_output([CHROME_BIN, "--version"], text=True).strip()
        login_res = run_chrome(f"{base}/login?chrome", chrome_dir, done, latest, settle=2.0)
        assert login_res["webdriver"] is False
        probe_headers.clear()
        probe_res = run_chrome(f"{base}/probe?chrome", chrome_dir, done, latest, settle=0.0)
        assert probe_res["webdriver"] is False
        chrome_header = probe_headers[0] if probe_headers else ""
        chrome_out = {
            "requestCookies": cookie_map(chrome_header),
            "documentCookies": cookie_map(probe_res["cookie"]),
            "lsAscii": probe_res["lsAscii"],
            "lsUnicode": probe_res["lsUnicode"],
            "ssTab": probe_res["ssTab"],
        }

        # pyv8c two-session run with identical URL and default persist_session_cookies=False
        with Browser() as browser:
            with browser.new_profile(user_data_dir=pyv8c_dir) as profile:
                page = profile.new_page()
                page.goto(f"{base}/login", timeout=10, wait_until="load")
                profile.flush()

        probe_headers.clear()
        with Browser() as browser:
            with browser.new_profile(user_data_dir=pyv8c_dir) as profile:
                page = profile.new_page()
                page.goto(f"{base}/probe", timeout=10, wait_until="load")
                p = page.evaluate_json("window.__h5Probe()")
                pyv8c_header = probe_headers[0] if probe_headers else ""
                pyv8c_out = {
                    "requestCookies": cookie_map(pyv8c_header),
                    "documentCookies": cookie_map(p["cookie"]),
                    "lsAscii": p["lsAscii"],
                    "lsUnicode": p["lsUnicode"],
                    "ssTab": p["ssTab"],
                }
    finally:
        server.shutdown()
        shutil.rmtree(chrome_dir, ignore_errors=True)
        shutil.rmtree(pyv8c_dir, ignore_errors=True)

    diffs = []
    compare("", chrome_out, pyv8c_out, diffs)
    report = {
        "chrome": {"browser": ver, "webdriver": probe_res["webdriver"], **chrome_out},
        "pyv8c": pyv8c_out,
        "diffs": diffs,
        "passed": probe_res["webdriver"] is False and not diffs,
    }
    print(json.dumps(report, indent=2))
    out = Path("build/h5-chrome-compare.json")
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    raise SystemExit(0 if report["passed"] else 1)


if __name__ == "__main__":
    main()
