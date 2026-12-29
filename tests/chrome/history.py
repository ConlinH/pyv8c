"""Session history, PopStateEvent, HashChangeEvent and top-level script navigation."""

from __future__ import annotations

import json
import os
import threading
import time
from http.server import BaseHTTPRequestHandler

from . import fixture

PHASE_A_HTML = r"""<!doctype html><html><head><meta charset="utf-8"><title>history-a</title></head><body>
<iframe id="f" src="/frame1"></iframe>
<script>
window.__events = [];
window.addEventListener("popstate", e => window.__events.push({
  t: "popstate",
  state: e.state,
  eq: e.state === history.state,
  href: location.href,
  hash: location.hash,
  isTrusted: e.isTrusted,
  bubbles: e.bubbles,
  cancelable: e.cancelable,
  composed: e.composed,
  hasUAVisualTransition: e.hasUAVisualTransition,
}));
window.addEventListener("hashchange", e => window.__events.push({
  t: "hashchange",
  oldURL: e.oldURL,
  newURL: e.newURL,
  isTrusted: e.isTrusted,
  bubbles: e.bubbles,
  cancelable: e.cancelable,
  composed: e.composed,
}));
window.__loadPhaseA = () => {
  const b = history.length;
  location.hash = "inload";
  window.__inLoadDelta = history.length - b;
  location.hash = "init";
};
window.__runPhaseA = async () => {
  const out = {};
  const origin = location.origin;
  const rel = u => u ? u.replace(origin, "") : u;
  out.inLoadDelta = window.__inLoadDelta;

  const p1 = new PopStateEvent("popstate");
  const obj = { x: 1 };
  const p2 = new PopStateEvent("popstate", { state: obj, bubbles: true, cancelable: true, hasUAVisualTransition: true });
  const h1 = new HashChangeEvent("hashchange");
  const h2 = new HashChangeEvent("hashchange", { oldURL: "http://a", newURL: "http://b", bubbles: true });
  out.ctors = {
    p1: [p1.type, p1.state, p1.bubbles, p1.cancelable, p1.composed, p1.isTrusted, p1.hasUAVisualTransition],
    p2: [p2.type, p2.state === obj, p2.bubbles, p2.cancelable, p2.composed, p2.isTrusted, p2.hasUAVisualTransition],
    h1: [h1.type, h1.oldURL, h1.newURL, h1.bubbles, h1.cancelable, h1.composed, h1.isTrusted],
    h2: [h2.type, h2.oldURL, h2.newURL, h2.bubbles, h2.cancelable, h2.composed, h2.isTrusted],
  };

  const fn = () => {};
  document.body.onpopstate = fn;
  const reflected = window.onpopstate === fn;
  window.onpopstate = null;
  out.bodyReflect = [reflected, document.body.onpopstate === null];

  await new Promise(r => setTimeout(r, 30));
  const baseLen = history.length;
  window.__events.length = 0;
  const src = { nested: [1, 2], m: new Map([["k", "v"]]) };
  history.pushState(src, "", "/pushed?x=2#h1");
  src.nested.push(3);
  const sA = history.state;
  const sB = history.state;
  out.afterPush1 = {
    lenDelta: history.length - baseLen,
    url: rel(location.href),
    docURL: rel(document.URL),
    cloned: sA.nested.length === 2 && sA.m.get("k") === "v",
    sameRef: sA === sB,
    eventsSync: window.__events.length,
  };

  history.replaceState({ step: "rep1" }, "");
  out.repOmit = [history.length - baseLen, rel(location.href), history.state];
  history.replaceState({ step: "rep2" }, "", null);
  out.repNull = [history.length - baseLen, rel(location.href), history.state];
  history.replaceState({ step: "rep3" }, "", undefined);
  out.repUndef = [history.length - baseLen, rel(location.href), history.state];
  history.replaceState({ step: "rep4" }, "", "");
  out.repEmpty = [history.length - baseLen, rel(location.href), history.state];
  history.pushState(undefined, "", "#h2");
  out.pushUndef = [history.length - baseLen, location.hash, history.state === null, history.state === undefined];

  out.errs = {};
  for (const [k, f] of [
    ["fn", () => history.pushState(() => {}, "")],
    ["sym", () => history.pushState(Symbol("x"), "")],
    ["crossOrigin", () => history.pushState({}, "", "https://example.com/a")],
    ["diffPort", () => history.pushState({}, "", "http://127.0.0.1:1/a")],
    ["diffScheme", () => history.pushState({}, "", "https://127.0.0.1:" + location.port + "/a")],
    ["badUrl", () => history.pushState({}, "", "http://[invalid")],
    ["missingArgs0", () => history.pushState()],
    ["missingArgs1", () => history.pushState({})],
    ["assignBad", () => location.assign("http://[bad")],
    ["replaceBad", () => location.replace("http://[bad")],
    ["hrefBad", () => { location.href = "http://[bad"; }],
    ["protoBad", () => { location.protocol = "not a proto"; }],
  ]) {
    try { f(); out.errs[k] = "ok"; } catch (e) { out.errs[k] = e.name; }
  }

  const norm = ev => ev.t === "popstate"
    ? { t: ev.t, state: ev.state, eq: ev.eq, url: rel(ev.href), hash: ev.hash, trusted: ev.isTrusted, bubbles: ev.bubbles, cancelable: ev.cancelable, composed: ev.composed, uv: ev.hasUAVisualTransition }
    : { t: ev.t, oldURL: rel(ev.oldURL), newURL: rel(ev.newURL), trusted: ev.isTrusted, bubbles: ev.bubbles, cancelable: ev.cancelable, composed: ev.composed };

  window.__events.length = 0;
  history.replaceState({ beforeHash: true }, "");
  const lHash = history.length;
  location.hash = "h3";
  out.hashSync = [location.hash, history.length - lHash, history.state, window.__events.map(norm)];
  await new Promise(r => setTimeout(r, 30));
  out.hashAsync = [history.length - lHash, window.__events.map(norm)];

  window.__events.length = 0;
  const lSame = history.length;
  location.hash = "h3";
  await new Promise(r => setTimeout(r, 30));
  out.sameHash = [history.length - lSame, window.__events.length];

  window.__events.length = 0;
  const lRep = history.length;
  location.replace("#h4");
  out.repHashSync = [location.hash, history.length - lRep, window.__events.map(norm)];
  await new Promise(r => setTimeout(r, 30));
  out.repHashAsync = [history.length - lRep, window.__events.map(norm)];

  window.__events.length = 0;
  const lEmpty = history.length;
  location.hash = "";
  out.emptyHashSync = [rel(location.href), location.hash, history.length - lEmpty, window.__events.map(norm)];
  await new Promise(r => setTimeout(r, 30));
  out.emptyHashAsync = window.__events.map(norm);

  window.__events.length = 0;
  location.href = location.href.split("#")[0] + "#";
  await new Promise(r => setTimeout(r, 30));
  out.poundHref = window.__events.map(norm);

  history.scrollRestoration = "manual";
  history.replaceState({ k: 0 }, "", "/phase1#s0");
  const s0ref = history.state;
  history.pushState({ k: 1 }, "", "/phase1#s1");
  const srInherited = history.scrollRestoration;
  history.scrollRestoration = "auto";
  history.pushState({ k: 2 }, "", "/phase1#s2");
  const lTrav = history.length;
  window.__events.length = 0;
  history.back();
  const backSync = [location.hash, history.state, window.__events.length];
  await new Promise(r => setTimeout(r, 30));
  const backAsync = [location.hash, history.state, history.scrollRestoration, window.__events.map(norm)];
  history.pushState({ k: 99 }, "", "/phase1#s99");
  const afterTruncate = [history.length - lTrav, location.hash, history.state];
  window.__events.length = 0;
  history.go(-2);
  await new Promise(r => setTimeout(r, 30));
  const goBack2 = [location.hash, history.state, history.state === s0ref, history.scrollRestoration, window.__events.map(norm)];
  window.__events.length = 0;
  history.go(-100);
  history.go(100);
  await new Promise(r => setTimeout(r, 30));
  const outOfRange = [location.hash, window.__events.length];
  history.pushState({ p: 1 }, "", "/sub1");
  history.pushState({ p: 2 }, "", "/sub2");
  window.__events.length = 0;
  history.back();
  await new Promise(r => setTimeout(r, 30));
  const pathBack = [rel(location.href), history.state, window.__events.map(norm)];
  out.traversal = { srInherited, backSync, backAsync, afterTruncate, goBack2, outOfRange, pathBack };

  const log = [];
  window.onpopstate = e => log.push("onpop:" + JSON.stringify(e.state));
  window.onhashchange = e => log.push("onhash:" + rel(e.oldURL) + "->" + rel(e.newURL));
  window.addEventListener("popstate", e => log.push("addpop:" + JSON.stringify(e.state)));
  window.addEventListener("hashchange", e => log.push("addhash:" + rel(e.oldURL) + "->" + rel(e.newURL)));
  history.pushState({ a: 1 }, "", "#one");
  history.pushState({ a: 2 }, "", "#two");
  history.back();
  await new Promise(r => setTimeout(r, 30));
  out.handlers = log;

  const topBeforeFrame = history.length;
  const f = document.getElementById("f");
  const cw = f.contentWindow;
  cw.history.pushState({ f: 1 }, "", "/frame1#fh1");
  const framePush = [history.length - topBeforeFrame, rel(cw.location.href), cw.history.state];
  cw.location.replace("/frame2");
  await new Promise(r => f.addEventListener("load", r, { once: true }));
  out.frame = { framePush, afterReplace: [history.length - topBeforeFrame, rel(f.contentWindow.location.href)] };
  return out;
};
window.addEventListener("load", () => window.__loadPhaseA());
if (__REPORT_A__) {
  window.addEventListener("load", () => {
    setTimeout(async () => {
      try {
        const data = await window.__runPhaseA();
        data.webdriver = navigator.webdriver;
        await fetch("/report?phase=a", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(data) });
      } catch (e) {
        await fetch("/report?phase=a", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ fatal: String(e) }) });
      }
    }, 0);
  });
}
</script></body></html>"""

PHASE_B_SCRIPT = r"""
(() => {
  const origin = location.origin;
  const rel = u => u ? u.replace(origin, "") : u;
  const st = JSON.parse(sessionStorage.getItem("__nav") || '{"step":0,"log":[]}');
  const save = () => sessionStorage.setItem("__nav", JSON.stringify(st));
  const cur = () => ({
    step: st.step,
    url: rel(location.href),
    path: window.__path,
    ref: rel(document.referrer),
    httpRef: rel(window.__httpRef),
    name: window.name,
    state: history.state,
    lenDelta: st.baseLen === undefined ? 0 : history.length - st.baseLen,
  });
  if (st.step === 0) {
    st.baseLen = history.length;
    window.name = "hist-win";
    history.replaceState({ doc: 1 }, "");
    st.log.push(cur());
    st.step = 1;
    save();
    location.href = "/nav2?stale";
    location.href = "/nav2?via=href";
    return;
  }
  if (st.step === 1) {
    st.log.push(cur());
    st.step = 2;
    save();
    location.replace("/nav2?via=replace");
    return;
  }
  if (st.step === 2) {
    history.replaceState({ keep: 42 }, "");
    st.prevSeq = window.__seq;
    st.log.push(cur());
    st.step = 3;
    save();
    location.reload();
    return;
  }
  if (st.step === 3) {
    const info = cur();
    info.reloaded = window.__seq !== st.prevSeq;
    st.log.push(info);
    st.step = 4;
    save();
    location.search = "?q=9";
    return;
  }
  if (st.step === 4) {
    st.log.push(cur());
    st.step = 5;
    save();
    location.pathname = "/nav3";
    return;
  }
  if (st.step === 5) {
    st.log.push(cur());
    st.step = 6;
    save();
    window.location = "/nav4";
    return;
  }
  if (st.step === 6) {
    st.log.push(cur());
    st.step = 7;
    save();
    document.location = "/nav5";
    return;
  }
  if (st.step === 7) {
    st.log.push(cur());
    st.step = 8;
    save();
    history.go(-5);
    return;
  }
  if (st.step === 8) {
    st.log.push(cur());
    st.step = 9;
    save();
    history.forward();
    return;
  }
  if (st.step === 9) {
    st.log.push(cur());
    st.step = 10;
    save();
    window.__phaseBResult = { log: st.log, webdriver: navigator.webdriver };
    if (st.report) {
      fetch("/report?phase=b", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(window.__phaseBResult) });
    }
  }
})();
"""


def make_handler():
    state = {
        "events": {"a": threading.Event(), "b": threading.Event()},
        "reports": {},
        "report_a": True,
        "report_b": True,
        "lock": threading.Lock(),
    }

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            phase = self.path.split("phase=", 1)[-1]
            data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            with state["lock"]:
                state["reports"][phase] = data
            state["events"][phase].set()
            self.send_response(204)
            self.end_headers()

        def do_GET(self):
            path = self.path
            ref = self.headers.get("Referer", "")
            if path.startswith("/phase1"):
                with state["lock"]:
                    report_a = "true" if state["report_a"] else "false"
                body = PHASE_A_HTML.replace("__REPORT_A__", report_a).encode("utf-8")
            elif path.startswith("/frame"):
                body = (
                    f"<!doctype html><html><body><p>{path}</p>"
                    f"<script>window.__path={json.dumps(path)};</script></body></html>"
                ).encode("utf-8")
            elif path.startswith("/nav"):
                with state["lock"]:
                    report_flag = "true" if state["report_b"] else "false"
                init = (
                    f'if (!sessionStorage.getItem("__nav")) sessionStorage.setItem("__nav", JSON.stringify({{step:0,log:[],report:{report_flag}}}));'
                    if path.startswith("/nav1")
                    else ""
                )
                body = (
                    f"<!doctype html><html><head><meta charset='utf-8'><title>{path}</title></head><body>"
                    f"<script>window.__path={json.dumps(path)};window.__httpRef={json.dumps(ref)};"
                    f"window.__seq=Math.random();"
                    f'window.addEventListener("load", () => setTimeout(() => {{ {init} {PHASE_B_SCRIPT} }}, 0));'
                    f"</script></body></html>"
                ).encode("utf-8")
            else:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Cache-Control", "no-store")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    return Handler, state


def run(trial):
    handler, state = make_handler()
    with trial.serve(handler) as server:
        base = fixture.origin(server)

        def observe():
            with fixture.chrome(base + "/phase1?q=1#init"):
                assert state["events"]["a"].wait(25), "Chrome phase A timeout"
            with fixture.chrome(base + "/nav1"):
                assert state["events"]["b"].wait(25), "Chrome phase B timeout"
            with state["lock"]:
                chrome_a = dict(state["reports"]["a"])
                chrome_b = dict(state["reports"]["b"])
            assert chrome_a.pop("webdriver") is False
            assert chrome_b.pop("webdriver") is False
            return {
                "browser": os.environ["PYV8C_CHROME_VERSION"],
                "webdriver": False,
                "phaseA": chrome_a,
                "phaseB": chrome_b,
            }

        reference = trial.observe(observe)
        with state["lock"]:
            state["report_a"] = False
            state["report_b"] = False

        with fixture.browser() as browser, browser.new_profile() as profile:
            with profile.new_page() as page_a:
                page_a.goto(base + "/phase1?q=1#init", timeout=10, wait_until="load")
                py_a = fixture.evaluate_async(page_a, "window.__runPhaseA()", attempts=120)
            with profile.new_page() as page_b:
                page_b.goto(base + "/nav1", timeout=10, wait_until="load")
                deadline = time.monotonic() + 15
                py_b = None
                while time.monotonic() < deadline:
                    try:
                        val = page_b.evaluate_json("window.__phaseBResult || null")
                        if val is not None:
                            py_b = val
                            break
                    except Exception:
                        pass
                    time.sleep(0.05)
                assert py_b is not None, "pyv8c phase B timeout"

    assert reference["webdriver"] is False
    expected = {
        "phaseA": reference["phaseA"],
        "phaseB": reference["phaseB"],
    }
    py_b = {k: v for k, v in py_b.items() if k != "webdriver"}
    actual = {"phaseA": py_a, "phaseB": py_b}
    diffs = []
    fixture.compare("", expected, actual, diffs)
    return fixture.report(
        {"browser": reference["browser"], "webdriver": reference["webdriver"], **expected},
        actual,
        diffs,
    )
