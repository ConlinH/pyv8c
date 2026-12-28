"""Loopback fixtures and lifecycle of standalone Chrome processes."""

import json
import os
import subprocess
import sys
import threading
import time
from contextlib import contextmanager, nullcontext
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from tempfile import TemporaryDirectory


def browser_version(path: Path) -> str:
    if sys.platform == "win32":
        # chrome.exe --version would launch a browser with the user's profile.
        return subprocess.check_output(
            [
                "powershell.exe",
                "-NoProfile",
                "-Command",
                "(Get-Item -LiteralPath $env:PYV8C_CHROME).VersionInfo.ProductVersion",
            ],
            env={**os.environ, "PYV8C_CHROME": str(path)},
            text=True,
            timeout=10,
        ).strip()
    return subprocess.check_output([str(path), "--version"], text=True, timeout=10).strip()


def _launch(executable, args: list[str], *, foreground: bool = False) -> subprocess.Popen:
    startup = None
    if sys.platform == "win32":
        startup = subprocess.STARTUPINFO()
        startup.dwFlags |= subprocess.STARTF_USESHOWWINDOW
        startup.wShowWindow = 1 if foreground else subprocess.SW_HIDE  # SW_SHOWNORMAL
    return subprocess.Popen(
        [executable, *args],
        startupinfo=startup,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )


def browser(**options):
    from pyv8c import Browser

    return Browser(
        idl_path=os.environ["PYV8C_IDL"], environment=os.environ.get("PYV8C_ENVIRONMENT"), **options
    )


def _close(proc: subprocess.Popen, timeout: int = 5) -> None:
    """Request normal shutdown so that the profile can be reopened by the next run."""
    if proc.poll() is not None:
        return
    if sys.platform == "win32":
        import ctypes
        from ctypes import wintypes

        user = ctypes.windll.user32

        @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
        def close_window(hwnd, _):
            pid = wintypes.DWORD()
            handle = wintypes.HWND(hwnd)
            user.GetWindowThreadProcessId(handle, ctypes.byref(pid))
            if pid.value != proc.pid:
                return True
            name = ctypes.create_unicode_buffer(128)
            user.GetClassNameW(handle, name, len(name))
            if name.value == "Chrome_WidgetWin_1":
                user.PostMessageW(handle, 0x0010, 0, 0)  # WM_CLOSE
            return True

        user.EnumWindows(close_window, 0)
    elif sys.platform == "darwin":
        script = (
            'ObjC.import("AppKit"); '
            f"const app = $.NSRunningApplication.runningApplicationWithProcessIdentifier({proc.pid}); "
            "!app.isNil() && app.terminate;"
        )
        try:
            result = subprocess.run(
                ["osascript", "-l", "JavaScript", "-e", script],
                capture_output=True,
                text=True,
                timeout=timeout,
                check=False,
            )
            requested = result.returncode == 0 and result.stdout.strip() == "true"
        except (OSError, subprocess.TimeoutExpired) as _error:
            requested = False
        if not requested and proc.poll() is None:
            proc.terminate()
    else:
        proc.terminate()
    try:
        proc.wait(timeout)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait(timeout)
        raise


@contextmanager
def launch(
    executable, url, *, profile=None, foreground=False, extra_args=(), sized=True, close_timeout=5
):
    directory = (
        TemporaryDirectory(prefix="pyv8c-chrome-") if profile is None else nullcontext(profile)
    )
    with directory as user_data:
        args = [f"--user-data-dir={user_data}", "--no-first-run", "--no-default-browser-check"]
        if sized:
            args.append("--window-size=1024,720")
        proc = _launch(executable, [*args, *extra_args, url], foreground=foreground)
        try:
            yield proc
        finally:
            _close(proc, timeout=close_timeout)


def chrome(url, *, foreground=False, **options):
    if "PYV8C_CHROME_SESSION" in os.environ and "profile" not in options:
        from .session import tab

        return tab(url, foreground)
    return launch(os.environ["PYV8C_CHROME"], url, foreground=foreground, **options)


@contextmanager
def serve(handler):
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
        thread = threading.Thread(target=server.serve_forever, args=(0.02,), daemon=True)
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join()


def origin(server):
    return f"http://127.0.0.1:{server.server_port}"


def capture(url, state, *, foreground=False, timeout=15):
    with chrome(url, foreground=foreground):
        if not state["event"].wait(timeout):
            raise TimeoutError(f"Chrome did not report results for {url}")
        with state["lock"]:
            return {"browser": os.environ["PYV8C_CHROME_VERSION"], **state["report"]}


@contextmanager
def page_at(url):
    with browser() as instance, instance.new_profile() as profile, profile.new_page() as page:
        page.goto(url, timeout=10, wait_until="load")
        yield page


def evaluate_async(page, source, *, attempts=100):
    page.evaluate(
        "window.__result = null; window.__error = null;"
        + source
        + ".then(r => window.__result = r).catch(e => window.__error = String(e && e.stack || e));"
    )
    for _ in range(attempts):
        status = page.evaluate_json("({done: window.__result !== null, error: window.__error})")
        if status["error"] is not None:
            raise RuntimeError(status["error"])
        if status["done"]:
            return page.evaluate_json("window.__result")
        time.sleep(0.05)
    raise TimeoutError("pyv8c script did not finish")


def compare_fields(expected, actual):
    diffs = []
    if expected.get("webdriver") is not False:
        diffs.append(f"chrome.webdriver: expected False, got {expected.get('webdriver')!r}")
    # Missing keys must not compare equal to a present null.
    for key in sorted((expected.keys() - {"browser", "webdriver"}) | actual.keys()):
        if key not in expected or key not in actual or expected[key] != actual[key]:
            diffs.append(
                f"{key}: chrome={expected.get(key, '<missing>')!r} pyv8c={actual.get(key, '<missing>')!r}"
            )
    return report(expected, actual, diffs)


def report(expected, actual, diffs, **metadata):
    return {"chrome": expected, "pyv8c": actual, "diffs": diffs, "passed": not diffs, **metadata}


def compare(path, a, b, diffs, *, tolerance=None):
    if tolerance and tolerance(path, a, b):
        return
    if type(a) is not type(b):
        diffs.append({"path": path, "chrome": a, "pyv8c": b})
    elif isinstance(a, dict):
        if set(a) != set(b):
            diffs.append({"path": path, "chrome": sorted(a), "pyv8c": sorted(b)})
            return
        for k in a:
            compare(f"{path}.{k}" if path else k, a[k], b[k], diffs, tolerance=tolerance)
    elif isinstance(a, list):
        if len(a) != len(b):
            diffs.append({"path": path, "chrome": a, "pyv8c": b})
            return
        for i, (x, y) in enumerate(zip(a, b, strict=True)):
            compare(f"{path}[{i}]", x, y, diffs, tolerance=tolerance)
    elif a != b:
        diffs.append({"path": path, "chrome": a, "pyv8c": b})


def compare_html(html, *, foreground=False, synchronous=False, tolerance=None):
    done = threading.Event()
    result = {}

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            data = html.encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def do_POST(self):
            result["data"] = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            self.send_response(204)
            self.end_headers()
            done.set()

    with serve(Handler) as server:
        url = origin(server) + "/"
        with chrome(url + "?chrome", foreground=foreground, sized=False):
            if not done.wait(30):
                raise TimeoutError("Chrome did not report back")
            expected = result["data"]
            assert "error" not in expected, expected["error"]
            webdriver = expected.pop("webdriver")
            assert webdriver is False
        with page_at(url) as page:
            source = "window.__runProbe()"
            actual = page.evaluate_json(source) if synchronous else evaluate_async(page, source)
    diffs = []
    compare("", expected, actual, diffs, tolerance=tolerance)
    return report(
        {"browser": os.environ["PYV8C_CHROME_VERSION"], "webdriver": webdriver, **expected},
        actual,
        diffs,
    )


@contextmanager
def playwright_browser(executable, version):
    from playwright.sync_api import sync_playwright

    with sync_playwright() as pw:
        instance = pw.chromium.launch(executable_path=str(executable))
        try:
            if instance.version != version:
                raise ValueError(f"expected Chrome {version}, got {instance.version}")
            yield instance
        finally:
            instance.close()
