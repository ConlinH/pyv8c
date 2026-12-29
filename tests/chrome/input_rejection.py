"""KeyboardEvent, WheelEvent, InputEvent, PromiseRejectionEvent and rejection lifecycle."""

from . import fixture

HTML = r"""<!doctype html><html><head><meta charset="utf-8"><title>input-rejection</title></head><body>
<iframe id="f" srcdoc="<script>window.__u=[];window.addEventListener(&quot;unhandledrejection&quot;,e=>window.__u.push(e.reason));Promise.reject(&quot;in-frame&quot;);</script>"></iframe>
<script>
window.__topU = [];
window.__topE = [];
window.addEventListener("unhandledrejection", e => window.__topU.push(e.reason));
window.addEventListener("error", e => window.__topE.push(String(e.error)));
</script>
<script type="module">
await Promise.reject("tla-err");
</script>
<script>
window.__runProbe = async () => {
  const out = {};

  // 1. KeyboardEvent
  const k0 = new KeyboardEvent("keydown");
  const k1 = new KeyboardEvent("keydown", {
    key: "a", code: "KeyA", location: 1, ctrlKey: true, shiftKey: true,
    altKey: false, metaKey: true, repeat: true, isComposing: true,
    charCode: 97, keyCode: 65, modifierCapsLock: true, modifierAltGraph: true,
    modifierNumLock: true, modifierScrollLock: true, modifierFn: true, modifierSymbol: true,
    bubbles: true, cancelable: true, detail: 2
  });
  const ki = new KeyboardEvent("keydown");
  ki.initKeyboardEvent("keyup", true, true, window, "U+0041", 2, true, true, true, true);
  out.keyboard = {
    k0: [k0.key, k0.code, k0.location, k0.ctrlKey, k0.shiftKey, k0.altKey, k0.metaKey, k0.repeat, k0.isComposing, k0.charCode, k0.keyCode, k0.which, k0.isTrusted, k0.bubbles, k0.cancelable, k0.composed],
    k1: [k1.key, k1.code, k1.location, k1.ctrlKey, k1.shiftKey, k1.altKey, k1.metaKey, k1.repeat, k1.isComposing, k1.charCode, k1.keyCode, k1.which,
         k1.getModifierState("Control"), k1.getModifierState("Shift"), k1.getModifierState("Alt"), k1.getModifierState("Meta"),
         k1.getModifierState("CapsLock"), k1.getModifierState("AltGraph"), k1.getModifierState("NumLock"),
         k1.getModifierState("ScrollLock"), k1.getModifierState("Fn"), k1.getModifierState("Symbol"), k1.getModifierState("Unknown")],
    consts: [KeyboardEvent.DOM_KEY_LOCATION_STANDARD, KeyboardEvent.DOM_KEY_LOCATION_LEFT, KeyboardEvent.DOM_KEY_LOCATION_RIGHT, KeyboardEvent.DOM_KEY_LOCATION_NUMPAD],
    whichCases: [
      ["kd_k65", new KeyboardEvent("keydown", { keyCode: 65 })],
      ["kd_c97", new KeyboardEvent("keydown", { charCode: 97 })],
      ["kp_both", new KeyboardEvent("keypress", { keyCode: 65, charCode: 97 })],
      ["kd_neg", new KeyboardEvent("keydown", { keyCode: -1 })],
    ].map(([l, k]) => [l, k.keyCode, k.charCode, k.which]),
    initKey: [ki.type, ki.bubbles, ki.cancelable, ki.view === window, ki.key, ki.code, ki.location, ki.ctrlKey, ki.altKey, ki.shiftKey, ki.metaKey],
  };

  // 2. WheelEvent (including momentum & Blink wheelDelta rules)
  const w0 = new WheelEvent("wheel");
  const w1 = new WheelEvent("wheel", { deltaX: 10.5, deltaY: -20.25, deltaZ: 3, deltaMode: 1, clientX: 5, clientY: 6, ctrlKey: true, wheelDeltaX: 120, wheelDeltaY: -240, momentum: true });
  const w2 = new WheelEvent("wheel", { deltaX: 50, deltaY: -80 });
  const w3 = new WheelEvent("wheel", { deltaX: 50, deltaY: 0 });
  out.wheel = {
    hasMomentum: "momentum" in WheelEvent.prototype,
    w0: [w0.deltaX, w0.deltaY, w0.deltaZ, w0.deltaMode, w0.wheelDelta, w0.wheelDeltaX, w0.wheelDeltaY, w0.momentum, w0.isTrusted],
    w1: [w1.deltaX, w1.deltaY, w1.deltaZ, w1.deltaMode, w1.wheelDelta, w1.wheelDeltaX, w1.wheelDeltaY, w1.momentum, w1.clientX, w1.clientY, w1.ctrlKey],
    w2: [w2.wheelDelta, w2.wheelDeltaX, w2.wheelDeltaY],
    w3: [w3.wheelDelta, w3.wheelDeltaX, w3.wheelDeltaY],
    consts: [WheelEvent.DOM_DELTA_PIXEL, WheelEvent.DOM_DELTA_LINE, WheelEvent.DOM_DELTA_PAGE],
  };

  // 3. InputEvent
  const i0 = new InputEvent("input");
  const i1 = new InputEvent("beforeinput", { data: "x", inputType: "insertText", isComposing: true, bubbles: true, cancelable: true });
  out.input = {
    i0: [i0.data, i0.inputType, i0.isComposing, i0.dataTransfer, i0.getTargetRanges().length, i0.isTrusted],
    i1: [i1.data, i1.inputType, i1.isComposing, i1.bubbles, i1.cancelable],
    dataNull: new InputEvent("input", { data: null }).data,
    dataUndef: new InputEvent("input", { data: undefined }).data,
    dataEmpty: new InputEvent("input", { data: "" }).data,
  };

  // 4. MouseEvent EventModifierInit
  const me = new MouseEvent("click", { modifierCapsLock: true, modifierAltGraph: true });
  out.mouseMods = [me.getModifierState("CapsLock"), me.getModifierState("AltGraph"), me.getModifierState("Control")];

  // 5. PromiseRejectionEvent constructor & validation
  const pOk = Promise.resolve(1);
  const pr1 = new PromiseRejectionEvent("unhandledrejection", { promise: pOk });
  const reasonObj = { err: 1 };
  const pr2 = new PromiseRejectionEvent("unhandledrejection", { promise: pOk, reason: reasonObj, cancelable: true });
  let thenCalled = 0;
  const thenable = { then(r) { thenCalled++; r(7); } };
  const prT = new PromiseRejectionEvent("x", { promise: thenable });
  const prErrs = {};
  for (const [k, f] of [
    ["noDict", () => new PromiseRejectionEvent("x")],
    ["emptyDict", () => new PromiseRejectionEvent("x", {})],
    ["undefPromise", () => new PromiseRejectionEvent("x", { promise: undefined })],
    ["nullPromise", () => new PromiseRejectionEvent("x", { promise: null })],
  ]) {
    try { const r = f(); prErrs[k] = ["ok", r.promise instanceof Promise, r.promise === pOk]; } catch (e) { prErrs[k] = e.name; }
  }
  out.pr = {
    pr1: [pr1.type, pr1.promise === pOk, pr1.reason === undefined, pr1.bubbles, pr1.cancelable, pr1.composed, pr1.isTrusted],
    pr2: [pr2.promise === pOk, pr2.reason === reasonObj, pr2.cancelable],
    coerce: [prT.promise instanceof Promise, thenCalled],
    errs: prErrs,
  };

  // 6. body handler reflection
  const fn = () => {};
  document.body.onunhandledrejection = fn;
  const r1 = window.onunhandledrejection === fn;
  window.onunhandledrejection = null;
  const r2 = document.body.onunhandledrejection === null;
  document.body.onrejectionhandled = fn;
  const r3 = window.onrejectionhandled === fn;
  window.onrejectionhandled = null;
  const r4 = document.body.onrejectionhandled === null;
  out.bodyReflect = [r1, r2, r3, r4];

  // 7. TLA + iframe (already settled before __runProbe in setTimeout)
  await new Promise(r => setTimeout(r, 30));
  out.tlaAndFrame = {
    topU: window.__topU,
    topE: window.__topE,
    frameU: document.getElementById("f").contentWindow.__u,
  };

  // 8. Lifecycle: immediate, microtask, unhandled + late catch, prevented + late catch, catch inside handler, onunhandledrejection returning false
  const log = [];
  const onU = e => log.push({ t: "u", reason: e.reason, bubbles: e.bubbles, cancelable: e.cancelable, composed: e.composed, trusted: e.isTrusted, isP: e.promise instanceof Promise });
  const onH = e => log.push({ t: "h", reason: e.reason, bubbles: e.bubbles, cancelable: e.cancelable, composed: e.composed, trusted: e.isTrusted, isP: e.promise instanceof Promise });
  const onPrev = e => { if (e.reason === "prev") e.preventDefault(); };
  window.addEventListener("unhandledrejection", onU);
  window.addEventListener("unhandledrejection", onPrev);
  window.addEventListener("rejectionhandled", onH);
  Promise.reject("immediate").catch(() => {});
  const pMicro = Promise.reject("micro");
  queueMicrotask(() => pMicro.catch(() => {}));
  const pLater = Promise.reject("later");
  const pPrev = Promise.reject("prev");
  await new Promise(r => setTimeout(r, 20));
  const afterU = [...log];
  pLater.catch(() => {});
  pPrev.catch(() => {});
  const syncHLen = log.length;
  await new Promise(r => setTimeout(r, 20));
  window.removeEventListener("unhandledrejection", onU);
  window.removeEventListener("unhandledrejection", onPrev);
  window.removeEventListener("rejectionhandled", onH);

  // catch inside handler
  const insideLog = [];
  const h1 = e => {
    if (e.reason === "catch-inside") {
      insideLog.push("unhandled");
      e.promise.catch(() => insideLog.push("caught"));
    }
  };
  const h2 = e => { if (e.reason === "catch-inside") insideLog.push("rejectionhandled"); };
  window.addEventListener("unhandledrejection", h1);
  window.addEventListener("rejectionhandled", h2);
  Promise.reject("catch-inside");
  await new Promise(r => setTimeout(r, 30));
  window.removeEventListener("unhandledrejection", h1);
  window.removeEventListener("rejectionhandled", h2);

  // onunhandledrejection return false
  let retFalsePrevented = null;
  window.onunhandledrejection = () => false;
  window.addEventListener("unhandledrejection", e => { if (e.reason === "ret-false") retFalsePrevented = e.defaultPrevented; }, { once: true });
  Promise.reject("ret-false");
  await new Promise(r => setTimeout(r, 20));
  window.onunhandledrejection = null;

  // Worker
  const wcode = `
    const log = [];
    self.addEventListener("unhandledrejection", e => log.push(["u", e.reason, e.cancelable, e.isTrusted]));
    self.addEventListener("rejectionhandled", e => log.push(["h", e.reason, e.cancelable, e.isTrusted]));
    const p = Promise.reject("w-err");
    setTimeout(() => { p.catch(() => {}); setTimeout(() => postMessage(log), 20); }, 20);
  `;
  const w = new Worker(URL.createObjectURL(new Blob([wcode], { type: "text/javascript" })));
  const workerLog = await new Promise(r => { w.onmessage = e => { w.terminate(); r(e.data); }; });

  out.lifecycle = { afterU, syncHLen, finalLog: log, insideLog, retFalsePrevented, workerLog };
  return out;
};
if (location.search.includes("chrome")) {
  window.addEventListener("load", () => {
    setTimeout(async () => {
      try {
        const data = await window.__runProbe();
        data.webdriver = navigator.webdriver;
        await fetch("/done", { method: "POST", body: JSON.stringify(data) });
      } catch (e) {
        await fetch("/done", { method: "POST", body: JSON.stringify({ error: String(e && e.stack || e) }) });
      }
    }, 0);
  });
}
</script></body></html>"""


def run(trial):
    return fixture.compare_html(trial, HTML, foreground=False, synchronous=False)
