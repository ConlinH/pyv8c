"""Compare WAPI-7 (Shadow DOM, Constructable Stylesheets, Custom Elements, Advanced Forms) against real headed Google Chrome."""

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

HTML = r"""<!doctype html><html><head><meta charset="utf-8">
<style id="doc-style">
  body { margin: 0; }
  .outer-win { color: rgb(20, 30, 40); }
  .imp-test { color: rgb(1, 1, 1) !important; }
</style>
</head><body>
<div id="mount"></div>
<x-pre id="pre" data-k="v1"></x-pre>
<script>
window.__wapi7Run = async () => {
  const out = {};
  const mount = document.getElementById("mount");

  // 1. Shadow DOM
  const disallowed = ["input", "img", "a", "form", "button", "table", "ul", "li", "select", "textarea"];
  const disallowErrs = disallowed.map(tag => {
    try { document.createElement(tag).attachShadow({ mode: "open" }); return "ok"; }
    catch (e) { return e.name; }
  });
  const h1 = document.createElement("div");
  h1.className = "outer-win imp-test";
  mount.appendChild(h1);
  const sr1 = h1.attachShadow({ mode: "open", clonable: true });
  let dupErr = "ok";
  try { h1.attachShadow({ mode: "open" }); } catch (e) { dupErr = e.name; }
  let cloneSrErr = "ok";
  try { sr1.cloneNode(true); } catch (e) { cloneSrErr = e.name; }
  const h1Clone = h1.cloneNode(true);
  const sr1Meta = [
    sr1.host === h1, h1.shadowRoot === sr1, sr1.mode, sr1.delegatesFocus,
    sr1.slotAssignment, sr1.clonable, sr1.serializable, sr1.activeElement,
    sr1.getRootNode() === sr1, sr1.getRootNode({ composed: true }) === document,
    sr1.isConnected, h1Clone.shadowRoot !== null && h1Clone.shadowRoot !== sr1,
  ];
  sr1.innerHTML = `<style>
    :host { display: block; width: 120px; color: rgb(9, 9, 9); }
    :host(.imp-test) { color: rgb(255, 0, 0) !important; }
    ::slotted(span) { display: block; height: 24px; }
  </style><div id="inner"><slot name="s0">fb</slot><slot id="def"></slot></div>`;
  const sl0 = sr1.querySelector("slot[name=s0]");
  const inner = sr1.getElementById("inner");
  const light = document.createElement("span");
  light.slot = "s0";
  light.textContent = "hi";

  const slotLog = [];
  let slotEvFlags = null;
  sl0.addEventListener("slotchange", e => {
    slotLog.push("slot:" + e.target.name);
    slotEvFlags = [e.bubbles, e.cancelable, e.composed, e.isTrusted];
  });
  sr1.addEventListener("slotchange", e => slotLog.push("sr:" + e.target.name));
  h1.appendChild(light);
  slotLog.push("sync-after-append");
  await Promise.resolve();
  slotLog.push("after-microtask");

  const rectHost = h1.getBoundingClientRect();
  const rectLight = light.getBoundingClientRect();
  const shadowCss = [
    getComputedStyle(h1).color,
    rectHost.width,
    rectLight.height,
    sr1.styleSheets.length,
    light.assignedSlot === sl0,
    sl0.assignedNodes().length,
    sl0.assignedElements().length,
    sl0.assignedNodes()[0] === light,
  ];

  // Closed shadow & manual slot
  const hc = document.createElement("div");
  mount.appendChild(hc);
  const src = hc.attachShadow({ mode: "closed", slotAssignment: "manual" });
  const sm = document.createElement("slot");
  src.appendChild(sm);
  let commentErr = "ok";
  try { sm.assign(document.createComment("c")); } catch (e) { commentErr = e.name; }
  let namedAssignErr = "ok";
  try { sl0.assign(light); } catch (e) { namedAssignErr = e.name; }
  const outP = document.createElement("p");
  sm.assign(outP);
  const manualBefore = sm.assignedNodes().length;
  hc.appendChild(outP);
  const manualAfter = sm.assignedNodes().length;
  const closedInfo = [
    hc.shadowRoot, outP.assignedSlot, manualBefore, manualAfter, commentErr, namedAssignErr,
  ];

  // Event retargeting & composedPath()
  const nonCompEv = new Event("x-nc", { bubbles: true, composed: false });
  const ncTargets = [];
  inner.addEventListener("x-nc", e => ncTargets.push(["inner", e.target === inner]));
  sr1.addEventListener("x-nc", e => ncTargets.push(["sr", e.target === inner]));
  h1.addEventListener("x-nc", () => ncTargets.push(["host"]));
  inner.dispatchEvent(nonCompEv);
  const ncAfter = [nonCompEv.target, nonCompEv.composedPath().length];

  const compEv = new Event("x-c", { bubbles: true, composed: true });
  let hostPhase = 0;
  let hostTgtEq = false;
  h1.addEventListener("x-c", e => { hostPhase = e.eventPhase; hostTgtEq = e.target === h1; });
  inner.dispatchEvent(compEv);
  const compAfter = [hostPhase, hostTgtEq, compEv.target === h1];

  const closedPaths = {};
  const tagNode = n => n === window ? "WIN" : n === document ? "DOC" : n === document.documentElement ? "HTML" : n === document.body ? "BODY" : n === hc ? "H" : n === src ? "SR" : n === sm ? "SL" : n === outP ? "L" : "OTHER";
  for (const [label, n] of [["L", outP], ["SL", sm], ["SR", src], ["H", hc], ["BODY", document.body]]) {
    n.addEventListener("x-sl", e => { closedPaths[label] = e.composedPath().map(tagNode); });
  }
  outP.dispatchEvent(new Event("x-sl", { bubbles: true, composed: true }));

  out.shadow = {
    disallowErrs, dupErr, cloneSrErr, sr1Meta, slotLog, slotEvFlags,
    shadowCss, closedInfo, ncTargets, ncAfter, compAfter, closedPaths,
  };

  // 2. Constructable CSSStyleSheet & adoptedStyleSheets
  const s1 = new CSSStyleSheet();
  s1.replaceSync('@import url("https://example.invalid/a.css"); .adp { color: rgb(11, 22, 33); }');
  const s1Rules = s1.cssRules.length;
  let insImpErr = "ok";
  try { s1.insertRule('@import url("https://example.invalid/b.css");', 0); } catch (e) { insImpErr = e.name; }
  const s2 = new CSSStyleSheet();
  const repRes = await s2.replace('@import url("https://example.invalid/c.css"); .adp2 { color: rgb(44, 55, 66); }');
  const docStyle = document.getElementById("doc-style").sheet;
  let ncSyncErr = "ok";
  try { docStyle.replaceSync(".x{}"); } catch (e) { ncSyncErr = e.name; }
  let ncAsyncErr = "ok";
  try { await docStyle.replace(".x{}"); } catch (e) { ncAsyncErr = e.name; }

  const adpDiv = document.createElement("div");
  adpDiv.className = "adp";
  mount.appendChild(adpDiv);
  const proxyRef = document.adoptedStyleSheets;
  const isArr = Array.isArray(proxyRef);
  document.adoptedStyleSheets = [s1];
  const sameProxy = document.adoptedStyleSheets === proxyRef;
  const adpCol1 = getComputedStyle(adpDiv).color;
  const s3 = new CSSStyleSheet();
  s3.replaceSync(".adp { color: rgb(77, 88, 99); }");
  document.adoptedStyleSheets.push(s3);
  const adpCol2 = getComputedStyle(adpDiv).color;
  let badTypeErr = "ok";
  try { document.adoptedStyleSheets = [{}]; } catch (e) { badTypeErr = e.name; }
  let nonConstAdoptErr = "ok";
  try { document.adoptedStyleSheets = [docStyle]; } catch (e) { nonConstAdoptErr = e.name; }
  const otherDoc = document.implementation.createHTMLDocument("other");
  // ShadowRoot adoption
  const shAdopt = new CSSStyleSheet();
  shAdopt.replaceSync(".in-s { color: rgb(12, 34, 56); }");
  const srProbe = document.createElement("div");
  srProbe.className = "in-s";
  sr1.appendChild(srProbe);
  sr1.adoptedStyleSheets = [shAdopt];
  const srAdpCol = getComputedStyle(srProbe).color;
  out.stylesheets = {
    s1Rules, insImpErr, repSame: repRes === s2, s2Rules: s2.cssRules.length,
    ncSyncErr, ncAsyncErr, isArr, sameProxy, adpCol1, adpCol2,
    badTypeErr, nonConstAdoptErr, srAdpCol,
  };

  // 3. Custom Elements
  const preEl = document.getElementById("pre");
  const preDefinedBefore = preEl.matches(":defined");
  const ceErrs = {};
  for (const [label, fn] of [
    ["badName", () => customElements.define("badname", class extends HTMLElement {})],
    ["arrow", () => customElements.define("x-arr", () => {})],
    ["unregNew", () => new (class extends HTMLElement {})()],
  ]) {
    try { fn(); ceErrs[label] = "ok"; } catch (e) { ceErrs[label] = e.name; }
  }
  let whenBadErr = "ok";
  try { await customElements.whenDefined("badname"); } catch (e) { whenBadErr = e.name; }

  const lifeLog = [];
  class XPre extends HTMLElement {
    constructor() {
      super();
      lifeLog.push("ctor");
    }
    connectedCallback() { lifeLog.push("connected"); }
    disconnectedCallback() { lifeLog.push("disconnected"); }
    adoptedCallback() { lifeLog.push("adopted"); }
    attributeChangedCallback(name, oldV, newV) { lifeLog.push(`attr:${name}:${oldV}->${newV}`); }
  }
  Object.defineProperty(XPre, "observedAttributes", { get() { return ["data-k"]; } });
  // Measure read order on a clean class
  const orderLog = [];
  const fakeProto = {
    get connectedCallback() { orderLog.push("connectedCallback"); return undefined; },
    get disconnectedCallback() { orderLog.push("disconnectedCallback"); return undefined; },
    get connectedMoveCallback() { orderLog.push("connectedMoveCallback"); return undefined; },
    get adoptedCallback() { orderLog.push("adoptedCallback"); return undefined; },
    get attributeChangedCallback() { orderLog.push("attributeChangedCallback"); return () => {}; },
  };
  const FakeCtor = new Proxy(function() {}, {
    get(target, prop) {
      if (prop === "prototype") { orderLog.push("prototype"); return fakeProto; }
      if (prop === "observedAttributes") { orderLog.push("observedAttributes"); return []; }
      if (prop === "disabledFeatures") { orderLog.push("disabledFeatures"); return []; }
      if (prop === "formAssociated") { orderLog.push("formAssociated"); return false; }
      return Reflect.get(target, prop);
    },
  });
  customElements.define("x-order", FakeCtor);

  const whenP = customElements.whenDefined("x-pre");
  customElements.define("x-pre", XPre);
  const whenResolved = (await whenP) === XPre;
  const preDefinedAfter = preEl.matches(":defined");
  let dupNameErr = "ok";
  try { customElements.define("x-pre", class extends HTMLElement {}); } catch (e) { dupNameErr = e.name; }
  let dupCtorErr = "ok";
  try { customElements.define("x-pre-2", XPre); } catch (e) { dupCtorErr = e.name; }
  preEl.setAttribute("data-k", "v2");
  preEl.removeAttribute("data-k");
  preEl.remove();
  otherDoc.adoptNode(preEl);

  const created = new XPre();
  const regChecks = [
    customElements.get("x-pre") === XPre,
    customElements.getName(XPre),
    customElements.get("x-missing") === undefined,
    created instanceof XPre,
    created instanceof HTMLElement,
    created.localName,
    document.customElementRegistry === customElements,
    sr1.customElementRegistry === customElements,
    preEl.customElementRegistry === customElements,
  ];

  // Constructor throw in createElement -> HTMLUnknownElement + window.onerror
  let errReported = null;
  const prevOnErr = window.onerror;
  window.onerror = (msg) => { errReported = String(msg).includes("boom"); return true; };
  class XThrow extends HTMLElement { constructor() { super(); throw new Error("boom"); } }
  customElements.define("x-throw", XThrow);
  const badEl = document.createElement("x-throw");
  window.onerror = prevOnErr;
  const throwInfo = [
    errReported,
    badEl instanceof HTMLUnknownElement,
    badEl instanceof HTMLElement,
    badEl instanceof XThrow,
  ];

  out.customElements = {
    preDefinedBefore, preDefinedAfter, ceErrs, whenBadErr, orderLog,
    whenResolved, dupNameErr, dupCtorErr, lifeLog, regChecks, throwInfo,
  };

  // 4. Advanced Forms
  const form = document.createElement("form");
  const req = document.createElement("input");
  req.name = "u"; req.required = true;
  const pat = document.createElement("input");
  pat.name = "p"; pat.pattern = "[a-z]{3}"; pat.value = "12";
  const email = document.createElement("input");
  email.type = "email"; email.value = "bad";
  const num = document.createElement("input");
  num.type = "number"; num.min = "10"; num.max = "20"; num.step = "5"; num.value = "5";
  const txt = document.createElement("input");
  txt.minLength = 5; txt.maxLength = 6; txt.value = "a";
  const cust = document.createElement("input");
  cust.setCustomValidity("custom!");
  const subBtn = document.createElement("button");
  subBtn.type = "submit"; subBtn.name = "go"; subBtn.value = "1";
  const rstBtn = document.createElement("button");
  rstBtn.type = "reset";
  const hid = document.createElement("input");
  hid.type = "hidden";
  const dis = document.createElement("input");
  dis.disabled = true;
  const ro = document.createElement("input");
  ro.readOnly = true;
  const fs = document.createElement("fieldset");
  const subInp = document.createElement("input");
  subInp.type = "submit";
  const chk = document.createElement("input");
  chk.type = "checkbox"; chk.id = "c1";
  const lbl = document.createElement("label");
  lbl.htmlFor = "c1";
  for (const el of [req, pat, email, num, txt, cust, subBtn, rstBtn, hid, dis, ro, fs, subInp, chk, lbl]) {
    form.appendChild(el);
  }
  mount.appendChild(form);

  const flags = {
    valueMissing: req.validity.valueMissing,
    patternMismatch: pat.validity.patternMismatch,
    typeMismatch: email.validity.typeMismatch,
    rangeUnderflow: num.validity.rangeUnderflow,
    tooShortProg: txt.validity.tooShort,
    customError: cust.validity.customError,
    customMsg: cust.validationMessage,
    validOk: txt.validity.valid,
  };
  num.value = "25"; flags.rangeOverflow = num.validity.rangeOverflow;
  num.value = "12"; flags.stepMismatch = num.validity.stepMismatch;
  txt.value = "abcdefgh"; flags.tooLongProg = txt.validity.tooLong;

  const willVal = [
    subInp.willValidate, hid.willValidate, rstBtn.willValidate,
    fs.willValidate, dis.willValidate, ro.willValidate, req.willValidate,
  ];

  // checkValidity / reportValidity + invalid event
  const invLog = [];
  req.addEventListener("invalid", e => invLog.push([e.bubbles, e.cancelable, e.type]));
  const chkRes = req.checkValidity();
  const repRes2 = req.reportValidity();

  // FormDataEvent + recursion guard
  let fdEvInfo = null;
  let recErr = "ok";
  form.addEventListener("formdata", e => {
    fdEvInfo = [e instanceof FormDataEvent, e.bubbles, e.cancelable];
    e.formData.append("extra", "yes");
    try { new FormData(form); } catch (err) { recErr = err.name; }
  });
  const fd = new FormData(form);
  const fdExtra = fd.get("extra");

  // requestSubmit validation, errors, SubmitEvent, submit()
  const extBtn = document.createElement("button");
  extBtn.type = "submit";
  let notOwnedErr = "ok";
  try { form.requestSubmit(extBtn); } catch (e) { notOwnedErr = e.name; }
  let badSubErr = "ok";
  try { form.requestSubmit(req); } catch (e) { badSubErr = e.name; }
  const reqSubInvalid = [];
  form.addEventListener("invalid", () => reqSubInvalid.push("bubbled"));
  req.addEventListener("invalid", () => reqSubInvalid.push("req"));
  form.requestSubmit();

  req.value = "ok"; pat.value = "abc"; email.value = "a@b.co"; num.value = "15"; cust.setCustomValidity("");
  let submitInfo = null;
  form.addEventListener("submit", e => {
    submitInfo = [e instanceof SubmitEvent, e.bubbles, e.cancelable, e.submitter === subBtn];
    e.preventDefault();
  });
  form.requestSubmit(subBtn);

  // HTMLElement.click() on checkbox + preventDefault rollback + label
  const clkLog = [];
  chk.addEventListener("click", e => {
    clkLog.push(["click", e instanceof PointerEvent, e.isTrusted, e.bubbles, e.cancelable, e.composed, chk.checked]);
  });
  chk.addEventListener("input", e => clkLog.push(["input", e.bubbles, e.composed]));
  chk.addEventListener("change", e => clkLog.push(["change", e.bubbles, e.composed]));
  chk.click();
  const afterClk1 = chk.checked;
  const preventFn = e => e.preventDefault();
  chk.addEventListener("click", preventFn);
  chk.click();
  const afterPrevented = chk.checked;
  chk.removeEventListener("click", preventFn);
  lbl.click();
  const afterLabel = chk.checked;

  out.forms = {
    flags, willVal, invLog, chkRes, repRes2,
    fdEvInfo, recErr, fdExtra, notOwnedErr, badSubErr, reqSubInvalid, submitInfo,
    clkLog, afterClk1, afterPrevented, afterLabel,
  };
  return out;
};
if (location.search === "?chrome") {
  window.__wapi7Run().then(data => {
    data.webdriver = navigator.webdriver;
    return fetch("/done", { method: "POST", body: JSON.stringify(data) });
  }).catch(err => fetch("/done", { method: "POST", body: JSON.stringify({ error: String(err && err.stack || err) }) }));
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


def main():
    done = threading.Event()
    chrome_data = {}

    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            data = HTML.encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def do_POST(self):
            n = int(self.headers.get("Content-Length", "0"))
            chrome_data["result"] = json.loads(self.rfile.read(n))
            self.send_response(204)
            self.end_headers()
            done.set()

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    base = f"http://127.0.0.1:{server.server_address[1]}"
    threading.Thread(target=server.serve_forever, daemon=True).start()

    user_data = tempfile.mkdtemp(prefix="chrome-wapi7-")
    proc = subprocess.Popen(
        [
            CHROME_BIN,
            f"--user-data-dir={user_data}",
            "--no-first-run",
            "--no-default-browser-check",
            f"{base}/?chrome",
        ],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        assert done.wait(30), "Chrome did not report back"
        chrome = chrome_data["result"]
        assert "error" not in chrome, chrome["error"]
        assert chrome.get("webdriver") is False
        ver = subprocess.check_output([CHROME_BIN, "--version"], text=True).strip()
    finally:
        proc.terminate()
        try:
            proc.wait(5)
        except subprocess.TimeoutExpired:
            proc.kill()
        shutil.rmtree(user_data, ignore_errors=True)

    try:
        with Browser() as browser, browser.new_profile() as profile, profile.new_page() as page:
            page.goto(base + "/", timeout=10, wait_until="load")
            page.evaluate(
                "window.__r = null; window.__e = null;"
                "window.__wapi7Run().then(r => window.__r = r).catch(e => window.__e = String(e && e.stack || e));"
            )
            pyv8c = None
            for _ in range(100):
                st = page.evaluate_json("({ d: window.__r !== null, e: window.__e })")
                assert st["e"] is None, st["e"]
                if st["d"]:
                    pyv8c = page.evaluate_json("window.__r")
                    break
                time.sleep(0.05)
            assert pyv8c is not None
    finally:
        server.shutdown()

    webdriver = chrome.pop("webdriver")
    diffs = []
    compare("", chrome, pyv8c, diffs)
    report = {
        "chrome": {"browser": ver, "webdriver": webdriver, **chrome},
        "pyv8c": pyv8c,
        "diffs": diffs,
        "passed": webdriver is False and not diffs,
    }
    print(json.dumps(report, indent=2))
    out = Path("build/wapi7-chrome-compare.json")
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    raise SystemExit(0 if report["passed"] else 1)


if __name__ == "__main__":
    main()
