"""FormData, multipart requests and XHR upload."""

from __future__ import annotations

import json

from .page import PageHandler, run_probe

SCRIPT = """(async () => {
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


class Handler(PageHandler):
    def do_POST(self):
        if self.path == "/upload":
            data = self.rfile.read(int(self.headers["Content-Length"]))
            payload = {"contentType": self.headers.get("Content-Type", ""), "length": len(data)}
            self.respond(json.dumps(payload).encode(), "application/json")
        else:
            super().do_POST()

    def do_GET(self):
        if self.path == "/latin1":
            self.respond(b"caf\xe9", "application/octet-stream")
        else:
            super().do_GET()


def run(trial):
    return run_probe(trial, SCRIPT, Handler)
