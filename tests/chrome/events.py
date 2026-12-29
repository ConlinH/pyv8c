"""Hit testing, focus, pointer events and form activation."""

from . import fixture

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
window.__runProbe = () => {
  const out = {};
  // This scenario always uses a live foreground tab, even when DOM is cached.
  out.activeDocument = [document.hidden, document.visibilityState, document.hasFocus()];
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
    const data = { webdriver: navigator.webdriver, ...window.__runProbe() };
    fetch("/done", { method: "POST", body: JSON.stringify(data) });
  });
}
</script></body></html>"""


def run(trial):
    return fixture.compare_html(trial, HTML, foreground=True, synchronous=True)
