"""Compare WAPI-1 behavior against real headed local Chrome (zero CDP / zero automation).

Launches /Applications/Google Chrome.app/Contents/MacOS/Google Chrome directly with a
temporary profile and no remote debugging port, no headless flag, no --enable-automation,
and no Playwright. Both Chrome and pyv8c load the exact same local loopback fixture page
with same-origin, sandboxed, and quirks-mode iframes and evaluate the exact same checks.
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

from pyv8c import Browser

CHROME_CANDIDATES = (
    Path("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
    Path("/Applications/Google Chrome Canary.app/Contents/MacOS/Google Chrome Canary"),
)

WAPI1_SCRIPT = """(() => {
  const out = {};
  out.winOrigin = window.origin;
  out.secure = window.isSecureContext;
  window.name = "cmp-win";
  out.winName = window.name;
  out.locSame = window.location === document.location;
  out.histSame = window.history === window.history;
  out.loc = {
    href: location.href,
    origin: location.origin,
    protocol: location.protocol,
    host: location.host,
    hostname: location.hostname,
    port: location.port,
    pathname: location.pathname,
    search: location.search,
    hash: location.hash,
    str: location.toString(),
  };
  location.hash = "updated";
  out.afterHash = [location.hash, location.href, document.URL, document.documentURI];
  out.histLen = history.length;
  out.histState = history.state;
  out.scrollDefault = history.scrollRestoration;
  history.scrollRestoration = "manual";
  out.scrollManual = history.scrollRestoration;
  let scrollErr = "none";
  try { history.scrollRestoration = "invalid-mode"; } catch (e) { scrollErr = e.name; }
  out.scrollInvalid = [scrollErr, history.scrollRestoration];

  out.docMeta = {
    charset: document.characterSet,
    charsetAlias: document.charset,
    inputEncoding: document.inputEncoding,
    contentType: document.contentType,
    compatMode: document.compatMode,
    scrollingIsHtml: document.scrollingElement === document.documentElement,
    domain: document.domain,
    referrer: document.referrer,
    hidden: document.hidden,
    visibilityState: document.visibilityState,
    hasFocus: document.hasFocus(),
  };
  document.dir = "RTL";
  out.docDir = [document.dir, document.documentElement.dir];
  out.sameCollections = [
    document.scripts === document.scripts,
    document.forms === document.forms,
    document.images === document.images,
    document.links === document.links,
  ];
  out.colCountsBefore = [
    document.forms.length,
    document.images.length,
    document.links.length,
  ];
  document.getElementById("a2").setAttribute("href", "/now");
  out.linksAfterHref = document.links.length;

  const off = document.implementation.createHTMLDocument("off");
  out.offDoc = {
    loc: off.location,
    hidden: off.hidden,
    vis: off.visibilityState,
    focus: off.hasFocus(),
    compat: off.compatMode,
    domain: off.domain,
    referrer: off.referrer,
  };

  const same = document.getElementById("same");
  out.sameFrame = {
    locSame: same.contentWindow.location === same.contentDocument.location,
    origin: same.contentWindow.origin,
    secure: same.contentWindow.isSecureContext,
    referrer: same.contentDocument.referrer,
    domain: same.contentDocument.domain,
  };
  const sb = document.getElementById("sandboxed");
  let sbCrossErr = "none";
  try { void sb.contentWindow.origin; } catch (e) { sbCrossErr = e.name; }
  out.sbCrossErr = sbCrossErr;
  const quirks = document.getElementById("quirks");
  out.quirks = {
    compatMode: quirks.contentDocument.compatMode,
    scrollingIsBody: quirks.contentDocument.scrollingElement === quirks.contentDocument.body,
  };

  const norm = document.createElement("div");
  norm.appendChild(document.createTextNode("a"));
  norm.appendChild(document.createTextNode(""));
  norm.appendChild(document.createTextNode("b"));
  norm.normalize();
  out.norm = [norm.childNodes.length, norm.firstChild.data];

  const eq1 = document.createElement("div");
  eq1.setAttribute("a", "1");
  eq1.setAttribute("b", "2");
  eq1.textContent = "x";
  const eq2 = document.createElement("div");
  eq2.setAttribute("b", "2");
  eq2.setAttribute("a", "1");
  eq2.textContent = "x";
  out.equal = [eq1.isEqualNode(eq2), eq1.isEqualNode(null), eq1.isEqualNode(document.createElement("span"))];

  const box = document.getElementById("box");
  const form = document.getElementById("f1");
  out.cmp = [
    box.compareDocumentPosition(box),
    document.body.compareDocumentPosition(box),
    box.compareDocumentPosition(document.body),
    box.compareDocumentPosition(form),
    form.compareDocumentPosition(box),
    (box.compareDocumentPosition(eq1) & 1) === 1,
  ];

  const xmlEl = document.createElementNS("urn:example", "ex:root");
  xmlEl.setAttributeNS("http://www.w3.org/2000/xmlns/", "xmlns", "urn:def");
  xmlEl.setAttributeNS("http://www.w3.org/2000/xmlns/", "xmlns:foo", "urn:foo");
  out.ns = [
    xmlEl.lookupNamespaceURI("ex"),
    xmlEl.lookupNamespaceURI("foo"),
    xmlEl.lookupNamespaceURI(null),
    xmlEl.lookupPrefix("urn:foo"),
    xmlEl.isDefaultNamespace("urn:example"),
    xmlEl.isDefaultNamespace("urn:def"),
  ];

  out.classSame = box.classList === box.classList;
  box.classList.add("gamma", "alpha");
  out.classAfterAdd = [
    box.classList.length,
    box.classList.value,
    box.classList[0],
    box.classList.item(2),
    box.classList.contains(""),
    box.classList.contains("a b"),
  ];
  out.classIter = [...box.classList];
  out.classToggle = [box.classList.toggle("beta"), box.classList.toggle("beta", false), box.classList.toggle("delta", true)];
  out.classReplace = [box.classList.replace("missing", "z"), box.classList.replace("alpha", "omega")];
  box.classList.remove("gamma");
  out.classToString = box.classList.toString();
  box.classList = "one two";
  out.classPutForwards = box.getAttribute("class");
  out.classErrors = [];
  for (const fn of [
    () => box.classList.add(""),
    () => box.classList.add("a b"),
    () => box.classList.supports("x"),
  ]) {
    try { fn(); out.classErrors.push("ok"); } catch (e) { out.classErrors.push(e.name); }
  }

  out.dataSame = box.dataset === box.dataset;
  out.dataInit = [box.dataset.userId, "userId" in box.dataset, Object.keys(box.dataset)];
  box.dataset.newKey = "val";
  box.dataset.nullVal = null;
  box.dataset[0] = "zero";
  out.dataAttr = [box.getAttribute("data-new-key"), box.getAttribute("data-null-val"), box.dataset[0]];
  delete box.dataset.userId;
  out.dataDeleted = ["userId" in box.dataset, box.hasAttribute("data-user-id")];
  out.dataErrors = [];
  for (const fn of [
    () => { box.dataset["bad-a"] = "1"; },
    () => { box.dataset["bad key"] = "1"; },
  ]) {
    try { fn(); out.dataErrors.push("ok"); } catch (e) { out.dataErrors.push(e.name); }
  }

  const names = box.getAttributeNames();
  names.push("mutated");
  out.attrNamesMutable = names.includes("mutated") && !box.getAttributeNames().includes("mutated");
  box.setAttributeNS("urn:ns", "p:item", "v1");
  out.nsAttrs = [
    box.hasAttributeNS("urn:ns", "item"),
    box.getAttributeNS("urn:ns", "item"),
    box.getAttribute("p:item"),
  ];
  box.removeAttributeNS("urn:ns", "item");
  out.nsRemoved = box.hasAttributeNS("urn:ns", "item");

  const host = document.createElement("div");
  host.innerHTML = "<p>a &amp; b<br><p>second</p><script>window.__innerScriptRan = true;</script>";
  out.innerScriptRan = Boolean(window.__innerScriptRan);
  out.innerHtml = host.innerHTML;
  const span = document.createElement("span");
  host.firstChild.insertAdjacentElement("beforebegin", span);
  host.firstChild.insertAdjacentText("afterend", "txt");
  host.firstChild.insertAdjacentHTML("beforeend", "<b>bold</b>");
  out.adjacent = host.innerHTML;
  host.firstChild.outerHTML = "<em>replaced</em>";
  out.outer = host.innerHTML;
  host.innerHTML = null;
  out.innerCleared = host.innerHTML;
  host.innerHTML = undefined;
  out.innerUndefined = host.innerHTML;
  try { document.documentElement.outerHTML = "<x></x>"; out.outerDocErr = "ok"; } catch (e) { out.outerDocErr = e.name; }

  box.title = "tip";
  box.lang = "en";
  box.dir = "AUTO";
  out.htmlAttrs = [box.title, box.lang, box.dir];

  out.illegal = [];
  for (const fn of [
    () => Object.getOwnPropertyDescriptor(window.location, "href").get.call({}),
    () => Object.getOwnPropertyDescriptor(History.prototype, "length").get.call({}),
    () => DOMTokenList.prototype.contains.call({}, "a"),
    () => Element.prototype.getAttributeNames.call({}),
  ]) {
    try { fn(); out.illegal.push("ok"); } catch (e) { out.illegal.push(e.name); }
  }

  const oldSameDoc = same.contentDocument;
  const oldSameLoc = same.contentWindow.location;
  same.remove();
  out.retiredDoc = [oldSameDoc.location, oldSameDoc.hidden, oldSameDoc.hasFocus(), oldSameLoc.href, oldSameLoc.origin];
  return out;
})()"""

BASE_BODY = (
    "<!doctype html><html><head><title>WAPI1</title></head><body>"
    "<div id='box' class='alpha beta' data-user-id='42'>hi</div>"
    "<form id='f1'></form><img id='i1' src='about:blank'>"
    "<a id='a1' href='/dest'>go</a><a id='a2'>nohref</a>"
    "<iframe id='same' src='/child'></iframe>"
    "<iframe id='sandboxed' sandbox='allow-scripts' src='/child'></iframe>"
    "<iframe id='quirks' src='/quirks'></iframe>"
)


def find_chrome() -> Path:
    for candidate in CHROME_CANDIDATES:
        if candidate.is_file():
            return candidate
    raise FileNotFoundError("Local Google Chrome binary not found")


def start_server():
    state: dict = {"report": None, "event": threading.Event(), "lock": threading.Lock()}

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
            state["event"].set()
            self.send_response(204)
            self.end_headers()

        def do_GET(self):
            if self.path.startswith("/page-chrome"):
                html = (
                    BASE_BODY
                    + "<script>window.addEventListener('load', () => {"
                    + "  try {"
                    + "    const data = "
                    + WAPI1_SCRIPT.replace("</script>", "<\\/script>")
                    + ";"
                    + "    data.webdriver = navigator.webdriver;"
                    + "    fetch('/report', {method: 'POST', headers: {'Content-Type': 'application/json'}, body: JSON.stringify(data)});"
                    + "  } catch (err) {"
                    + "    fetch('/report', {method: 'POST', headers: {'Content-Type': 'application/json'}, body: JSON.stringify({fatal: String(err), stack: err && err.stack})});"
                    + "  }"
                    + "});</script></body></html>"
                )
                body = html.encode("utf-8")
            elif self.path.startswith("/page"):
                body = (BASE_BODY + "</body></html>").encode("utf-8")
            elif self.path == "/child":
                body = b"<!doctype html><html><body><p>child</p></body></html>"
            elif self.path == "/quirks":
                body = b"<html><body><p>quirks</p></body></html>"
            else:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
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
    profile_dir = Path(tempfile.mkdtemp(prefix="pyv8c-wapi1-chrome-"))
    state["event"].clear()
    with state["lock"]:
        state["report"] = None
    proc = subprocess.Popen(
        [
            str(chrome),
            f"--user-data-dir={profile_dir}",
            "--no-first-run",
            "--no-default-browser-check",
            "--window-size=1024,720",
            f"{base}/page-chrome?a=1#init",
        ],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        assert state["event"].wait(15), "Chrome did not post WAPI-1 report"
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


def run_pyv8c(base: str) -> dict:
    with Browser() as browser:
        with browser.new_profile() as profile:
            with profile.new_page() as page:
                page.goto(base + "/page?a=1#init", timeout=10, wait_until="load")
                return page.evaluate_json(WAPI1_SCRIPT)


def main() -> int:
    server, thread, base, state = start_server()
    try:
        chrome = run_chrome(base, state)
        pyv8c = run_pyv8c(base)
    finally:
        server.shutdown()
        server.server_close()
        thread.join()

    # Normalize the Chrome-vs-pyv8c URL path suffix (/page-chrome vs /page) for exact comparison.
    def norm(obj):
        if isinstance(obj, str):
            return obj.replace("/page-chrome", "/page")
        if isinstance(obj, list):
            return [norm(x) for x in obj]
        if isinstance(obj, dict):
            return {k: norm(v) for k, v in obj.items()}
        return obj

    chrome_norm = norm(chrome)
    diffs: list[str] = []
    if chrome.get("webdriver") is not False:
        diffs.append(f"chrome.webdriver: expected False, got {chrome.get('webdriver')!r}")
    for key in sorted(pyv8c.keys()):
        if chrome_norm.get(key) != pyv8c.get(key):
            diffs.append(f"{key}: chrome={chrome_norm.get(key)!r} pyv8c={pyv8c.get(key)!r}")

    report = {"chrome": chrome, "pyv8c": pyv8c, "diffs": diffs, "passed": not diffs}
    print(json.dumps(report, ensure_ascii=False, indent=2))
    return 0 if not diffs else 1


if __name__ == "__main__":
    sys.exit(main())
