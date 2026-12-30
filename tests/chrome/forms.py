"""Form controls, collections, state selectors, cookies and reset."""

from __future__ import annotations

from .page import PageHandler, run_probe

SCRIPT = r"""(() => {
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

  // Named getter wins over prototype properties even on a detached form.
  {
    const f = document.createElement("form");
    f.id = "original";
    f.action = "/before";
    document.body.appendChild(f);
    document.body.removeChild(f);
    const add = (id, name) => {
      const input = document.createElement("input");
      input.id = id;
      input.name = name;
      f.appendChild(input);
      return input;
    };
    const user = add("username", "action");
    const password = add("password", "textContent");
    const submit = add("innerText", "id");
    const d = Object.getOwnPropertyDescriptor(f, "action");
    out.namedOverrides = [
      f.action === user, f.textContent === password, f.innerText === submit, f.id === submit,
      d?.value === user, d?.writable, d?.enumerable, d?.configurable, Reflect.ownKeys(f),
      f.getAttribute("id"), Reflect.deleteProperty(f, "action"), f.action === user,
    ];
    f.action = "/after";
    const getAction = Object.getOwnPropertyDescriptor(HTMLFormElement.prototype, "action").get;
    out.namedWrites = [
      f.action === user, f.getAttribute("action"), getAction.call(f).endsWith("/after"),
      Reflect.defineProperty(f, "action", {value: 1}), f.action === user,
    ];
    user.name = "renamed";
    out.pastNames = [f.action === user, f.elements.namedItem("action") === null];
    f.removeChild(user);
    f.appendChild(user);
    out.pastNames.push(f.action === getAction.call(f), f.renamed === user);
    const other = add("renamed", "other");
    const group = f.renamed;
    user.name = "changed";
    other.id = "changed";
    out.pastNames.push(group instanceof RadioNodeList, group.length, f.renamed === other);
    const query = add("query", "item");
    out.namedQuery = ["query" in f, typeof f.elements.item, f.item === query];
    query.id = "updated";
    out.namedQuery.push(f.query === query);
  }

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


class Handler(PageHandler):
    def do_GET(self):
        if self.path == "/echo":
            self.respond(self.headers.get("Cookie", "").encode(), "text/plain")
        else:
            super().do_GET()


def run(trial):
    def wire_cookie(page, actual):
        actual["wireCookie"] = page.fetch("/echo", timeout=10).text

    return run_probe(
        trial,
        SCRIPT,
        Handler,
        body=BASE_BODY,
        synchronous=True,
        page_headers=(
            ("Set-Cookie", "sec_from_http=orig; Path=/; HttpOnly"),
            ("Set-Cookie", "vis_from_http=1; Path=/"),
        ),
        after_script='data.wireCookie = await (await fetch("/echo")).text();',
        after_host=wire_cookie,
    )
