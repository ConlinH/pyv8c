"""Attributes, FileList, structured clone, message ports and dedicated workers."""

from __future__ import annotations

from .page import PageHandler, run_probe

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

SCRIPT = """(async () => {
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
  const worker = new Worker("/w_imp.js");
  let wRes;
  try {
    // The two replies use independent task sources. Keep the worker alive
    // until both have arrived, regardless of delivery order.
    wRes = await new Promise((resolve, reject) => {
      worker.onerror = e => reject(new Error(e.message));
      worker.onmessage = e => {
        if (e.data && e.data.ready) wbc.postMessage("to-worker");
        else resolve(e.data);
      };
    });
    wRes.bcBack = await wbcBack;
  } finally {
    worker.terminate();
    wbc.close();
  }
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


class Handler(PageHandler):
    def do_GET(self):
        if self.path == "/w_imp.js":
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
            return super().do_GET()
        self.respond(body, ctype)


def run(trial):
    return run_probe(trial, SCRIPT, Handler, timeout=20, attempts=160)
