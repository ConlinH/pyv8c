"""Full Web Streams behavioral parity against Chrome."""

from __future__ import annotations

from .page import PageHandler, run_probe

SCRIPT = r"""(async () => {
  const errOf = async fn => {
    try {
      await fn();
      return { ok: true };
    } catch (e) {
      return { ok: false, ctor: e?.constructor?.name ?? typeof e, name: e?.name ?? "" };
    }
  };
  const out = {};

  // Shapes & prototypes
  out.shapes = {
    rsOwn: Object.getOwnPropertyNames(ReadableStream).sort(),
    rsProto: Object.getOwnPropertyNames(ReadableStream.prototype).sort(),
    rsAsyncAlias: ReadableStream.prototype[Symbol.asyncIterator] === ReadableStream.prototype.values,
    defReaderProto: Object.getOwnPropertyNames(ReadableStreamDefaultReader.prototype).sort(),
    byobReaderProto: Object.getOwnPropertyNames(ReadableStreamBYOBReader.prototype).sort(),
    defCtrlProto: Object.getOwnPropertyNames(ReadableStreamDefaultController.prototype).sort(),
    byteCtrlProto: Object.getOwnPropertyNames(ReadableByteStreamController.prototype).sort(),
    byobReqProto: Object.getOwnPropertyNames(ReadableStreamBYOBRequest.prototype).sort(),
    wsProto: Object.getOwnPropertyNames(WritableStream.prototype).sort(),
    writerProto: Object.getOwnPropertyNames(WritableStreamDefaultWriter.prototype).sort(),
    wsCtrlProto: Object.getOwnPropertyNames(WritableStreamDefaultController.prototype).sort(),
    tsProto: Object.getOwnPropertyNames(TransformStream.prototype).sort(),
    tsCtrlProto: Object.getOwnPropertyNames(TransformStreamDefaultController.prototype).sort(),
    blqsProto: Object.getOwnPropertyNames(ByteLengthQueuingStrategy.prototype).sort(),
    cqsProto: Object.getOwnPropertyNames(CountQueuingStrategy.prototype).sort(),
    tesProto: Object.getOwnPropertyNames(TextEncoderStream.prototype).sort(),
    tdsProto: Object.getOwnPropertyNames(TextDecoderStream.prototype).sort(),
    csProto: Object.getOwnPropertyNames(CompressionStream.prototype).sort(),
    dsProto: Object.getOwnPropertyNames(DecompressionStream.prototype).sort(),
  };

  // Queuing strategies
  const b1 = new ByteLengthQueuingStrategy({ highWaterMark: 16 });
  const b2 = new ByteLengthQueuingStrategy({ highWaterMark: 4 });
  const c1 = new CountQueuingStrategy({ highWaterMark: 2 });
  const c2 = new CountQueuingStrategy({ highWaterMark: 8 });
  out.strategies = {
    blqsSame: b1.size === b2.size,
    blqsName: b1.size.name,
    blqsLen: b1.size.length,
    blqsHwm: b1.highWaterMark,
    blqsVal: b1.size({ byteLength: 42 }),
    blqsUndef: b1.size({}) === undefined,
    cqsSame: c1.size === c2.size,
    cqsName: c1.size.name,
    cqsLen: c1.size.length,
    cqsVal: c1.size("anything"),
    blqsErrNoArg: await errOf(() => new ByteLengthQueuingStrategy()),
    blqsErrNoHwm: await errOf(() => new ByteLengthQueuingStrategy({})),
    cqsErrNoArg: await errOf(() => new CountQueuingStrategy()),
  };

  // Async iterator prototype & for-await
  const aiProto = Object.getPrototypeOf(Object.getPrototypeOf(async function* () {}.prototype));
  const it = new ReadableStream({ start(c) { c.enqueue("a"); c.enqueue("b"); c.close(); } }).values();
  const itProto = Object.getPrototypeOf(it);
  const forAwaitOut = [];
  for await (const v of it) forAwaitOut.push(v);
  out.asyncIter = {
    inheritsIntrinsic: Object.getPrototypeOf(itProto) === aiProto,
    ownProps: Object.getOwnPropertyNames(itProto).sort(),
    nextLen: itProto.next.length,
    returnLen: itProto.return.length,
    values: forAwaitOut,
  };

  // BYOB respond + detach + close
  const byobRs = new ReadableStream({
    type: "bytes",
    pull(ctrl) {
      const req = ctrl.byobRequest;
      const view = new Uint8Array(req.view.buffer, req.view.byteOffset, req.view.byteLength);
      view[0] = 65; view[1] = 66;
      req.respond(2);
      ctrl.close();
    }
  });
  const br = byobRs.getReader({ mode: "byob" });
  const buf = new ArrayBuffer(4);
  const r1 = await br.read(new Uint8Array(buf));
  const r2 = await br.read(new Uint8Array(4));
  out.byob = {
    detachedLen: buf.byteLength,
    r1Done: r1.done,
    r1Val: [...r1.value],
    r2Done: r2.done,
    r2IsU8: r2.value instanceof Uint8Array,
    r2Len: r2.value.byteLength,
  };

  // tee
  const obj = { id: 7 };
  const [ta, tb] = new ReadableStream({ start(c) { c.enqueue(obj); c.close(); } }).tee();
  const [ra, rb] = await Promise.all([ta.getReader().read(), tb.getReader().read()]);
  out.tee = {
    sameRef: ra.value === rb.value && ra.value === obj,
    val: ra.value.id,
  };

  // WritableStream + controller.signal
  let wsSig = null;
  const wsLog = [];
  const ws = new WritableStream({
    start(ctrl) { wsSig = ctrl.signal; },
    write(chunk) { wsLog.push(chunk); }
  });
  const w = ws.getWriter();
  await w.write("x");
  w.releaseLock();
  await ws.abort("stop-reason");
  out.writable = {
    sigIsAbortSignal: wsSig instanceof AbortSignal,
    aborted: wsSig.aborted,
    reason: wsSig.reason,
    written: wsLog,
  };

  // TransformStream + pipeThrough + pipeTo + AbortSignal
  const ts = new TransformStream({
    transform(chunk, ctrl) { ctrl.enqueue(chunk.toUpperCase()); },
    flush(ctrl) { ctrl.enqueue("END"); }
  });
  const tOut = [];
  for await (const c of new ReadableStream({ start(c) { c.enqueue("hi"); c.close(); } }).pipeThrough(ts)) {
    tOut.push(c);
  }
  const preAc = new AbortController();
  preAc.abort("pre-abort");
  const preSrc = new ReadableStream({ start(c) { c.enqueue(1); } });
  const preDst = new WritableStream();
  const prePipeErr = await errOf(() => preSrc.pipeTo(preDst, { signal: preAc.signal }));

  const midAc = new AbortController();
  let midCanceled = null;
  let midAborted = null;
  const midSrc = new ReadableStream({
    pull() { return new Promise(() => {}); },
    cancel(r) { midCanceled = r; }
  });
  const midDst = new WritableStream({ abort(r) { midAborted = r; } });
  const midP = midSrc.pipeTo(midDst, { signal: midAc.signal });
  midAc.abort("mid-abort");
  let midErr = null;
  try { await midP; } catch (e) { midErr = e; }
  out.transformAndPipe = {
    transformed: tOut,
    prePipeOk: prePipeErr.ok,
    preLocked: [preSrc.locked, preDst.locked],
    midErr,
    midCanceled,
    midAborted,
    midLocked: [midSrc.locked, midDst.locked],
  };

  // TextEncoderStream / TextDecoderStream
  const tes = new TextEncoderStream();
  const encBytes = await new Response(
    new ReadableStream({ start(c) { c.enqueue("\uD83D"); c.enqueue("\uDE00"); c.close(); } }).pipeThrough(tes)
  ).bytes();
  const tds = new TextDecoderStream("utf-8", { fatal: true, ignoreBOM: true });
  const decOut = [];
  const decRs = new ReadableStream({
    start(c) { c.enqueue(new Uint8Array([240, 159])); c.enqueue(new Uint8Array([152, 128])); c.close(); }
  }).pipeThrough(tds);
  for await (const s of decRs) decOut.push(s);
  out.textCodecs = {
    encEncoding: tes.encoding,
    encBytes: [...encBytes],
    decAttrs: [tds.encoding, tds.fatal, tds.ignoreBOM],
    decStr: decOut.join(""),
  };

  // CompressionStream / DecompressionStream
  const compErr = await errOf(() => new CompressionStream("brotli"));
  const textSample = "web-streams-compress-".repeat(8);
  const compRt = {};
  for (const fmt of ["gzip", "deflate", "deflate-raw"]) {
    compRt[fmt] = await new Response(
      new ReadableStream({ start(c) { c.enqueue(textSample); c.close(); } })
        .pipeThrough(new TextEncoderStream())
        .pipeThrough(new CompressionStream(fmt))
        .pipeThrough(new DecompressionStream(fmt))
    ).text() === textSample;
  }
  const corruptErr = await errOf(() =>
    new Response(
      new ReadableStream({ start(c) { c.enqueue(new Uint8Array([1, 2, 3, 4])); c.close(); } })
        .pipeThrough(new DecompressionStream("gzip"))
    ).arrayBuffer()
  );
  out.compression = { compErr, compRt, corruptErr };

  // Blob.stream / Response.body / Request.body / fetch().body / clone
  const emptyBlobDone = (await new Blob([]).stream().getReader().read()).done;
  const blobChunk = await new Blob(["hi"]).stream().getReader().read();
  const respNull = new Response(null).body;
  const resp = new Response('{"k":1}');
  const respClone = resp.clone();
  const respSame = resp.body === resp.body;
  const respReader = resp.body.getReader();
  const usedBeforeRead = resp.bodyUsed;
  await respReader.read();
  const usedAfterRead = resp.bodyUsed;
  const reuseErr = await errOf(() => resp.text());
  const cloneAfterErr = await errOf(() => resp.clone());
  const cloneJson = await respClone.json();
  const noDuplexErr = await errOf(() =>
    new Request(location.href, { method: "POST", body: new ReadableStream() })
  );
  const reqStream = new ReadableStream({
    start(c) { c.enqueue(new TextEncoder().encode("req!")); c.close(); }
  });
  const req = new Request(location.href, { method: "POST", body: reqStream, duplex: "half" });
  const fetched = await fetch(location.href);
  const fetchedIsStream = fetched.body instanceof ReadableStream;
  const fetchedLen = (await fetched.text()).length > 0;
  out.fetchAndBlob = {
    emptyBlobDone,
    blobIsU8: blobChunk.value instanceof Uint8Array,
    blobBytes: [...blobChunk.value],
    respNull,
    respIsStream: resp.body instanceof ReadableStream,
    respSame,
    usedBeforeRead,
    usedAfterRead,
    reuseErr,
    cloneAfterErr,
    cloneJson,
    noDuplexErr,
    reqText: await req.text(),
    fetchedIsStream,
    fetchedLen,
    fetchedUsed: fetched.bodyUsed,
  };

  // DedicatedWorker
  out.worker = await new Promise(resolve => {
    const code = `
      (async () => {
        const text = await new Response(
          new Blob(["w-ok"]).stream()
            .pipeThrough(new CompressionStream("gzip"))
            .pipeThrough(new DecompressionStream("gzip"))
        ).text();
        postMessage({ hasRs: typeof ReadableStream === "function", text });
      })().catch(e => postMessage({ err: String(e) }));
    `;
    const url = URL.createObjectURL(new Blob([code], { type: "text/javascript" }));
    const wk = new Worker(url);
    wk.onmessage = e => { wk.terminate(); URL.revokeObjectURL(url); resolve(e.data); };
  });

  return out;
})()"""


def run(trial):
    return run_probe(trial, SCRIPT, PageHandler, timeout=45, attempts=180)
