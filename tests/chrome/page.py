"""A single load probe with custom loopback resources and an optional opaque frame."""

import json
import threading
from http.server import BaseHTTPRequestHandler

from . import fixture

HTML = "text/html; charset=utf-8"
EMPTY_PAGE = "<!doctype html><html><head><meta charset='utf-8'></head><body>"


class PageHandler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def respond(self, data, mime=HTML, headers=()):
        self.send_response(200)
        self.send_header("Content-Type", mime)
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(data)))
        for name, value in headers:
            self.send_header(name, value)
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        if self.path.split("?", 1)[0] == "/page":
            self.respond(self.server.html, headers=self.server.page_headers)
        elif self.path == "/opaque" and self.server.allow_opaque:
            with self.server.state["lock"]:
                data = json.dumps(self.server.state["opaque"]).encode()
            self.respond(data, "application/json")
        else:
            self.send_error(404)

    def do_POST(self):
        if self.path == "/report":
            key = "report"
        elif self.path == "/opaque" and self.server.allow_opaque:
            key = "opaque"
        else:
            self.send_error(404)
            return
        payload = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        state = self.server.state
        with state["lock"]:
            state[key] = payload
        self.send_response(204)
        if key == "opaque":
            self.send_header("Access-Control-Allow-Origin", "*")
        self.end_headers()
        if key == "report":
            state["event"].set()


def run_probe(
    trial,
    script,
    handler,
    *,
    body=EMPTY_PAGE,
    suffix="",
    foreground=False,
    page_headers=(),
    timeout=15,
    attempts=100,
    synchronous=False,
    after_script="",
    after_host=None,
):
    state = {"report": None, "opaque": None, "event": threading.Event(), "lock": threading.Lock()}
    with trial.serve(handler) as server:
        base = fixture.origin(server)
        url = base + "/page" + suffix
        server.state = state
        server.page_headers = page_headers
        server.allow_opaque = "__BASE__" in script
        source = script.replace("__BASE__", base)
        # Standalone Chrome posts its observation. The wheel runs the same expression
        # via the Page API at the same URL, without the reporting script.
        probe = source.replace("</script>", r"<\/script>")
        report = f"""<script>
window.addEventListener("load", () => setTimeout(async () => {{
    const send = data => fetch("/report",{{method:"POST",headers:{{"Content-Type":"application/json"}}, body:JSON.stringify(data)}});
    try {{
        const data = {"" if synchronous else "await "}{probe};
        {after_script}
        data.webdriver=navigator.webdriver;
        await send(data);
    }} catch(error) {{
        await send({{fatal:String(error),stack:error && error.stack}});
    }}
}}, 0));
</script>"""
        server.html = (body + report + "</body></html>").encode()
        expected = trial.observe(
            fixture.capture, url, state, foreground=foreground, timeout=timeout
        )
        server.html = (body + "</body></html>").encode()
        with state["lock"]:
            state["opaque"] = None
        with fixture.page_at(url) as page:
            actual = (
                page.evaluate_json(source)
                if synchronous
                else fixture.evaluate_async(page, source, attempts=attempts)
            )
            if after_host:
                after_host(page, actual)
    return fixture.compare_fields(expected, actual)
