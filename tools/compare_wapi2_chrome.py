"""Compare WAPI-2 behavior against real headed local Chrome (zero CDP / zero automation).

Launches /Applications/Google Chrome.app/Contents/MacOS/Google Chrome directly with a
temporary profile and no remote debugging port, no headless flag, no --enable-automation,
and no Playwright. Both Chrome and pyv8c load the exact same local loopback fixture page
and compare document.cookie writes, HttpOnly protection, form controls, collections,
RadioNodeList, form.reset(), state pseudo-classes (including :target), and wire Cookie headers.
"""

from __future__ import annotations

import json
import shutil
import subprocess
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from pyv8c import Browser

CHROME_CANDIDATES = (
    Path("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
    Path("/Applications/Google Chrome Canary.app/Contents/MacOS/Google Chrome Canary"),
)

WAPI2_SCRIPT = r"""(() => {
  const out = {};
  // 1. Cookies
  out.cookieInit = document.cookie;
  document.cookie = "js1=hello; Path=/";
  document.cookie = "js_http=bad; Path=/; HttpOnly";
  document.cookie = "sec_from_http=hacked; Path=/";
  document.cookie = "sec_from_http=; Max-Age=0; Path=/";
  document.cookie = "js_del=temp; Path=/";
  out.cookieMid = document.cookie;
  document.cookie = "js_del=; Max-Age=0; Path=/";
  document.cookie = "js_sec=1; Path=/; Secure";
  out.cookieAfter = document.cookie;
  const off = document.implementation.createHTMLDocument("off");
  let offSetErr = "none";
  try { off.cookie = "off=1"; } catch (e) { offSetErr = e.name; }
  out.offCookie = [off.cookie, offSetErr];

  // 2. Form elements, associations, defaults
  const form = document.getElementById("f");
  out.formMeta = [
    form.name, form.method, form.enctype, form.encoding, form.target,
    form.noValidate, form.acceptCharset, form.autocomplete, form.action,
    form.length, form.elements === form.elements, form.elements.length,
    form[0] === form.elements[0], [...form].length,
  ];
  const badForm = document.createElement("form");
  badForm.setAttribute("method", "BOGUS");
  badForm.setAttribute("enctype", "BOGUS");
  badForm.setAttribute("autocomplete", "BOGUS");
  out.formInvalidEnums = [
    badForm.method, badForm.enctype, badForm.encoding, badForm.autocomplete, badForm.action,
  ];

  // RadioNodeList
  const rnl = form.elements.namedItem("grp");
  out.rnl = [
    rnl instanceof RadioNodeList,
    form.elements.grp === rnl,
    form.grp === rnl,
    rnl.length,
    rnl.value,
  ];
  rnl.value = "r2";
  out.rnlAfterSet = [rnl.value, document.getElementById("r1").checked, document.getElementById("r2").checked];
  rnl.value = "missing";
  out.rnlAfterMissing = [rnl.value, document.getElementById("r2").checked];

  // Button
  const btn = document.getElementById("b1");
  const btnDef = document.createElement("button");
  const btnBad = document.createElement("button");
  btnBad.setAttribute("type", "bogus");
  btnBad.setAttribute("formmethod", "bogus");
  btnBad.setAttribute("formenctype", "bogus");
  out.btn = [
    btn.form === form, btn.name, btn.value, btn.type,
    btnDef.type, btnDef.formMethod, btnDef.formEnctype, btnDef.formAction,
    btnBad.type, btnBad.formMethod, btnBad.formEnctype,
  ];

  // Input extras
  const inp = document.getElementById("t1");
  const hid = document.getElementById("h1");
  const extInp = document.getElementById("extInp");
  const extSub = document.getElementById("extSub");
  let sizeErr = "none"; try { inp.size = 0; } catch (e) { sizeErr = e.name; }
  let maxLenErr = "none"; try { inp.maxLength = -2; } catch (e) { maxLenErr = e.name; }
  out.inp = [
    inp.form === form, inp.defaultValue, inp.value, inp.size, inp.maxLength, inp.minLength,
    sizeErr, maxLenErr, hid.labels === null ? null : hid.labels.length,
    inp.labels.length, inp.labels[0] === document.getElementById("lbl1"),
    inp.list === document.getElementById("dl1"),
    extInp.form === form, extSub.form === form,
  ];

  // TextArea extras
  const ta = document.getElementById("ta1");
  ta.rows = 0; ta.cols = 0;
  let taMaxErr = "none"; try { ta.maxLength = -1; } catch (e) { taMaxErr = e.name; }
  out.ta = [
    ta.form === form, ta.type, ta.defaultValue, ta.value, ta.textLength,
    ta.rows, ta.cols, ta.getAttribute("rows"), ta.getAttribute("cols"),
    ta.maxLength, ta.minLength, taMaxErr, ta.wrap,
  ];

  // Select & Option & OptGroup & HTMLOptionsCollection
  const sel = document.getElementById("sel1");
  const opt1 = document.getElementById("o1");
  const opt2 = document.getElementById("o2");
  const looseOpt = document.getElementById("looseOpt");
  out.sel = [
    sel.form === form, sel.type, sel.size, sel.length, sel.selectedIndex,
    sel.options === sel.options, sel.options.length, sel.options.selectedIndex,
    sel.selectedOptions === sel.selectedOptions, sel.selectedOptions.length,
    sel[0] === opt1, [...sel].length, sel.item(1) === opt2, sel.namedItem("o2") === opt2,
    opt1.form === form, opt1.index, opt2.index, opt1.text, opt1.label, opt2.text, opt2.label,
    looseOpt.form, looseOpt.index,
  ];
  sel.selectedIndex = -1;
  out.selNone = [sel.selectedIndex, sel.value, sel.selectedOptions.length];
  sel.selectedIndex = 1;
  out.selIdx1 = [sel.selectedIndex, sel.value, opt2.selected];
  sel.options.length = 1;
  out.selTrunc = [sel.length, sel.options.length];
  sel.options.length = 3;
  out.selGrow = [sel.length, sel.options[2].tagName];
  sel.remove(2);
  out.selAfterRemove = sel.length;

  // Label & FieldSet & OptGroup
  const lbl1 = document.getElementById("lbl1");
  const lblEmpty = document.getElementById("lblEmpty");
  const fs = document.getElementById("fs1");
  const og = document.getElementById("og1");
  out.lblFs = [
    lbl1.htmlFor, lbl1.control === inp, lbl1.form === form,
    lblEmpty.control, lblEmpty.form,
    fs.form === form, fs.name, fs.type, fs.elements === fs.elements, fs.elements.length,
    og.label,
  ];

  // State pseudo-classes (including :target and form="id")
  const cb = document.getElementById("cb1");
  cb.checked = true;
  cb.indeterminate = true;
  const phEmpty = document.createElement("input");
  phEmpty.setAttribute("placeholder", "");
  location.hash = "t1";
  const targetOn = inp.matches(":target");
  location.hash = "other";
  const targetOff = inp.matches(":target");
  out.pseudo = {
    btnOptional: btn.matches(":optional"),
    hidOptional: hid.matches(":optional"),
    cbCheckedWhenIndet: cb.matches(":checked"),
    cbIndet: cb.matches(":indeterminate"),
    phEmptyShown: phEmpty.matches(":placeholder-shown"),
    extSubDefault: extSub.matches(":default"),
    btnDefault: btn.matches(":default"),
    formInvalidWhenExtEmpty: form.matches(":invalid"),
    targetOn,
    targetOff,
  };
  extInp.value = "filled";
  out.pseudo.formValidWhenExtFilled = form.matches(":valid");

  // form.reset() cancelable, normal reset, reentrancy, onreset
  inp.value = "changed";
  cb.checked = false;
  ta.value = "changed-ta";
  let cancelCount = 0;
  const cancelFn = e => { cancelCount += 1; e.preventDefault(); };
  form.addEventListener("reset", cancelFn);
  form.reset();
  out.resetCanceled = [cancelCount, inp.value, cb.checked, ta.value];
  form.removeEventListener("reset", cancelFn);

  let resetCount = 0;
  form.onreset = () => {
    resetCount += 1;
    form.reset();
  };
  form.reset();
  out.afterReset = [resetCount, inp.value, cb.checked, cb.indeterminate, ta.value];
  form.onreset = null;

  // Illegal receiver checks
  out.illegal = [];
  for (const fn of [
    () => Object.getOwnPropertyDescriptor(HTMLFormElement.prototype, "elements").get.call({}),
    () => HTMLFormElement.prototype.reset.call({}),
    () => Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "selectedIndex").get.call({}),
    () => Object.getOwnPropertyDescriptor(RadioNodeList.prototype, "value").get.call({}),
    () => Object.getOwnPropertyDescriptor(HTMLOptionsCollection.prototype, "length").get.call({}),
  ]) {
    try { fn(); out.illegal.push("ok"); } catch (e) { out.illegal.push(e.name); }
  }
  return out;
})()"""

BASE_BODY = (
    "<!doctype html><html><body>"
    "<datalist id='dl1'><option value='a'></datalist>"
    "<form id='f' name='myform' target='_self' accept-charset='utf-8'>"
    "<fieldset id='fs1' name='grpfs'>"
    "<label id='lbl1' for='t1'>Name</label>"
    "<label id='lblEmpty'>NoControl</label>"
    "<input id='t1' name='user' value='init' list='dl1'>"
    "<input id='h1' type='hidden' name='tok' value='v'>"
    "<input id='cb1' type='checkbox' name='agree' checked>"
    "<input id='r1' type='radio' name='grp' value='r1' checked>"
    "<input id='r2' type='radio' name='grp' value='r2'>"
    "<textarea id='ta1' name='bio'>hello\r\nworld</textarea>"
    "<select id='sel1' name='pick'>"
    "<optgroup id='og1' label='G1'><option id='o1' value='v1'>  One  \n two </option>"
    "<option id='o2' label='Custom2'>Two</option></optgroup></select>"
    "<button id='b1' name='act' value='go'>Go</button>"
    "</fieldset>"
    "<option id='looseOpt'>Loose</option>"
    "</form>"
    "<input id='extInp' form='f' name='ext' required>"
    "<button id='extSub' form='f' type='submit'>Ext</button>"
)


def find_chrome() -> Path:
    for candidate in CHROME_CANDIDATES:
        if candidate.is_file():
            return candidate
    raise FileNotFoundError("Local Google Chrome binary not found")


def start_server():
    state: dict = {"report": None, "event": threading.Event(), "lock": threading.Lock()}

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            if self.path != "/report":
                self.send_error(404)
                return
            length = int(self.headers.get("Content-Length", "0"))
            payload = json.loads(self.rfile.read(length).decode("utf-8"))
            with state["lock"]:
                state["report"] = payload
            state["event"].set()
            self.send_response(204)
            self.end_headers()

        def do_GET(self):
            if self.path.startswith("/page-chrome"):
                html = (
                    BASE_BODY
                    + "<script>window.addEventListener('load', async () => {"
                    + "  try {"
                    + "    const data = "
                    + WAPI2_SCRIPT.replace("</script>", "<\\/script>")
                    + ";"
                    + "    const r = await fetch('/echo');"
                    + "    data.wireCookie = await r.text();"
                    + "    data.webdriver = navigator.webdriver;"
                    + "    await fetch('/report', {method: 'POST', headers: {'Content-Type': 'application/json'}, body: JSON.stringify(data)});"
                    + "  } catch (err) {"
                    + "    await fetch('/report', {method: 'POST', headers: {'Content-Type': 'application/json'}, body: JSON.stringify({fatal: String(err), stack: err && err.stack})});"
                    + "  }"
                    + "});</script></body></html>"
                )
                body = html.encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Set-Cookie", "sec_from_http=orig; Path=/; HttpOnly")
                self.send_header("Set-Cookie", "vis_from_http=1; Path=/")
            elif self.path.startswith("/page"):
                body = (BASE_BODY + "</body></html>").encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Set-Cookie", "sec_from_http=orig; Path=/; HttpOnly")
                self.send_header("Set-Cookie", "vis_from_http=1; Path=/")
            elif self.path == "/echo":
                body = self.headers.get("Cookie", "").encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "text/plain")
            else:
                self.send_error(404)
                return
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
    profile_dir = Path(tempfile.mkdtemp(prefix="pyv8c-wapi2-chrome-"))
    state["event"].clear()
    with state["lock"]:
        state["report"] = None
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
        assert state["event"].wait(15), "Chrome did not post WAPI-2 report"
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


def run_pyv8c(base: str) -> dict:
    with Browser() as browser:
        with browser.new_profile() as profile:
            with profile.new_page() as page:
                page.goto(base + "/page", timeout=10, wait_until="load")
                data = page.evaluate_json(WAPI2_SCRIPT)
                resp = page.fetch("/echo", timeout=10)
                data["wireCookie"] = resp.text
                return data


def main() -> int:
    server, thread, base, state = start_server()
    try:
        chrome = run_chrome(base, state)
        pyv8c = run_pyv8c(base)
    finally:
        server.shutdown()
        server.server_close()
        thread.join()

    def norm(obj):
        if isinstance(obj, str):
            return obj.replace("/page-chrome", "/page")
        if isinstance(obj, list):
            return [norm(x) for x in obj]
        if isinstance(obj, dict):
            return {k: norm(v) for k, v in obj.items()}
        return obj

    chrome_norm = norm(chrome)
    diffs: list[str] = []
    if chrome.get("webdriver") is not False:
        diffs.append(f"chrome.webdriver: expected False, got {chrome.get('webdriver')!r}")
    for key in sorted(pyv8c.keys()):
        if chrome_norm.get(key) != pyv8c.get(key):
            diffs.append(f"{key}: chrome={chrome_norm.get(key)!r} pyv8c={pyv8c.get(key)!r}")

    report = {"chrome": chrome, "pyv8c": pyv8c, "diffs": diffs, "passed": not diffs}
    print(json.dumps(report, ensure_ascii=False, indent=2))
    return 0 if not diffs else 1


if __name__ == "__main__":
    sys.exit(main())
