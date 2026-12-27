"""Compare WAPI-6 (CSSOM, Geometry, Canvas2D, SVG) against real headed Google Chrome."""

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
<style title="main">body { margin: 0; } .hid { width: 100px; height: 100px; overflow: hidden; } .in { width: 250px; height: 300px; }</style>
<style>.plain { color: red; }</style>
</head><body>
<div id="sc" class="hid"><div class="in"></div></div>
<div id="nosc" style="width:100px;height:100px;"></div>
<svg id="s1" width="200" height="100" viewBox="0 0 100 50">
  <g id="g1" transform="translate(10, 20) scale(2)">
    <rect id="r1" x="5" y="6" width="10" height="20" transform="translate(3, 4)"></rect>
  </g>
</svg>
<svg id="s2" width="100" height="100"></svg>
<script>
window.__wapi6Run = async () => {
  const out = {};

  // 1. CSS.escape & CSS.supports
  out.css = {
    esc: [
      CSS.escape(""), CSS.escape("1abc"), CSS.escape("-1abc"), CSS.escape("-"),
      CSS.escape("--a"), CSS.escape("a.b#c:d"), CSS.escape("a\0b"),
      CSS.escape("\x01\x1f\x7f"), CSS.escape("foo bar"), CSS.escape("-0"), CSS.escape("0"),
    ],
    sup2: [
      CSS.supports("display", "flex"), CSS.supports("display", "grid"),
      CSS.supports("display", "bogus"), CSS.supports("--foo", "bar"),
      CSS.supports("--foo", ""), CSS.supports("color", "red"),
      CSS.supports("color", "red !important"), CSS.supports("bogus-prop", "1"),
    ],
    sup1: [
      CSS.supports("(display: flex)"), CSS.supports("display: flex"),
      CSS.supports("not (display: bogus)"), CSS.supports("(display: flex) and (color: red)"),
      CSS.supports("(display: bogus) or (color: red)"), CSS.supports("(display: bogus) and (color: red)"),
      CSS.supports("((display: flex))"), CSS.supports("(color: red !important)"),
      CSS.supports("not (display: flex)"),
    ],
  };

  // 2. StyleSheet.title, addRule/removeRule, scrollTop/scrollLeft
  const sh0 = document.styleSheets[0];
  const sh1 = document.styleSheets[1];
  const lenBefore = sh1.cssRules.length;
  const addRet = sh1.addRule("div", "color: blue");
  const addRetIdx = sh1.addRule("span", "color: green", 0);
  const rulesAfterAdd = Array.from(sh1.cssRules).map(r => r.selectorText);
  sh1.removeRule(0);
  const rulesAfterRm0 = Array.from(sh1.cssRules).map(r => r.selectorText);
  sh1.removeRule();
  const rulesAfterRmDef = Array.from(sh1.cssRules).map(r => r.selectorText);
  let rmOob = "ok";
  try { sh1.removeRule(99); } catch (e) { rmOob = e.name; }
  const sc = document.getElementById("sc");
  const nosc = document.getElementById("nosc");
  const det = document.createElement("div");
  sc.scrollTop = 50; sc.scrollLeft = 40;
  const scValid = [sc.scrollTop, sc.scrollLeft];
  sc.scrollTop = -10; sc.scrollLeft = -5;
  const scNeg = [sc.scrollTop, sc.scrollLeft];
  sc.scrollTop = 9999; sc.scrollLeft = 9999;
  const scMax = [sc.scrollTop, sc.scrollLeft, sc.scrollHeight - sc.clientHeight, sc.scrollWidth - sc.clientWidth];
  sc.scrollTop = NaN; sc.scrollLeft = Infinity;
  const scNonFin = [sc.scrollTop, sc.scrollLeft];
  nosc.scrollTop = 20; det.scrollTop = 20;
  out.cssomScroll = {
    titles: [sh0.title, sh1.title],
    addRet, addRetIdx, lenBefore, rulesAfterAdd, rulesAfterRm0, rulesAfterRmDef, rmOob,
    scValid, scNeg, scMax, scNonFin, noscTop: nosc.scrollTop, detTop: det.scrollTop,
  };

  // 3. DOMMatrix / DOMMatrixReadOnly / DOMPoint.matrixTransform / DOMQuad
  const mId = new DOMMatrix();
  const m2d = new DOMMatrix([1, 2, 3, 4, 5, 6]);
  const m3d = new DOMMatrix([1,0,0,0, 0,1,0,0, 0,0,1,0, 10,20,30,1]);
  const mStr = new DOMMatrix("translate(10px, 20px) scale(2)");
  const mEmpty = new DOMMatrix("");
  const mNone = new DOMMatrix("none");
  let badSeq = "ok", badStr = "ok", badConflict = "ok", badIs2d = "ok", nanStrErr = "ok", pctErr = "ok", nanDictErr = "ok";
  try { new DOMMatrix([1,2,3]); } catch (e) { badSeq = e.name; }
  try { new DOMMatrix("bogus(1)"); } catch (e) { badStr = e.name; }
  try { DOMMatrix.fromMatrix({ a: 2, m11: 3 }); } catch (e) { badConflict = e.name; }
  try { DOMMatrix.fromMatrix({ is2D: true, m13: 1 }); } catch (e) { badIs2d = e.name; }
  try { new DOMMatrix([NaN,0,0,1,0,0]).toString(); } catch (e) { nanStrErr = e.name; }
  try { new DOMMatrix("translate(10%)"); } catch (e) { pctErr = e.name; }
  try { DOMMatrix.fromMatrix({ a: NaN, m11: NaN }); } catch (e) { nanDictErr = e.name; }
  const mMut = new DOMMatrix();
  mMut.m13 = 1; const is2dAfterM13 = mMut.is2D;
  mMut.m13 = 0; const is2dAfterResetM13 = mMut.is2D;
  const mSing = new DOMMatrix([0,0,0,0,0,0]).inverse();
  const mNan = new DOMMatrix([NaN,0,0,1,0,0]);
  const mRo = new DOMMatrixReadOnly([1, 0, 0, 1, 5, 6]);
  const mInv = new DOMMatrix([2, 0, 0, 4, 10, 20]).inverse();
  const mRot = new DOMMatrix().rotate(90);
  const r2 = new DOMMatrix().rotate(90, 0);
  const r00 = new DOMMatrix().rotateFromVector(0, 0);
  const m3t = new DOMMatrix("translate3d(1px, 2px, 3px) scale3d(2, 3, 4)");
  const m3p = new DOMMatrix("perspective(500px)");
  const m3r = new DOMMatrix("rotateX(90deg)");
  const m3id = new DOMMatrix([1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1]);
  const mScale = new DOMMatrix().scale(2);
  const pt = new DOMPointReadOnly(1, 2, 3, 1).matrixTransform({ m41: 10, m42: 20, m43: 30 });
  const q = DOMQuad.fromRect({ x: 10, y: 20, width: 30, height: 40 });
  const q2 = new DOMQuad({ x: 1, y: 2 }, { x: 5, y: 2 }, { x: 5, y: 8 }, { x: 1, y: 8 });
  const qj = q.toJSON();
  const scM = structuredClone(new DOMMatrix([1,2,3,4,5,6]));
  const scQ = structuredClone(q);
  out.geom = {
    id: [mId.is2D, mId.isIdentity, mId.toString()],
    m2d: [m2d.a, m2d.b, m2d.c, m2d.d, m2d.e, m2d.f, m2d.is2D, m2d.isIdentity, m2d.toString()],
    m3d: [m3d.m41, m3d.m42, m3d.m43, m3d.is2D, m3d.isIdentity, m3d.toString()],
    mStr: [mStr.a, mStr.d, mStr.e, mStr.f, mStr.is2D],
    mEmpty: [mEmpty.is2D, mEmpty.isIdentity],
    mNone: [mNone.is2D, mNone.isIdentity],
    errs: [badSeq, badStr, badConflict, badIs2d, nanStrErr, pctErr, nanDictErr],
    is2dSticky: [is2dAfterM13, is2dAfterResetM13],
    sing: [Number.isNaN(mSing.m11), Number.isNaN(mSing.m44), mSing.is2D],
    nanJson: [Number.isNaN(mNan.toJSON().a), mNan.toJSON().is2D],
    mJsonKeys: Object.keys(mId.toJSON()),
    roStr: mRo.toString(),
    inv: [mInv.a, mInv.d, mInv.e, mInv.f],
    rot90: [Math.round(mRot.a*1e6)/1e6, Math.round(mRot.b*1e6)/1e6, Math.round(mRot.c*1e6)/1e6, Math.round(mRot.d*1e6)/1e6],
    rot2Args: [Math.round(r2.m22*1e6)/1e6, Math.round(r2.m23*1e6)/1e6, r2.is2D],
    rot00: [r00.a, r00.b, r00.c, r00.d, r00.isIdentity],
    m3t: [m3t.m11, m3t.m22, m3t.m33, m3t.m41, m3t.m42, m3t.m43, m3t.is2D],
    m3p: [m3p.m34, m3p.is2D],
    m3r: [Math.round(m3r.m22*1e6)/1e6, Math.round(m3r.m23*1e6)/1e6, m3r.is2D],
    m3id: [m3id.is2D, m3id.isIdentity],
    scale2: [mScale.a, mScale.d, mScale.m33, mScale.is2D],
    f32: [m2d.toFloat32Array() instanceof Float32Array, Array.from(m2d.toFloat32Array())],
    f64: [m2d.toFloat64Array() instanceof Float64Array, DOMMatrix.fromFloat64Array(m2d.toFloat64Array()).e],
    pt: [pt.x, pt.y, pt.z, pt.w, pt instanceof DOMPoint],
    quad: [q.p1 === q.p1, qj.p1 === q.p1, qj.p1 instanceof DOMPoint, Object.keys(qj), q.p1.x, q.p2.x, q.p3.y, q.p4.y, q.getBounds().toJSON(), q2.toJSON().p3.y],
    scM: [scM instanceof DOMMatrix, scM.e, scM.f],
    scQ: [scQ instanceof DOMQuad, scQ.p2.x],
  };

  // 4. Canvas2D + Gradient + ImageData
  const cv = document.createElement("canvas");
  cv.width = 10; cv.height = 10;
  const ctx = cv.getContext("2d");
  const defaults = {
    strokeStyle: ctx.strokeStyle, lineWidth: ctx.lineWidth, lineCap: ctx.lineCap,
    lineJoin: ctx.lineJoin, miterLimit: ctx.miterLimit, lineDashOffset: ctx.lineDashOffset,
    dash: ctx.getLineDash(), gco: ctx.globalCompositeOperation,
    shadowBlur: ctx.shadowBlur, shadowColor: ctx.shadowColor,
    shadowOffsetX: ctx.shadowOffsetX, shadowOffsetY: ctx.shadowOffsetY,
    smooth: ctx.imageSmoothingEnabled, smoothQ: ctx.imageSmoothingQuality,
    lost: ctx.isContextLost(), attrs: ctx.getContextAttributes(),
  };
  ctx.setLineDash([5, 3, 2]);
  const oddDash = ctx.getLineDash();
  ctx.setLineDash([-1, 2]);
  const afterNegDash = ctx.getLineDash();
  const g = ctx.createLinearGradient(0, 0, 10, 0);
  let badStopOff = "ok", badStopCol = "ok", badRad = "ok";
  try { g.addColorStop(1.5, "red"); } catch (e) { badStopOff = e.name; }
  try { g.addColorStop(0.5, "notacolor"); } catch (e) { badStopCol = e.name; }
  try { ctx.createRadialGradient(0,0,-1, 0,0,5); } catch (e) { badRad = e.name; }
  g.addColorStop(0, "#ff0000");
  g.addColorStop(1, "#0000ff");
  ctx.fillStyle = g;
  const sameGrad = ctx.fillStyle === g;
  ctx.save(); ctx.fillStyle = "red"; ctx.restore();
  const gradRestored = ctx.fillStyle === g;
  ctx.fillRect(0, 0, 10, 10);
  const idata = ctx.getImageData(0, 0, 10, 1);
  ctx.save();
  ctx.translate(2, 3); ctx.scale(2, 1);
  const tr = ctx.getTransform();
  ctx.setTransform({ a: 1, b: 0, c: 0, d: 1, e: 4, f: 5 });
  const tr2 = ctx.getTransform();
  ctx.setTransform();
  const afterZeroSetTr = ctx.getTransform().isIdentity;
  ctx.restore();
  const trRestored = ctx.getTransform().isIdentity;
  const arr = new Uint8ClampedArray(16);
  arr[0] = 42; arr[3] = 255;
  const imgA = new ImageData(arr, 2);
  let zeroErr = "ok", badLenErr = "ok", getZeroErr = "ok";
  try { new ImageData(0, 2); } catch (e) { zeroErr = e.name; }
  try { new ImageData(new Uint8ClampedArray(5), 1); } catch (e) { badLenErr = e.name; }
  try { ctx.getImageData(0, 0, 0, 1); } catch (e) { getZeroErr = e.name; }
  ctx.translate(3, 3);
  ctx.putImageData(imgA, 1, 1);
  const readBack = Array.from(ctx.getImageData(1, 1, 1, 1).data);
  const readOob = Array.from(ctx.getImageData(-1, -1, 1, 1).data);
  const idNew = new ImageData(2, 2);
  ctx.beginPath(); ctx.rect(2, 2, 4, 4);
  const inPath = [ctx.isPointInPath(3, 3), ctx.isPointInPath(0, 0)];
  cv.width = 10;
  const afterResize = [ctx.fillStyle, ctx.getTransform().isIdentity];
  const cvOp = document.createElement("canvas");
  const opAttrs = cvOp.getContext("2d", { alpha: false }).getContextAttributes();
  out.canvas = {
    defaults, oddDash, afterNegDash, sameGrad, gradRestored, badStopOff, badStopCol, badRad,
    gradPx0: Array.from(idata.data.slice(0, 4)),
    gradPx9: Array.from(idata.data.slice(36, 40)),
    idataMeta: [idata instanceof ImageData, idata.data instanceof Uint8ClampedArray, idata.width, idata.height, idata.colorSpace],
    idNewMeta: [idNew.width, idNew.height, idNew.data.length, idNew.data instanceof Uint8ClampedArray],
    imgSameArr: imgA.data === arr,
    imgDims: [imgA.width, imgA.height, imgA.colorSpace, imgA.pixelFormat],
    imgErrs: [zeroErr, badLenErr, getZeroErr],
    readBack, readOob,
    tr: [tr instanceof DOMMatrix, tr.a, tr.d, tr.e, tr.f],
    tr2: [tr2.e, tr2.f],
    afterZeroSetTr, trRestored, inPath, afterResize, opAttrs,
  };

  // 5. SVG viewBox & getCTM & getScreenCTM & viewportElement
  const s1 = document.getElementById("s1");
  const s2 = document.getElementById("s2");
  const g1 = document.getElementById("g1");
  const r1 = document.getElementById("r1");
  const detR = document.createElementNS("http://www.w3.org/2000/svg", "rect");
  const vb1 = s1.viewBox;
  const vb2 = s2.viewBox;
  const s1Ctm = s1.getCTM();
  const s2Ctm = s2.getCTM();
  const g1Ctm = g1.getCTM();
  const r1Ctm = r1.getCTM();
  const r1Sctm = r1.getScreenCTM();
  const detCtm = detR.getCTM();
  vb1.baseVal.x = 5;
  const vbAttrAfterMut = s1.getAttribute("viewBox");
  let animMutErr = "ok";
  try { vb1.animVal.x = 9; } catch (e) { animMutErr = e.name; }
  s1.setAttribute("viewBox", "1 2 50 25");
  const vbValAfterAttr = [vb1.baseVal.x, vb1.baseVal.y, vb1.baseVal.width, vb1.baseVal.height];
  s1.setAttribute("viewBox", "invalid");
  const badVb = [vb1.baseVal.x, vb1.baseVal.y, vb1.baseVal.width, vb1.baseVal.height];
  out.svg = {
    sameVb: s1.viewBox === vb1 && vb1.baseVal === vb1.baseVal && vb1.animVal === vb1.animVal,
    vb1Init: [vb1 instanceof SVGAnimatedRect, vb1.baseVal instanceof SVGRect],
    vb2Empty: [vb2.baseVal.x, vb2.baseVal.y, vb2.baseVal.width, vb2.baseVal.height],
    vbAttrAfterMut, animMutErr, vbValAfterAttr, badVb,
    ctmTypes: [r1Ctm instanceof SVGMatrix, r1Ctm instanceof DOMMatrix],
    s1Ctm: [s1Ctm.a, s1Ctm.b, s1Ctm.c, s1Ctm.d, s1Ctm.e, s1Ctm.f],
    s2Ctm: [s2Ctm.a, s2Ctm.b, s2Ctm.c, s2Ctm.d, s2Ctm.e, s2Ctm.f],
    g1Ctm: [g1Ctm.a, g1Ctm.b, g1Ctm.c, g1Ctm.d, g1Ctm.e, g1Ctm.f],
    r1Ctm: [r1Ctm.a, r1Ctm.b, r1Ctm.c, r1Ctm.d, r1Ctm.e, r1Ctm.f],
    r1Sctm: [r1Sctm.a, r1Sctm.b, r1Sctm.c, r1Sctm.d, r1Sctm.e, r1Sctm.f],
    detCtm: [detCtm.a, detCtm.b, detCtm.c, detCtm.d, detCtm.e, detCtm.f],
    vp: [s1.nearestViewportElement, s1.farthestViewportElement, r1.nearestViewportElement === s1, r1.farthestViewportElement === s1, detR.nearestViewportElement],
  };
  return out;
};
if (location.search === "?chrome") {
  window.__wapi6Run().then(data => {
    data.webdriver = navigator.webdriver;
    return fetch("/done", { method: "POST", body: JSON.stringify(data) });
  }).catch(err => fetch("/done", { method: "POST", body: JSON.stringify({ error: String(err && err.stack || err) }) }));
}
</script></body></html>"""


def compare(path, a, b, diffs):
    if path in ("canvas.gradPx0", "canvas.gradPx9") and isinstance(a, list) and isinstance(b, list):
        if len(a) != len(b) or any(abs(x - y) > 2 for x, y in zip(a, b, strict=True)):
            diffs.append({"path": path, "chrome": a, "pyv8c": b})
        return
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

    user_data = tempfile.mkdtemp(prefix="chrome-wapi6-")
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
                "window.__wapi6Run().then(r => window.__r = r).catch(e => window.__e = String(e && e.stack || e));"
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
    out = Path("build/wapi6-chrome-compare.json")
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    raise SystemExit(0 if report["passed"] else 1)


if __name__ == "__main__":
    main()
