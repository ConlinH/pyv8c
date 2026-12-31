"""Full Web Streams Python regressions (no Chrome dependency)."""

from __future__ import annotations

from pyv8c import Browser


def _run_js(page, script: str):
    page.evaluate(
        f"""window.__streamsResult = null;
        (async () => {{
          {script}
          window.__streamsResult = "OK";
        }})().catch(e => {{
          window.__streamsResult = "ERR: " + (e && e.stack ? e.stack : String(e));
        }});"""
    )
    page.wait_for("window.__streamsResult !== null", timeout=15)
    result = page.evaluate("window.__streamsResult")
    assert result == "OK", result


def test_streams_core_byob_tee_values_writable_transform_pipe():
    with Browser() as browser:
        page = browser.new_page()
        _run_js(
            page,
            r"""
            // All 17 interfaces exist
            const names = [
              "ReadableStream", "ReadableStreamDefaultReader", "ReadableStreamDefaultController",
              "ReadableStreamBYOBReader", "ReadableByteStreamController", "ReadableStreamBYOBRequest",
              "WritableStream", "WritableStreamDefaultWriter", "WritableStreamDefaultController",
              "TransformStream", "TransformStreamDefaultController",
              "ByteLengthQueuingStrategy", "CountQueuingStrategy",
              "TextEncoderStream", "TextDecoderStream",
              "CompressionStream", "DecompressionStream",
            ];
            for (const n of names) {
              if (typeof globalThis[n] !== "function") throw new Error("missing " + n);
            }

            // Symbol.asyncIterator === values and %AsyncIteratorPrototype%
            const rsProto = ReadableStream.prototype;
            if (rsProto[Symbol.asyncIterator] !== rsProto.values) {
              throw new Error("asyncIterator alias mismatch");
            }
            const aiProto = Object.getPrototypeOf(Object.getPrototypeOf(async function* () {}.prototype));
            const iter = new ReadableStream().values();
            if (Object.getPrototypeOf(Object.getPrototypeOf(iter)) !== aiProto) {
              throw new Error("async iterator proto mismatch");
            }
            if (iter.next.length !== 0 || iter.return.length !== 0) {
              throw new Error("async iterator method length mismatch");
            }
            await iter.return("done");

            // Queuing strategies: cached size, name, length, error validation
            const b1 = new ByteLengthQueuingStrategy({ highWaterMark: 16 });
            const b2 = new ByteLengthQueuingStrategy({ highWaterMark: 4 });
            if (b1.highWaterMark !== 16 || b1.size !== b2.size) throw new Error("BLQS cache");
            if (b1.size.name !== "size" || b1.size.length !== 1) throw new Error("BLQS meta");
            if (b1.size({ byteLength: 42 }) !== 42 || b1.size({}) !== undefined) throw new Error("BLQS size");
            const c1 = new CountQueuingStrategy({ highWaterMark: 2 });
            const c2 = new CountQueuingStrategy({ highWaterMark: 8 });
            if (c1.size !== c2.size || c1.size.length !== 0 || c1.size("x") !== 1) throw new Error("CQS");
            const expectTypeErr = fn => {
              let ok = false;
              try { fn(); } catch (e) { ok = e instanceof TypeError; }
              if (!ok) throw new Error("expected TypeError");
            };
            expectTypeErr(() => new ByteLengthQueuingStrategy());
            expectTypeErr(() => new ByteLengthQueuingStrategy({}));
            expectTypeErr(() => new CountQueuingStrategy());
            expectTypeErr(() => new CountQueuingStrategy({}));

            // Default ReadableStream + for await
            const defRs = new ReadableStream({
              start(ctrl) { ctrl.enqueue("a"); ctrl.enqueue("b"); ctrl.close(); }
            });
            const defOut = [];
            for await (const ch of defRs) defOut.push(ch);
            if (defOut.join(",") !== "a,b" || defRs.locked) throw new Error("default for-await");

            // BYOB ReadableStream + respond + respondWithNewView + detach + close
            const byteRs = new ReadableStream({
              type: "bytes",
              pull(ctrl) {
                const req = ctrl.byobRequest;
                if (req && req.view) {
                  const u = new Uint8Array(req.view.buffer, req.view.byteOffset, req.view.byteLength);
                  u[0] = 65; u[1] = 66;
                  req.respond(2);
                  ctrl.close();
                }
              }
            });
            const byobReader = byteRs.getReader({ mode: "byob" });
            const rawBuf = new ArrayBuffer(4);
            const r1 = await byobReader.read(new Uint8Array(rawBuf));
            if (rawBuf.byteLength !== 0) throw new Error("byob buf not detached");
            if (r1.done || [...r1.value].join(",") !== "65,66") throw new Error("byob read 1");
            const r2 = await byobReader.read(new Uint8Array(4));
            if (!r2.done || !(r2.value instanceof Uint8Array) || r2.value.byteLength !== 0) {
              throw new Error("byob read after close");
            }
            byobReader.releaseLock();

            // respondWithNewView
            const rnwv = new ReadableStream({
              type: "bytes",
              pull(ctrl) {
                const nv = new Uint8Array([9, 8, 7]);
                ctrl.byobRequest.respondWithNewView(nv);
                ctrl.close();
              }
            });
            const br2 = rnwv.getReader({ mode: "byob" });
            const rnRes = await br2.read(new Uint8Array(4));
            if ([...rnRes.value].join(",") !== "9,8,7") throw new Error("respondWithNewView");

            // tee: chunk identity and independent consumption
            const sharedObj = { k: 123 };
            const teeSrc = new ReadableStream({
              start(ctrl) { ctrl.enqueue(sharedObj); ctrl.enqueue({ k: 456 }); ctrl.close(); }
            });
            const [t1, t2] = teeSrc.tee();
            const tr1 = t1.getReader();
            const tr2 = t2.getReader();
            const a1 = await tr1.read();
            const a2 = await tr2.read();
            if (a1.value !== sharedObj || a2.value !== sharedObj) throw new Error("tee identity");
            const b1v = await tr1.read();
            const teeCancel2 = tr2.cancel("done-2");
            if (b1v.value.k !== 456) throw new Error("tee independent");
            await Promise.all([teeCancel2, tr1.cancel("done-1")]);

            // WritableStream + controller.signal abort propagation
            let ctrlSig = null;
            const written = [];
            const ws = new WritableStream({
              start(ctrl) { ctrlSig = ctrl.signal; },
              write(chunk) { written.push(chunk); }
            });
            if (!(ctrlSig instanceof AbortSignal) || ctrlSig.aborted) throw new Error("ws signal init");
            const writer = ws.getWriter();
            await writer.write("one");
            writer.releaseLock();
            await ws.abort("stop-reason");
            if (!ctrlSig.aborted || ctrlSig.reason !== "stop-reason") throw new Error("ws signal abort");
            if (written.join(",") !== "one") throw new Error("ws written");

            // TransformStream transform + flush + backpressure
            const ts = new TransformStream(
              {
                transform(chunk, ctrl) { ctrl.enqueue(chunk * 2); },
                flush(ctrl) { ctrl.enqueue(999); }
              },
              { highWaterMark: 1 },
              { highWaterMark: 1 }
            );
            const tOut = [];
            const tPipe = new ReadableStream({
              start(c) { c.enqueue(2); c.enqueue(3); c.close(); }
            }).pipeThrough(ts);
            for await (const x of tPipe) tOut.push(x);
            if (tOut.join(",") !== "4,6,999") throw new Error("transform out: " + tOut);

            // TransformStream error propagates to both sides (matching Chrome 154)
            const settle = p => p.then(() => ({ ok: true }), e => ({ ok: false, e }));
            const errTs = new TransformStream({
              transform(_chunk, ctrl) { ctrl.error("boom"); }
            });
            const errWriter = errTs.writable.getWriter();
            const errReader = errTs.readable.getReader();
            const [r1Err, w1Res] = await Promise.all([
              settle(errReader.read()),
              settle(errWriter.write(1)),
            ]);
            const w2Err = await settle(errWriter.write(2));
            if (r1Err.ok || r1Err.e !== "boom" || !w1Res.ok || w2Err.ok || w2Err.e !== "boom") {
              throw new Error(`transform ctrl.error mismatch: ${JSON.stringify({ r1Err, w1Res, w2Err })}`);
            }
            const errTs2 = new TransformStream({
              transform() { throw "throw-boom"; }
            });
            const [r2Err, w2Throw] = await Promise.all([
              settle(errTs2.readable.getReader().read()),
              settle(errTs2.writable.getWriter().write(1)),
            ]);
            if (r2Err.ok || r2Err.e !== "throw-boom" || w2Throw.ok || w2Throw.e !== "throw-boom") {
              throw new Error(`transform throw mismatch: ${JSON.stringify({ r2Err, w2Throw })}`);
            }

            // pipeTo pre-aborted AbortSignal
            const preAc = new AbortController();
            preAc.abort("pre-reason");
            const preSrc = new ReadableStream({ start(c) { c.enqueue(1); } });
            const preDst = new WritableStream();
            let preErr = null;
            try { await preSrc.pipeTo(preDst, { signal: preAc.signal }); } catch (e) { preErr = e; }
            if (preErr !== "pre-reason" || preSrc.locked || preDst.locked) {
              throw new Error("pre-aborted pipeTo: " + preErr);
            }

            // pipeTo mid-pipe AbortSignal cancels, aborts, and releases locks
            const midAc = new AbortController();
            let midCancelReason = null;
            let midAbortReason = null;
            const midSrc = new ReadableStream({
              pull(ctrl) {
                return new Promise(() => {});
              },
              cancel(reason) { midCancelReason = reason; }
            });
            const midDst = new WritableStream({
              abort(reason) { midAbortReason = reason; }
            });
            const midPromise = midSrc.pipeTo(midDst, { signal: midAc.signal });
            midAc.abort("mid-reason");
            let midErr = null;
            try { await midPromise; } catch (e) { midErr = e; }
            if (midErr !== "mid-reason" || midSrc.locked || midDst.locked ||
                midCancelReason !== "mid-reason" || midAbortReason !== "mid-reason") {
              throw new Error(`mid-pipe abort failed: err=${midErr} srcL=${midSrc.locked} dstL=${midDst.locked} c=${midCancelReason} a=${midAbortReason}`);
            }
            """,
        )


def test_streams_codecs_compression_blob_fetch_and_worker():
    with Browser() as browser:
        page = browser.new_page()
        _run_js(
            page,
            r"""
            // TextEncoderStream merges split surrogate pairs
            const tes = new TextEncoderStream();
            if (tes.encoding !== "utf-8") throw new Error("tes encoding");
            const encOut = await new Response(
              new ReadableStream({
                start(c) { c.enqueue("\uD83D"); c.enqueue("\uDE00"); c.close(); }
              }).pipeThrough(tes)
            ).bytes();
            if ([...encOut].join(",") !== "240,159,152,128") {
              throw new Error("tes surrogate: " + [...encOut].join(","));
            }

            // TextDecoderStream merges split UTF-8 bytes + fatal + ignoreBOM
            const tds = new TextDecoderStream("utf-8", { fatal: true, ignoreBOM: true });
            if (tds.encoding !== "utf-8" || !tds.fatal || !tds.ignoreBOM) throw new Error("tds attrs");
            const decChunks = [];
            const decStream = new ReadableStream({
              start(c) {
                c.enqueue(new Uint8Array([0xef, 0xbb, 0xbf]));
                c.enqueue(new Uint8Array([240, 159]));
                c.enqueue(new Uint8Array([152, 128]));
                c.close();
              }
            }).pipeThrough(tds);
            for await (const s of decStream) decChunks.push(s);
            if (decChunks.join("") !== "\uFEFF\u{1F600}") throw new Error("tds decode");

            // Invalid CompressionStream format
            let badFmt = false;
            try { new CompressionStream("brotli"); } catch (e) { badFmt = e instanceof TypeError; }
            if (!badFmt) throw new Error("expected TypeError for brotli");

            // CompressionStream / DecompressionStream roundtrip for all 3 formats
            const sample = "hello web streams compression! ".repeat(20);
            for (const fmt of ["gzip", "deflate", "deflate-raw"]) {
              const out = await new Response(
                new ReadableStream({ start(c) { c.enqueue(sample); c.close(); } })
                  .pipeThrough(new TextEncoderStream())
                  .pipeThrough(new CompressionStream(fmt))
                  .pipeThrough(new DecompressionStream(fmt))
              ).text();
              if (out !== sample) throw new Error("compression roundtrip failed: " + fmt);
            }

            // Corrupt gzip fails with TypeError on consumption
            let corruptErr = null;
            try {
              await new Response(
                new ReadableStream({ start(c) { c.enqueue(new Uint8Array([0, 1, 2, 3, 4])); c.close(); } })
                  .pipeThrough(new DecompressionStream("gzip"))
              ).arrayBuffer();
            } catch (e) { corruptErr = e; }
            if (!(corruptErr instanceof TypeError)) throw new Error("corrupt gzip: " + corruptErr);

            // Blob.stream() empty and non-empty
            const emptyBlobReader = new Blob([]).stream().getReader();
            if (!(await emptyBlobReader.read()).done) throw new Error("empty blob stream");
            const blobText = await new Response(new Blob(["abc", "def"]).stream()).text();
            if (blobText !== "abcdef") throw new Error("blob stream text");

            // Response.body, bodyUsed, clone, UTF-8 BOM stripping for text/json
            if (new Response(null).body !== null) throw new Error("null response body");
            const r = new Response('{"hello":1}');
            if (!(r.body instanceof ReadableStream) || r.body !== r.body) throw new Error("resp body identity");
            const rc = r.clone();
            const rr = r.body.getReader();
            if (r.bodyUsed) throw new Error("bodyUsed before read");
            const rchunk = await rr.read();
            if (!r.bodyUsed || rchunk.done) throw new Error("bodyUsed after read");
            let reuseErr = false;
            try { await r.text(); } catch (e) { reuseErr = e instanceof TypeError; }
            if (!reuseErr) throw new Error("expected TypeError on reused Response");
            let cloneErr = false;
            try { r.clone(); } catch (e) { cloneErr = e instanceof TypeError; }
            if (!cloneErr) throw new Error("expected TypeError on clone after read");
            if ((await rc.json()).hello !== 1) throw new Error("cloned response json");

            // BOM stripping in Response.text() and Response.json()
            const bomJson = await new Response(new Uint8Array([0xef, 0xbb, 0xbf, 123, 34, 97, 34, 58, 50, 125])).json();
            if (bomJson.a !== 2) throw new Error("bom json");
            const bomText = await new Response(new Uint8Array([0xef, 0xbb, 0xbf, 65])).text();
            if (bomText !== "A") throw new Error("bom text");

            // Request.body & duplex validation
            let noDuplex = false;
            try {
              new Request("https://example.com/", { method: "POST", body: new ReadableStream() });
            } catch (e) { noDuplex = e instanceof TypeError; }
            if (!noDuplex) throw new Error("expected duplex TypeError");
            const reqStream = new ReadableStream({
              start(c) { c.enqueue(new TextEncoder().encode("req-body")); c.close(); }
            });
            const req = new Request("https://example.com/", {
              method: "POST",
              body: reqStream,
              duplex: "half"
            });
            const reqClone = req.clone();
            if (await req.text() !== "req-body" || await reqClone.text() !== "req-body") {
              throw new Error("request stream clone/text");
            }

            // DedicatedWorker
            const workerOut = await new Promise((resolve, reject) => {
              const code = `
                (async () => {
                  const text = await new Response(
                    new Blob(["worker-ok"]).stream()
                      .pipeThrough(new CompressionStream("deflate"))
                      .pipeThrough(new DecompressionStream("deflate"))
                  ).text();
                  postMessage({ text, hasRs: typeof ReadableStream === "function" });
                })().catch(e => postMessage({ err: String(e) }));
              `;
              const url = URL.createObjectURL(new Blob([code], { type: "text/javascript" }));
              const w = new Worker(url);
              w.onmessage = e => { w.terminate(); URL.revokeObjectURL(url); resolve(e.data); };
              w.onerror = e => { w.terminate(); URL.revokeObjectURL(url); reject(e); };
            });
            if (!workerOut.hasRs || workerOut.text !== "worker-ok") {
              throw new Error("worker stream: " + JSON.stringify(workerOut));
            }
            """,
        )


def test_streams_survive_navigation_cleanup():
    with Browser() as browser:
        page = browser.new_page()
        page.evaluate(
            """window.__pendingCancel = false;
            const rs = new ReadableStream({
              pull() { return new Promise(() => {}); }
            });
            const reader = rs.getReader();
            reader.read().catch(() => {});"""
        )
        page.goto("about:blank")
        assert page.evaluate("typeof ReadableStream === 'function'") == "true"
