"""Compare H4 (hit-testing, UI/Focus/Mouse/Pointer events, focus/blur, on* handlers, form activation) against real headed Google Chrome."""

import http.server
import json
import shutil
import subprocess
import tempfile
import threading
from pathlib import Path

from pyv8c.sync_api import Browser

CHROME_BIN = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"

HTML = r"""<!doctype html><html><head><meta charset="utf-8">
<style>
  html, body { margin: 0; padding: 0; }
  body { position: relative; height: 40px; }
  #boxA { position: absolute; left: 10px; top: 10px; width: 100px; height: 100px; z-index: 1; }
  #boxB { position: absolute; left: 50px; top: 50px; width: 80px; height: 80px; z-index: 2; }
  #boxTop { position: absolute; left: 50px; top: 50px; width: 80px; height: 80px; z-index: 5; pointer-events: none; }
  #boxHid { position: absolute; left: 50px; top: 50px; width: 80px; height: 80px; z-index: 6; visibility: hidden; }
  #boxNone { position: absolute; left: 50px; top: 50px; width: 80px; height: 80px; z-index: 7; display: none; }
  #peParent { position: absolute; left: 150px; top: 10px; width: 80px; height: 80px; pointer-events: none; }
  #peAuto { position: absolute; left: 0px; top: 0px; width: 40px; height: 40px; pointer-events: auto; }
  #shHost { position: absolute; left: 260px; top: 10px; width: 80px; height: 80px; }
  #divTab { width: 40px; height: 20px; }
  #btnHid { display: none; }
</style>
</head><body>
<div id="boxA"></div>
<div id="boxB"></div>
<div id="boxTop"></div>
<div id="boxHid"></div>
<div id="boxNone"></div>
<div id="peParent"><div id="peAuto"></div></div>
<div id="shHost"></div>
<div id="stage2" style="position:absolute;left:0;top:200px;">
<div id="plain"></div>
<div id="divTab" tabindex="0"></div>
<a id="aNoHref">nohref</a>
<a id="aHref" href="#x">href</a>
<button id="btnHid">hid</button>
<button id="btnOk">ok</button>
<form id="frm">
  <input id="cb" type="checkbox">
  <label id="lbl" for="cb">lbl</label>
  <button id="sub" type="submit">sub</button>
</form>
</div>
<script>
window.__h4Run = () => {
  const out = {};
  const tagId = el => el ? (el.id || el.tagName) : null;

  // 1. Hit-testing (elementFromPoint / elementsFromPoint)
  const shHost = document.getElementById("shHost");
  const sr = shHost.attachShadow({ mode: "open" });
  const shIn = document.createElement("button");
  shIn.id = "shIn";
  shIn.style.cssText = "display:block;width:60px;height:60px;margin:0;border:0;padding:0;";
  sr.appendChild(shIn);

  out.hit = {
    oobNeg: [
      tagId(document.elementFromPoint(-5, 10)),
      document.elementsFromPoint(-5, 10).map(tagId),
    ],
    oobBig: [
      tagId(document.elementFromPoint(99999, 10)),
      document.elementsFromPoint(99999, 10).map(tagId),
    ],
    overlap: [
      tagId(document.elementFromPoint(70, 70)),
      document.elementsFromPoint(70, 70).map(tagId),
    ],
    peChild: tagId(document.elementFromPoint(170, 20)),
    peParentArea: tagId(document.elementFromPoint(210, 20)),
    shadowDoc: [
      tagId(document.elementFromPoint(280, 30)),
      document.elementsFromPoint(280, 30).map(tagId),
    ],
    shadowRoot: [
      tagId(sr.elementFromPoint(280, 30)),
      sr.elementsFromPoint(280, 30).map(tagId),
    ],
  };

  // 2. UIEvent / FocusEvent / MouseEvent / PointerEvent constructors & getters
  const ui = new UIEvent("resize", { bubbles: true, view: window, detail: 2 });
  const md0 = new MouseEvent("mousedown", { button: 0, which: 9 });
  const md1 = new MouseEvent("mousedown", { button: 1, which: 9 });
  const md2 = new MouseEvent("mousedown", { button: 2, which: 9 });
  const mm = new MouseEvent("mousemove", { button: 0 });
  const mc = new MouseEvent("click", {
    clientX: 25,
    clientY: 35,
    screenX: 125,
    screenY: 135,
    movementX: 3,
    movementY: -4,
    ctrlKey: true,
    shiftKey: false,
    altKey: true,
    metaKey: false,
  });
  const pe = new PointerEvent("pointermove");
  const fe = new FocusEvent("focus", { relatedTarget: document.getElementById("btnOk") });
  out.events = {
    ui: [ui.type, ui.bubbles, ui.cancelable, ui.view === window, ui.detail, ui.which, ui.isTrusted],
    which: [md0.which, md1.which, md2.which, mm.which, mc.which],
    mc: [
      mc.x, mc.y, mc.clientX, mc.clientY, mc.pageX, mc.pageY, mc.offsetX, mc.offsetY,
      mc.screenX, mc.screenY, mc.movementX, mc.movementY,
      mc.getModifierState("Control"), mc.getModifierState("Shift"),
      mc.getModifierState("Alt"), mc.getModifierState("Meta"),
    ],
    pe: [
      pe.pointerId, pe.width, pe.height, pe.pressure, pe.tangentialPressure,
      pe.tiltX, pe.tiltY, pe.twist, pe.pointerType, pe.isPrimary,
      pe.button, pe.buttons, pe.bubbles, pe.cancelable, pe.composed,
      pe.getCoalescedEvents().length, pe.getPredictedEvents().length,
    ],
    fe: [fe.type, fe.relatedTarget === document.getElementById("btnOk"), fe.bubbles, fe.composed],
  };

  // 3. focus() / blur() / activeElement / shadow retargeting / :focus / :focus-within / removal
  const initActive = tagId(document.activeElement);
  const plain = document.getElementById("plain");
  const btnHid = document.getElementById("btnHid");
  const aNoHref = document.getElementById("aNoHref");
  const aHref = document.getElementById("aHref");
  const det = document.createElement("button");
  const divTab = document.getElementById("divTab");

  plain.focus();
  const afterPlain = tagId(document.activeElement);
  btnHid.focus();
  const afterHid = tagId(document.activeElement);
  aNoHref.focus();
  const afterNoHref = tagId(document.activeElement);
  det.focus();
  const afterDet = tagId(document.activeElement);

  aHref.focus();
  const afterAHref = tagId(document.activeElement);

  const flog = [];
  const rec = (label, e) => flog.push([label, e.type, e.bubbles, e.composed, tagId(e.relatedTarget)]);
  for (const [label, el] of [["divTab", divTab], ["shIn", shIn]]) {
    for (const ev of ["focus", "focusin", "blur", "focusout"]) {
      el.addEventListener(ev, e => rec(label, e));
    }
  }
  divTab.focus();
  const divTabFocused = divTab.matches(":focus");
  shIn.focus();
  const shActive = [
    tagId(document.activeElement),
    tagId(sr.activeElement),
    shIn.matches(":focus"),
    shHost.matches(":focus-within"),
    divTab.matches(":focus"),
  ];
  shIn.remove();
  const afterRemove = [tagId(document.activeElement), tagId(sr.activeElement)];
  out.focus = {
    initActive, afterPlain, afterHid, afterNoHref, afterDet, afterAHref,
    divTabFocused, shActive, afterRemove, flog,
  };

  // 4. on* handlers & form activation + preventDefault
  const cb = document.getElementById("cb");
  const lbl = document.getElementById("lbl");
  const frm = document.getElementById("frm");
  const sub = document.getElementById("sub");
  let clicks = 0;
  cb.onclick = () => { clicks++; };
  cb.click();
  const afterCb = [clicks, cb.checked];
  lbl.click();
  const afterLbl = [clicks, cb.checked];
  cb.addEventListener("click", e => e.preventDefault(), { once: true });
  cb.click();
  const afterPrevent = cb.checked;
  let subInfo = null;
  frm.onsubmit = e => { subInfo = [e instanceof SubmitEvent, tagId(e.submitter), e.isTrusted]; e.preventDefault(); };
  sub.click();
  out.handlers = {
    hasOnClick: typeof cb.onclick === "function",
    afterCb, afterLbl, afterPrevent, subInfo,
  };
  return out;
};
if (location.search.includes("chrome")) {
  window.addEventListener("load", () => {
    const data = { webdriver: navigator.webdriver, ...window.__h4Run() };
    fetch("/done", { method: "POST", body: JSON.stringify(data) });
  });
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

    user_data = tempfile.mkdtemp(prefix="chrome-h4-")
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
            pyv8c = page.evaluate_json("window.__h4Run()")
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
    out = Path("build/h4-chrome-compare.json")
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    raise SystemExit(0 if report["passed"] else 1)


if __name__ == "__main__":
    main()
