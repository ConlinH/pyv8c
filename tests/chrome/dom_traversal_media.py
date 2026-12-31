"""DOM parsing/serialization, Ranges/Selection, Traversal, CSS @media & ACAO parity against Chrome."""

from __future__ import annotations

import json
from http.server import BaseHTTPRequestHandler

from . import fixture
from .page import PageHandler, run_probe


def _make_script(acao_origin: str, no_acao_origin: str) -> str:
    return (
        """(async () => {
  const ACAO_ORIGIN = """
        + json.dumps(acao_origin)
        + """;
  const NO_ACAO_ORIGIN = """
        + json.dumps(no_acao_origin)
        + r""";
  const errName = fn => {
    try { fn(); return "OK"; } catch (e) { return e?.name ?? typeof e; }
  };
  const out = {};

  // 1. DOMParser & XMLSerializer
  const dp = new DOMParser();
  const hdoc = dp.parseFromString('<!doctype html><div id="a">hi &amp; <b>bold</b></div>', 'text/html');
  const hdoc2 = dp.parseFromString('<p>no doctype</p>', 'text/html');
  const xdoc = dp.parseFromString('<root xmlns="urn:x"><item k="1">v</item></root>', 'application/xml');
  const sdoc = dp.parseFromString('<svg xmlns="http://www.w3.org/2000/svg"><rect width="10"/></svg>', 'image/svg+xml');
  const xhdoc = dp.parseFromString('<html xmlns="http://www.w3.org/1999/xhtml"><body><p>ok</p></body></html>', 'application/xhtml+xml');
  const badx = dp.parseFromString('<root><unclosed></root>', 'text/xml');
  const xs = new XMLSerializer();
  const div = document.createElement('div');
  div.innerHTML = '<span id="s" data-a="1&quot;2">a &lt; b</span><br><img src="x">';
  const frag = document.createDocumentFragment();
  frag.append(document.createTextNode('t1'), document.createComment('c1'));
  out.parsing = {
    hdoc: [hdoc.constructor.name, hdoc.contentType, hdoc.compatMode, hdoc.URL === document.URL, hdoc.querySelector('#a').innerHTML, hdoc.defaultView === null],
    hdoc2: [hdoc2.compatMode, hdoc2.body.innerHTML],
    xdoc: [xdoc.constructor.name, xdoc.contentType, xdoc.compatMode, xdoc.documentElement.namespaceURI, xdoc.documentElement.localName, xdoc.documentElement.firstChild.getAttribute('k')],
    sdoc: [sdoc.constructor.name, sdoc.contentType, sdoc.documentElement.tagName, sdoc.documentElement.namespaceURI],
    xhdoc: [xhdoc.constructor.name, xhdoc.contentType, xhdoc.documentElement.namespaceURI],
    badx: [badx.documentElement.tagName, !!badx.querySelector('parsererror'), badx.querySelector('parsererror')?.namespaceURI],
    badMime: errName(() => dp.parseFromString('<a/>', 'text/plain')),
    xsDiv: xs.serializeToString(div),
    xsFrag: xs.serializeToString(frag),
    xsXdoc: xs.serializeToString(xdoc),
    xsSdoc: xs.serializeToString(sdoc),
    xsHdoc: xs.serializeToString(hdoc),
  };

  // 2. StaticRange, Range, CharacterData, Text.splitText
  const sr = new StaticRange({ startContainer: div, startOffset: 0, endContainer: div, endOffset: 2 });
  const srOob = new StaticRange({ startContainer: div, startOffset: 999, endContainer: div, endOffset: 999 });
  const box = document.createElement('div');
  box.innerHTML = '<p id="p1">hello <b>world</b>!</p><p id="p2">second</p>';
  document.body.appendChild(box);
  const p1 = box.querySelector('#p1');
  const t1 = p1.firstChild;
  const bEl = p1.querySelector('b');
  const t2 = bEl.firstChild;
  const liveR = document.createRange();
  liveR.setStart(t1, 2);
  liveR.setEnd(t2, 3);
  const cloned = liveR.cloneContents();
  const tx = document.createTextNode('abcdef');
  box.appendChild(tx);
  const lr2 = document.createRange();
  lr2.setStart(tx, 2); lr2.setEnd(tx, 5);
  tx.insertData(2, 'XX');
  const afterIns = [tx.data, lr2.startOffset, lr2.endOffset];
  tx.deleteData(2, 2);
  const afterDel = [tx.data, lr2.startOffset, lr2.endOffset];
  tx.replaceData(0, 1, 'ZZ');
  const afterRep = [tx.data, lr2.startOffset, lr2.endOffset];
  const right = tx.splitText(4);
  const afterSplit = [tx.data, right.data, lr2.endContainer === right, lr2.endOffset, tx.wholeText];
  tx.data = 'xy';
  const afterSetData = [lr2.startOffset, lr2.endOffset, lr2.collapsed];
  const rA = document.createRange();
  rA.setStart(t1, 1); rA.setEnd(t1, 4);
  const rB = document.createRange();
  rB.setStart(t1, 2); rB.setEnd(t1, 5);
  const p2 = box.querySelector('#p2');
  const rSur = document.createRange();
  rSur.setStart(p2.firstChild, 1); rSur.setEnd(p2.firstChild, 4);
  rSur.surroundContents(document.createElement('mark'));
  const d2 = document.createElement('div');
  d2.innerHTML = '<p>abc<b>def</b>ghi</p>';
  document.body.appendChild(d2);
  const p = d2.firstChild;
  const rx = document.createRange();
  rx.setStart(p.firstChild, 1); rx.setEnd(p.lastChild, 2);
  const ex = rx.extractContents();
  const ins = document.createElement('i'); ins.textContent = 'X';
  rx.insertNode(ins);
  out.ranges = {
    sr: [sr instanceof StaticRange, sr instanceof AbstractRange, sr.collapsed, sr.startOffset, sr.endOffset, srOob.collapsed, srOob.startOffset],
    srErr: [
      errName(() => new StaticRange({ startContainer: hdoc.doctype, startOffset: 0, endContainer: div, endOffset: 0 })),
      errName(() => new StaticRange({ startContainer: document.createAttribute('x'), startOffset: 0, endContainer: div, endOffset: 0 })),
    ],
    consts: [Range.START_TO_START, Range.START_TO_END, Range.END_TO_END, Range.END_TO_START],
    beforeStr: liveR.toString(),
    clonedHtml: xs.serializeToString(cloned),
    afterIns, afterDel, afterRep, afterSplit, afterSetData,
    cmp: [
      rA.compareBoundaryPoints(Range.START_TO_START, rB),
      rA.compareBoundaryPoints(Range.START_TO_END, rB),
      rA.compareBoundaryPoints(Range.END_TO_END, rB),
      rA.compareBoundaryPoints(Range.END_TO_START, rB),
      rA.comparePoint(t1, 0), rA.comparePoint(t1, 2), rA.comparePoint(t1, 5),
      rA.isPointInRange(t1, 0), rA.isPointInRange(t1, 1), rA.isPointInRange(t1, 4), rA.isPointInRange(t1, 5),
      rA.intersectsNode(t1), rA.intersectsNode(p1), rA.intersectsNode(bEl),
    ],
    afterSur: [p2.innerHTML, rSur.startContainer === p2, rSur.startOffset, rSur.endOffset],
    afterEx: [p.innerHTML, xs.serializeToString(ex), rx.startContainer === p, rx.startOffset, rx.endOffset],
    ctxFrag: xs.serializeToString(rA.createContextualFragment('<em>hi</em>')),
    rectType: typeof rA.getBoundingClientRect().width,
  };

  // 3. Selection
  const sel = window.getSelection();
  const host = document.createElement('div');
  document.body.appendChild(host);
  const shadow = host.attachShadow({ mode: 'open' });
  sel.removeAllRanges();
  const emptySel = [sel.rangeCount, sel.type, sel.isCollapsed, sel.anchorNode, sel.direction, sel.toString()];
  const selR = document.createRange();
  selR.selectNodeContents(bEl);
  sel.addRange(selR);
  const afterAdd = [sel.rangeCount, sel.type, sel.isCollapsed, sel.anchorNode === bEl, sel.focusOffset, sel.direction, sel.toString(), sel.getRangeAt(0) === selR, sel.containsNode(t2, false), sel.containsNode(p1, true), sel.containsNode(p1, false)];
  sel.setBaseAndExtent(t2, 4, t2, 1);
  const backward = [sel.anchorOffset, sel.focusOffset, sel.direction, sel.toString()];
  sel.selectAllChildren(p1);
  const comp = sel.getComposedRanges();
  sel.collapse(t2, 2);
  out.selection = {
    sameSel: sel === document.getSelection(),
    shadowDistinct: shadow.getSelection() !== sel,
    emptySel, afterAdd, backward,
    allDir: sel.direction,
    comp: [comp.length, comp[0] instanceof StaticRange],
    collapsed: [sel.type, sel.isCollapsed, sel.anchorOffset, sel.direction],
  };

  // 4. TreeWalker & NodeIterator & NodeFilter
  const twRoot = document.createElement('div');
  twRoot.innerHTML = '<a id="1"><b id="2">txt</b></a><c id="3"></c>';
  const seenTW = [];
  const tw = document.createTreeWalker(twRoot, NodeFilter.SHOW_ELEMENT, (node) => {
    seenTW.push(node.tagName);
    return node.id === '1' ? NodeFilter.FILTER_SKIP : NodeFilter.FILTER_ACCEPT;
  });
  const twRes = [];
  let cur;
  while ((cur = tw.nextNode())) twRes.push(cur.id);
  const objFilter = { acceptNode(n) { return n.nodeType === 3 ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_SKIP; } };
  const ni = document.createNodeIterator(twRoot, NodeFilter.SHOW_ALL, objFilter);
  const niRes = [];
  while ((cur = ni.nextNode())) niRes.push(cur.nodeValue);
  let reenterErr = null;
  const twRe = document.createTreeWalker(twRoot, NodeFilter.SHOW_ELEMENT, () => {
    try { twRe.nextNode(); } catch (e) { reenterErr = e.name; }
    return NodeFilter.FILTER_ACCEPT;
  });
  twRe.nextNode();
  const remRoot = document.createElement('div');
  remRoot.innerHTML = '<span id="s1"></span><span id="s2"></span><span id="s3"></span>';
  const niRem = document.createNodeIterator(remRoot, NodeFilter.SHOW_ELEMENT);
  niRem.nextNode(); niRem.nextNode();
  const s2 = niRem.nextNode();
  s2.remove();
  out.traversal = {
    consts: [NodeFilter.FILTER_ACCEPT, NodeFilter.FILTER_REJECT, NodeFilter.FILTER_SKIP, NodeFilter.SHOW_ALL, NodeFilter.SHOW_ELEMENT, NodeFilter.SHOW_TEXT, NodeFilter.SHOW_COMMENT],
    seenTW, twRes,
    niRes, niSame: ni.filter === objFilter,
    reenterErr,
    afterRem: [niRem.referenceNode.id, niRem.pointerBeforeReferenceNode, niRem.nextNode().id],
  };

  // 5. CSS @media, MediaList, MediaQueryListEvent & iframe MQL change
  const st = document.createElement('style');
  st.media = 'screen, print';
  st.textContent = '@media screen and (min-width: 100px) { #m { color: rgb(1, 2, 3); } } @media screen { }';
  document.head.appendChild(st);
  const mr = st.sheet.cssRules[0];
  const emptyMr = st.sheet.cssRules[1];
  const ml = mr.media;
  ml.appendMedium('print');
  ml.appendMedium('print');
  const afterAppend = [ml.length, ml.mediaText, mr.conditionText];
  ml.deleteMedium('print');
  const delErr = errName(() => ml.deleteMedium('missing'));
  mr.media = '(min-width: 10px)';
  const idx = mr.insertRule('b { color: rgb(4, 5, 6); }', 1);
  mr.deleteRule(0);
  const mqe = new MediaQueryListEvent('change', { media: '(min-width: 100px)', matches: true });
  const ifr = document.createElement('iframe');
  ifr.style.cssText = 'width: 300px; height: 200px; border: 0;';
  document.body.appendChild(ifr);
  const imql = ifr.contentWindow.matchMedia('(max-width: 250px)');
  const mqlLog = [imql.matches];
  imql.addEventListener('change', e => mqlLog.push(['ev', e.type, e.media, e.matches, e instanceof ifr.contentWindow.MediaQueryListEvent]));
  imql.onchange = e => mqlLog.push(['on', e.matches]);
  imql.addListener(e => mqlLog.push(['legacy', e.matches]));
  ifr.style.width = '200px';
  await new Promise(r => ifr.contentWindow.requestAnimationFrame(() => ifr.contentWindow.requestAnimationFrame(r)));
  mqlLog.push(imql.matches);
  out.cssMedia = {
    mrMeta: [mr instanceof CSSMediaRule, mr.type, mr.cssText, emptyMr.cssText, mr.cssRules.length, mr.cssRules[0].parentRule === mr, mr.cssRules[0].parentStyleSheet === st.sheet],
    sml: [st.sheet.media.length, st.sheet.media.mediaText],
    afterAppend, delErr,
    afterPut: [mr.media.mediaText, idx, mr.cssRules.length, mr.cssRules[0].selectorText],
    mqe: [mqe instanceof MediaQueryListEvent, mqe.media, mqe.matches],
    mqlLog,
  };

  // 6. Cross-origin stylesheet ACAO
  const target = document.createElement('div');
  target.id = 'target';
  target.textContent = 'css';
  document.body.appendChild(target);
  const loadLink = (href, crossorigin) => new Promise(resolve => {
    const link = document.createElement('link');
    link.rel = 'stylesheet';
    if (crossorigin !== null) link.crossOrigin = crossorigin;
    link.href = href;
    link.onload = () => resolve({ ev: 'load', link });
    link.onerror = () => resolve({ ev: 'error', link });
    document.head.appendChild(link);
  });
  const l1 = await loadLink(NO_ACAO_ORIGIN + '/no-cors.css', null);
  const noCors = [l1.ev, l1.link.crossOrigin, getComputedStyle(target).color, errName(() => l1.link.sheet.cssRules)];
  l1.link.remove();
  const l2 = await loadLink(NO_ACAO_ORIGIN + '/cors-fail.css', 'anonymous');
  const corsFail = [l2.ev, l2.link.crossOrigin, l2.link.sheet === null, getComputedStyle(target).color !== 'rgb(11, 22, 33)'];
  l2.link.remove();
  const l3 = await loadLink(ACAO_ORIGIN + '/cors-ok.css', 'anonymous');
  const c3Before = getComputedStyle(target).color;
  const c3Len = l3.link.sheet.cssRules.length;
  l3.link.sheet.insertRule('#target { color: rgb(44, 55, 66); }', 1);
  const corsOk = [l3.ev, c3Before, c3Len, getComputedStyle(target).color];
  l3.link.remove();
  out.acao = { noCors, corsFail, corsOk };

  return out;
})()"""
    )


def _css_handler(cors: bool):
    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            body = b"#target { color: rgb(11, 22, 33); }"
            self.send_response(200)
            self.send_header("Content-Type", "text/css; charset=utf-8")
            if cors:
                self.send_header("Access-Control-Allow-Origin", "*")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, format, *args):  # noqa: A002
            pass

    return Handler


def run(trial):
    with (
        trial.serve(_css_handler(True)) as srv_a,
        trial.serve(_css_handler(False)) as srv_b,
    ):
        return run_probe(
            trial,
            _make_script(fixture.origin(srv_a), fixture.origin(srv_b)),
            PageHandler,
            timeout=45,
            attempts=180,
        )
