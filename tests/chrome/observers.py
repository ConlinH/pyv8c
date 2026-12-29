"""Animation frames, ResizeObserver and IntersectionObserver parity with Chrome."""

from . import fixture

HTML = r"""<!doctype html><html><head><meta charset="utf-8"><style>
  body { margin: 0; }
  #box { width: 100px; height: 50px; padding: 10px 20px; border: 5px solid black; box-sizing: content-box; }
  #scroller { width: 100px; height: 100px; overflow: hidden; position: relative; }
  #inner { width: 50px; height: 50px; margin-top: 120px; }
  #zero { width: 0px; height: 0px; }
  #vmode { width: 80px; height: 40px; writing-mode: vertical-rl; }
</style></head><body>
<div id="box"></div>
<div id="scroller"><div id="inner"></div></div>
<div id="zero"></div>
<div id="vmode"></div>
<script>
window.__runProbe = async () => {
  const out = {};
  const dpr = window.devicePixelRatio || 1;
  const vw = window.innerWidth;
  const vh = window.innerHeight;
  const normRect = (r) => r ? [r.x, r.y, r.width, r.height] : null;
  const normRootVp = (r) => r ? [r.x, r.y, r.width === vw ? "vw" : r.width, r.height === vh ? "vh" : r.height] : null;
  const nextFrames = (n = 2) => new Promise((resolve) => {
    const step = (left) => left <= 0 ? resolve() : requestAnimationFrame(() => step(left - 1));
    step(n);
  });

  // 1. rAF / cancelAnimationFrame / webkit aliases
  out.rafErrors = {
    missing: (() => { try { requestAnimationFrame(); return "ok"; } catch (e) { return e.name; } })(),
    nonFn: (() => { try { requestAnimationFrame(123); return "ok"; } catch (e) { return e.name; } })(),
    cafMissing: (() => { try { cancelAnimationFrame(); return "ok"; } catch (e) { return e.name; } })(),
    webkitTypes: [
      typeof webkitRequestAnimationFrame,
      typeof webkitCancelAnimationFrame,
      webkitRequestAnimationFrame === requestAnimationFrame,
      webkitCancelAnimationFrame === cancelAnimationFrame,
    ],
  };

  const rafLog = [];
  let t1, t2;
  const errEvents = [];
  const onErr = (e) => { errEvents.push(e.message); e.preventDefault(); };
  window.addEventListener("error", onErr);
  await new Promise((resolve) => {
    let id2;
    const id1 = requestAnimationFrame(function (ts) {
      t1 = ts;
      rafLog.push(["c1", this === window, typeof ts, ts >= 0]);
      cancelAnimationFrame(id2);
      Promise.resolve().then(() => rafLog.push(["mt1"]));
      requestAnimationFrame((tsNext) => {
        rafLog.push(["cNext", tsNext >= ts]);
        resolve();
      });
    });
    id2 = webkitRequestAnimationFrame(() => rafLog.push(["cancelled"]));
    const id3 = requestAnimationFrame((ts) => {
      t2 = ts;
      rafLog.push(["c3_throw", ts === t1]);
      throw new Error("raf boom");
    });
    const id4 = requestAnimationFrame((ts) => {
      rafLog.push(["c4_after", ts === t1]);
    });
    const id5 = requestAnimationFrame(() => rafLog.push(["webkit_cancelled"]));
    webkitCancelAnimationFrame(id5);
    out.rafIdsPos = [id1 > 0, id2 > id1, id3 > id2, id4 > id3, id5 > id4];
  });
  window.removeEventListener("error", onErr);
  out.rafBatch = { log: rafLog, sameTs: t1 === t2, errCount: errEvents.length };

  // 2. ResizeObserver validation, box modes, writing-mode, display:none, detached
  out.roErrors = {
    missing: (() => { try { new ResizeObserver(); return "ok"; } catch (e) { return e.name; } })(),
    noNew: (() => { try { ResizeObserver(() => {}); return "ok"; } catch (e) { return e.name; } })(),
    entryCtor: (() => { try { new ResizeObserverEntry(); return "ok"; } catch (e) { return e.name; } })(),
    sizeCtor: (() => { try { new ResizeObserverSize(); return "ok"; } catch (e) { return e.name; } })(),
    badTarget: (() => { try { new ResizeObserver(() => {}).observe(document); return "ok"; } catch (e) { return e.name; } })(),
    badBox: (() => { try { new ResizeObserver(() => {}).observe(document.getElementById("box"), { box: "bogus" }); return "ok"; } catch (e) { return e.name; } })(),
  };

  out.roInitial = await new Promise((resolve) => {
    const ro = new ResizeObserver(function (entries, obs) {
      const e = entries[0];
      resolve({
        thisIsObs: this === obs,
        obsIsRo: obs === ro,
        sameBox: e.contentBoxSize === e.contentBoxSize,
        sameRect: e.contentRect === e.contentRect,
        frozen: [
          Object.isFrozen(e.contentBoxSize),
          Object.isFrozen(e.borderBoxSize),
          Object.isFrozen(e.devicePixelContentBoxSize),
        ],
        rectProto: Object.getPrototypeOf(e.contentRect) === DOMRectReadOnly.prototype,
        contentRect: [
          e.contentRect.x, e.contentRect.y, e.contentRect.width, e.contentRect.height,
          e.contentRect.top, e.contentRect.left, e.contentRect.right, e.contentRect.bottom,
        ],
        cbs: e.contentBoxSize.map((s) => [s.inlineSize, s.blockSize]),
        bbs: e.borderBoxSize.map((s) => [s.inlineSize, s.blockSize]),
        dpbsScaled: e.devicePixelContentBoxSize.map((s) => [
          s.inlineSize === Math.round(e.contentBoxSize[0].inlineSize * dpr),
          s.blockSize === Math.round(e.contentBoxSize[0].blockSize * dpr),
        ]),
      });
      ro.disconnect();
    });
    ro.observe(document.getElementById("box"));
  });

  out.roWritingMode = await new Promise((resolve) => {
    const ro = new ResizeObserver((entries) => {
      const e = entries[0];
      resolve({
        cbs: [e.contentBoxSize[0].inlineSize, e.contentBoxSize[0].blockSize],
        bbs: [e.borderBoxSize[0].inlineSize, e.borderBoxSize[0].blockSize],
      });
      ro.disconnect();
    });
    ro.observe(document.getElementById("vmode"));
  });

  out.roBoxMode = await (async () => {
    const el = document.createElement("div");
    el.style.cssText = "width:60px;height:40px;padding:5px;border:2px solid red;box-sizing:content-box;";
    document.body.appendChild(el);
    const log = [];
    const ro = new ResizeObserver((entries) => {
      log.push(entries.map((e) => [
        e.contentRect.width, e.contentRect.height,
        e.borderBoxSize[0].inlineSize, e.borderBoxSize[0].blockSize,
      ]));
    });
    ro.observe(el, { box: "border-box" });
    await nextFrames(2);
    // Keep border-box unchanged (74x54) while content-box changes -> no notification.
    el.style.width = "50px";
    el.style.height = "30px";
    el.style.padding = "10px";
    await nextFrames(2);
    el.style.width = "80px";
    await nextFrames(2);
    el.style.display = "none";
    await nextFrames(2);
    el.style.display = "block";
    await nextFrames(2);
    ro.disconnect();
    el.remove();
    return log;
  })();

  // 3. IntersectionObserver validation, serialization, scroller clipping, scrollMargin, zero-area
  const tryIO = (opts) => {
    try {
      const io = new IntersectionObserver(() => {}, opts);
      return {
        ok: true,
        root: io.root === null ? null : io.root.nodeName,
        rootMargin: io.rootMargin,
        scrollMargin: io.scrollMargin,
        thresholds: Array.from(io.thresholds),
        frozen: Object.isFrozen(io.thresholds),
        sameThresholds: io.thresholds === io.thresholds,
        delay: io.delay,
        trackVisibility: io.trackVisibility,
      };
    } catch (e) {
      return { ok: false, name: e.name };
    }
  };
  out.ioOptions = {
    defaults: tryIO(undefined),
    m1: tryIO({ rootMargin: "10px", scrollMargin: "5%" }),
    m2: tryIO({ rootMargin: "  10px   20%  " }),
    m3: tryIO({ rootMargin: "10px 20px 30px" }),
    m4: tryIO({ rootMargin: "-10px 20.5px -0px -5%" }),
    mEmpty: tryIO({ rootMargin: "" }),
    mZeroUnitless: tryIO({ rootMargin: "0" }),
    mBad: tryIO({ rootMargin: "10em" }),
    m5: tryIO({ rootMargin: "1px 2px 3px 4px 5px" }),
    tNum: tryIO({ threshold: 0.5 }),
    tArr: tryIO({ threshold: [0.8, 0.2, 0.5, 0.2] }),
    tEmpty: tryIO({ threshold: [] }),
    tNeg: tryIO({ threshold: -0.1 }),
    tOver: tryIO({ threshold: 1.1 }),
    tNaN: tryIO({ threshold: NaN }),
    rootDoc: tryIO({ root: document }),
    rootElem: tryIO({ root: document.getElementById("scroller") }),
    rootText: tryIO({ root: document.createTextNode("x") }),
    tvDefault: tryIO({ trackVisibility: true }),
    tvLow: tryIO({ trackVisibility: true, delay: 50 }),
    tv100: tryIO({ trackVisibility: true, delay: 100 }),
    delayNeg: tryIO({ delay: -5 }),
  };

  out.ioZero = await new Promise((resolve) => {
    const io = new IntersectionObserver(function (entries, obs) {
      const e = entries[0];
      resolve({
        thisIsObs: this === obs,
        obsIsIo: obs === io,
        sameRects: [
          e.boundingClientRect === e.boundingClientRect,
          e.intersectionRect === e.intersectionRect,
          e.rootBounds === e.rootBounds,
        ],
        protos: [
          Object.getPrototypeOf(e.boundingClientRect) === DOMRectReadOnly.prototype,
          Object.getPrototypeOf(e.intersectionRect) === DOMRectReadOnly.prototype,
          Object.getPrototypeOf(e.rootBounds) === DOMRectReadOnly.prototype,
        ],
        isIntersecting: e.isIntersecting,
        isVisible: e.isVisible,
        ratio: e.intersectionRatio,
        bcr: normRect(e.boundingClientRect),
        ir: normRect(e.intersectionRect),
        rb: normRootVp(e.rootBounds),
        timeOk: typeof e.time === "number" && e.time >= 0,
        takeEmpty: io.takeRecords().length,
      });
      io.disconnect();
    });
    io.observe(document.getElementById("zero"));
  });

  out.ioScroller = await new Promise((resolve) => {
    const scroller = document.getElementById("scroller");
    const inner = document.getElementById("inner");
    const log = [];
    const io = new IntersectionObserver((entries) => {
      for (const e of entries) {
        log.push({
          isIntersecting: e.isIntersecting,
          ratio: e.intersectionRatio,
          ir: normRect(e.intersectionRect),
          rb: normRect(e.rootBounds),
        });
      }
      if (log.length === 1) {
        scroller.scrollTop = 50;
      } else {
        io.disconnect();
        scroller.scrollTop = 0;
        resolve(log);
      }
    }, { root: scroller, threshold: [0, 0.5, 1] });
    io.observe(inner);
  });

  out.ioScrollMargin = await new Promise((resolve) => {
    const scroller = document.getElementById("scroller");
    const inner = document.getElementById("inner");
    const io = new IntersectionObserver((entries) => {
      const e = entries[0];
      resolve({
        isIntersecting: e.isIntersecting,
        ratio: e.intersectionRatio,
        ir: normRect(e.intersectionRect),
        rb: normRect(e.rootBounds),
      });
      io.disconnect();
    }, { root: scroller, scrollMargin: "30px" });
    io.observe(inner);
  });

  out.detached = await (async () => {
    const det = document.createElement("div");
    det.style.cssText = "width:50px;height:50px;";
    const log = { ro: 0, io: [] };
    const ro = new ResizeObserver(() => { log.ro++; });
    const io = new IntersectionObserver((es) => {
      log.io.push(es.map((e) => [e.isIntersecting, e.intersectionRatio]));
    });
    ro.observe(det);
    io.observe(det);
    await nextFrames(2);
    ro.disconnect();
    io.disconnect();
    return log;
  })();

  // 4. Same-frame ordering: rAF -> ResizeObserver -> IntersectionObserver -> next rAF
  out.orderSameFrame = await (async () => {
    const log = [];
    const box = document.getElementById("box");
    let roReady = false, ioReady = false;
    let resRo, resIo;
    const pRo = new Promise((r) => { resRo = r; });
    const pIo = new Promise((r) => { resIo = r; });
    const ro = new ResizeObserver((entries) => {
      if (!roReady) { roReady = true; resRo(); return; }
      log.push("ro:" + entries[0].contentRect.width);
      ro.disconnect();
    });
    const io = new IntersectionObserver((entries) => {
      if (!ioReady) { ioReady = true; resIo(); return; }
      log.push("io:" + entries[0].boundingClientRect.width);
      io.disconnect();
    }, { threshold: [0, 0.5, 1] });
    ro.observe(box);
    io.observe(box);
    await Promise.all([pRo, pIo]);
    await nextFrames(2);
    await new Promise((resolve) => {
      requestAnimationFrame(() => {
        log.push("raf1");
        box.style.width = "200px";
        box.style.marginTop = "2000px";
        requestAnimationFrame(() => {
          log.push("raf2");
          resolve();
        });
      });
    });
    await nextFrames(2);
    box.style.width = "";
    box.style.marginTop = "";
    return log;
  })();

  // 5. DedicatedWorker rAF
  out.workerRaf = await new Promise((resolve) => {
    const blob = new Blob([`
      const id = requestAnimationFrame((ts) => {
        postMessage({
          ok: true,
          idType: typeof id,
          idPos: id > 0,
          tsType: typeof ts,
          hasWebkit: typeof self.webkitRequestAnimationFrame,
        });
      });
    `], { type: "text/javascript" });
    const w = new Worker(URL.createObjectURL(blob));
    w.onmessage = (e) => { w.terminate(); resolve(e.data); };
    w.onerror = (e) => { w.terminate(); resolve({ error: e.message }); };
  });

  // Cancel another pending delivery, independent of IO callback order.
  {
    const target = document.createElement('div');
    target.style.cssText = 'position:fixed;top:0;left:0;width:40px;height:40px;background:red;z-index:10';
    document.body.appendChild(target);
    const frame = document.createElement('iframe');
    document.body.appendChild(frame);
    const child = frame.contentDocument.createElement('div');
    child.style.cssText = 'width:30px;height:10px';
    frame.contentDocument.body.appendChild(child);
    const ro = [], widths = [], visibility = [];
    let ioCount = 0;
    const first = new ResizeObserver(() => { ro.push('A'); second.disconnect(); });
    const second = new ResizeObserver(() => ro.push('B'));
    first.observe(target); second.observe(target);
    const a = new IntersectionObserver(() => { ++ioCount; b.unobserve(target); });
    const b = new IntersectionObserver(() => { ++ioCount; a.unobserve(target); });
    a.observe(target); b.observe(target);
    const cross = new ResizeObserver(es => widths.push(es[0].contentRect.width));
    cross.observe(child);
    const visible = new IntersectionObserver(es => {
      visibility.push(es[0].isVisible);
      if (visibility.length === 1) target.style.visibility = 'hidden';
    }, {trackVisibility:true, delay:100});
    visible.observe(target);
    const root = document.createElement('div'), clipped = document.createElement('div');
    root.style.cssText = 'width:100px;height:40px;overflow:hidden';
    clipped.style.cssText = 'width:200px;height:40px';
    document.body.appendChild(root); root.appendChild(clipped);
    const threshold = new IntersectionObserver(es => {
      out.belowThreshold = [es[0].isIntersecting, es[0].intersectionRatio];
    }, {root,threshold:0.9});
    threshold.observe(clipped);
    const slow = new IntersectionObserver(() => {out.initialDelivery = true;}, {delay:60000});
    slow.observe(target);
    const frames = () => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
    await frames();
    await new Promise(r => setTimeout(r, 180));
    // No parent mutations or parent animation frames may drive this update.
    child.style.width = '60px';
    await new Promise(r => setTimeout(r, 100));
    out.reentry = {ro, ioCount, widths, visibility};
    for (const obs of [first,second,a,b,cross,visible,threshold,slow]) obs.disconnect();
    frame.remove(); target.remove(); root.remove();
  }
  return out;
};
if (location.search === "?chrome") {
  window.__runProbe().then(data => {
    data.webdriver = navigator.webdriver;
    return fetch("/done", { method: "POST", body: JSON.stringify(data) });
  }).catch(err => fetch("/done", { method: "POST", body: JSON.stringify({ error: String(err && err.stack || err) }) }));
}
</script></body></html>"""


def run(trial):
    return fixture.compare_html(trial, HTML, foreground=True)
