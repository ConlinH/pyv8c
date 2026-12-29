"""Cookies and web storage after closing and reopening a profile."""

import http.server
import json
import os
import tempfile
import threading
import time

from . import fixture

LOGIN_HTML = r"""<!doctype html><html><head><meta charset="utf-8"><title>storage-login</title></head><body>
<script>
window.addEventListener("load", () => {
  document.cookie = "vis=stored; Path=/; Max-Age=3600";
  document.cookie = "js_sess=temp; Path=/";
  localStorage.setItem("ascii", "hello");
  localStorage.setItem("unicode", "你好世界");
  sessionStorage.setItem("tab", "ephemeral");
  if (location.search.includes("chrome")) {
    // Restoring this tab must not replay the login response or its cookie writes.
    history.replaceState(null, "", "/completed");
    fetch("/done", { method: "POST", body: JSON.stringify({ step: "login", webdriver: navigator.webdriver }) });
  }
});
</script></body></html>"""

PROBE_HTML = r"""<!doctype html><html><head><meta charset="utf-8"><title>storage-probe</title></head><body>
<script>
window.__storageProbe = () => ({
  cookie: document.cookie,
  lsAscii: localStorage.getItem("ascii"),
  lsUnicode: localStorage.getItem("unicode"),
  ssTab: sessionStorage.getItem("tab"),
});
if (location.search.includes("chrome")) {
  window.addEventListener("load", () => {
    fetch("/done", { method: "POST", body: JSON.stringify({ step: "probe", webdriver: navigator.webdriver, ...window.__storageProbe() }) });
  });
}
</script></body></html>"""


def cookie_map(header: str) -> dict[str, str]:
    pairs = {}
    for part in header.split(";"):
        part = part.strip()
        if not part or "=" not in part:
            continue
        k, v = part.split("=", 1)
        pairs[k] = v
    return dict(sorted(pairs.items()))


def run_chrome(
    url: str,
    user_data: str,
    done: threading.Event,
    result: dict,
    settle: float,
    *,
    startup_args: tuple[str, ...],
):
    done.clear()
    result.clear()
    result["step"] = "probe" if "/probe?" in url else "login"
    with fixture.chrome(
        url, profile=user_data, extra_args=startup_args, sized=False, close_timeout=10
    ):
        assert done.wait(30), f"Chrome did not report back for {url}"
        if settle > 0:
            time.sleep(settle)
    return dict(result["data"])


def run(trial, *, restore=False):
    # SessionDataDeleter consults this preference on *exit*, not just on reopen.
    # Chrome field trials can otherwise make both cases restore the session.
    policy = (
        "--enable-features=SessionRestoreInfobar:continue_session/true"
        if restore
        else "--disable-features=SessionRestoreInfobar"
    )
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
            report = json.loads(self.rfile.read(n))
            self.send_response(204)
            self.end_headers()
            if latest["step"] == report["step"]:
                latest["data"] = report
                done.set()

    with (
        trial.serve(Handler) as server,
        tempfile.TemporaryDirectory(prefix="chrome-storage-") as chrome_dir,
        tempfile.TemporaryDirectory(prefix="pyv8c-storage-") as pyv8c_dir,
    ):
        base = fixture.origin(server)

        def capture():
            login_res = run_chrome(
                f"{base}/login?chrome", chrome_dir, done, latest, settle=2.0, startup_args=(policy,)
            )
            assert login_res["webdriver"] is False
            probe_headers.clear()
            probe_res = run_chrome(
                f"{base}/probe?chrome",
                chrome_dir,
                done,
                latest,
                settle=0.0,
                startup_args=(policy, "--restore-last-session") if restore else (policy,),
            )
            assert probe_res["webdriver"] is False
            chrome_header = probe_headers[0] if probe_headers else ""
            return {
                "browser": os.environ["PYV8C_CHROME_VERSION"],
                "webdriver": probe_res["webdriver"],
                "requestCookies": cookie_map(chrome_header),
                "documentCookies": cookie_map(probe_res["cookie"]),
                "lsAscii": probe_res["lsAscii"],
                "lsUnicode": probe_res["lsUnicode"],
                "ssTab": probe_res["ssTab"],
            }

        chrome_out = trial.observe(capture)
        probe_headers.clear()

        # Use the same session-cookie policy on both sides of the restart.
        with fixture.browser() as browser:
            with browser.new_profile(
                user_data_dir=pyv8c_dir, persist_session_cookies=restore
            ) as profile:
                page = profile.new_page()
                page.goto(f"{base}/login", timeout=10, wait_until="load")
                profile.flush()

        probe_headers.clear()
        with fixture.browser() as browser:
            with browser.new_profile(
                user_data_dir=pyv8c_dir, persist_session_cookies=restore
            ) as profile:
                page = profile.new_page()
                page.goto(f"{base}/probe", timeout=10, wait_until="load")
                p = page.evaluate_json("window.__storageProbe()")
                pyv8c_header = probe_headers[0] if probe_headers else ""
                pyv8c_out = {
                    "requestCookies": cookie_map(pyv8c_header),
                    "documentCookies": cookie_map(p["cookie"]),
                    "lsAscii": p["lsAscii"],
                    "lsUnicode": p["lsUnicode"],
                    "ssTab": p["ssTab"],
                }

    diffs = []
    values = {k: v for k, v in chrome_out.items() if k not in ("browser", "webdriver")}
    fixture.compare("", values, pyv8c_out, diffs)
    # Guard against a flag being ignored or both engines losing the same cookies.
    visible = {"vis": "stored"}
    if restore:
        visible.update(js_sess="temp", sess="temp")
    expected = {"requestCookies": {**visible, "sid": "secret"}, "documentCookies": visible}
    for field, cookies in expected.items():
        if chrome_out[field] != cookies:
            diffs.append({"path": field, "expected": cookies, "chrome": chrome_out[field]})
    return fixture.report(
        chrome_out,
        pyv8c_out,
        diffs,
        restore_requested=restore,
        chrome_session_policy=policy,
    )
