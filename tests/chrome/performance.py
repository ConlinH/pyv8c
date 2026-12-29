"""Performance timeline, events, abort signals, crypto and dynamic scripts."""

from __future__ import annotations

import base64

from .page import PageHandler, run_probe

DATA_B64 = base64.b64encode(b"window.__scriptLog.push('data-b64');").decode("ascii")

SCRIPT = f"""(async () => {{
  const out = {{}};

  const connection = navigator.connection;
  const pendingBattery = navigator.getBattery();
  out.batteryPromise = pendingBattery === navigator.getBattery();
  const battery = await pendingBattery;
  const quota = navigator.webkitPersistentStorage;
  let syncQuota = true;
  const usage = new Promise((resolve, reject) => quota.queryUsageAndQuota((used, limit) =>
    resolve([syncQuota, typeof used, used >= 0, typeof limit, limit > 0]), reject));
  syncQuota = false;
  out.quota = [String(quota), quota === navigator.webkitTemporaryStorage,
    typeof globalThis.DeprecatedStorageQuota, Reflect.ownKeys(Object.getPrototypeOf(quota)).map(String),
    await usage, await new Promise((resolve, reject) => quota.requestQuota(1234, resolve, reject))];
  out.device = [connection === navigator.connection, connection instanceof NetworkInformation,
    typeof connection.effectiveType, typeof connection.rtt, typeof connection.downlink,
    typeof connection.saveData, battery instanceof BatteryManager,
    battery === await navigator.getBattery(), typeof battery.charging, typeof battery.chargingTime,
    typeof battery.dischargingTime, typeof battery.level];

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
  window.__scriptLog = [];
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
  inline.textContent = "window.__scriptLog.push('inline-tc');";
  document.body.appendChild(inline);

  const inlineIt = document.createElement("script");
  inlineIt.innerText = "window.__scriptLog.push('inline-it');";
  document.body.appendChild(inlineIt);

  const emptySrc = document.createElement("script");
  emptySrc.textContent = "window.__scriptLog.push('empty-src-body');";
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
    dataPlain.src = "data:text/javascript,window.__scriptLog.push('data-plain')%3B";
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
    log: window.__scriptLog,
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


class Handler(PageHandler):
    def do_GET(self):
        if self.path == "/throw.js":
            body = b"throw new RangeError('boom');\n"
            ctype = "application/javascript"
        elif self.path == "/syntax.js":
            body = b"const = ;\n"
            ctype = "application/javascript"
        else:
            return super().do_GET()
        self.respond(body, ctype)


def run(trial):
    return run_probe(trial, SCRIPT, Handler)
