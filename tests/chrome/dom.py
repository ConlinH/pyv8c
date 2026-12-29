"""Window, document, history, same-origin and sandboxed frames."""

from __future__ import annotations

from .page import PageHandler, run_probe

SCRIPT = """(() => {
  const out = {};
  const alias = window.clientInformation;
  out.navigatorAlias = [alias === navigator, alias instanceof Navigator, alias !== document,
    alias.userAgent === navigator.userAgent];
  const plugins = alias.plugins, mimes = alias.mimeTypes;
  const shape = obj => [Object.prototype.toString.call(obj), Object.keys(obj),
    Object.getOwnPropertyNames(obj), obj[Symbol.iterator] === Array.prototype.values,
    Object.getOwnPropertyNames(obj).map(k => {
      const d = Object.getOwnPropertyDescriptor(obj, k);
      return [d.writable, d.enumerable, d.configurable];
    })];
  const firstPlugin = plugins.item(0);
  out.plugins = [alias.pdfViewerEnabled, shape(plugins), shape(mimes),
    [...plugins].map(p => [shape(p), p.name, p.filename, p.description,
      plugins[p.name] === p, plugins.namedItem(p.name) === p,
      [...p].map(m => [m.type, m.description, m.suffixes, m.enabledPlugin === p,
        p.namedItem(m.type).type, p[m.type].type])]),
    [...mimes].map(m => [m.type, m.description, m.suffixes, m.enabledPlugin.name,
      m instanceof MimeType, mimes[m.type] === m, mimes.namedItem(m.type) === m]),
    firstPlugin === plugins[0], plugins.item(99) === null, plugins[99] === undefined,
    plugins.namedItem('missing') === null, mimes.item(-1) === null,
    plugins.refresh() === undefined, plugins === navigator.plugins, firstPlugin === plugins[0],
    firstPlugin && [firstPlugin[0] === firstPlugin.item(0), firstPlugin[0] === mimes[0], firstPlugin[0].enabledPlugin === firstPlugin]];
  out.winOrigin = window.origin;
  out.secure = window.isSecureContext;
  window.name = "cmp-win";
  out.winName = window.name;
  out.locSame = window.location === document.location;
  out.histSame = window.history === window.history;
  out.loc = {
    href: location.href,
    origin: location.origin,
    protocol: location.protocol,
    host: location.host,
    hostname: location.hostname,
    port: location.port,
    pathname: location.pathname,
    search: location.search,
    hash: location.hash,
    str: location.toString(),
  };
  location.hash = "updated";
  out.afterHash = [location.hash, location.href, document.URL, document.documentURI];
  out.histLen = history.length;
  out.histState = history.state;
  out.scrollDefault = history.scrollRestoration;
  history.scrollRestoration = "manual";
  out.scrollManual = history.scrollRestoration;
  let scrollErr = "none";
  try { history.scrollRestoration = "invalid-mode"; } catch (e) { scrollErr = e.name; }
  out.scrollInvalid = [scrollErr, history.scrollRestoration];

  out.docMeta = {
    charset: document.characterSet,
    charsetAlias: document.charset,
    inputEncoding: document.inputEncoding,
    contentType: document.contentType,
    compatMode: document.compatMode,
    scrollingIsHtml: document.scrollingElement === document.documentElement,
    domain: document.domain,
    referrer: document.referrer,
    hidden: document.hidden,
    visibilityState: document.visibilityState,
    hasFocus: document.hasFocus(),
  };
  document.dir = "RTL";
  out.docDir = [document.dir, document.documentElement.dir];
  out.sameCollections = [
    document.scripts === document.scripts,
    document.forms === document.forms,
    document.images === document.images,
    document.links === document.links,
  ];
  out.colCountsBefore = [
    document.forms.length,
    document.images.length,
    document.links.length,
  ];
  document.getElementById("a2").setAttribute("href", "/now");
  out.linksAfterHref = document.links.length;

  const link = document.createElement("a");
  const parts = () => [link.getAttribute("href"), link.href, String(link), link.origin,
    link.protocol, link.username, link.password, link.host, link.hostname, link.port,
    link.pathname, link.search, link.hash];
  out.anchor = [parts()];
  link.pathname = "ignored";
  out.anchor.push(parts());
  for (const raw of ["", "  https://[oops/  ", "../a b?q=1#f", "mailto:user@example.test",
                     "https://example.test:443/a", "http://[::1]:8080/a"]) {
    link.href = raw;
    out.anchor.push(parts());
    if (raw.includes("oops")) {
      link.hostname = "ignored.test";
      out.anchor.push(parts());
    }
  }
  const base = document.createElement("base");
  base.href = "https://example.test/dir/";
  document.head.appendChild(base);
  link.setAttribute("href", "relative");
  out.anchor.push(parts());
  base.href = "/other/";
  out.anchor.push(parts());
  link.href = "https://old.test:8443/start";
  for (const [key, value] of [["protocol", "http:"], ["hostname", "EXAMPLE.test"],
       ["port", "80"], ["pathname", "/a b/../c d"], ["username", "name"], ["password", "p@"],
       ["host", "[::1]:9090"], ["search", "q=a b"], ["hash", "a b"], ["port", "65536"]]) {
    link[key] = value;
    out.anchor.push(parts());
  }
  const watchAnchor = new MutationObserver(() => {});
  watchAnchor.observe(link, {attributes:true});
  out.anchorWrites = [];
  for (const [before, key, value] of [
    ...["host","hostname","pathname","port","username","password"].map(k => ["mailto:a@example.test", k, "foo"]),
    ["https://a.test/", "hostname", ""], ["https://a.test/", "hostname", "a.test"],
    ["https://a.test/", "hostname", "invalid host"], ["x://abc/y", "pathname", "hi"],
    ["x:test", "hash", "bar"]]) {
    link.href = before;
    watchAnchor.takeRecords();
    link[key] = value;
    out.anchorWrites.push([watchAnchor.takeRecords().length, parts()]);
  }
  watchAnchor.disconnect();
  base.remove();

  const off = document.implementation.createHTMLDocument("off");
  out.offDoc = {
    loc: off.location,
    hidden: off.hidden,
    vis: off.visibilityState,
    focus: off.hasFocus(),
    compat: off.compatMode,
    domain: off.domain,
    referrer: off.referrer,
  };

  const same = document.getElementById("same");
  const child = same.contentWindow;
  out.childAlias = [child.navigator === child.clientInformation, child.navigator !== alias,
    child.clientInformation instanceof child.Navigator, !(child.clientInformation instanceof Navigator)];
  out.childDevices = [child.navigator.getBattery() !== navigator.getBattery(),
    child.navigator.getBattery() instanceof child.Promise,
    child.navigator.webkitPersistentStorage !== navigator.webkitPersistentStorage];
  const cp = child.navigator.plugins;
  out.childPlugins = [cp !== plugins, cp instanceof child.PluginArray,
    PluginArray.prototype.item.call(cp, 0) === cp[0], cp[0] instanceof child.Plugin,
    child.navigator.mimeTypes[0]?.enabledPlugin === cp[0]];
  out.sameFrame = {
    locSame: same.contentWindow.location === same.contentDocument.location,
    origin: same.contentWindow.origin,
    secure: same.contentWindow.isSecureContext,
    referrer: same.contentDocument.referrer,
    domain: same.contentDocument.domain,
  };
  const sb = document.getElementById("sandboxed");
  let sbCrossErr = "none";
  try { void sb.contentWindow.origin; } catch (e) { sbCrossErr = e.name; }
  out.sbCrossErr = sbCrossErr;
  const quirks = document.getElementById("quirks");
  out.quirks = {
    compatMode: quirks.contentDocument.compatMode,
    scrollingIsBody: quirks.contentDocument.scrollingElement === quirks.contentDocument.body,
  };

  const norm = document.createElement("div");
  norm.appendChild(document.createTextNode("a"));
  norm.appendChild(document.createTextNode(""));
  norm.appendChild(document.createTextNode("b"));
  norm.normalize();
  out.norm = [norm.childNodes.length, norm.firstChild.data];

  const eq1 = document.createElement("div");
  eq1.setAttribute("a", "1");
  eq1.setAttribute("b", "2");
  eq1.textContent = "x";
  const eq2 = document.createElement("div");
  eq2.setAttribute("b", "2");
  eq2.setAttribute("a", "1");
  eq2.textContent = "x";
  out.equal = [eq1.isEqualNode(eq2), eq1.isEqualNode(null), eq1.isEqualNode(document.createElement("span"))];

  const box = document.getElementById("box");
  const form = document.getElementById("f1");
  out.cmp = [
    box.compareDocumentPosition(box),
    document.body.compareDocumentPosition(box),
    box.compareDocumentPosition(document.body),
    box.compareDocumentPosition(form),
    form.compareDocumentPosition(box),
    (box.compareDocumentPosition(eq1) & 1) === 1,
  ];

  const xmlEl = document.createElementNS("urn:example", "ex:root");
  xmlEl.setAttributeNS("http://www.w3.org/2000/xmlns/", "xmlns", "urn:def");
  xmlEl.setAttributeNS("http://www.w3.org/2000/xmlns/", "xmlns:foo", "urn:foo");
  out.ns = [
    xmlEl.lookupNamespaceURI("ex"),
    xmlEl.lookupNamespaceURI("foo"),
    xmlEl.lookupNamespaceURI(null),
    xmlEl.lookupPrefix("urn:foo"),
    xmlEl.isDefaultNamespace("urn:example"),
    xmlEl.isDefaultNamespace("urn:def"),
  ];

  out.classSame = box.classList === box.classList;
  box.classList.add("gamma", "alpha");
  out.classAfterAdd = [
    box.classList.length,
    box.classList.value,
    box.classList[0],
    box.classList.item(2),
    box.classList.contains(""),
    box.classList.contains("a b"),
  ];
  out.classIter = [...box.classList];
  out.classToggle = [box.classList.toggle("beta"), box.classList.toggle("beta", false), box.classList.toggle("delta", true)];
  out.classReplace = [box.classList.replace("missing", "z"), box.classList.replace("alpha", "omega")];
  box.classList.remove("gamma");
  out.classToString = box.classList.toString();
  box.classList = "one two";
  out.classPutForwards = box.getAttribute("class");
  out.classErrors = [];
  for (const fn of [
    () => box.classList.add(""),
    () => box.classList.add("a b"),
    () => box.classList.supports("x"),
  ]) {
    try { fn(); out.classErrors.push("ok"); } catch (e) { out.classErrors.push(e.name); }
  }

  out.dataSame = box.dataset === box.dataset;
  out.dataInit = [box.dataset.userId, "userId" in box.dataset, Object.keys(box.dataset)];
  box.dataset.newKey = "val";
  box.dataset.nullVal = null;
  box.dataset[0] = "zero";
  out.dataAttr = [box.getAttribute("data-new-key"), box.getAttribute("data-null-val"), box.dataset[0]];
  delete box.dataset.userId;
  out.dataDeleted = ["userId" in box.dataset, box.hasAttribute("data-user-id")];
  out.dataErrors = [];
  for (const fn of [
    () => { box.dataset["bad-a"] = "1"; },
    () => { box.dataset["bad key"] = "1"; },
  ]) {
    try { fn(); out.dataErrors.push("ok"); } catch (e) { out.dataErrors.push(e.name); }
  }

  const names = box.getAttributeNames();
  names.push("mutated");
  out.attrNamesMutable = names.includes("mutated") && !box.getAttributeNames().includes("mutated");
  box.setAttributeNS("urn:ns", "p:item", "v1");
  out.nsAttrs = [
    box.hasAttributeNS("urn:ns", "item"),
    box.getAttributeNS("urn:ns", "item"),
    box.getAttribute("p:item"),
  ];
  box.removeAttributeNS("urn:ns", "item");
  out.nsRemoved = box.hasAttributeNS("urn:ns", "item");

  const host = document.createElement("div");
  host.innerHTML = "<p>a &amp; b<br><p>second</p><script>window.__innerScriptRan = true;</script>";
  out.innerScriptRan = Boolean(window.__innerScriptRan);
  out.innerHtml = host.innerHTML;
  const span = document.createElement("span");
  host.firstChild.insertAdjacentElement("beforebegin", span);
  host.firstChild.insertAdjacentText("afterend", "txt");
  host.firstChild.insertAdjacentHTML("beforeend", "<b>bold</b>");
  out.adjacent = host.innerHTML;
  host.firstChild.outerHTML = "<em>replaced</em>";
  out.outer = host.innerHTML;
  host.innerHTML = null;
  out.innerCleared = host.innerHTML;
  host.innerHTML = undefined;
  out.innerUndefined = host.innerHTML;
  try { document.documentElement.outerHTML = "<x></x>"; out.outerDocErr = "ok"; } catch (e) { out.outerDocErr = e.name; }

  box.title = "tip";
  box.lang = "en";
  box.dir = "AUTO";
  out.htmlAttrs = [box.title, box.lang, box.dir];

  out.illegal = [];
  for (const fn of [
    () => Object.getOwnPropertyDescriptor(window.location, "href").get.call({}),
    () => Object.getOwnPropertyDescriptor(History.prototype, "length").get.call({}),
    () => Object.getOwnPropertyDescriptor(HTMLAnchorElement.prototype, "href").get.call({}),
    () => Object.getOwnPropertyDescriptor(window, "clientInformation").get.call({}),
    () => DOMTokenList.prototype.contains.call({}, "a"),
    () => Element.prototype.getAttributeNames.call({}),
  ]) {
    try { fn(); out.illegal.push("ok"); } catch (e) { out.illegal.push(e.name); }
  }

  const oldSameDoc = same.contentDocument;
  const oldSameLoc = same.contentWindow.location;
  same.remove();
  out.retiredDoc = [oldSameDoc.location, oldSameDoc.hidden, oldSameDoc.hasFocus(), oldSameLoc.href, oldSameLoc.origin];
  return out;
})()"""

BASE_BODY = (
    "<!doctype html><html><head><title>dom</title></head><body>"
    "<div id='box' class='alpha beta' data-user-id='42'>hi</div>"
    "<form id='f1'></form><img id='i1' src='about:blank'>"
    "<a id='a1' href='/dest'>go</a><a id='a2'>nohref</a>"
    "<iframe id='same' src='/child'></iframe>"
    "<iframe id='sandboxed' sandbox='allow-scripts' src='/child'></iframe>"
    "<iframe id='quirks' src='/quirks'></iframe>"
)


class Handler(PageHandler):
    def do_GET(self):
        if self.path == "/child":
            self.respond(b"<!doctype html><html><body><p>child</p></body></html>")
        elif self.path == "/quirks":
            self.respond(b"<html><body><p>quirks</p></body></html>")
        else:
            super().do_GET()


def run(trial):
    report = run_probe(
        trial,
        SCRIPT,
        Handler,
        body=BASE_BODY,
        suffix="?a=1#init",
        foreground=True,
        synchronous=True,
    )
    meta = report["chrome"].get("docMeta", {})
    if not (
        meta.get("hasFocus")
        and meta.get("hidden") is False
        and meta.get("visibilityState") == "visible"
    ):
        report["diffs"].append("Chrome DOM probe did not run in a focused, visible tab")
        report["passed"] = False
    return report
