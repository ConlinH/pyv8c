"""Serial DevTools requests to a private, temporary Chrome for Testing process."""

import json
import time
from contextlib import contextmanager
from pathlib import Path
from tempfile import TemporaryDirectory

from . import session


class Browser:
    def __init__(self, socket):
        self.socket = socket
        self.sequence = 0

    def call(self, method, *, target=None, **params):
        self.sequence += 1
        request = {"id": self.sequence, "method": method, "params": params}
        if target:
            request["sessionId"] = target
        self.socket.send(json.dumps(request))
        deadline = time.monotonic() + 30
        # A fast navigation can finish before the command response. Match the
        # document's loader, not just the next load event (e.g. an iframe).
        loaded = set()
        response = None
        while True:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError(method)
            msg = json.loads(self.socket.recv(timeout=remaining))
            if msg.get("id") == self.sequence:
                if "error" in msg:
                    raise RuntimeError(f"{method}: {msg['error']}")
                response = msg["result"]
                if method != "Page.navigate":
                    return response
                if response.get("errorText") or not response.get("loaderId"):
                    raise RuntimeError(f"Navigation failed: {response}")
            elif target and msg.get("sessionId") == target:
                event = msg.get("method")
                if event in ("Inspector.targetCrashed", "Inspector.detached"):
                    raise RuntimeError(f"{method}: {event}")
                if event == "Page.lifecycleEvent" and msg["params"]["name"] == "load":
                    loaded.add((msg["params"]["frameId"], msg["params"]["loaderId"]))
            if response and (response["frameId"], response["loaderId"]) in loaded:
                return response

    @contextmanager
    def page(self):
        context = self.call("Target.createBrowserContext", disposeOnDetach=True)["browserContextId"]
        try:
            tab = self.call("Target.createTarget", url="about:blank", browserContextId=context)
            target = self.call("Target.attachToTarget", targetId=tab["targetId"], flatten=True)[
                "sessionId"
            ]
            self.call("Page.enable", target=target)
            self.call("Page.setLifecycleEventsEnabled", target=target, enabled=True)
            self.call(
                "Emulation.setDeviceMetricsOverride",
                target=target,
                width=1280,
                height=720,
                deviceScaleFactor=1,
                mobile=False,
            )
            yield Page(self, target)
        finally:
            self.call("Target.disposeBrowserContext", browserContextId=context)


class Page:
    def __init__(self, browser, target):
        self.browser = browser
        self.target = target

    def goto(self, url):
        self.browser.call("Page.navigate", target=self.target, url=url)

    def evaluate(self, expression):
        reply = self.browser.call(
            "Runtime.evaluate", target=self.target, expression=expression, returnByValue=True
        )
        if "exceptionDetails" in reply:
            raise RuntimeError(reply["exceptionDetails"])
        return reply["result"].get("value")


@contextmanager
def browser(executable, version):
    from websockets.sync.client import connect

    with TemporaryDirectory(prefix="pyv8c-cdp-") as directory:
        marker = Path(directory) / "DevToolsActivePort"

        endpoint = None

        def ready(delay):
            nonlocal endpoint
            # On Windows the file can exist while Chrome still holds the
            # exclusive write handle. Stay within the original startup budget.
            try:
                lines = marker.read_text(encoding="ascii").splitlines()
            except (FileNotFoundError, PermissionError):
                lines = []
            if len(lines) == 2 and lines[0].isdigit() and lines[1].startswith("/devtools/browser/"):
                endpoint = lines
                return True
            time.sleep(min(0.02, delay))
            return False

        # Match offline IDL exposure collection. CfT field trials otherwise
        # change the available interfaces for the same build.
        flags = (
            "--headless",
            "--disable-field-trial-config",
            "--disable-background-networking",
            "--disable-component-update",
            "--remote-debugging-address=127.0.0.1",
            "--remote-debugging-port=0",
        )
        with session.checked_launch(
            executable, "about:blank", directory, ready, extra_args=flags
        ) as proc:
            if endpoint is None:
                raise session.StartupError("Missing private DevTools endpoint")
            port, path = endpoint
            with connect(
                f"ws://127.0.0.1:{int(port)}{path}",
                proxy=None,
                compression=None,
                open_timeout=10,
                close_timeout=2,
                max_size=16 * 1024 * 1024,
            ) as socket:
                client = Browser(socket)
                try:
                    actual = client.call("Browser.getVersion")["product"].split("/")[-1]
                    if actual != version:
                        raise session.StartupError(f"expected Chrome {version}, got {actual}")
                    yield client
                finally:
                    client.call("Browser.close")
                    proc.wait(timeout=5)
