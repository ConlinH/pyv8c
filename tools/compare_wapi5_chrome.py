"""Compare WAPI-5 behavior against real headed local Chrome (zero CDP / zero automation).

Launches /Applications/Google Chrome.app/Contents/MacOS/Google Chrome directly with a
temporary profile and no remote debugging port, no headless flag, no --enable-automation,
and no Playwright. Both Chrome and pyv8c load the exact same local loopback fixture page
and compare NamedNodeMap/Attr, FileList/HTMLInputElement.files, MessageEvent,
BroadcastChannel, structuredClone/MessagePort edge cases, and DedicatedWorker
importScripts/fetch/BroadcastChannel/ErrorEvent behavior.
"""

from __future__ import annotations

import json
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from pyv8c import Browser

CHROME_CANDIDATES = (
    Path("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
    Path("/Applications/Google Chrome Canary.app/Contents/MacOS/Google Chrome Canary"),
)

WORKER_IMP = """
self.log = [];
const res = {};
res.empty = importScripts();
try { importScripts("/side.js", "http://[invalid"); res.badUrl = "ok"; } catch (e) { res.badUrl = e.name; }
res.afterBadUrl = self.log.slice();
try { importScripts("/a.js", "/missing.js"); res.aThenMissing = "ok"; } catch (e) { res.aThenMissing = e.name; }
res.afterAThenMissing = self.log.slice();
importScripts("/a.js", "/b.js");
try { importScripts("/throw.js", "/after.js"); res.throwImp = "ok"; } catch (e) { res.throwImp = e.name + ":" + e.message; }
res.afterThrow = self.log.slice();
const blobUrl = URL.createObjectURL(new Blob(["self.log.push('blob');"], {type:"text/javascript"}));
importScripts(blobUrl);
importScripts("data:text/javascript,self.log.push(%27data%27)%3B");
try { importScripts("/bad_mime.txt"); res.badMime = "ok"; } catch (e) { res.badMime = e.name; }
res.finalLog = self.log.slice();
(async () => {
  const f = await (await fetch("/api")).json();
  res.fetchOk = f.ok;
  const bc = new BroadcastChannel("wch");
  bc.onmessage = e => { res.bcGot = [e.data, e.origin === self.origin, e.source === null]; bc.postMessage("from-worker"); postMessage(res); };
  postMessage({ ready: true });
})();
"""

WAPI5_ASYNC = """(async () => {
  const out = {};

  // 1. NamedNodeMap & Attr
  const el = document.createElement("div");
  el.setAttribute("ID", "v1");
  el.setAttribute("length", "lenval");
  const a = el.getAttributeNode("ID");
  const attrs = el.attributes;
  const nm = {
    sameMap: el.attributes === attrs,
    sameAttr: attrs[0] === a && attrs.item(0) === a && attrs.getNamedItem("ID") === a && attrs["id"] === a,
    nonMaskingLength: typeof attrs.length === "number" && attrs.length === 2,
    getLenAttr: attrs.getNamedItem("length").value,
    inLength: "length" in attrs,
    attrProps: [a.name, a.localName, a.prefix, a.namespaceURI, a.value, a.specified, a.ownerElement === el, a.nodeType, a.nodeName, a.nodeValue, a.textContent, a.parentNode, a.childNodes.length],
  };
  a.value = "v2"; nm.afterVal = el.getAttribute("id");
  a.nodeValue = "v3"; nm.afterNodeVal = el.getAttribute("id");
  a.textContent = "v4"; nm.afterTC = el.getAttribute("id");
  el.setAttribute("id", "v5"); nm.sameAfterSetAttr = [a.value, el.getAttributeNode("id") === a];
  const el2 = document.createElement("span");
  try { el2.setAttributeNode(a); nm.inUseErr = "ok"; } catch (e) { nm.inUseErr = e.name; }
  nm.reSetSame = el.setAttributeNode(a) === a;
  const a2 = document.createAttribute("ID");
  nm.createdAttr = [a2.name, a2.value, a2.ownerElement, a2.ownerDocument === document];
  const replaced = el.setAttributeNode(a2);
  nm.replaced = [replaced === a, a.ownerElement, a.value, a2.ownerElement === el, el.getAttributeNode("id") === a2];
  try { el.removeAttributeNode(a); nm.rmMissingNodeErr = "ok"; } catch (e) { nm.rmMissingNodeErr = e.name; }
  try { attrs.removeNamedItem("nope"); nm.rmMissingItemErr = "ok"; } catch (e) { nm.rmMissingItemErr = e.name; }
  const nsA = document.createAttributeNS("http://example.com/ns", "p:foo");
  nsA.value = "nsv";
  el.setAttributeNodeNS(nsA);
  nm.ns = [
    nsA.prefix, nsA.localName, nsA.name, nsA.namespaceURI,
    attrs.getNamedItemNS("http://example.com/ns", "foo") === nsA,
    attrs.getNamedItem("p:foo") === nsA,
    attrs.removeNamedItemNS("http://example.com/ns", "foo") === nsA,
    nsA.ownerElement === null,
  ];
  const clonedA = a2.cloneNode();
  nm.cloned = [clonedA !== a2, clonedA.ownerElement === null, clonedA.name, clonedA.value];
  try { document.createAttribute("a b"); nm.badCreate = "ok"; } catch (e) { nm.badCreate = e.name; }
  nm.iter = Array.from(attrs).map(x => x.name);
  out.namedNodeMap = nm;

  // 2. FileList & input.files
  const ti = document.createElement("input");
  const fi = document.createElement("input"); fi.type = "file";
  const fl1 = fi.files;
  let setNullErr = "ok", setObjErr = "ok";
  try { fi.files = null; } catch (e) { setNullErr = e.name; }
  try { fi.files = {}; } catch (e) { setObjErr = e.name; }
  fi.type = "text";
  const filesWhenText = fi.files;
  fi.type = "file";
  const fl2 = fi.files;
  out.fileList = {
    textInputFiles: ti.files,
    isFileList: fl1 instanceof FileList,
    sameObj: fi.files === fl2,
    sameAfterToggle: fl1 === fl2,
    lenAndItem: [fl1.length, fl1.item(0), fl1[0], Array.from(fl1).length],
    setNullErr, setObjErr, filesWhenText,
  };

  // 3. MessageEvent
  const mc = new MessageChannel();
  const meDef = new MessageEvent("message");
  const pArr = [mc.port1];
  const me = new MessageEvent("msg", { data: { k: 1 }, origin: "https://a.test", lastEventId: "42", source: window, ports: pArr });
  let badSrc = "ok", badPort = "ok";
  try { new MessageEvent("m", { source: el }); } catch (e) { badSrc = e.name; }
  try { new MessageEvent("m", { ports: [{}] }); } catch (e) { badPort = e.name; }
  meDef.initMessageEvent("m2", true, true, "hi", "https://b.test", "9", mc.port2, [mc.port1]);
  const emptyEv = new MessageEvent("x");
  out.messageEvent = {
    def: [meDef.type, meDef.bubbles, meDef.cancelable, meDef.data, meDef.origin, meDef.lastEventId, meDef.source === mc.port2, meDef.ports.length, Object.isFrozen(meDef.ports)],
    initEmpty: [emptyEv.data, emptyEv.origin, emptyEv.lastEventId, emptyEv.source, emptyEv.ports.length, Object.isFrozen(emptyEv.ports), emptyEv.ports === emptyEv.ports, emptyEv.isTrusted],
    ctor: [me.type, me.data.k, me.origin, me.lastEventId, me.source === window, me.ports !== pArr, me.ports[0] === mc.port1, Object.isFrozen(me.ports)],
    badSrc, badPort,
  };

  // 4. BroadcastChannel + opaque
  const bc1 = new BroadcastChannel("demo");
  const bc2 = new BroadcastChannel("demo");
  const bcOther = new BroadcastChannel("other");
  const bcGot = [];
  bc1.onmessage = e => bcGot.push(["bc1", e.data]);
  bcOther.onmessage = e => bcGot.push(["other", e.data]);
  const bcP = new Promise(r => bc2.onmessage = e => r([e.data, e.origin === location.origin, e.source === null, e.lastEventId, e.ports.length, Object.isFrozen(e.ports), e.isTrusted]));
  bc1.postMessage({ n: 7 });
  const bc2Msg = await bcP;
  bc1.close();
  bc1.close();
  let closedPost = "ok";
  try { bc1.postMessage("x"); } catch (e) { closedPost = e.name; }
  const opFrame = document.createElement("iframe");
  opFrame.setAttribute("sandbox", "allow-scripts");
  opFrame.srcdoc = `<script>(async()=>{
    const a = new BroadcastChannel("op"); const b = new BroadcastChannel("op");
    let got = false; b.onmessage = () => { got = true; };
    a.postMessage(1);
    await new Promise(r => setTimeout(r, 80));
    await fetch(location.origin === "null" ? "__BASE__/opaque" : "/opaque", { method: "POST", body: JSON.stringify({ origin: window.origin, opaqueSelfDelivered: got }) });
  })();<\\/script>`;
  document.body.appendChild(opFrame);
  let opRes = null;
  for (let i = 0; i < 60; i++) {
    opRes = await (await fetch("/opaque")).json();
    if (opRes) break;
    await new Promise(r => setTimeout(r, 25));
  }
  out.broadcast = { name: bc1.name, isET: bc1 instanceof EventTarget, bc2Msg, bcGot, closedPost, opRes };
  bc2.close(); bcOther.close();

  // 5. structuredClone & MessagePort edge cases + cross-realm
  const ab = new ArrayBuffer(8);
  const mc2 = new MessageChannel();
  let fnCloneErr = "ok", dupPortErr = "ok", badTrErr = "ok", selfPortErr = "ok", peerPortErr = "ok";
  try { structuredClone({ fn: () => {} }, { transfer: [ab, mc2.port1] }); } catch (e) { fnCloneErr = e.name; }
  const abAliveAfterFn = ab.byteLength;
  try { structuredClone(mc2.port1, { transfer: [mc2.port1, mc2.port1] }); } catch (e) { dupPortErr = e.name; }
  try { structuredClone(ab, { transfer: [ab, {}] }); } catch (e) { badTrErr = e.name; }
  try { mc2.port1.postMessage("x", [mc2.port1]); } catch (e) { selfPortErr = e.name; }
  try { mc2.port1.postMessage("x", [mc2.port2]); } catch (e) { peerPortErr = e.name; }
  const ifr = document.createElement("iframe");
  document.body.appendChild(ifr);
  const mc3 = new MessageChannel();
  const ab2 = new ArrayBuffer(4);
  const cr = ifr.contentWindow.structuredClone({ ab: ab2, b: new Blob(["x"]), p: mc3.port1 }, { transfer: [ab2, mc3.port1] });
  out.clone = {
    fnCloneErr, abAliveAfterFn, dupPortErr, badTrErr, selfPortErr, peerPortErr,
    crossRealm: [
      cr instanceof ifr.contentWindow.Object,
      cr.ab instanceof ifr.contentWindow.ArrayBuffer,
      cr.b instanceof ifr.contentWindow.Blob,
      cr.p instanceof ifr.contentWindow.MessagePort,
      ab2.byteLength === 0,
    ],
  };

  // 6. Worker importScripts + fetch + BroadcastChannel + errors
  const wbc = new BroadcastChannel("wch");
  const wbcBack = new Promise(r => wbc.onmessage = e => r(e.data));
  const wRes = await new Promise(resolve => {
    const w = new Worker("/w_imp.js");
    w.onmessage = e => {
      if (e.data && e.data.ready) wbc.postMessage("to-worker");
      else { w.terminate(); resolve(e.data); }
    };
  });
  wRes.bcBack = await wbcBack;
  wbc.close();
  const wErr = await new Promise(resolve => {
    const w = new Worker("/w_err.js");
    w.onerror = e => { w.terminate(); resolve([e instanceof ErrorEvent, e.type, e.message, e.filename.split("/").pop(), e.lineno, e.colno]); };
  });
  const wHandled = await new Promise(resolve => {
    const w = new Worker("/w_err_handled.js");
    let parentErr = false;
    w.onerror = () => { parentErr = true; };
    w.onmessage = e => { w.terminate(); resolve([e.data, parentErr]); };
  });
  out.worker = { wRes, wErr, wHandled };
  return out;
})()"""

BASE_HTML = "<!doctype html><html><head><meta charset='utf-8'></head><body>"


def find_chrome() -> Path:
    for candidate in CHROME_CANDIDATES:
        if candidate.is_file():
            return candidate
    raise FileNotFoundError("Local Google Chrome binary not found")


def start_server():
    state: dict = {
        "report": None,
        "opaque": None,
        "event": threading.Event(),
        "lock": threading.Lock(),
    }

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            length = int(self.headers.get("Content-Length", "0"))
            payload = json.loads(self.rfile.read(length).decode("utf-8"))
            if self.path == "/opaque":
                with state["lock"]:
                    state["opaque"] = payload
                self.send_response(204)
                self.send_header("Access-Control-Allow-Origin", "*")
                self.end_headers()
                return
            if self.path != "/report":
                self.send_error(404)
                return
            with state["lock"]:
                state["report"] = payload
            state["event"].set()
            self.send_response(204)
            self.end_headers()

        def do_GET(self):
            base_url = f"http://127.0.0.1:{self.server.server_port}"
            if self.path == "/opaque":
                with state["lock"]:
                    body = json.dumps(state["opaque"]).encode("utf-8")
                ctype = "application/json"
            elif self.path == "/page-chrome":
                html = (
                    BASE_HTML
                    + "<script>window.addEventListener('load', async () => {"
                    + "  try {"
                    + "    const data = await "
                    + WAPI5_ASYNC.replace("__BASE__", base_url)
                    + ";"
                    + "    data.webdriver = navigator.webdriver;"
                    + "    await fetch('/report', {method: 'POST', headers: {'Content-Type': 'application/json'}, body: JSON.stringify(data)});"
                    + "  } catch (err) {"
                    + "    await fetch('/report', {method: 'POST', headers: {'Content-Type': 'application/json'}, body: JSON.stringify({fatal: String(err), stack: err && err.stack})});"
                    + "  }"
                    + "});</script></body></html>"
                )
                body = html.encode("utf-8")
                ctype = "text/html; charset=utf-8"
            elif self.path == "/page":
                body = (BASE_HTML + "</body></html>").encode("utf-8")
                ctype = "text/html; charset=utf-8"
            elif self.path == "/w_imp.js":
                body = WORKER_IMP.encode("utf-8")
                ctype = "text/javascript"
            elif self.path == "/w_err.js":
                body = b'throw new RangeError("wboom");\n'
                ctype = "text/javascript"
            elif self.path == "/w_err_handled.js":
                body = (
                    b"self.onerror = () => true;"
                    b' setTimeout(() => { throw new Error("suppressed"); }, 10);'
                    b' setTimeout(() => postMessage("alive"), 50);\n'
                )
                ctype = "text/javascript"
            elif self.path == "/a.js":
                body = b'self.log.push("a"); var fromA = 10;\n'
                ctype = "text/javascript"
            elif self.path == "/b.js":
                body = b'self.log.push("b:" + fromA);\n'
                ctype = "text/javascript"
            elif self.path == "/side.js":
                body = b'self.log.push("side");\n'
                ctype = "text/javascript"
            elif self.path == "/throw.js":
                body = b'self.log.push("pre-throw"); throw new TypeError("imp-boom");\n'
                ctype = "text/javascript"
            elif self.path == "/after.js":
                body = b'self.log.push("after");\n'
                ctype = "text/javascript"
            elif self.path == "/bad_mime.txt":
                body = b'self.log.push("bad-mime");\n'
                ctype = "text/html"
            elif self.path == "/api":
                body = b'{"ok":true}'
                ctype = "application/json"
            else:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Type", ctype)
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
    profile_dir = Path(tempfile.mkdtemp(prefix="pyv8c-wapi5-chrome-"))
    state["event"].clear()
    with state["lock"]:
        state["report"] = None
        state["opaque"] = None
    proc = subprocess.Popen(
        [
            str(chrome),
            f"--user-data-dir={profile_dir}",
            "--no-first-run",
            "--no-default-browser-check",
            "--window-size=1024,720",
            f"{base}/page-chrome",
        ],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        assert state["event"].wait(20), "Chrome did not post WAPI-5 report"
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
        state["opaque"] = None
    with Browser() as browser:
        with browser.new_profile() as profile:
            with profile.new_page() as page:
                page.goto(base + "/page", timeout=10, wait_until="load")
                page.evaluate(
                    "window.__wapi5Done = null; window.__wapi5Err = null;"
                    + WAPI5_ASYNC.replace("__BASE__", base)
                    + ".then(r => { window.__wapi5Done = r; })"
                    + ".catch(e => { window.__wapi5Err = String(e && e.stack || e); });"
                )
                for _ in range(160):
                    st = page.evaluate_json(
                        "({ done: window.__wapi5Done !== null, err: window.__wapi5Err })"
                    )
                    if st["err"] is not None:
                        raise RuntimeError(st["err"])
                    if st["done"]:
                        return page.evaluate_json("window.__wapi5Done")
                    time.sleep(0.05)
                raise TimeoutError("pyv8c WAPI-5 script did not finish")


def main() -> int:
    server, thread, base, state = start_server()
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
    for key in sorted(pyv8c.keys()):
        if chrome.get(key) != pyv8c.get(key):
            diffs.append(f"{key}: chrome={chrome.get(key)!r} pyv8c={pyv8c.get(key)!r}")

    report = {"chrome": chrome, "pyv8c": pyv8c, "diffs": diffs, "passed": not diffs}
    print(json.dumps(report, ensure_ascii=False, indent=2))
    return 0 if not diffs else 1


if __name__ == "__main__":
    sys.exit(main())
