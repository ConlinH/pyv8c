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
        # Read VS_FIXEDFILEINFO directly. Running chrome.exe --version opens a window.
        import ctypes
        from ctypes import wintypes

        version = ctypes.WinDLL("version", use_last_error=True)
        size = version.GetFileVersionInfoSizeW(str(path), None)
        if not size:
            raise ctypes.WinError(ctypes.get_last_error())
        buf = ctypes.create_string_buffer(size)
        info = ctypes.POINTER(wintypes.DWORD)()
        length = wintypes.UINT()
        if not version.GetFileVersionInfoW(str(path), 0, size, buf) or not version.VerQueryValueW(
            buf, "\\", ctypes.byref(info), ctypes.byref(length)
        ):
            raise ctypes.WinError(ctypes.get_last_error())
        if length.value < 24 or info[0] != 0xFEEF04BD:
            raise ValueError(f"Invalid version resource in {path}")
        return ".".join(str(n) for word in info[4:6] for n in (word >> 16, word & 65535))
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
        except BaseException:
            # A headless session that failed before Browser.close has no window
            # to accept WM_CLOSE. Stop only the process created above.
            if "--headless" in extra_args and proc.poll() is None:
                proc.terminate()
                proc.wait(timeout=close_timeout)
            raise
        finally:
            _close(proc, timeout=close_timeout)


def chrome(url, *, foreground=False, **options):
    if "PYV8C_CHROME_SESSION" in os.environ and "profile" not in options:
        from .session import tab

        return tab(url, foreground)
    return launch(os.environ["PYV8C_CHROME"], url, foreground=foreground, **options)


class OriginUnavailable(Exception):
    """A recorded loopback address is no longer free. Never reuse another listener."""


class Trial:
    """One isolated host run, either observing Chrome here or replaying its exact result."""

    def __init__(self, reference=None):
        self.reference = reference
        self.ports = []
        self.observed = False

    @contextmanager
    def serve(self, handler):
        port = self.reference["ports"][len(self.ports)] if self.reference else 0
        with serve(handler, port) as server:
            self.ports.append(server.server_port)
            yield server

    def observe(self, capture, *args, **kwargs):
        if self.observed:
            raise RuntimeError("Each scenario requires exactly one reference")
        self.observed = True
        if self.reference is not None:
            if self.ports != self.reference["ports"]:
                raise ValueError("Reference origin count changed")
            return self.reference["value"]
        return capture(*args, **kwargs)


class LoopbackServer(ThreadingHTTPServer):
    # On Windows SO_REUSEADDR could claim a port still used by a different server.
    allow_reuse_address = sys.platform != "win32"
    allow_reuse_port = False
    # Python 3.11 defaults to 5, which overflows macOS listen backlog on parallel fetches.
    request_queue_size = 128


@contextmanager
def serve(handler, port=0):
    try:
        listener = LoopbackServer(("127.0.0.1", port), handler)
    except OSError as error:
        if port:
            raise OriginUnavailable(f"Cannot bind reference port {port}: {error}") from error
        raise
    with listener as server:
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


def compare_html(trial, html, *, foreground=False, synchronous=False, tolerance=None):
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

    with trial.serve(Handler) as server:
        url = origin(server) + "/"

        def observe():
            with chrome(url + "?chrome", foreground=foreground, sized=False):
                if not done.wait(30):
                    raise TimeoutError("Chrome did not report back")
                return {"browser": os.environ["PYV8C_CHROME_VERSION"], **result["data"]}

        reference = trial.observe(observe)
        assert "error" not in reference, reference.get("error")
        assert reference["webdriver"] is False
        expected = {k: v for k, v in reference.items() if k not in ("browser", "webdriver")}
        with page_at(url) as page:
            source = "window.__runProbe()"
            actual = page.evaluate_json(source) if synchronous else evaluate_async(page, source)
    diffs = []
    compare("", expected, actual, diffs, tolerance=tolerance)
    return report(reference, actual, diffs)
