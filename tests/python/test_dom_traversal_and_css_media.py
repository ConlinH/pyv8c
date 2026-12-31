"""DOM parsing/serialization, Ranges/Selection, Traversal, CSS @media & ACAO regressions (no Chrome)."""

from __future__ import annotations

import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from pyv8c import Browser


def _run_js(page, script: str):
    page.evaluate(
        f"""window.__item8Result = null;
        (async () => {{
          {script}
          window.__item8Result = "OK";
        }})().catch(e => {{
          window.__item8Result = "ERR: " + (e && e.stack ? e.stack : String(e));
        }});"""
    )
    page.wait_for("window.__item8Result !== null", timeout=15)
    result = page.evaluate("window.__item8Result")
    assert result == "OK", result


def _start_css_server(cors: bool):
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

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    return server, f"http://127.0.0.1:{server.server_address[1]}"


def test_dom_parser_and_xml_serializer():
    with Browser() as browser:
        page = browser.new_page()
        _run_js(
            page,
            r"""
            const assert = (ok, msg) => { if (!ok) throw new Error(msg); };
            const dp = new DOMParser();
            const hdoc = dp.parseFromString('<!doctype html><div id="a">hi &amp; <b>bold</b></div>', 'text/html');
            assert(hdoc.constructor.name === 'HTMLDocument', 'hdoc ctor');
            assert(hdoc.contentType === 'text/html', 'hdoc contentType');
            assert(hdoc.compatMode === 'CSS1Compat', 'hdoc compatMode');
            assert(hdoc.URL === document.URL, 'hdoc URL');
            assert(hdoc.defaultView === null, 'hdoc defaultView');
            assert(hdoc.querySelector('#a').innerHTML === 'hi &amp; <b>bold</b>', 'hdoc innerHTML');

            const hdoc2 = dp.parseFromString('<p>no doctype</p>', 'text/html');
            assert(hdoc2.compatMode === 'BackCompat', 'hdoc2 compatMode');
            assert(hdoc2.body.innerHTML === '<p>no doctype</p>', 'hdoc2 body');

            const xdoc = dp.parseFromString('<root xmlns="urn:x"><item k="1">v</item></root>', 'application/xml');
            assert(xdoc.constructor.name === 'XMLDocument', 'xdoc ctor');
            assert(xdoc.contentType === 'application/xml', 'xdoc contentType');
            assert(xdoc.compatMode === 'CSS1Compat', 'xdoc compatMode');
            assert(xdoc.documentElement.namespaceURI === 'urn:x', 'xdoc ns');
            assert(xdoc.documentElement.localName === 'root', 'xdoc localName');
            assert(xdoc.documentElement.firstChild.getAttribute('k') === '1', 'xdoc attr');

            const sdoc = dp.parseFromString('<svg xmlns="http://www.w3.org/2000/svg"><rect width="10"/></svg>', 'image/svg+xml');
            assert(sdoc.constructor.name === 'XMLDocument', 'sdoc ctor');
            assert(sdoc.contentType === 'image/svg+xml', 'sdoc contentType');
            assert(sdoc.documentElement.tagName === 'svg', 'sdoc tag');
            assert(sdoc.documentElement.namespaceURI === 'http://www.w3.org/2000/svg', 'sdoc ns');

            const xhdoc = dp.parseFromString('<html xmlns="http://www.w3.org/1999/xhtml"><body><p>ok</p></body></html>', 'application/xhtml+xml');
            assert(xhdoc.constructor.name === 'XMLDocument', 'xhdoc ctor');
            assert(xhdoc.contentType === 'application/xhtml+xml', 'xhdoc contentType');

            const badx = dp.parseFromString('<root><unclosed></root>', 'text/xml');
            assert(badx.documentElement.tagName === 'root', 'badx root');
            const pe = badx.querySelector('parsererror');
            assert(!!pe && pe.namespaceURI === 'http://www.w3.org/1999/xhtml', 'badx parsererror');

            let mimeErr = null;
            try { dp.parseFromString('<a/>', 'text/plain'); } catch (e) { mimeErr = e.name; }
            assert(mimeErr === 'TypeError', 'bad mime error: ' + mimeErr);

            const xs = new XMLSerializer();
            const div = document.createElement('div');
            div.innerHTML = '<span id="s" data-a="1&quot;2">a &lt; b</span><br><img src="x">';
            assert(
              xs.serializeToString(div) === '<div xmlns="http://www.w3.org/1999/xhtml"><span id="s" data-a="1&quot;2">a &lt; b</span><br /><img src="x" /></div>',
              'xs div: ' + xs.serializeToString(div)
            );
            const frag = document.createDocumentFragment();
            frag.append(document.createTextNode('t1'), document.createComment('c1'));
            assert(xs.serializeToString(frag) === 't1<!--c1-->', 'xs frag');
            assert(xs.serializeToString(xdoc) === '<root xmlns="urn:x"><item k="1">v</item></root>', 'xs xdoc');
            assert(xs.serializeToString(sdoc) === '<svg xmlns="http://www.w3.org/2000/svg"><rect width="10"/></svg>', 'xs sdoc');
            assert(
              xs.serializeToString(hdoc) === '<!DOCTYPE html><html xmlns="http://www.w3.org/1999/xhtml"><head></head><body><div id="a">hi &amp; <b>bold</b></div></body></html>',
              'xs hdoc: ' + xs.serializeToString(hdoc)
            );
            """,
        )


def test_ranges_static_range_selection_and_character_data():
    with Browser() as browser:
        page = browser.new_page()
        _run_js(
            page,
            r"""
            const assert = (ok, msg) => { if (!ok) throw new Error(msg); };
            const xs = new XMLSerializer();
            const div = document.createElement('div');
            div.innerHTML = '<span id="s">a</span><br>';
            const sr = new StaticRange({ startContainer: div, startOffset: 0, endContainer: div, endOffset: 2 });
            assert(sr instanceof StaticRange && sr instanceof AbstractRange, 'sr proto');
            assert(!sr.collapsed && sr.startOffset === 0 && sr.endOffset === 2, 'sr values');
            const srOob = new StaticRange({ startContainer: div, startOffset: 999, endContainer: div, endOffset: 999 });
            assert(srOob.collapsed && srOob.startOffset === 999, 'sr oob');

            const hdoc = new DOMParser().parseFromString('<!doctype html><p></p>', 'text/html');
            const srErr = [];
            try { new StaticRange({ startContainer: hdoc.doctype, startOffset: 0, endContainer: div, endOffset: 0 }); } catch (e) { srErr.push(e.name); }
            try { new StaticRange({ startContainer: document.createAttribute('x'), startOffset: 0, endContainer: div, endOffset: 0 }); } catch (e) { srErr.push(e.name); }
            assert(srErr.join(',') === 'InvalidNodeTypeError,InvalidNodeTypeError', 'sr errs: ' + srErr);

            const r0 = document.createRange();
            const rCtor = new Range();
            assert(r0 instanceof Range && r0 instanceof AbstractRange, 'r proto');
            assert(r0.startContainer === document && r0.startOffset === 0 && r0.collapsed, 'r init');
            assert(rCtor.startContainer === document && rCtor.commonAncestorContainer === document, 'r ctor');
            assert(Range.START_TO_START === 0 && Range.START_TO_END === 1 && Range.END_TO_END === 2 && Range.END_TO_START === 3, 'range consts');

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
            assert(liveR.toString() === 'llo wor', 'liveR string: ' + liveR.toString());
            const cloned = liveR.cloneContents();
            assert(xs.serializeToString(cloned) === 'llo <b xmlns="http://www.w3.org/1999/xhtml">wor</b>', 'cloned html');

            // CharacterData methods + live range update
            const tx = document.createTextNode('abcdef');
            box.appendChild(tx);
            const lr2 = document.createRange();
            lr2.setStart(tx, 2);
            lr2.setEnd(tx, 5);
            assert(tx.substringData(1, 3) === 'bcd', 'substringData');
            tx.insertData(2, 'XX');
            assert(tx.data === 'abXXcdef' && lr2.startOffset === 2 && lr2.endOffset === 7, 'insertData live');
            tx.deleteData(2, 2);
            assert(tx.data === 'abcdef' && lr2.startOffset === 2 && lr2.endOffset === 5, 'deleteData live');
            tx.replaceData(0, 1, 'ZZ');
            assert(tx.data === 'ZZbcdef' && lr2.startOffset === 3 && lr2.endOffset === 6, 'replaceData live');
            const right = tx.splitText(4);
            assert(tx.data === 'ZZbc' && right.data === 'def' && lr2.endContainer === right && lr2.endOffset === 2, 'splitText live');
            assert(tx.wholeText === 'ZZbcdef', 'wholeText');
            tx.data = 'xy';
            assert(lr2.startOffset === 0, 'data reset start');

            // compareBoundaryPoints / comparePoint / isPointInRange / intersectsNode
            const rA = document.createRange();
            rA.setStart(t1, 1); rA.setEnd(t1, 4);
            const rB = document.createRange();
            rB.setStart(t1, 2); rB.setEnd(t1, 5);
            assert(rA.compareBoundaryPoints(Range.START_TO_START, rB) === -1, 'S2S');
            assert(rA.compareBoundaryPoints(Range.START_TO_END, rB) === 1, 'S2E');
            assert(rA.compareBoundaryPoints(Range.END_TO_END, rB) === -1, 'E2E');
            assert(rA.compareBoundaryPoints(Range.END_TO_START, rB) === -1, 'E2S');
            assert(rA.comparePoint(t1, 0) === -1 && rA.comparePoint(t1, 2) === 0 && rA.comparePoint(t1, 5) === 1, 'comparePoint');
            assert(!rA.isPointInRange(t1, 0) && rA.isPointInRange(t1, 1) && rA.isPointInRange(t1, 4) && !rA.isPointInRange(t1, 5), 'isPointInRange');
            assert(rA.intersectsNode(t1) && rA.intersectsNode(p1) && !rA.intersectsNode(bEl), 'intersectsNode');

            // surroundContents, extractContents, deleteContents, insertNode, cloneRange, createContextualFragment, rects
            const p2 = box.querySelector('#p2');
            const rSur = document.createRange();
            rSur.setStart(p2.firstChild, 1);
            rSur.setEnd(p2.firstChild, 4);
            const mark = document.createElement('mark');
            rSur.surroundContents(mark);
            assert(p2.innerHTML === 's<mark>eco</mark>nd' && rSur.startContainer === p2 && rSur.startOffset === 1 && rSur.endOffset === 2, 'surround');

            const d2 = document.createElement('div');
            d2.innerHTML = '<p>abc<b>def</b>ghi</p>';
            document.body.appendChild(d2);
            const p = d2.firstChild;
            const rx = document.createRange();
            rx.setStart(p.firstChild, 1);
            rx.setEnd(p.lastChild, 2);
            const ex = rx.extractContents();
            assert(p.innerHTML === 'ai' && xs.serializeToString(ex) === 'bc<b xmlns="http://www.w3.org/1999/xhtml">def</b>gh' && rx.collapsed, 'extract');
            const ins = document.createElement('i');
            ins.textContent = 'X';
            rx.insertNode(ins);
            assert(p.innerHTML === 'a<i>X</i>i' && rx.startContainer === p && rx.startOffset === 1 && rx.endOffset === 2, 'insertNode');
            const rClone = rx.cloneRange();
            rx.deleteContents();
            assert(p.innerHTML === 'ai' && rClone.collapsed, 'deleteContents');

            const ctxFrag = rA.createContextualFragment('<em>hi</em>');
            assert(xs.serializeToString(ctxFrag) === '<em xmlns="http://www.w3.org/1999/xhtml">hi</em>', 'contextualFragment');
            assert(typeof rA.getBoundingClientRect().width === 'number' && rA.getClientRects().length >= 1, 'rects');

            // Selection
            const sel = window.getSelection();
            assert(sel === document.getSelection(), 'sel identity');
            const host = document.createElement('div');
            document.body.appendChild(host);
            const shadow = host.attachShadow({ mode: 'open' });
            assert(shadow.getSelection() !== sel, 'shadow sel distinct');
            sel.removeAllRanges();
            assert(sel.rangeCount === 0 && sel.type === 'None' && sel.isCollapsed && sel.anchorNode === null && sel.direction === 'none', 'empty sel');
            const selR = document.createRange();
            selR.selectNodeContents(bEl);
            sel.addRange(selR);
            assert(sel.rangeCount === 1 && sel.type === 'Range' && !sel.isCollapsed && sel.getRangeAt(0) === selR, 'addRange');
            assert(sel.direction === 'none' && sel.toString() === 'world', 'addRange str');
            assert(sel.containsNode(t2, false) && sel.containsNode(p1, true) && !sel.containsNode(p1, false), 'containsNode');
            sel.setBaseAndExtent(t2, 4, t2, 1);
            assert(sel.anchorOffset === 4 && sel.focusOffset === 1 && sel.direction === 'backward' && sel.toString() === 'orl', 'backward sel');
            sel.extend(t2, 5);
            assert(sel.direction === 'forward' && sel.anchorOffset === 4 && sel.focusOffset === 5, 'extend fwd');
            sel.selectAllChildren(p1);
            assert(sel.direction === 'forward' && sel.anchorNode === p1 && sel.focusOffset === p1.childNodes.length, 'selectAllChildren');
            const comp = sel.getComposedRanges();
            assert(comp.length === 1 && comp[0] instanceof StaticRange, 'getComposedRanges');
            sel.collapse(t2, 2);
            assert(sel.type === 'Caret' && sel.isCollapsed && sel.anchorOffset === 2 && sel.direction === 'none', 'collapse');
            sel.setBaseAndExtent(null, 0, null, 0);
            assert(sel.rangeCount === 0 && sel.type === 'None', 'null setBaseAndExtent');
            """,
        )


def test_tree_walker_and_node_iterator():
    with Browser() as browser:
        page = browser.new_page()
        _run_js(
            page,
            r"""
            const assert = (ok, msg) => { if (!ok) throw new Error(msg); };
            assert(NodeFilter.FILTER_ACCEPT === 1 && NodeFilter.FILTER_REJECT === 2 && NodeFilter.FILTER_SKIP === 3, 'filter consts');
            assert(NodeFilter.SHOW_ALL === 0xFFFFFFFF && NodeFilter.SHOW_ELEMENT === 1 && NodeFilter.SHOW_TEXT === 4 && NodeFilter.SHOW_COMMENT === 128, 'show consts');

            const root = document.createElement('div');
            root.innerHTML = '<a id="1"><b id="2">txt</b></a><c id="3"></c>';

            const seenTW = [];
            const tw = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT, (node) => {
              seenTW.push(node.tagName);
              return node.id === '1' ? NodeFilter.FILTER_SKIP : NodeFilter.FILTER_ACCEPT;
            });
            const twRes = [];
            let cur;
            while ((cur = tw.nextNode())) twRes.push(cur.id);
            assert(seenTW.join(',') === 'A,B,C' && twRes.join(',') === '2,3', 'tw skip: ' + seenTW + '/' + twRes);
            assert(tw.whatToShow === 1 && typeof tw.filter === 'function', 'tw props');

            // FILTER_REJECT skips descendants in TreeWalker
            const twRej = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT, (node) => {
              return node.id === '1' ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT;
            });
            assert(twRej.nextNode().id === '3' && twRej.nextNode() === null, 'tw reject');
            assert(twRej.previousNode() === null, 'tw prev');
            assert(twRej.currentNode.id === '3', 'tw cur stays');

            // Object filter + NodeIterator
            const objFilter = { acceptNode(n) { return n.nodeType === 3 ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_SKIP; } };
            const ni = document.createNodeIterator(root, NodeFilter.SHOW_ALL, objFilter);
            const niRes = [];
            while ((cur = ni.nextNode())) niRes.push(cur.nodeValue);
            assert(niRes.join(',') === 'txt' && ni.filter === objFilter, 'ni obj filter');

            // Filter exception propagation
            const twThrow = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT, () => { throw new RangeError('boom'); });
            let thrown = null;
            try { twThrow.nextNode(); } catch (e) { thrown = e.name + ':' + e.message; }
            assert(thrown === 'RangeError:boom', 'filter throw: ' + thrown);

            // Re-entrancy InvalidStateError
            let reenterErr = null;
            const twRe = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT, () => {
              try { twRe.nextNode(); } catch (e) { reenterErr = e.name; }
              return NodeFilter.FILTER_ACCEPT;
            });
            twRe.nextNode();
            assert(reenterErr === 'InvalidStateError', 'reenter: ' + reenterErr);

            // Return 0 acts as FILTER_SKIP
            const tw0 = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT, () => 0);
            assert(tw0.nextNode() === null, 'tw ret 0');

            // NodeIterator pre-remove adjustment
            const remRoot = document.createElement('div');
            remRoot.innerHTML = '<span id="s1"></span><span id="s2"></span><span id="s3"></span>';
            const niRem = document.createNodeIterator(remRoot, NodeFilter.SHOW_ELEMENT);
            niRem.nextNode(); // div
            niRem.nextNode(); // s1
            const s2 = niRem.nextNode(); // s2
            s2.remove();
            assert(niRem.referenceNode.id === 's1' && niRem.pointerBeforeReferenceNode === false, 'ni pre-remove');
            assert(niRem.nextNode().id === 's3', 'ni after pre-remove');

            // currentNode validation
            let curErr = null;
            try { tw.currentNode = 123; } catch (e) { curErr = e.name; }
            assert(curErr === 'TypeError', 'currentNode err');
            """,
        )


def test_css_media_rules_media_list_and_mql_change_event():
    with Browser() as browser:
        page = browser.new_page()
        _run_js(
            page,
            r"""
            const assert = (ok, msg) => { if (!ok) throw new Error(msg); };
            const st = document.createElement('style');
            st.media = 'screen, print';
            st.textContent = '@media screen and (min-width: 100px) { #m { color: rgb(1, 2, 3); } } @media (max-width: 50px) { #m { color: rgb(9, 9, 9); } }';
            document.head.appendChild(st);
            const mr = st.sheet.cssRules[0];
            assert(mr instanceof CSSMediaRule && mr instanceof CSSConditionRule && mr instanceof CSSGroupingRule && mr instanceof CSSRule, 'mr chain');
            assert(mr.type === 4, 'mr type');
            assert(mr.conditionText === 'screen and (min-width: 100px)', 'mr cond');
            assert(mr.cssText === '@media screen and (min-width: 100px) {\n  #m { color: rgb(1, 2, 3); }\n}', 'mr cssText: ' + JSON.stringify(mr.cssText));
            assert(mr.cssRules.length === 1 && mr.cssRules[0].parentRule === mr && mr.cssRules[0].parentStyleSheet === st.sheet, 'mr child links');

            // MediaList mutation + PutForwards
            const ml = mr.media;
            assert(ml instanceof MediaList && ml.length === 1 && ml[0] === 'screen and (min-width: 100px)' && String(ml) === 'screen and (min-width: 100px)', 'ml init');
            const sml = st.sheet.media;
            assert(sml.length === 2 && sml.mediaText === 'screen, print' && sml[0] === 'screen' && sml[1] === 'print', 'sml');
            ml.appendMedium('print');
            assert(ml.length === 2 && mr.conditionText === 'screen and (min-width: 100px), print', 'appendMedium');
            ml.appendMedium('print');
            assert(ml.length === 2, 'dup append');
            ml.deleteMedium('print');
            assert(ml.length === 1, 'deleteMedium');
            let delErr = null;
            try { ml.deleteMedium('nonexistent'); } catch (e) { delErr = e.name; }
            assert(delErr === 'NotFoundError', 'deleteMedium err');
            mr.media = '(min-width: 10px)';
            assert(mr.media.mediaText === '(min-width: 10px)' && mr.conditionText === '(min-width: 10px)', 'PutForwards');
            const idx = mr.insertRule('b { color: rgb(4, 5, 6); }', 1);
            assert(idx === 1 && mr.cssRules.length === 2 && mr.cssRules[1].selectorText === 'b', 'mr insertRule');
            mr.deleteRule(0);
            assert(mr.cssRules.length === 1 && mr.cssRules[0].selectorText === 'b', 'mr deleteRule');

            // MediaQueryListEvent
            const mqe = new MediaQueryListEvent('change', { media: '(min-width: 100px)', matches: true });
            const mqeDef = new MediaQueryListEvent('change');
            assert(mqe instanceof MediaQueryListEvent && mqe instanceof Event && mqe.media === '(min-width: 100px)' && mqe.matches === true, 'mqe');
            assert(mqeDef.media === '' && mqeDef.matches === false, 'mqeDef');

            // Cascade & automatic MQL change event on iframe resize
            const ifr = document.createElement('iframe');
            ifr.style.cssText = 'width: 300px; height: 200px; border: 0;';
            document.body.appendChild(ifr);
            const idoc = ifr.contentDocument;
            const iwin = ifr.contentWindow;
            idoc.head.innerHTML = '<style>#box { color: rgb(1, 1, 1); } @media (max-width: 250px) { #box { color: rgb(255, 0, 0); } }</style>';
            idoc.body.innerHTML = '<div id="box">x</div>';
            const box = idoc.getElementById('box');
            assert(iwin.getComputedStyle(box).color === 'rgb(1, 1, 1)', 'wide color');
            const imql = iwin.matchMedia('(max-width: 250px)');
            const log = [imql.matches];
            imql.addEventListener('change', e => log.push(['ev', e.type, e.media, e.matches, e instanceof iwin.MediaQueryListEvent]));
            imql.onchange = e => log.push(['on', e.matches]);
            const legacy = e => log.push(['legacy', e.matches]);
            imql.addListener(legacy);
            ifr.style.width = '200px';
            assert(iwin.getComputedStyle(box).color === 'rgb(255, 0, 0)', 'narrow color');
            await new Promise(r => setTimeout(r, 50));
            log.push(imql.matches);
            assert(log[0] === false && log[log.length - 1] === true, 'mql flipped: ' + JSON.stringify(log));
            assert(log.some(x => Array.isArray(x) && x[0] === 'ev' && x[3] === true && x[4] === true), 'ev fired: ' + JSON.stringify(log));
            assert(log.some(x => Array.isArray(x) && x[0] === 'on' && x[1] === true), 'onchange fired');
            assert(log.some(x => Array.isArray(x) && x[0] === 'legacy' && x[1] === true), 'legacy fired');

            // removeListener prevents second notification
            imql.removeListener(legacy);
            const prevLen = log.length;
            ifr.style.width = '300px';
            await new Promise(r => setTimeout(r, 50));
            const newEntries = log.slice(prevLen);
            assert(!newEntries.some(x => Array.isArray(x) && x[0] === 'legacy'), 'legacy removed: ' + JSON.stringify(newEntries));
            """,
        )


def test_cross_origin_stylesheet_acao():
    class PageHandler(BaseHTTPRequestHandler):
        def do_GET(self):
            html = (
                b"<!doctype html><html><head></head><body><div id='target'>ok</div></body></html>"
            )
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(html)))
            self.end_headers()
            self.wfile.write(html)

        def log_message(self, format, *args):  # noqa: A002
            pass

    page_srv = ThreadingHTTPServer(("127.0.0.1", 0), PageHandler)
    threading.Thread(target=page_srv.serve_forever, daemon=True).start()
    page_url = f"http://127.0.0.1:{page_srv.server_address[1]}/"
    acao_srv, acao_origin = _start_css_server(cors=True)
    no_acao_srv, no_acao_origin = _start_css_server(cors=False)
    try:
        with Browser() as browser:
            page = browser.new_page()
            page.goto(page_url)
            _run_js(
                page,
                f"""
                const assert = (ok, msg) => {{ if (!ok) throw new Error(msg); }};
                const loadLink = (href, crossorigin) => new Promise(resolve => {{
                  const link = document.createElement('link');
                  link.rel = 'stylesheet';
                  if (crossorigin !== null) link.crossOrigin = crossorigin;
                  link.href = href;
                  link.onload = () => resolve({{ ev: 'load', link }});
                  link.onerror = () => resolve({{ ev: 'error', link }});
                  document.head.appendChild(link);
                }});
                const target = document.getElementById('target');

                // 1. Cross-origin without crossorigin: applies style, cssRules throws SecurityError
                const r1 = await loadLink({no_acao_origin!r} + '/no-cors.css', null);
                assert(r1.ev === 'load', 'no-cors loaded');
                assert(r1.link.crossOrigin === null, 'no-cors crossOrigin null');
                assert(getComputedStyle(target).color === 'rgb(11, 22, 33)', 'no-cors applied');
                let secErr = null;
                try {{ void r1.link.sheet.cssRules; }} catch (e) {{ secErr = e.name; }}
                assert(secErr === 'SecurityError', 'no-cors SecurityError: ' + secErr);
                r1.link.remove();

                // 2. Cross-origin crossorigin=anonymous without ACAO: fires error, attaches empty opaque sheet, style NOT applied
                const r2 = await loadLink({no_acao_origin!r} + '/cors-fail.css', 'anonymous');
                assert(r2.ev === 'error', 'cors-fail fired error: ' + r2.ev);
                assert(r2.link.crossOrigin === 'anonymous', 'cors-fail prop');
                assert(r2.link.sheet !== null, 'cors-fail sheet attached');
                let failSecErr = null;
                try {{ void r2.link.sheet.cssRules; }} catch (e) {{ failSecErr = e.name; }}
                assert(failSecErr === 'SecurityError', 'cors-fail SecurityError: ' + failSecErr);
                assert(getComputedStyle(target).color !== 'rgb(11, 22, 33)', 'cors-fail not applied');
                r2.link.remove();

                // 3. Cross-origin crossorigin=anonymous with ACAO: applies style AND cssRules readable/mutable
                const r3 = await loadLink({acao_origin!r} + '/cors-ok.css', 'anonymous');
                assert(r3.ev === 'load', 'cors-ok loaded');
                assert(getComputedStyle(target).color === 'rgb(11, 22, 33)', 'cors-ok applied');
                assert(r3.link.sheet.cssRules.length === 1, 'cors-ok rules len');
                r3.link.sheet.insertRule('#target {{ color: rgb(44, 55, 66); }}', 1);
                assert(getComputedStyle(target).color === 'rgb(44, 55, 66)', 'cors-ok mutated');
                r3.link.remove();
                """,
            )
    finally:
        page_srv.shutdown()
        page_srv.server_close()
        acao_srv.shutdown()
        acao_srv.server_close()
        no_acao_srv.shutdown()
        no_acao_srv.server_close()
