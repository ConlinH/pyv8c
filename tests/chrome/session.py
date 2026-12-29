"""Reuse a directly launched Chrome without a debugging port or page instrumentation."""

import json
import os
import secrets
import threading
import time
from contextlib import contextmanager
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler
from pathlib import Path
from queue import Queue
from tempfile import TemporaryDirectory
from urllib.parse import urlsplit

from . import fixture

# A local controller opens a fresh top-level tab per probe. Keep it out of the
# opener chain, history and referrer. Only the controller origin can open tabs.
_CONTROLLER = b"""<!doctype html><meta name=referrer content=no-referrer>
<title>pyv8c local tests</title><script>
(async () => {
  let tab, error = '';
  for (;;) {
    const next = await fetch('next', {method: 'POST', body: error});
    if (next.status === 204) return;
    const {url, foreground} = await next.json();
    error = '';
    try {
      if (url) {
        tab = open('about:blank', '_blank');
        if (!tab) throw Error('Chrome blocked the test tab');
        if (foreground) {
          // Establish the starting conditions on the empty tab, before loading the probe.
          tab.focus();
          await new Promise(resolve => {
            function ready() {
              if (!tab.document.hidden && tab.document.hasFocus()) resolve();
            }
            tab.addEventListener('focus', ready);
            tab.document.addEventListener('visibilitychange', ready);
            ready();
          });
        }
        tab.opener = null;
        tab.location.replace(url);
      } else {
        tab.close();
        tab = null;
        // Cookies, including HttpOnly cookies, are shared across loopback ports.
        const cleared = await fetch('clear', {method: 'POST'});
        if (!cleared.ok) throw Error('Failed to clear test cookies');
      }
    } catch (e) { error = String(e); }
  }
})();
</script>"""


class StartupError(RuntimeError):
    """The browser could not execute the loopback controller."""


def _preflight(process, ready, log):
    deadline = time.monotonic() + 15
    while True:
        started = ready(min(0.1, max(0, deadline - time.monotonic())))
        if log.is_file():
            with log.open("rb") as stream:
                if b"Sandbox cannot access executable" in stream.read(65536):
                    raise StartupError(
                        f"Chrome sandbox cannot read/execute {process.args[0]}. "
                        "Use an accessible installation of the same version."
                    )
        if process.poll() is not None:
            raise StartupError(f"Chrome exited during startup ({process.returncode})")
        if started:
            return
        if time.monotonic() >= deadline:
            raise StartupError("Chrome controller did not answer on 127.0.0.1 within 15s")


@contextmanager
def checked_launch(executable, url, profile, ready, *, foreground=False, extra_args=()):
    log = Path(profile) / "startup.log"
    diagnostics = ("--enable-logging", f"--log-file={log}") if os.name == "nt" else ()
    with fixture.launch(
        executable,
        url,
        profile=profile,
        foreground=foreground,
        extra_args=(*extra_args, *diagnostics),
    ) as process:
        _preflight(process, ready, log)
        yield process


@contextmanager
def standalone(executable, *, foreground):
    token = "/" + secrets.token_urlsafe(24) + "/"
    commands = Queue()
    ready = threading.Event()
    error = ""

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            if self.path != token:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.end_headers()
            self.wfile.write(_CONTROLLER)

        def do_POST(self):
            nonlocal error
            body = self.rfile.read(int(self.headers.get("Content-Length", "0"))).decode()
            if self.path == token + "next":
                error = body
                ready.set()
                command = commands.get()
                if command is not None:
                    self.send_response(200)
                    self.end_headers()
                    self.wfile.write(command.encode())
                    return
            elif self.path == token + "clear":
                self.send_response(204)
                self.send_header("Clear-Site-Data", '"cookies"')
                self.end_headers()
                return
            elif self.path == token + "command" and "Origin" not in self.headers:
                url = json.loads(body)["url"]
                if url and not url.startswith("http://127.0.0.1:"):
                    self.send_error(400)
                    return
                ready.clear()
                commands.put(body)
                if not ready.wait(5) or error:
                    self.send_error(500, error or "Chrome tab did not respond")
                    return
            else:
                self.send_error(404)
                return
            self.send_response(204)
            self.end_headers()

    with fixture.serve(Handler) as server, TemporaryDirectory(prefix="pyv8c-suite-") as profile:
        origin = fixture.origin(server)
        default = Path(profile) / "Default"
        default.mkdir()
        exceptions = {origin + ",*": {"setting": 1}}
        prefs = {"profile": {"content_settings": {"exceptions": {"popups": exceptions}}}}
        (default / "Preferences").write_text(json.dumps(prefs), encoding="utf8")
        with checked_launch(executable, origin + token, profile, ready.wait, foreground=foreground):
            try:
                yield origin + token + "command"
            finally:
                commands.put(None)


def _command(url, foreground=False):
    target = urlsplit(os.environ["PYV8C_CHROME_SESSION"])
    client = HTTPConnection(target.hostname, target.port, timeout=6)
    try:
        client.request("POST", target.path, body=json.dumps(dict(url=url, foreground=foreground)))
        response = client.getresponse()
        if response.status != 204:
            raise RuntimeError(response.reason)
    finally:
        client.close()


@contextmanager
def tab(url, foreground):
    _command(url, foreground)
    try:
        yield
    finally:
        _command("")
