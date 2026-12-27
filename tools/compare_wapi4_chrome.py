"""Compare WAPI-4 behavior against real headed local Chrome (zero CDP / zero automation).

Launches /Applications/Google Chrome.app/Contents/MacOS/Google Chrome directly with a
temporary profile and no remote debugging port, no headless flag, no --enable-automation,
and no Playwright. Both Chrome and pyv8c load the exact same local loopback fixture page
and compare FormData, Request/Response formData(), and XMLHttpRequest.{overrideMimeType, upload}.
"""

from __future__ import annotations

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

WAPI4_ASYNC = """(async () => {
  const out = {};

  // 1. FormData CRUD, coercion, identity, iteration
  const fd = new FormData();
  fd.append("k", "1");
  const b = new Blob(["hi"], { type: "text/plain" });
  fd.append("b", b);
  const origFile = new File(["xyz"], "orig.bin", { type: "application/octet-stream", lastModified: 1700000000000 });
  fd.append("f", origFile);
  fd.append("f_ren", origFile, "renamed.bin");
  fd.append("k", "2");

  const appendErrs = [];
  for (const call of [
    () => fd.append("a", "str", "fn.txt"),
    () => fd.append("a", "str", undefined),
    () => fd.set("a", "str", "fn.txt"),
    () => fd.set("a", "str", undefined),
  ]) {
    try { call(); appendErrs.push("ok"); } catch (e) { appendErrs.push(e.name); }
  }

  fd.set("k", "updated");
  const gb1 = fd.get("b");
  const gb2 = fd.get("b");
  const gf = fd.get("f");
  const gr = fd.get("f_ren");
  const forEachOut = [];
  fd.forEach((v, k, self) => {
    forEachOut.push([k, typeof v === "string" ? v : v.name, self === fd]);
  });
  const entryNames = Array.from(fd.entries()).map(([k, v]) => [k, typeof v === "string" ? v : "File:" + v.name]);
  fd.delete("b");
  out.crud = {
    appendErrs,
    keys: Array.from(fd.keys()),
    entryNames,
    forEachOut,
    iterTag: Object.prototype.toString.call(fd.entries()),
    blobCoerced: [gb1 instanceof File, gb1.name, gb1.type, gb1.size, gb1 === gb2],
    fileIdentity: [gf === origFile, fd.getAll("f")[0] === origFile],
    renamed: [gr instanceof File, gr !== origFile, gr.name, gr.type, gr.size, gr.lastModified],
    afterDel: [fd.has("b"), fd.get("b"), fd.getAll("b").length],
  };

  // 2. FormData(form, submitter)
  document.body.innerHTML = `
    <form id="f1">
      <input name="txt" value="hello">
      <input name="dis" value="skip1" disabled>
      <fieldset disabled>
        <legend><input name="leg" value="keep"></legend>
        <input name="fs_dis" value="skip2">
      </fieldset>
      <datalist><input name="dl_in" value="keep_dl"></datalist>
      <input type="checkbox" name="cb" checked>
      <input type="checkbox" name="cb_off">
      <input type="hidden" name="_charset_">
      <input type="hidden" name="empty_h" value="">
      <input type="file" name="upfile">
      <textarea name="ta">a\\nb</textarea>
      <select name="sel" multiple>
        <option value="o1" selected>1</option>
        <option value="o2" selected disabled>2</option>
        <option value="o3">3</option>
      </select>
      <button type="submit" name="sub" value="go" id="sub1">Go</button>
      <button type="button" id="btnTypeButton">Btn</button>
      <input type="image" name="pic" id="imgNamed">
      <input type="image" id="imgUnnamed">
      <div id="notBtn"></div>
    </form>
    <form id="f2"><button type="submit" id="otherSub">Other</button></form>
  `;
  const f1 = document.getElementById("f1");
  const sub1 = document.getElementById("sub1");
  const mapEntries = formData => Array.from(formData.entries()).map(([k, v]) =>
    typeof v === "string" ? [k, v] : [k, "FILE", v.name, v.type, v.size]
  );
  const formErrs = [];
  for (const call of [
    () => new FormData(f1, document.getElementById("notBtn")),
    () => new FormData(f1, document.getElementById("btnTypeButton")),
    () => new FormData(f1, document.getElementById("otherSub")),
    () => new FormData(null),
  ]) {
    try { call(); formErrs.push("ok"); } catch (e) { formErrs.push(e.name); }
  }
  out.form = {
    base: mapEntries(new FormData(f1)),
    withSub: mapEntries(new FormData(f1, sub1)),
    withNamedImg: mapEntries(new FormData(f1, document.getElementById("imgNamed"))).slice(-2),
    withUnnamedImg: mapEntries(new FormData(f1, document.getElementById("imgUnnamed"))).slice(-2),
    undefFormIgnored: Array.from(new FormData(undefined, sub1).entries()).length,
    formErrs,
  };

  // 3. Request / Response formData()
  const ser = new FormData();
  ser.append('q"1', "line1\\nline2");
  ser.append("file", new File([new Uint8Array([0, 1, 2])], 'a"b.bin', { type: "application/octet-stream" }));
  const req = new Request("/echo", { method: "POST", body: ser });
  const reqCt = req.headers.get("content-type");
  const parsedReq = await req.formData();
  let secondErr = "none";
  try { await req.formData(); } catch (e) { secondErr = e.name; }
  const pf = parsedReq.get("file");
  const parsedUrl = await new Response("a=1&b=hello+world", {
    headers: { "Content-Type": "application/x-www-form-urlencoded" },
  }).formData();
  let badCtErr = "none";
  try {
    await new Response("x", { headers: { "Content-Type": "plain" } }).formData();
  } catch (e) {
    badCtErr = e.name;
  }
  out.http = {
    isMultipart: reqCt.startsWith("multipart/form-data; boundary="),
    bodyUsed: req.bodyUsed,
    secondErr,
    parsedTextRaw: parsedReq.get('q"1'),
    parsedTextEscaped: parsedReq.get("q%221"),
    parsedFile: [pf instanceof File, pf.name, pf.type, pf.size],
    urlEntries: Array.from(parsedUrl.entries()),
    badCtErr,
  };

  // 4. XMLHttpRequest.overrideMimeType & upload
  const runXhr = (method, url, body, setup) => new Promise(resolve => {
    const xhr = new XMLHttpRequest();
    const uploadEvents = [];
    for (const ev of ["loadstart", "progress", "load", "error", "abort", "timeout", "loadend"]) {
      xhr.upload.addEventListener(ev, e => {
        uploadEvents.push([ev, e.lengthComputable, e.loaded, e.total]);
      });
    }
    if (setup) setup(xhr);
    xhr.open(method, url);
    xhr.onload = () => resolve({ xhr, uploadEvents });
    xhr.send(body);
  });

  const latin = await runXhr("GET", "/latin1", null, x => {
    x.overrideMimeType("text/plain; charset=iso-8859-1");
  });
  const latinText = latin.xhr.responseText;
  const latinHeaderCt = latin.xhr.getResponseHeader("content-type");
  let overrideDoneErr = "none";
  try { latin.xhr.overrideMimeType("text/plain"); } catch (e) { overrideDoneErr = e.name; }
  latin.xhr.open("GET", "/latin1");
  const afterReopenText = await new Promise(resolve => {
    latin.xhr.onload = () => resolve(latin.xhr.responseText);
    latin.xhr.send();
  });
  const badMimeBlob = await runXhr("GET", "/latin1", null, x => {
    x.responseType = "blob";
    x.overrideMimeType("not valid mime");
  });
  const postFd = new FormData();
  postFd.append("hello", "world");
  const uploaded = await runXhr("POST", "/upload", postFd);
  const uploadMeta = JSON.parse(uploaded.xhr.responseText);
  const probeXhr = new XMLHttpRequest();
  out.xhr = {
    latinText,
    latinHeaderCt,
    overrideDoneErr,
    afterReopenText,
    badMimeBlobType: badMimeBlob.xhr.response.type,
    getUploadEvents: latin.uploadEvents,
    // Normalize exact random boundary byte length across engines.
    postUploadShape: uploaded.uploadEvents.map(([ev, c, loaded, total]) => [
      ev,
      c,
      loaded === 0 ? "zero" : loaded === uploadMeta.length ? "full" : "mid",
      total === uploadMeta.length ? "full" : "other",
    ]),
    uploadIsMultipart: uploadMeta.contentType.startsWith("multipart/form-data; boundary="),
    uploadTypes: [
      probeXhr.upload === probeXhr.upload,
      probeXhr.upload instanceof XMLHttpRequestUpload,
      probeXhr.upload instanceof XMLHttpRequestEventTarget,
      probeXhr.upload instanceof EventTarget,
    ],
  };
  return out;
})()"""

BASE_HTML = "<!doctype html><html><head><meta charset='utf-8'></head><body>"


def find_chrome() -> Path:
    for candidate in CHROME_CANDIDATES:
        if candidate.is_file():
            return candidate
    raise FileNotFoundError("Local Google Chrome binary not found")


def start_server():
    state: dict = {
        "report": None,
        "event": threading.Event(),
        "lock": threading.Lock(),
    }

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            length = int(self.headers.get("Content-Length", "0"))
            body = self.rfile.read(length)
            if self.path == "/upload":
                payload = json.dumps(
                    {
                        "contentType": self.headers.get("Content-Type", ""),
                        "length": len(body),
                    }
                ).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Cache-Control", "no-store")
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)
                return
            if self.path != "/report":
                self.send_error(404)
                return
            report = json.loads(body.decode("utf-8"))
            with state["lock"]:
                state["report"] = report
            state["event"].set()
            self.send_response(204)
            self.end_headers()

        def do_GET(self):
            if self.path == "/page-chrome":
                html = (
                    BASE_HTML
                    + "<script>window.addEventListener('load', async () => {"
                    + "  try {"
                    + "    const data = await "
                    + WAPI4_ASYNC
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
            elif self.path == "/latin1":
                body = b"caf\xe9"
                ctype = "application/octet-stream"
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
    profile_dir = Path(tempfile.mkdtemp(prefix="pyv8c-wapi4-chrome-"))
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
        assert state["event"].wait(15), "Chrome did not post WAPI-4 report"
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
                page.evaluate(
                    "window.__wapi4Done = null; window.__wapi4Err = null;"
                    + WAPI4_ASYNC
                    + ".then(r => { window.__wapi4Done = r; })"
                    + ".catch(e => { window.__wapi4Err = String(e && e.stack || e); });"
                )
                for _ in range(100):
                    st = page.evaluate_json(
                        "({ done: window.__wapi4Done !== null, err: window.__wapi4Err })"
                    )
                    if st["err"] is not None:
                        raise RuntimeError(st["err"])
                    if st["done"]:
                        return page.evaluate_json("window.__wapi4Done")
                    time.sleep(0.05)
                raise TimeoutError("pyv8c WAPI-4 script did not finish")


def main() -> int:
    server, thread, base, state = start_server()
    try:
        chrome = run_chrome(base, state)
        pyv8c = run_pyv8c(base)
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
