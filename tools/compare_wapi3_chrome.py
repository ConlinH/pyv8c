"""Compare WAPI-3 behavior against real headed local Chrome (zero CDP / zero automation).

Launches /Applications/Google Chrome.app/Contents/MacOS/Google Chrome directly with a
temporary profile and no remote debugging port, no headless flag, no --enable-automation,
and no Playwright. Both Chrome and pyv8c load the exact same local loopback fixture page
and compare Performance Timeline, Event/CustomEvent/ErrorEvent, AbortController/AbortSignal,
StorageManager, Crypto/SubtleCrypto.digest, and dynamic classic <script> execution and errors.
"""

from __future__ import annotations

import base64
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

DATA_B64 = base64.b64encode(b"window.__wapi3Log.push('data-b64');").decode("ascii")

WAPI3_ASYNC = f"""(async () => {{
  const out = {{}};

  // 1. Performance Timeline
  performance.clearMarks();
  performance.clearMeasures();
  const origDetail = {{ a: 1, nested: [2, 3] }};
  const m1 = performance.mark("m1", {{ startTime: 60, detail: origDetail }});
  origDetail.a = 99;
  const m2 = performance.mark("m2", {{ startTime: 42.5, detail: null }});
  const standalone = new PerformanceMark("standalone", {{ startTime: 7, detail: {{ s: true }} }});
  let negMarkErr = "none";
  try {{ performance.mark("neg", {{ startTime: -1 }}); }} catch (e) {{ negMarkErr = e.name; }}
  let nonCloneErr = "none";
  try {{ performance.mark("fn", {{ detail: () => {{}} }}); }} catch (e) {{ nonCloneErr = e.name; }}
  let badMeasureErr = "none";
  try {{ performance.measure("bad", "missing-mark"); }} catch (e) {{ badMeasureErr = e.name; }}
  let allThreeErr = "none";
  try {{ performance.measure("all3", {{ start: 1, duration: 2, end: 3 }}); }} catch (e) {{ allThreeErr = e.name; }}
  let onlyDurErr = "none";
  try {{ performance.measure("od", {{ duration: 5 }}); }} catch (e) {{ onlyDurErr = e.name; }}
  let negStartErr = "none";
  try {{ performance.measure("ns", {{ start: -1 }}); }} catch (e) {{ negStartErr = e.name; }}
  let negEndErr = "none";
  try {{ performance.measure("ne", {{ end: -1 }}); }} catch (e) {{ negEndErr = e.name; }}
  let optAndEndErr = "none";
  try {{ performance.measure("oe", {{ start: 1 }}, "m1"); }} catch (e) {{ optAndEndErr = e.name; }}

  const dur1 = performance.measure("dur1", "m2", "m1");
  const dur2 = performance.measure("dur2", {{ start: 10, end: 25, detail: "span" }});
  const dur3 = performance.measure("dur3", {{ start: 5, duration: 12 }});
  const dur4 = performance.measure("dur4", {{ duration: 10, end: 45 }});
  const dur5 = performance.measure("dur5", null);
  performance.mark("dup", {{ startTime: 10 }});
  performance.mark("dup", {{ startTime: 25 }});
  const dupMeas = performance.measure("dupM", "dup", "dup");
  const m2Json = m2.toJSON();
  const pj = performance.toJSON();
  out.perf = {{
    m1Types: [m1 instanceof PerformanceMark, m1 instanceof PerformanceEntry, m1.entryType, m1.duration, typeof m1.navigationId],
    m1Detail: [m1.detail.a, m1.detail.nested[1], m1.detail === m1.detail],
    m2Detail: m2.detail,
    standaloneCount: performance.getEntriesByName("standalone").length,
    standaloneOk: [standalone instanceof PerformanceMark, standalone.startTime, standalone.detail.s],
    sameIdentity: performance.getEntriesByName("m1")[0] === m1,
    m2Json: [m2Json.name, m2Json.entryType, m2Json.startTime, m2Json.duration, typeof m2Json.navigationId],
    perfJsonOk: Object.keys(pj).includes("timeOrigin") && typeof pj.timeOrigin === "number",
    negMarkErr,
    nonCloneErr,
    badMeasureErr,
    allThreeErr,
    onlyDurErr,
    negStartErr,
    negEndErr,
    optAndEndErr,
    dur2: [dur2 instanceof PerformanceMeasure, dur2.entryType, dur2.startTime, dur2.duration, dur2.detail],
    dur3: [dur3.startTime, dur3.duration],
    dur4: [dur4.startTime, dur4.duration],
    dur5Start: dur5.startTime,
    dur1StartOk: dur1.startTime === m2.startTime && dur1.duration === 17.5,
    dupStart: dupMeas.startTime,
    byTypeMark: performance.getEntriesByType("mark").map(e => e.name),
    byTypeMeasure: performance.getEntriesByType("measure").map(e => e.name),
    byNameDupMark: performance.getEntriesByName("dup", "mark").length,
    byNameM2WrongType: performance.getEntriesByName("m2", "measure").length,
  }};
  performance.clearMarks("dup");
  out.perf.afterClearDup = performance.getEntriesByName("dup").length;
  performance.clearMeasures("dur5");
  out.perf.afterClearDur5 = performance.getEntriesByName("dur5").length;
  performance.clearMarks();
  performance.clearMeasures();
  out.perf.afterClearAll =
    performance.getEntriesByType("mark").length + performance.getEntriesByType("measure").length;

  // 2. Event, CustomEvent, ErrorEvent, AbortController/AbortSignal
  const ev = new Event("a");
  let duringDispatch = null;
  const et = new EventTarget();
  et.addEventListener("a", e => {{
    e.initEvent("b", true, true);
    duringDispatch = e.type;
  }});
  et.dispatchEvent(ev);
  ev.preventDefault();
  ev.initEvent("c", true, true);
  const ce = new CustomEvent("x", {{ detail: {{ v: 1 }} }});
  ce.initCustomEvent("y", true, false, 99);
  const ceDef = new CustomEvent("z");
  ceDef.initCustomEvent("w");
  const eeDef = new ErrorEvent("error");
  const ee = new ErrorEvent("error", {{ message: "boom", filename: "a.js", lineno: 3, colno: 7, error: 42 }});
  const ac = new AbortController();
  let abortCount = 0;
  ac.signal.addEventListener("abort", () => {{ abortCount += 1; }});
  ac.abort("r1");
  ac.abort("r2");
  const timed = AbortSignal.timeout(20);
  await new Promise(resolve => timed.addEventListener("abort", resolve, {{ once: true }}));
  out.events = {{
    timeStampOk: typeof ev.timeStamp === "number" && ev.timeStamp >= 0,
    duringDispatch,
    afterInit: [ev.type, ev.bubbles, ev.cancelable, ev.defaultPrevented],
    customInit: [ce.type, ce.bubbles, ce.cancelable, ce.detail],
    customInitDefault: ceDef.detail,
    errorDefaults: [eeDef.message, eeDef.filename, eeDef.lineno, eeDef.colno, eeDef.error === undefined, eeDef.type],
    errorFields: [ee instanceof ErrorEvent, ee instanceof Event, ee.message, ee.filename, ee.lineno, ee.colno, ee.error, ee.isTrusted],
    abortDouble: [abortCount, ac.signal.aborted, ac.signal.reason],
    timeoutName: timed.reason && timed.reason.name,
  }};

  // 3. StorageManager + Crypto + SubtleCrypto.digest
  localStorage.setItem("k", "value123");
  const est = await navigator.storage.estimate();
  const persisted = await navigator.storage.persisted();
  const persist = await navigator.storage.persist();
  const uuid = crypto.randomUUID();
  const buf = new Uint8Array(16);
  const retBuf = crypto.getRandomValues(buf);
  let floatRndErr = "none";
  try {{ crypto.getRandomValues(new Float32Array(2)); }} catch (e) {{ floatRndErr = e.name; }}
  let bigRndErr = "none";
  try {{ crypto.getRandomValues(new Uint8Array(65537)); }} catch (e) {{ bigRndErr = e.name; }}
  const hex = ab => Array.from(new Uint8Array(ab)).map(b => b.toString(16).padStart(2, "0")).join("");
  const enc = new TextEncoder().encode("abc");
  const sha1 = hex(await crypto.subtle.digest("SHA-1", enc));
  const sha256Str = hex(await crypto.subtle.digest("SHA-256", enc));
  const sha256Obj = hex(await crypto.subtle.digest({{ name: "sha-256" }}, enc.buffer));
  const sha384 = (await crypto.subtle.digest("SHA-384", enc)).byteLength;
  const sha512 = (await crypto.subtle.digest("SHA-512", enc)).byteLength;
  let emptyAlgErr = "none";
  try {{ await crypto.subtle.digest({{}}, enc); }} catch (e) {{ emptyAlgErr = e.name; }}
  let nullAlgErr = "none";
  try {{ await crypto.subtle.digest(null, enc); }} catch (e) {{ nullAlgErr = e.name; }}
  let md5Err = "none";
  try {{ await crypto.subtle.digest("MD5", enc); }} catch (e) {{ md5Err = e.name; }}

  const opaqueFrame = document.createElement("iframe");
  opaqueFrame.setAttribute("sandbox", "allow-scripts");
  opaqueFrame.srcdoc = `<script>(async () => {{
    const r = {{ origin: window.origin }};
    for (const m of ["estimate", "persisted", "persist"]) {{
      try {{ await navigator.storage[m](); r[m] = "ok"; }} catch (e) {{ r[m] = "ERR:" + e.name; }}
    }}
    await fetch(location.origin === "null" ? "__BASE__/opaque" : "/opaque", {{ method: "POST", body: JSON.stringify(r) }});
  }})();<\\/script>`;
  document.body.appendChild(opaqueFrame);
  const opaqueStorage = await (async () => {{
    for (let i = 0; i < 60; i += 1) {{
      const r = await (await fetch("/opaque")).json();
      if (r) return r;
      await new Promise(res => setTimeout(res, 25));
    }}
    return "timeout";
  }})();

  out.promises = {{
    storageSame: navigator.storage === navigator.storage,
    estimateTypes: [typeof est.quota === "number" && est.quota > 0, typeof est.usage === "number" && est.usage >= 0],
    persisted,
    persist,
    opaqueStorage,
    cryptoSame: window.crypto === window.crypto && crypto.subtle === crypto.subtle,
    uuidV4: /^[0-9a-f]{{8}}-[0-9a-f]{{4}}-4[0-9a-f]{{3}}-[89ab][0-9a-f]{{3}}-[0-9a-f]{{12}}$/.test(uuid),
    rndSame: retBuf === buf,
    floatRndErr,
    bigRndErr,
    sha1,
    sha256Str,
    sha256Obj,
    sha384,
    sha512,
    emptyAlgErr,
    nullAlgErr,
    md5Err,
  }};

  // 4. HTMLScriptElement attributes & dynamic classic scripts
  window.__wapi3Log = [];
  const probe = document.createElement("script");
  const initAsync = probe.async;
  probe.setAttribute("async", "");
  probe.removeAttribute("async");
  const afterRemoveAsync = probe.async;
  probe.crossOrigin = "";
  const coEmpty = probe.crossOrigin;
  probe.crossOrigin = "use-credentials";
  const coCred = probe.crossOrigin;
  probe.crossOrigin = "bogus";
  const coBogus = probe.crossOrigin;
  probe.crossOrigin = null;
  const coNull = probe.crossOrigin;
  probe.referrerPolicy = "NO-REFERRER";
  const rpSet = probe.referrerPolicy;
  probe.referrerPolicy = "INVALID";
  const rpInvalid = probe.referrerPolicy;
  probe.referrerPolicy = null;
  const rpNull = [probe.getAttribute("referrerpolicy"), probe.referrerPolicy];
  probe.fetchPriority = "HIGH";
  const fpHigh = probe.fetchPriority;
  probe.fetchPriority = "bogus";
  const fpBogus = probe.fetchPriority;
  probe.integrity = "sha256-abc";
  probe.charset = "utf-8";
  probe.event = "onload";
  probe.htmlFor = "window";

  const inline = document.createElement("script");
  inline.textContent = "window.__wapi3Log.push('inline-tc');";
  document.body.appendChild(inline);

  const inlineIt = document.createElement("script");
  inlineIt.innerText = "window.__wapi3Log.push('inline-it');";
  document.body.appendChild(inlineIt);

  const emptySrc = document.createElement("script");
  emptySrc.textContent = "window.__wapi3Log.push('empty-src-body');";
  const emptySrcErr = await new Promise(resolve => {{
    emptySrc.addEventListener("load", () => resolve("load"));
    emptySrc.addEventListener("error", e => resolve(["error", e.bubbles, e.cancelable, e.isTrusted]));
    emptySrc.setAttribute("src", "");
    document.body.appendChild(emptySrc);
  }});

  const dataPlain = document.createElement("script");
  const dataPlainRes = await new Promise(resolve => {{
    dataPlain.onload = () => resolve("load");
    dataPlain.onerror = () => resolve("error");
    dataPlain.src = "data:text/javascript,window.__wapi3Log.push('data-plain')%3B";
    document.body.appendChild(dataPlain);
  }});

  const dataB64 = document.createElement("script");
  const dataB64Res = await new Promise(resolve => {{
    dataB64.onload = () => resolve("load");
    dataB64.onerror = () => resolve("error");
    dataB64.src = "data:text/javascript;base64,{DATA_B64}";
    document.body.appendChild(dataB64);
  }});

  const missing = document.createElement("script");
  const missingRes = await new Promise(resolve => {{
    missing.onload = () => resolve("load");
    missing.onerror = e => resolve(["error", e.bubbles, e.cancelable, e.isTrusted]);
    missing.src = "/missing.js";
    document.body.appendChild(missing);
  }});

  const errEvents = [];
  window.onerror = (msg, src, line, col, err) => {{
    errEvents.push({{
      via: "onerror",
      msg: String(msg),
      src: String(src).split("/").pop(),
      line,
      col,
      errName: err && err.name,
      curScript: document.currentScript ? document.currentScript.tagName : null,
    }});
    return true;
  }};
  const errListener = e => {{
    errEvents.push({{
      via: "listener",
      instance: e instanceof ErrorEvent,
      dp: e.defaultPrevented,
      line: e.lineno,
      col: e.colno,
      errName: e.error && e.error.name,
      curScript: document.currentScript ? document.currentScript.tagName : null,
    }});
  }};
  window.addEventListener("error", errListener);

  const throwRes = await new Promise(resolve => {{
    const s = document.createElement("script");
    s.src = "/throw.js";
    s.onload = () => resolve("load");
    s.onerror = () => resolve("error");
    document.body.appendChild(s);
  }});
  const syntaxRes = await new Promise(resolve => {{
    const s = document.createElement("script");
    s.src = "/syntax.js";
    s.onload = () => resolve("load");
    s.onerror = () => resolve("error");
    document.body.appendChild(s);
  }});
  window.removeEventListener("error", errListener);
  window.onerror = null;

  out.scripts = {{
    initAsync,
    afterRemoveAsync,
    crossOrigin: [coEmpty, coCred, coBogus, coNull],
    referrerPolicy: [rpSet, rpInvalid, rpNull],
    fetchPriority: [fpHigh, fpBogus],
    reflected: [probe.integrity, probe.charset, probe.event, probe.htmlFor, probe.getAttribute("for")],
    supports: [HTMLScriptElement.supports("classic"), HTMLScriptElement.supports("CLASSIC"), HTMLScriptElement.supports("bogus")],
    log: window.__wapi3Log,
    emptySrcErr,
    dataPlainRes,
    dataB64Res,
    missingRes,
    throwRes,
    syntaxRes,
    errEvents,
  }};
  return out;
}})()"""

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
                    + WAPI3_ASYNC.replace("__BASE__", base_url)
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
            elif self.path == "/throw.js":
                body = b"throw new RangeError('boom');\n"
                ctype = "application/javascript"
            elif self.path == "/syntax.js":
                body = b"const = ;\n"
                ctype = "application/javascript"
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
    profile_dir = Path(tempfile.mkdtemp(prefix="pyv8c-wapi3-chrome-"))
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
        assert state["event"].wait(15), "Chrome did not post WAPI-3 report"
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
                    "window.__wapi3Done = null; window.__wapi3Err = null;"
                    + WAPI3_ASYNC.replace("__BASE__", base)
                    + ".then(r => { window.__wapi3Done = r; })"
                    + ".catch(e => { window.__wapi3Err = String(e && e.stack || e); });"
                )
                for _ in range(100):
                    state = page.evaluate_json(
                        "({ done: window.__wapi3Done !== null, err: window.__wapi3Err })"
                    )
                    if state["err"] is not None:
                        raise RuntimeError(state["err"])
                    if state["done"]:
                        return page.evaluate_json("window.__wapi3Done")
                    time.sleep(0.05)
                raise TimeoutError("pyv8c WAPI-3 script did not finish")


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
