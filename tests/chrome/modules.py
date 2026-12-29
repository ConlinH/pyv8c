"""ES module scripts, import maps, JSON modules, CORS, and dynamic import()."""

from __future__ import annotations

import json
import threading
import time
from http.server import BaseHTTPRequestHandler
from pathlib import Path

from . import fixture


def make_html(cross_base: str) -> str:
    cases = Path(__file__).with_name("module_cases.js").read_text(encoding="utf8")
    return f"""<!doctype html><html><head>
<script type="importmap">
{{"imports":{{"pkg":"./sub/pkg.js","mapped/":"./sub/","blocked":null}},"scopes":{{"/scoped/":{{"pkg":"./scoped/pkg.js"}}}}}}
</script>
<script>
window.log = [];
window.errs = [];
window.addEventListener('error', e => window.errs.push([e.error ? e.error.name : null, (e.filename || '').split('/').pop()]));
document.addEventListener('DOMContentLoaded', () => window.log.push('DCL'));
window.addEventListener('load', () => window.log.push('LOAD'));
window.tlaDone = new Promise(r => window.finishTla = r);
window.loaded = new Promise(r => window.addEventListener('load', () => r()));
</script>
<script nomodule>window.log.push('NOMODULE_RAN');</script>
<script type="module" nomodule>window.log.push('MOD_NOMODULE');</script>
<script defer src="/classic_defer1.js"></script>
<script type="module">
  import {{ val }} from 'pkg';
  import {{ a }} from 'mapped/a.js';
  import {{ x as cx }} from './cycle_a.js';
  import {{ d }} from './diamond_top.js';
  window.log.push('MOD_INLINE:' + (document.currentScript === null) + ':' + val + ':' + a + ':' + cx + ':' + d);
  window.metaInfo = {{
    url: import.meta.url,
    protoNull: Object.getPrototypeOf(import.meta) === null,
    keys: Object.keys(import.meta).sort(),
    resolved: [import.meta.resolve('./sub/a.js'), import.meta.resolve('pkg')],
    fnMeta: [typeof import.meta.resolve, import.meta.resolve.length, import.meta.resolve.name],
  }};
  const bad = [];
  for (const s of ['unmapped', 'blocked', 'mapped/../escape.js']) {{
    try {{ import.meta.resolve(s); bad.push('ok'); }} catch (e) {{ bad.push(e.name); }}
  }}
  window.metaBad = bad;
</script>
<script defer src="/classic_defer2.js"></script>
<script type="module" src="/scoped/entry.js"></script>
<script type="module" src="/mod_tla.js" id="s_tla"></script>
<script type="module" src="/mod_after_tla.js"></script>
<script type="module" src="/mod_syntax_err.js" id="s_syn"></script>
<script type="module" src="/mod_404.js" id="s_404"></script>
<script type="module" src="/mod_bad_mime.js" id="s_mime"></script>
<script type="module" src="/mod_runtime_err.js" id="s_run"></script>
<script type="module" src="/mod_link_err.js" id="s_link"></script>
<script type="module" src="/mod_bare_err.js" id="s_bare"></script>
<script type="module" src="/mod_tla_reject.js" id="s_tlarej"></script>
<script>
document.getElementById('s_tla').addEventListener('load', () => window.log.push('TLA_ONLOAD'));
for (const id of ['s_syn','s_404','s_mime','s_run','s_link','s_bare','s_tlarej']) {{
  const el = document.getElementById(id);
  el.addEventListener('load', () => window.log.push(id + ':load'));
  el.addEventListener('error', () => window.log.push(id + ':error'));
}}
window.__runModulesProbe = async () => {{
  await window.tlaDone;
  const dyn = {{}};
  dyn.supports = [
    HTMLScriptElement.supports('classic'),
    HTMLScriptElement.supports('module'),
    HTMLScriptElement.supports('importmap'),
    HTMLScriptElement.supports('MODULE'),
  ];
  const ds = document.createElement('script');
  ds.type = 'module';
  const inlineDone = new Promise(r => window.finishInline = r);
  ds.textContent = 'window.__dynInlineRan = true; window.finishInline();';
  window.__dynInlineRan = false;
  document.body.appendChild(ds);
  dyn.inlineSync = window.__dynInlineRan;
  await inlineDone;
  dyn.inlineAfterTick = window.__dynInlineRan;

  window.__dynModOrder = [];
  const p1 = new Promise(r => {{
    const s = document.createElement('script');
    s.type = 'module'; s.async = false; s.src = '/slow_mod.js';
    s.onload = r; document.body.appendChild(s);
  }});
  const p2 = new Promise(r => {{
    const s = document.createElement('script');
    s.type = 'module'; s.async = false; s.src = '/fast_mod.js';
    s.onload = r; document.body.appendChild(s);
  }});
  await Promise.all([p1, p2]);
  dyn.asyncFalseOrder = window.__dynModOrder;

  dyn.inlineBadDepEvent = await new Promise(r => {{
    const s = document.createElement('script');
    s.type = 'module'; s.textContent = "import '/missing_dep.js';";
    s.addEventListener('error', () => r('error'));
    s.addEventListener('load', () => r('load'));
    setTimeout(() => r('timeout'), 300);
    document.body.appendChild(s);
  }});

  dyn.retry404 = [
    await import('/count_404.js').then(() => 'ok', e => e.name),
    await import('/count_404.js').then(() => 'ok', e => e.name),
  ];

  const r1 = await import('/redir_a.js');
  const r2 = await import('/redir_target.js');
  dyn.redirSame = r1 === r2;
  dyn.redirMeta = [r1.url, r2.url, r1.rel];

  const t1 = await import('/dyn_tla.js');
  const t2 = await import('/dyn_tla.js');
  dyn.dynTla = [t1.val, t1 === t2];
  dyn.extra = await ({cases})('{cross_base}');

  const im2 = document.createElement('script');
  im2.type = 'importmap';
  im2.textContent = JSON.stringify({{imports: {{'second': './sub/second.js'}}}});
  document.head.appendChild(im2);
  dyn.secondImportMap = (await import('second')).ok;

  dyn.imSrc = await new Promise(r => {{
    const s = document.createElement('script');
    s.type = 'importmap'; s.src = '/sub/a.js';
    s.addEventListener('error', () => r('error'));
    s.addEventListener('load', () => r('load'));
    document.body.appendChild(s);
  }});

  const badImErrs = [];
  const onBadIm = e => badImErrs.push(e.error ? e.error.name : null);
  window.addEventListener('error', onBadIm);
  const imBad = document.createElement('script');
  imBad.type = 'importmap';
  imBad.textContent = '{{bad json';
  document.head.appendChild(imBad);
  window.removeEventListener('error', onBadIm);
  dyn.badImErrs = badImErrs;

  dyn.badAttr = await import('/sub/a.js', {{with: {{foo: 'bar'}}}}).then(() => 'ok', e => e.name);
  dyn.dataJs = await import('data:text/javascript,export const x=7;').then(m => m.x, e => e.name);
  dyn.dataPlain = await import('data:text/plain,export const x=7;').then(m => m.x, e => e.name);
  const bJs = URL.createObjectURL(new Blob(['export const y=9;'], {{type: 'text/javascript'}}));
  const bPlain = URL.createObjectURL(new Blob(['export const y=9;'], {{type: 'text/plain'}}));
  dyn.blobJs = await import(bJs).then(m => m.y, e => e.name);
  dyn.blobPlain = await import(bPlain).then(m => m.y, e => e.name);
  dyn.jsonMod = await import('/data.json', {{with: {{type: 'json'}}}}).then(m => m.default, e => e.name);
  dyn.jsonBadMime = await import('/bad.json', {{with: {{type: 'json'}}}}).then(m => m.default, e => e.name);
  dyn.noCors = await import('{cross_base}/no_cors.js').then(m => m.v, e => e.name);
  dyn.corsStar = await import('{cross_base}/cors_star.js').then(m => m.v, e => e.name);
  window.__credLoaded = false;
  dyn.credOk = await new Promise(r => {{
    const s = document.createElement('script');
    s.type = 'module'; s.crossOrigin = 'use-credentials'; s.src = '{cross_base}/cors_cred.js';
    s.onload = () => r(window.__credLoaded ? 'load' : 'missing');
    s.onerror = () => r('error');
    document.body.appendChild(s);
  }});
  return {{
    log: window.log,
    errs: window.errs,
    scopedVal: window.scopedVal,
    metaInfo: window.metaInfo,
    metaBad: window.metaBad,
    dyn,
  }};
}};
</script></head><body></body></html>"""


CHROME_REPORT = """<script>
window.addEventListener('load', () => {
  window.__runModulesProbe().then(data => {
    data.webdriver = navigator.webdriver;
    return fetch('/report', { method: 'POST', headers: {'Content-Type': 'application/json'}, body: JSON.stringify(data) });
  }).catch(e => fetch('/report', { method: 'POST', headers: {'Content-Type': 'application/json'}, body: JSON.stringify({ error: String(e && e.stack || e) }) }));
});
</script></body>"""


def cross_handler():
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            if self.path == "/no_cors.js":
                body = b"export const v = 1;"
                self.send_response(200)
                self.send_header("Content-Type", "text/javascript")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
            elif self.path in ("/cors_star.js", "/cors_dynamic.js"):
                body = b"export const v = 2;"
                self.send_response(200)
                self.send_header("Content-Type", "text/javascript")
                self.send_header("Access-Control-Allow-Origin", "*")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
            elif self.path == "/cors_cred.js":
                body = b"window.__credLoaded = true;"
                self.send_response(200)
                self.send_header("Content-Type", "text/javascript")
                self.send_header("Access-Control-Allow-Origin", self.headers.get("Origin", "*"))
                self.send_header("Access-Control-Allow-Credentials", "true")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
            else:
                self.send_error(404)

    return Handler


def main_handler(cross_base: str):
    state: dict = {
        "report": None,
        "event": threading.Event(),
        "lock": threading.Lock(),
        "hit404": 0,
        "auto_report": True,
    }
    html = make_html(cross_base)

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
                payload["hit404"] = state["hit404"]
                state["hit404"] = 0
            state["event"].set()
            self.send_response(204)
            self.end_headers()

        def do_GET(self):
            p = self.path
            if p == "/index.html":
                page_html = html.replace("</body>", CHROME_REPORT) if state["auto_report"] else html
                body, ct = page_html.encode("utf-8"), "text/html"
            elif p == "/classic_defer1.js":
                body, ct = b"window.log.push('DEFER1');", "text/javascript"
            elif p == "/classic_defer2.js":
                body, ct = b"window.log.push('DEFER2');", "text/javascript"
            elif p == "/sub/pkg.js":
                body, ct = b"export const val = 'top-pkg';", "text/javascript"
            elif p in ("/sri-pass.js", "/sri-fail.js"):
                body, ct = b"window.sriRuns++;", "text/javascript"
            elif p == "/sub/a.js":
                body, ct = b"export const a = 7;", "text/javascript"
            elif p == "/sub/second.js":
                body, ct = b"export const ok = 'second-ok';", "text/javascript"
            elif p == "/scoped/pkg.js":
                body, ct = b"export const val = 'scoped-pkg';", "text/javascript"
            elif p == "/scoped/entry.js":
                body, ct = b"import { val } from 'pkg'; window.scopedVal = val;", "text/javascript"
            elif p == "/cycle_a.js":
                body, ct = (
                    b"import { getA } from './cycle_b.js'; export const a = 1; export const x = getA();",
                    "text/javascript",
                )
            elif p == "/cycle_b.js":
                body, ct = (
                    b"import { a } from './cycle_a.js'; export function getA() { return a + 10; }",
                    "text/javascript",
                )
            elif p == "/diamond_top.js":
                body, ct = (
                    b"import { c1 } from './diamond_l.js'; import { c2 } from './diamond_r.js'; export const d = c1 + c2;",
                    "text/javascript",
                )
            elif p == "/diamond_l.js":
                body, ct = (
                    b"import { bump } from './diamond_base.js'; export const c1 = bump();",
                    "text/javascript",
                )
            elif p == "/diamond_r.js":
                body, ct = (
                    b"import { bump } from './diamond_base.js'; export const c2 = bump();",
                    "text/javascript",
                )
            elif p == "/diamond_base.js":
                body, ct = (
                    b"let n = 0; export function bump() { return ++n; }",
                    "text/javascript",
                )
            elif p == "/mod_tla.js":
                body, ct = (
                    b"window.log.push('TLA_START'); await window.loaded; window.log.push('TLA_END'); window.finishTla();",
                    "text/javascript",
                )
            elif p == "/mod_after_tla.js":
                body, ct = b"window.log.push('AFTER_TLA');", "text/javascript"
            elif p == "/mod_syntax_err.js":
                body, ct = b"export const = ;", "text/javascript"
            elif p == "/mod_bad_mime.js":
                body, ct = b"window.log.push('BAD_MIME');", "text/plain"
            elif p == "/mod_runtime_err.js":
                body, ct = b"throw new RangeError('mod_boom');", "text/javascript"
            elif p == "/mod_link_err.js":
                body, ct = (
                    b"import { missing } from '/sub/a.js'; window.log.push(missing);",
                    "text/javascript",
                )
            elif p == "/mod_bare_err.js":
                body, ct = b"import 'no-such-bare'; window.log.push('BARE_RAN');", "text/javascript"
            elif p == "/mod_tla_reject.js":
                body, ct = (
                    b"await Promise.resolve(); throw new Error('tla_rej');",
                    "text/javascript",
                )
            elif p == "/slow_mod.js":
                time.sleep(0.06)
                body, ct = b"window.__dynModOrder.push('slow');", "text/javascript"
            elif p == "/fast_mod.js":
                body, ct = b"window.__dynModOrder.push('fast');", "text/javascript"
            elif p == "/count_404.js":
                with state["lock"]:
                    state["hit404"] += 1
                self.send_error(404)
                return
            elif p == "/redir_a.js":
                self.send_response(302)
                self.send_header("Location", "/redir_target.js")
                self.end_headers()
                return
            elif p == "/redir_target.js":
                body, ct = (
                    b"import { a } from './sub/a.js'; export const url = import.meta.url; export const rel = a;",
                    "text/javascript",
                )
            elif p == "/dyn_tla.js":
                body, ct = (
                    b"await new Promise(r => setTimeout(r, 20)); export const val = 'tla_ok';",
                    "text/javascript",
                )
            elif p == "/data.json":
                body, ct = b'{"hello":42}', "application/json"
            elif p == "/bad.json":
                body, ct = b'{"hello":42}', "text/plain"
            else:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Type", ct)
            self.send_header("Cache-Control", "no-store")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    return Handler, state


def run_pyv8c(base: str, state: dict) -> dict:
    with state["lock"]:
        state["hit404"] = 0
        state["auto_report"] = False
    with fixture.browser() as browser:
        with browser.new_profile() as profile:
            with profile.new_page() as page:
                page.goto(f"{base}/index.html", timeout=10, wait_until="load")
                page.evaluate(
                    "window.__out = null; window.__runModulesProbe().then(r => window.__out = r, e => window.__out = { error: String(e && e.stack || e) });"
                )
                page.wait_for("window.__out !== null", timeout=10)
                data = page.evaluate_json("window.__out")
                with state["lock"]:
                    data["hit404"] = state["hit404"]
                return data


def run(trial):
    with trial.serve(cross_handler()) as cross_server:
        cross_base = f"http://localhost:{cross_server.server_port}"
        handler, state = main_handler(cross_base)
        with trial.serve(handler) as server:
            base = fixture.origin(server)
            chrome = trial.observe(fixture.capture, f"{base}/index.html", state)
            pyv8c = run_pyv8c(base, state)

    diffs: list[str] = []
    if chrome.get("webdriver") is not False:
        diffs.append(f"chrome.webdriver: expected False, got {chrome.get('webdriver')!r}")
    for key in ("log", "errs", "scopedVal", "metaInfo", "metaBad", "dyn", "hit404"):
        if chrome.get(key) != pyv8c.get(key):
            diffs.append(f"{key}: chrome={chrome.get(key)!r} pyv8c={pyv8c.get(key)!r}")
    return fixture.report(chrome, pyv8c, diffs)
