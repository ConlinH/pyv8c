"""Local, offline N4 comparison. Capture with Chrome, compare installed wheels separately."""

import argparse
import json
import subprocess
import sys
import threading
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from time import monotonic, sleep
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[1]

HTML = b"""<!doctype html><html><head><title> N4 &amp; test </title></head>
<body><div id="fixture" data-count="2">one<span>two</span></div>
<script>
  globalThis.sequence = ['inline:' + document.readyState];
  for (const type of ['DOMContentLoaded', 'sync']) {
    document.addEventListener(type, () => {
      sequence.push(type + ':' + document.readyState);
      Promise.resolve().then(() => sequence.push(type + ':micro'));
    });
    document.addEventListener(type, () => sequence.push(type + ':second'));
  }
  document.dispatchEvent(new Event('sync'));
  window.addEventListener('load', event => {
    globalThis.loadTargets = [event.target === document, event.currentTarget === window];
    sequence.push('load:' + document.readyState);
  });
</script>
<script defer src="defer.js"></script>
<script src="asset.js"></script>
<script>sequence.push('end:' + document.readyState)</script>
</body></html>"""

PROBE_PAGE = """(() => {
  const el = document.getElementById('fixture');
  const input = new DOMRect(2, 3, -5, 8), clone = DOMRect.fromRect(input);
  const point = DOMPoint.fromPoint({x: 2, y: -3});
  const params = new URLSearchParams('?a=1&b=2'), entries = params.entries();
  const first = entries.next().value;
  params.append('c', '3');
  const next = entries.next().value, appended = entries.next().value;
  const blob = new Blob(['hello', '!']);
  blob.text().then(text => globalThis.n4Text = text);
  const target = new EventTarget(), log = globalThis.n4Events = [];
  target.addEventListener('n4', function (event) {
    log.push(event.target === target && event.currentTarget === this);
    event.preventDefault();
    queueMicrotask(() => log.push('queued'));
    target.dispatchEvent(new Event('nested'));
  }, {once: true});
  target.addEventListener('nested', e => log.push(e.type));
  Promise.resolve().then(() => log.push('promise'));
  log.push(target.dispatchEvent(new Event('n4', {cancelable:true})));
  log.push(target.dispatchEvent(new Event('n4')));
  return JSON.stringify({
    title:document.title, ready:document.readyState, cookie:document.cookie,
    nodes:[document.documentElement.tagName, document.body.tagName, el.tagName,
           el.getAttribute('data-count'), el.textContent, el === document.getElementById('fixture')],
    scripts:globalThis.sequence, loadTargets:globalThis.loadTargets, event:log, blobSize:blob.size,
    values:[first, next, appended, entries.next().done, params.toString()],
    geometry:[input instanceof DOMRectReadOnly, clone !== input, clone.left, clone.right,
              point.x, point.y, point.z, point.w, point instanceof DOMPointReadOnly]
  });
})()"""


# Use a synchronous starter and poll a JSON snapshot. Playwright would await a
# returned Promise, while the Host returns the immediate JS evaluation result.
PROBE_TIMERS = """(() => {
  const p = performance, origin = p.timeOrigin, start = p.now(), token = {};
  const order = [], times = [];
  const state = globalThis.w3Timers = {
    order, cancelled: 0, strings: 0, ticks: 0, args: true, done: false
  };
  const timeout = setTimeout(() => ++state.cancelled, 0);
  state.empty = setTimeout('') === 0;
  state.errors = [() => setTimeout(), () => setInterval(), () => p.now.call({})].map(run => {
    try { run(); } catch (e) { return e.name; }
    return null;
  });
  setTimeout('globalThis.w3Timers.strings++', 0);
  function repeat(value, n) {
    state.args &&= this === window && value === token && n === 7;
    if (++state.ticks === 3) {
      clearTimeout(interval);
      // Observe past the next nominal interval before taking the final snapshot.
      setTimeout(() => {
        const now = p.now();
        state.clock = [p === window.performance, p instanceof Performance,
          Number.isFinite(origin) && origin > 0 && p.timeOrigin === origin,
          Math.abs(origin + now - Date.now()) < 1000,
          start >= 0 && now > start && times.every((t, i) => t >= (i ? times[i-1] : start) && t <= now)];
        state.done = true;
      }, 12);
    } else if (state.ticks > 3) clearInterval(interval);
  }
  let interval;
  function tick(value, n) {
    times.push(p.now());
    state.args &&= this === window && value === token && n === times.length;
    if (n === 1) {
      order.push('first');
      Promise.resolve().then(() => order.push('first promise'));
      queueMicrotask(() => order.push('first microtask'));
    } else if (n === 2) order.push('second');
    if (n < 10) {
      Promise.resolve().then(() => setTimeout(tick, 0, token, n + 1));
    } else {
      // Both supported Chrome versions clamp from callback seven. Check four
      // accumulated delays, allowing 1 ms for clock coarsening.
      state.clamped = times[9] - times[5] >= 15;
      interval = setInterval(repeat, 0, token, 7);
    }
  }
  const id = setTimeout(tick, 0, token, 1);
  clearInterval(timeout);
  state.ids = Number.isInteger(id) && id > 0 && timeout > 0 && id !== timeout;
  Promise.resolve().then(() => order.push('promise'));
  queueMicrotask(() => order.push('microtask'));
  order.push('sync');
})()"""


PROBE_DISPATCH = """(() => {
  const root = document.body.appendChild(document.createElement('section'));
  const left = document.createElement('p'), right = document.createElement('p');
  root.append(left, right);
  const leaf = left.appendChild(document.createElement('span'));
  const names = new Map([[window,'window'], [document,'document'], [document.documentElement,'html'],
                         [document.body,'body'], [root,'root'], [left,'left'], [right,'right'], [leaf,'leaf']]);
  const order = [], paths = [];
  function capture(event) { record.call(this, event, true); }
  function record(event, capturing = false) {
    order.push([names.get(this), event.eventPhase, capturing, event.currentTarget === this, event.target === leaf]);
    if (this === leaf && capturing || this === left && !capturing)
      paths.push(event.composedPath().map(node => names.get(node)));
  }
  for (const node of [window, document, left, right, leaf]) {
    node.addEventListener('move', record);
    node.addEventListener('move', capture, true);
  }
  // Freeze the path before capture. Only the second dispatch sees the new parent.
  left.addEventListener('move', () => right.appendChild(leaf), true);
  leaf.addEventListener('move', event => { order.push('once'); event.preventDefault(); }, {once:true});
  const event = new Event('move', {bubbles:true, cancelable:true});
  const first = leaf.dispatchEvent(event);
  const after = [event.target === leaf, event.currentTarget === null, event.eventPhase, event.composedPath().length];
  const second = leaf.dispatchEvent(new Event('move'));
  for (const node of [window, document]) {
    node.removeEventListener('move', record);
    node.removeEventListener('move', capture, true);
  }
  const stopped = [];
  for (const method of ['stopPropagation','stopImmediatePropagation']) {
    right.addEventListener(method, e => { stopped.push(method); e[method](); }, true);
    right.addEventListener(method, () => stopped.push('same target'), true);
    leaf.addEventListener(method, () => stopped.push('unreachable'));
    leaf.dispatchEvent(new Event(method, {bubbles:true}));
  }
  const options = [], detail = {};
  const custom = new CustomEvent('detail', {
    get detail() { options.push('detail'); return detail; },
    get composed() { options.push('composed'); },
    get bubbles() { options.push('bubbles'); return true; },
  });
  try {
    root.addEventListener('test', () => {}, {
      get signal() { options.push('signal'); return {}; },
      get passive() { options.push('passive'); return false; },
    });
  } catch (e) { options.push(e.name); }
  const identity = [custom instanceof Event, custom.detail === detail];
  root.addEventListener('detail', e => identity.push(e === custom, e.detail === detail));
  leaf.dispatchEvent(custom);
  root.remove();
  return JSON.stringify({order, paths, first, second, after, stopped, identity, options});
})()"""


PROBE_MUTATIONS = """(() => {
  const root = document.createElement('section'), left = document.createElement('p');
  const right = document.createElement('p'), leaf = document.createElement('span');
  const before = document.createElement('i'), after = document.createElement('b');
  const text = leaf.appendChild(document.createTextNode('old'));
  left.append(before, leaf, after);
  root.append(left, right);
  const names = new Map([[left,'left'], [right,'right'], [leaf,'leaf'], [text,'text'],
                         [before,'before'], [after,'after'], [null,null]]);
  const name = node => names.has(node) ? names.get(node) : 'unknown';
  function describe(r) {
    return [r.type, name(r.target), r.attributeName, r.attributeNamespace, r.oldValue,
            Array.from(r.addedNodes, name), Array.from(r.removedNodes, name),
            name(r.previousSibling), name(r.nextSibling),
            r instanceof MutationRecord && r.addedNodes instanceof NodeList && r.removedNodes instanceof NodeList &&
            r.addedNodes === r.addedNodes && r.removedNodes === r.removedNodes,
            [r.attributeName, r.attributeNamespace, r.oldValue].every(value => value !== undefined)];
  }
  const state = globalThis.w4Mutations = {order:[], batches:[], identity:true};
  const observer = new MutationObserver(function(records, self) {
    state.identity &&= self === observer && this === observer && Array.isArray(records);
    state.batches.push(records.map(describe));
    state.order.push('delivery ' + state.batches.length);
    if (state.batches.length === 1) {
      leaf.removeAttribute('data-test');
      queueMicrotask(() => state.order.push('nested'));
    } else observer.disconnect();
  });
  const drain = new MutationObserver(() => state.order.push('unexpected'));
  state.errors = [{}, {attributes:false, attributeOldValue:true}].map(options => {
    try { drain.observe(root, options); } catch (e) { return e.name; }
    return null;
  });
  observer.observe(root, {childList:true, subtree:true, attributeFilter:['data-test'],
                          attributeOldValue:true, characterDataOldValue:true});
  Promise.resolve().then(() => state.order.push('before'));
  leaf.setAttribute('data-test', 'one');
  leaf.setAttribute('ignored', 'value');
  leaf.setAttribute('data-test', 'two');
  right.appendChild(leaf);
  text.data = 'new';
  drain.observe(leaf, {attributes:true});
  leaf.setAttribute('ignored', 'drain');
  state.taken = drain.takeRecords().map(describe);
  leaf.setAttribute('ignored', 'discard');
  drain.disconnect();
  state.pending = drain.takeRecords().length;
  // A previous callback can drain a later observer in the same batch.
  const taken = state.reentrant = [], box = document.createElement('p');
  const first = new MutationObserver(() => {
    first.disconnect();
    taken.push(...second.takeRecords().map(r => r.attributeName));
    box.setAttribute('z', '1');
  });
  const second = new MutationObserver(rs => taken.push(rs.map(r => r.attributeName)));
  first.observe(box, {attributes:true});
  second.observe(box, {attributes:true});
  box.setAttribute('x', '1');
  box.setAttribute('y', '2');
  Promise.resolve().then(() => state.order.push('after'));
  queueMicrotask(() => state.order.push('queued'));
  state.order.push('sync');
})()"""


PROBE_DATA = r"""(() => {
  const data = {};
  function error(run) {
    try { run(); } catch (e) { return [e.name, e instanceof DOMException]; }
    return null;
  }
  const url = new URL('../p?q=a%20b#tag', 'https://EXAMPLE.test:443/a/b');
  const params = url.searchParams;
  params.append('q', '~');
  data.url = [url.href, url.origin, params.getAll('q'), URL.canParse('/x', url), URL.parse('/x') === null];
  url.search = '?a=1&b=2';
  const entries = params.entries(), seen = [], token = {};
  const first = entries.next().value;
  params.forEach(function(value, key, list) {
    seen.push([key, value, list === params, this === token]);
    if (key === 'a') { list.delete('b'); list.append('c', '3'); }
  }, token);
  const changed = new URLSearchParams({get x() {delete this.y; return 'a'}, y:'b'});
  const pairs = new URLSearchParams([['z', 0], ['a', 1], ['a', 2]]);
  pairs.sort();
  data.params = [params === url.searchParams, url.search, seen, first, [...entries],
    String(new URLSearchParams({k:'a b', v:'+'})), [...pairs], pairs.has('a', '2'), String(changed)];

  const encoder = new TextEncoder(), dst = new Uint8Array(7).fill(255);
  const {read, written} = encoder.encodeInto('A\u{1F600}B', dst.subarray(1, 6));
  const decoder = new TextDecoder('utf8', {fatal:true});
  const utf8 = encoder.encode('X\u20ac');
  data.codec = [read, written, [...dst], decoder.encoding, decoder.fatal,
    decoder.decode(utf8.subarray(0, 2), {stream:true}), decoder.decode(utf8.subarray(2)),
    error(() => decoder.decode(Uint8Array.of(255))), btoa('\x00\xff'), atob(' AP8=\n'),
    error(() => btoa('\u0100')), error(() => atob('!'))];

  const input = Uint8Array.of(0, 66, 67, 68, 255);
  const blob = new Blob(['A', input.subarray(1, 3), new DataView(input.buffer, 3, 1), new Blob(['\xe9'])],
                        {type:'TEXT/PLAIN'});
  input.fill(0);
  const file = new File([blob.slice(1, -2), '!'], 'demo.txt', {type:'TEXT/PLAIN', lastModified:123});
  let reads = 0;
  const buffer = Uint8Array.of(1, 2, 3, 4).buffer;
  const graph = {blob, file, view:new DataView(buffer, 1, 2), bytes:new Uint8Array(buffer),
                 get again() { ++reads; return file; }};
  graph.map = new Map([[graph, new Date(123)]]);
  const copy = structuredClone(graph, {transfer:[buffer]});
  data.clone = [reads, buffer.byteLength, copy.map.get(copy).getTime(), copy.view.buffer === copy.bytes.buffer,
    copy.view.byteOffset, copy.view.byteLength, [...copy.bytes], copy.blob !== blob, copy.blob instanceof Blob,
    copy.file !== file, copy.file === copy.again, copy.file instanceof File, copy.file instanceof Blob,
    copy.file.name, copy.file.type, copy.file.lastModified, copy.blob.size, copy.blob.type];
  const id = URL.createObjectURL(blob), next = URL.createObjectURL(copy.file);
  data.objectURL = [id !== next, id.startsWith('blob:' + new URL(document.URL).origin + '/'),
    new URL(id).origin === new URL(document.URL).origin, error(() => URL.createObjectURL({}))];
  URL.revokeObjectURL(id); URL.revokeObjectURL(id); URL.revokeObjectURL(next);
  let calls = 0;
  data.invalidOptions = [error(() => new Blob([], {endings:'bad', get type(){ calls++; }})), calls];
  const exc = structuredClone(new DOMException('x', 'AbortError'));
  const point = structuredClone(new DOMPoint(1, 2, 3, 4));
  data.native = [exc instanceof DOMException, exc.name, exc.message, exc.code,
    point instanceof DOMPoint, point.x, point.w, structuredClone(new DOMRectReadOnly(2,3,4,5)).bottom];
  const keep = new ArrayBuffer(5);
  data.failed = [error(() => structuredClone({}, {transfer:[keep, keep]})),
    error(() => structuredClone({}, {transfer:[keep, buffer]})),
    error(() => structuredClone({file, bad:document}, {transfer:[keep]})), keep.byteLength];

  const changes = [], rab = new ArrayBuffer(3, {maxByteLength:8});
  const other = document.implementation.createHTMLDocument();
  data.conversions = [
    error(() => new URLSearchParams([['short'], {[Symbol.iterator]() { throw new RangeError(); }}])),
    error(() => new TextDecoder().decode(rab, {get stream(){changes.push('stream'); return false;}})),
    error(() => new Blob([rab], {get type(){changes.push('type'); return '';}})), changes,
    error(() => document.createElement('div', {is:null})),
    error(() => document.createElement('div', 'x')),
    other.importNode(document.body, null).childNodes.length,
    error(() => other.importNode(document.body, {customElementRegistry:null,
      get selfOnly(){changes.push('selfOnly'); return false;}})),
    error(() => structuredClone({get value(){throw new RangeError();}}, {transfer:[buffer]}))
  ];
  // Check a task boundary without prescribing an order between independent reads.
  const order = data.readOrder = [];
  const readText = copy.blob.text().then(text => {order.push('read'); return text;});
  Promise.resolve().then(() => order.push(1)).then(() => order.push(2)).then(() => order.push(3));
  globalThis.w5Data = null;
  Promise.all([readText, copy.file.arrayBuffer(), blob.bytes()]).then(([text, ab, bytes]) => {
    data.blob = [text, ab instanceof ArrayBuffer, [...new Uint8Array(ab)], bytes instanceof Uint8Array, [...bytes]];
    globalThis.w5Data = data;
  }).catch(e => { globalThis.w5Data = {error:e.name}; });
})()"""


PROBE_W0 = """(() => {
  const el = document.getElementById('fixture'), child = el.lastChild;
  const nodes = [el.contains(child), child.contains(el), el.contains(null),
                 el.isSameNode(child.parentNode), el.isSameNode(child), el.isSameNode(null)];
  const marker = {}, reads = [], order = [];
  function caught(run) {
    try { run(); } catch (error) { return error; }
    return null;
  }
  const root = child.getRootNode({get composed() {
    reads.push(el.contains(child));
    return true;
  }});
  const thrown = caught(() => child.getRootNode({get composed() {
    reads.push(child.getRootNode() === document);
    throw marker;
  }}));
  const toggles = [el.toggleAttribute('data-flag'), el.toggleAttribute('data-flag', true),
                   el.toggleAttribute('data-flag', false), el.toggleAttribute('data-flag', undefined),
                   el.hasAttribute('data-flag')];
  const failed = caught(() => el.setAttribute(
    {toString() { order.push('name'); return 'data-count'; }},
    {toString() { order.push('value'); throw marker; }}
  ));
  function exception(e) {
    return e && [e.name, e.code, e instanceof Error, e instanceof DOMException];
  }
  const defaults = new DOMException();
  const invalid = caught(() => el.setAttribute('bad name', 'value'));
  const target = new EventTarget();
  let dispatch;
  target.addEventListener('repeat', event => {
    dispatch = exception(caught(() => target.dispatchEvent(event)));
  }, {once: true});
  target.dispatchEvent(new Event('repeat'));
  el.textContent = null;
  return JSON.stringify({
    nodes, roots:[root === document, reads, thrown === marker], toggles,
    conversion:[order, failed === marker, el.getAttribute('data-count')],
    cleared:[el.textContent, el.firstChild === null, child.getRootNode() === child],
    defaults:[exception(defaults), defaults.message],
    invalid:[exception(invalid), invalid?.message], dispatch
  });
})()"""


PROBE_DOM = """(() => {
  const root = document.body.appendChild(document.createElement('SECTION'));
  const f = document.createDocumentFragment(), a = document.createElement('P');
  const b = document.createElement('p'), box = document.createElement('input');
  const ids = list => Array.from(list, node => node.id);
  function error(run) {
    try { run(); } catch (e) { return [e.name, e.code, e instanceof DOMException]; }
    return null;
  }
  a.id = 'alpha'; b.id = 'beta'; box.id = 'item';
  box.setAttribute('type', 'checkbox'); box.setAttribute('name', 'check');
  a.className = b.className = 'item'; a.extra = 42;
  a.appendChild(document.createTextNode('A'));
  f.append(a, 'gap', b, document.createComment('note'), box);
  const fragment = [f.querySelector('p') === a, root.appendChild(f) === f, f.childNodes.length];
  const list = root.querySelectorAll('p, .item'), live = root.children, nodes = root.childNodes;
  const byTag = root.getElementsByTagName('P'), byClass = root.getElementsByClassName('item');
  const initial = [a instanceof HTMLParagraphElement, document.getElementById('alpha') === a,
    list instanceof NodeList, live instanceof HTMLCollection, live === root.children,
    nodes === root.childNodes, list !== root.querySelectorAll('p, .item'), root.textContent,
    Array.from(nodes, n => n.nodeType), ids(list), ids(byClass), ids(byTag)];
  const desc = key => {
    const d = Object.getOwnPropertyDescriptor(live, key);
    return d && [d.value === live[key], d.writable, d.enumerable, d.configurable];
  };
  const names = document.getElementsByName('check');
  const collection = [names instanceof NodeList, names[0] === box, live.alpha === a, live.check === box, live.namedItem('item') === box,
    typeof live.item, Object.hasOwn(live, 'item'), desc('item'), desc('0'), desc('check'),
    Object.keys(live), Reflect.ownKeys(live), 0 in list, 'alpha' in live, list[20] === undefined,
    list.item(20) === null, Reflect.set(live, 'alpha', 1), Reflect.deleteProperty(list, '0'), list[0] === a,
    list[Symbol.iterator] === Array.prototype.values, live[Symbol.iterator] === Array.prototype.values];
  const queries = [root.querySelector(':scope') === null, a.matches(':scope'), b.closest('section') === root,
    b.closest(':scope') === b, ids(root.querySelectorAll(':scope > p:is(.item):not(#beta)')),
    ids(root.querySelectorAll('p:has(+ p)')), ids(root.querySelectorAll(':nth-child(2 of .item)')),
    ids(root.querySelectorAll('p::before')), box.matches(':checked'),
    a.matches('[id=ALPHA i]'), a.matches(':is(#alpha, [id=alpha s])'), a.matches(':is([id=alpha s])')];
  box.checked = true;
  queries.push(root.querySelector(':checked') === box);
  box.name = 'different';
  collection.push(names.length);
  box.name = 'check';
  collection.push(names[0] === box);
  root.insertBefore(b, a);
  a.className = 'changed'; b.id = 'renamed';
  const moved = [ids(list), ids(byTag), ids(byClass), ids(live), live.renamed === b,
    'beta' in live, root.querySelector('p') === b, b.matches(':nth-child(1)')];
  const errors = [error(() => a.appendChild(root)), error(() => root.removeChild(f)),
    error(() => root.querySelector('p[')), error(() => document.createElement('bad name')),
    error(() => root.querySelector('[id=alpha s]')), error(() => a.matches(':not([id=alpha s])')),
    error(() => document.appendChild(a)), root.contains(a)];
  const copy = a.cloneNode(true), other = document.implementation.createHTMLDocument('other');
  const imported = other.importNode(a, true), text = a.firstChild;
  const cloned = document.cloneNode(true);
  const ownership = [cloned.cookie, cloned.URL === document.URL, cloned.readyState, other.readyState, other.importNode(a, {selfOnly: true}).textContent,
    copy !== a, copy.firstChild !== text, copy.textContent, 'extra' in copy,
    imported.ownerDocument === other, imported.firstChild.ownerDocument === other,
    root.replaceChild(copy, a) === a, a.parentNode === null, other.adoptNode(a) === a,
    text.ownerDocument === other, a.extra, list[0] === a, root.contains(a)];
  other.body.appendChild(a);
  root.replaceChildren(a, 'end');
  ownership.push(other.body.firstChild === null, text.ownerDocument === document, live[0] === a,
                 nodes.length, ids(list), ids(live), root.textContent);
  const select = document.createElement('select'), opt = document.createElement('option');
  select.append(opt); select.disabled = true;
  queries.push(opt.matches(':checked'), opt.matches(':disabled'));
  const ns = 'http://www.w3.org/2000/svg', svg = document.createElementNS(ns, 'svg');
  svg.append(document.createElementNS(ns, 'rect'));
  svg.setAttribute('name', 'check');
  root.append(svg);
  collection.push(names.length);
  queries.push(svg.querySelector('rect').namespaceURI, svg.getElementsByTagNameNS(ns, '*').length);
  root.remove();
  return JSON.stringify({fragment, initial, collection, queries, moved, errors, ownership});
})()"""


PROBE_DOCUMENT_ALL = """(() => {
  const doc = document.implementation.createHTMLDocument('test'), all = doc.all;
  const error = f => { try { f(); } catch (e) { return e.name; } };
  const proto = HTMLAllCollection.prototype;
  const shape = [all === doc.all, typeof all, Boolean(all), all == null, all == undefined,
    all === null, all === undefined, (all ?? 1) === all, Object.prototype.toString.call(all),
    Object.getPrototypeOf(all) === proto, Object.getPrototypeOf(proto) === Object.prototype,
    all instanceof HTMLAllCollection, all instanceof HTMLCollection, all instanceof Function,
    all.constructor === HTMLAllCollection, Reflect.ownKeys(proto).map(String),
    all[Symbol.iterator] === Array.prototype.values, all.item.length, all.namedItem.length,
    error(() => new HTMLAllCollection()), error(() => new all(0)), error(() => all.namedItem()),
    error(() => all.item.call(doc.children, 0)), error(() => all(Symbol()))];
  const add = (tag, id, name) => {
    const el = doc.createElement(tag);
    el.id = id; el.setAttribute('name', name); doc.body.appendChild(el);
    return el;
  };
  const first = add('input', 'group', 'group'), single = all.group === first;
  const second = add('form', '01', 'group'), group = all.group;
  const digit = add('div', '0', 'ignored'), conflict = add('div', 'item', 'ignored');
  add('div', 'undefined', ''); const nullId = add('div', 'null', '');
  const svg = doc.createElementNS('http://www.w3.org/2000/svg', 'svg');
  svg.id = 'vector'; svg.setAttribute('name', 'ignored'); doc.body.appendChild(svg);
  const descriptor = key => {
    const d = Object.getOwnPropertyDescriptor(all, key);
    return d && [d.value === all[key], d.enumerable, d.configurable, d.writable];
  };
  let conversions = 0;
  const lookup = [all.length, Array.from(all, n => n.localName), Object.keys(all),
    Object.getOwnPropertyNames(all), descriptor('0'), descriptor('group'), descriptor('item'),
    all() === null, all(undefined) === null, all(null) === nullId, all(0) === doc.documentElement,
    all.item('0') === all[0], all.namedItem('0') === digit, all('01') === second,
    all(all.length) === null, all[all.length] === undefined, all.absent === undefined,
    all('absent') === null, all.namedItem('') === null, all.vector === svg, !('ignored' in all),
    typeof all.item, all('item') === conflict, single, group instanceof HTMLCollection,
    all.namedItem('group') === group, all.item('group') === group, all('group', 1) === group,
    all({toString() { ++conversions; return 'group'; }}) === group, conversions];
  const changes = [group.length, group[0] === first, group[1] === second];
  doc.body.appendChild(first);
  changes.push(group[0] === second, group[1] === first);
  second.removeAttribute('name');
  changes.push(group.length, all.group === first);
  first.remove();
  changes.push(group.length, all.group === undefined, all.namedItem('group') === null);
  doc.body.appendChild(first); second.setAttribute('name', 'group');
  changes.push(group.length, all.group === group);
  return JSON.stringify({shape, lookup, changes});
})()"""


# Run before reflection materializes every interface on Window.
PROBE_DEEP = """(() => {
  const desc = Object.getOwnPropertyDescriptor, proto = Object.getPrototypeOf;
  const lazy = ['DOMMatrixReadOnly' in window, delete window.DOMMatrixReadOnly];
  const ctor = desc(window, 'DOMMatrix'), parent = proto(ctor.value);
  lazy.push(ctor.enumerable, ctor.writable, ctor.configurable, ctor.value === window.DOMMatrix,
            parent.name, proto(ctor.value.prototype) === parent.prototype,
            'DOMMatrixReadOnly' in window);
  Object.defineProperty(window, 'DOMMatrixReadOnly', {...ctor, value: parent});

  const rect = new DOMRect(1, 2, 3, 4), p = proto(rect);
  const inherited = [p === DOMRect.prototype, proto(p) === DOMRectReadOnly.prototype,
                     'x' in rect, Object.hasOwn(rect, 'x'), desc(p, 'x').get.call(rect)];
  Object.defineProperty(rect, 'x', {value: 9, configurable: true});
  inherited.push(rect.x, delete rect.x, rect.x, Reflect.set(rect, 'x', 5), rect.x);

  let reads = 0;
  function read() { ++reads; return this === rect; }
  const dynamic = ['extra' in rect, Reflect.set(rect, 'extra', 7), rect.extra, desc(rect, 'extra')];
  Object.defineProperty(rect, 'extra', {get: read, enumerable: false, configurable: true});
  dynamic.push('extra' in rect, desc(rect, 'extra').get === read, reads, rect.extra, reads);
  rect[17] = 'index';
  const indexed = [17 in rect, rect[17], desc(rect, 17), Object.keys(rect), Reflect.ownKeys(rect),
                   delete rect[17], 17 in rect];
  dynamic.push(delete rect.extra, 'extra' in rect, reads);
  Object.defineProperty(p, 'extra', {get: read, configurable: true});
  inherited.push('extra' in rect, desc(rect, 'extra') === undefined, reads, rect.extra, reads,
                 delete p.extra, 'extra' in rect);
  return JSON.stringify({lazy, inherited, dynamic, indexed});
})()"""


PROBE_NETWORK = r"""void (async () => {
  const out = {}, signals = [];
  const fail = async f => {try { await f(); return 'fulfilled' } catch (e) {return e.name}};
  const h = new Headers([['Z',' a '],['z','b'],['X','c']]);
  const rows=[]; h.forEach(function(v,k,o){rows.push([k,v,o===h,this===out])},out);
  out.headers = [[...h],rows,h.get('z'),await fail(()=>h.set('a b','bad'))];
  const control = new AbortController(), reason = {why: 'done'};
  const combined = AbortSignal.any([control.signal]), t = new EventTarget();
  const dependent = new Request('/dir/data', {signal:combined});
  t.addEventListener('x', () => signals.push('stale'), {signal:combined});
  control.signal.onabort = () => signals.push(combined.aborted,dependent.signal.aborted,
                                             dependent.signal.reason===reason);
  combined.onabort = () => signals.push('any');
  dependent.signal.onabort = () => signals.push('request');
  control.abort(reason); control.abort(); t.dispatchEvent(new Event('x'));
  try { dependent.signal.throwIfAborted() } catch (e) { signals.push(e===reason) }
  signals.push(await fetch(dependent).catch(e=>e===reason), AbortSignal.abort().reason.name);
  const deadline=AbortSignal.timeout(0);
  await new Promise(resolve=>deadline.onabort=()=>{signals.push(deadline.reason.name);resolve()});
  out.signals=signals;
  const data = new Uint8Array([9,65,66,8]);
  const req = new Request('echo', {method:'post',headers:{'X-Fixture':'ok'},
                                  body:new DataView(data.buffer,1,2)});
  const copy = req.clone(), response = fetch(req); data.fill(0);
  const r = await response, second = r.clone();
  out.cookies = document.cookie.split('; ').sort();
  out.request=[req.method,req.headers===req.headers,req.bodyUsed,await copy.text(),copy.bodyUsed];
  out.reply=[r.status,r.statusText,r.ok,r.type,r.url.endsWith('/dir/echo'),
    r.headers===r.headers,r.headers.get('x-reply'),r.headers.get('set-cookie'),
    await fail(()=>r.headers.set('x','bad')),r.bodyUsed,await r.json(),r.bodyUsed,
    await fail(()=>r.text()),(await second.blob()).type];
  const value=Response.json({answer:42},{status:201});
  out.local=[value.status,value.headers.get('content-type'), (await value.json()).answer,
    await fail(()=>new Response('bad').json()),await fail(()=>new Response('',{status:204})),
    await fail(()=>fetch('/dir/data',{method:'GET',body:'bad'})),Response.error().type];
  const follow=await fetch('jump'), manual=await fetch('jump',{redirect:'manual'});
  out.redirect=[follow.redirected,follow.url.endsWith('/dir/data'),await follow.text(),
    manual.status,manual.type, await fail(()=>fetch('jump',{redirect:'error'}))];
  const blobUrl=URL.createObjectURL(new Blob(['local'],{type:'text/plain'}));
  const read=fetch(blobUrl); URL.revokeObjectURL(blobUrl);
  const blob=await read;
  out.blob=[blob.status,blob.headers.get('content-type'),await blob.text(),await fail(()=>fetch(blobUrl))];
  const x = new XMLHttpRequest(), log=[];
  x.onreadystatechange=()=>log.push(x.readyState);
  x.onloadstart=()=>log.push('start');
  x.onload=e=>log.push('load',e instanceof ProgressEvent,e.target===x,e.loaded,e.total,e.lengthComputable);
  await new Promise((resolve,reject)=>{
    x.onloadend=()=>{log.push('end');resolve()};x.onerror=()=>reject(Error('XHR failed'));
    x.open('GET','data');x.responseType='json';x.send();
  });
  out.xhr=[log,x.status,x.statusText,x.responseURL.endsWith('/dir/data'),x.getResponseHeader('X-reply'),
    x.response===x.response,x.response,await fail(()=>x.responseText)];
  const y=new XMLHttpRequest(), stopped=[];
  y.onreadystatechange=()=>stopped.push(y.readyState);
  for(const name of ['loadstart','load','abort','loadend'])y.addEventListener(name,()=>stopped.push(name));
  const pendingUrl=URL.createObjectURL(new Blob(['pending']));
  y.open('GET',pendingUrl);y.send();y.abort(); URL.revokeObjectURL(pendingUrl);
  stopped.push(y.readyState); out.abort=stopped;
  const z = new XMLHttpRequest(), nested=[];
  await new Promise(resolve=>{
    z.onreadystatechange=()=>{nested.push(z.readyState);if(z.readyState===2)z.abort()};
    z.onload=()=>nested.push('stale');z.onabort=()=>nested.push('abort');z.onloadend=()=>resolve();
    z.open('GET','data');z.send();
  });
  out.nested=nested;
  const bytes=new XMLHttpRequest(); bytes.open('GET','data'); bytes.responseType='arraybuffer';
  await new Promise(resolve=>{bytes.onloadend=resolve;bytes.send()});
  out.bytes=[bytes.response===bytes.response,bytes.response.byteLength];
  const first = bytes.response;
  new Uint8Array(first)[0] = 0;
  bytes.open('GET','data');
  out.bytes.push(bytes.response === null);
  await new Promise(resolve=>{bytes.onloadend=resolve;bytes.send()});
  out.bytes.push(bytes.response !== first, new Uint8Array(bytes.response)[0]);
  bytes.abort(); out.bytes.push(bytes.response === null);
  const body = new Response(new Uint8Array([1,2,3])), clone = body.clone();
  new Uint8Array(await body.arrayBuffer()).fill(0);
  out.bytes.push(...await clone.bytes());
  const frame = document.body.appendChild(document.createElement('iframe'));
  const w=frame.contentWindow, child=new w.XMLHttpRequest();
  const state=Object.getOwnPropertyDescriptor(XMLHttpRequest.prototype,'readyState').get;
  child.open('GET','data');
  out.cross=[child.readyState,state.call(child),w.document.cookie===document.cookie];
  await new Promise(resolve=>{child.onloadend=resolve;XMLHttpRequest.prototype.send.call(child)});
  out.cross.push(child.status,state.call(child));
  const group=new AbortController(), stop={};
  const pending=[window,w].map(owner=>{
    const u=owner.URL.createObjectURL(new owner.Blob(['local']));
    const p=owner.fetch(u,{signal:group.signal}).then(()=>false,e=>e===stop);
    owner.URL.revokeObjectURL(u);
    return p;
  });
  group.abort(stop);
  out.cross.push(...await Promise.all(pending));
  frame.remove();
  const peer=(await (await fetch('peer')).json()).origin;
  const other=await fetch(peer+'/cors',{headers:{'X-Mode':'ok'},credentials:'include'});
  const denied=await fail(()=>fetch(peer+'/deny',{headers:{'X-Mode':'ok'}}));
  const opaque=await fetch(peer+'/cors',{mode:'no-cors'});
  out.cors=[other.type,other.headers.get('x-public'),other.headers.get('x-private'),
    await other.json(),denied,opaque.type,opaque.status,await opaque.text(),
    await fail(()=>fetch(peer+'/cors',{mode:'same-origin'}))];
  globalThis.w6Network=out;
})().catch(e=>{globalThis.w6Network={error:String(e),stack:e.stack}})"""


# Keep the synchronous parser timeline separate from independently completing
# resources. Only the load barrier must order the latter before window.load.
STYLES = b"""<!doctype html><link rel="stylesheet" href="/styles.css">
<script>window.linked = [document.readyState, getComputedStyle(document.documentElement).color,
  document.styleSheets[0] === document.querySelector('link').sheet];</script><style>
html { font-size: 10px } body { margin: 0 }
#wrap { --gap: 8px; width: 240px; color: red; font-size: 2rem; position: relative; }
#wrap > .box { width: calc(50% - var(--gap)); height: 2em; padding: 3px 4px;
  border: 2px solid currentColor; background-color: currentColor }
#wrap[data-wide] > .box { width: 80% !important }
.tone {color: blue} .tone {color: green}
input:checked + .box {color: blue}
</style><body><div id="wrap"><input style="display:none" type="checkbox"><div class="box tone"></div></div>
<div id="row" style="display:flex;width:320px;gap:20px;height:40px"><div style="flex:1"></div><div style="flex:2"></div></div>
<iframe style="width:220px;height:70px" srcdoc="<!doctype html><body style='margin:0'><div style='width:50%'></div>"></iframe>"""

PROBE_CAPABILITIES = r"""(() => {
  const attempt = fn => {try {return fn()} catch (e) {return e.name}};
  const create = tag => document.createElement(tag), output = {};
  const f = create('iframe'); f.style.width = '200px'; f.style.height = '100px';
  document.body.appendChild(f);
  const win = f.contentWindow, child = win.localStorage, s = localStorage;
  const getter = Object.getOwnPropertyDescriptor(window, 'localStorage').get;
  s.clear(); sessionStorage.clear();
  s[4] = 44; s.empty = null; s.a = 3; s.setItem('getItem', 'hi');
  win.sessionStorage.a = 'child';
  const keys = Array.from({length:s.length}, (_, i) => s.key(i));
  output.storage = [s === localStorage, s !== child, child instanceof win.Storage,
    attempt(() => getter.call(win) === child), attempt(() => getter.call({})),
    s.length, keys.sort(), Object.keys(s).sort(), Reflect.ownKeys(s).sort(),
    Object.getOwnPropertyDescriptor(s, 'a'), Object.getOwnPropertyDescriptor(s, 'getItem'),
    child[4], child.empty, typeof s.getItem, '4' in child, sessionStorage.a,
    delete s.a, delete s[4], delete s.getItem, s.getItem('getItem'),
    Reflect.defineProperty(s, 'data', {}), s.getItem('data'),
    attempt(() => Object.defineProperty(s, 'acc', {get() { return 1 }}) === s),
    attempt(() => s.setItem('empty', {toString() { throw new RangeError() }})), s.empty];
  const mq = win.matchMedia('screen and (min-width:250px)');
  output.media = [mq instanceof win.MediaQueryList, mq.media, mq.matches,
    matchMedia.call(win, '(width: 200px)').matches, matchMedia('print').matches,
    matchMedia('screen and (min-width:1em), print').matches,
    matchMedia('(orientation: landscape)').matches, matchMedia('(min-resolution: 96dpi)').matches];
  f.style.width = '320px'; output.media.push(mq.matches);
  f.remove();
  output.retired = [attempt(() => win.localStorage === null), attempt(() => child.length),
    attempt(() => child.empty), attempt(() => child.getItem('empty')), attempt(() => child.x = 1),
    attempt(() => Object.keys(child)), attempt(() => 'empty' in child),
    attempt(() => delete child.empty), s.empty, s.x];
  s.clear(); sessionStorage.clear();

  const canvas = create('canvas'), dims = [canvas.width, canvas.height];
  canvas.width = canvas.height = 1;
  const ctx = canvas.getContext('2d');
  ctx.fillStyle = 'red'; ctx.save(); ctx.globalAlpha = 0.5;
  ctx.fillStyle = 'blue'; ctx.restore(); ctx.fillRect(0, 0, 1, 1);
  output.pixels = [canvas.toDataURL()];
  ctx.clearRect(0, 0, 1, 1); output.pixels.push(canvas.toDataURL());
  output.canvas = [dims, ctx === canvas.getContext('2d'), ctx.canvas === canvas,
    canvas.getContext('unknown'), ctx.fillStyle, ctx.globalAlpha,
    attempt(() => ctx.fillRect(1, 2)), attempt(() => ctx.fillRect(Infinity, 0, 1, 1))];
  canvas.width = 1; output.canvas.push(ctx.fillStyle, ctx === canvas.getContext('2d'));
  canvas.height = 0; output.canvas.push(canvas.toDataURL());

  const svg = tag => document.createElementNS('http://www.w3.org/2000/svg', tag);
  const root = document.body.appendChild(svg('svg')), g = root.appendChild(svg('g'));
  const rect = g.appendChild(svg('rect')), p = root.createSVGPoint(), m = root.createSVGMatrix();
  rect.setAttribute('width', '9'); rect.setAttribute('height', '4');
  rect.setAttribute('transform', 'translate(3 5) scale(2)');
  const box = r => [r.x, r.y, r.width, r.height];
  const b = rect.getBBox(), group = g.getBBox(); rect.setAttribute('width', '10');
  p.x = 2; p.y = -4;
  const t = m.translate(3, 5).scaleNonUniform(2, 4), q = p.matrixTransform(t);
  const r = q.matrixTransform(t.inverse()), log = [];
  output.svg = [p instanceof SVGPoint, t instanceof SVGMatrix, b instanceof SVGRect,
    box(b), box(group), box(rect.getBBox()), q.x, q.y, r.x, r.y, m.a, m.e,
    attempt(() => m.scale(0).inverse()), attempt(() => m.rotateFromVector(0, 1)),
    attempt(() => m.translate(NaN, {valueOf(){log.push('y'); return 0}})), log];
  root.remove();
  return JSON.stringify(output);
})()"""


def probe_capabilities(page):
    values = json.loads(page.evaluate(PROBE_CAPABILITIES))
    # Compare decoded RGBA values. PNG compression and metadata vary by encoder.
    values["pixels"] = [png_pixel(url) for url in values["pixels"]]
    return values


def png_pixel(url):
    import base64
    import zlib

    prefix = "data:image/png;base64,"
    assert url.startswith(prefix)
    png = base64.b64decode(url[len(prefix) :], validate=True)
    assert png[:8] == b"\x89PNG\r\n\x1a\n" and png[16:26] == b"\0\0\0\1\0\0\0\1\x08\x06"
    compressed = bytearray()
    offset = 8
    while offset < len(png):
        size = int.from_bytes(png[offset : offset + 4], "big")
        if png[offset + 4 : offset + 8] == b"IDAT":
            compressed.extend(png[offset + 8 : offset + 8 + size])
        offset += size + 12
    # The first pixel of the first row has no neighbours for any PNG filter.
    row = zlib.decompress(compressed)
    assert len(row) == 5 and row[0] <= 4
    return list(row[1:])


PROBE_STYLES = """(() => {
  const q = s => document.querySelector(s), wrap = q('#wrap'), el = q('.box');
  const style = el.style, c = getComputedStyle(el), result = {};
  const box = () => {
    const r = el.getBoundingClientRect();
    return [c.width, c.height, c.color, c.backgroundColor, c.padding, c.borderLeftWidth,
      el.offsetWidth, el.clientWidth, el.clientLeft, el.offsetParent === wrap,
      r.left, r.top, r.right, r.bottom, el.getClientRects().length];
  };
  const link = q('link');
  result.external = [window.linked, link.sheet.ownerNode === link, link.sheet.href.endsWith('/styles.css'),
    link.sheet.cssRules[0].selectorText, link.sheet.cssRules[0].style.color];
  const sample = document.createElement('div').style;
  sample.cssText = 'flex:1; border:none; height:calc(20px + 1em)';
  result.declarations = [sample.cssText, sample.border, sample.length, Array.from(sample)];
  result.initial = box();
  q('input').checked = true;
  wrap.style.setProperty('--gap','12px'); document.documentElement.style.fontSize = '12px';
  result.inherited = [box(),c.getPropertyValue('--gap')];
  wrap.setAttribute('data-wide',''); style.width = '60px';
  result.important = box();
  style.setProperty('width','80px','important'); style.boxSizing = 'border-box';
  result.inline = [box(), style.getPropertyPriority('width'), style['box-sizing'],
      style.item(0), Array.from(style), style === el.style, c !== getComputedStyle(el)];
  const descriptor = Object.getOwnPropertyDescriptor(style, 'width');
  result.properties = [descriptor.writable, descriptor.enumerable, descriptor.configurable,
    Object.keys(style).includes('boxSizing'), 'marginLeft' in style, 'margin-left' in style,
    'missingProperty' in style, Object.getOwnPropertyDescriptor(style, '0').writable];
  result.removed = style.removeProperty('width'); wrap.removeAttribute('data-wide');
  style.transform = 'translate(50%, 25%) scale(2)';
  result.transformed = [box(), c.transform];
  style.cssText = ''; q('input').checked = false; el.className = 'box';
  const extra = document.createElement('style'); document.head.append(extra);
  const sheets = document.styleSheets, sheet = extra.sheet, rules = sheet.cssRules;
  sheet.insertRule('.box {color: purple}'); const rule = rules[0];
  result.rules = [sheets.length, sheets.item(sheets.length-1) === sheet, rules.item(0) === rule,
    rule.parentStyleSheet === sheet, rule.style.parentRule === rule, rule.selectorText, c.color];
  rule.style.color = 'orange'; result.rules.push(c.color); sheet.disabled = true;
  result.rules.push(c.color); sheet.disabled = false; sheet.deleteRule(0);
  result.rules.push(c.color, rules.length, rule.parentStyleSheet === null);
  extra.textContent = '.box {color:teal}';
  result.replaced = [extra.sheet !== sheet, sheet.ownerNode === null, c.color];
  extra.firstChild.data = '.box {color:red}'; result.replaced.push(c.color);
  wrap.style.display = 'none'; result.hidden = box();
  el.remove(); result.detached = box();
  const row = q('#row'), a = row.firstElementChild, b = row.lastElementChild;
  const tracks = () => [a.offsetWidth, b.offsetWidth, b.offsetLeft, getComputedStyle(row).gridTemplateColumns];
  result.flex = tracks(); row.style.display = 'grid'; row.style.gridTemplateColumns = 'repeat(2, 1fr)';
  result.grid = tracks();
  const frame = q('iframe'), child = frame.contentDocument.body.firstElementChild;
  const inner = frame.contentWindow.getComputedStyle(child);
  result.frame = [inner.width, child.clientWidth, frame.contentWindow.innerWidth,
    inner instanceof frame.contentWindow.CSSStyleDeclaration];
  frame.style.width = '340px'; result.frame.push(inner.width, child.clientWidth, frame.contentWindow.innerWidth);
  return JSON.stringify(result);
})()"""


def probe_styles(page, url):
    page.goto(url.removesuffix("/start") + "/styles")
    return json.loads(page.evaluate(PROBE_STYLES))


LOADING = {
    "/foreign": b"""<!doctype html><title>foreign</title><iframe name="nested"></iframe>
<script>
  addEventListener('message', event => {
    const check = f => { try { return f() } catch (e) { return e.name } };
    if (event.data !== 'ping') return;
    parent.postMessage([event.source === parent, parent === top, parent.frames === top,
      top.parent === top, top[1] === window, frameElement === null, top.length,
      check(() => top.document), check(() => top.location.href), check(() => top.name = 'x'),
      check(() => Object.defineProperty(top, 'x', {value:1})), typeof top.postMessage,
      check(() => Object.getOwnPropertyDescriptor(top, 'document'))], event.origin);
  });
</script>""",
    "/styles": STYLES,
    "/styles.css": b"html {color:purple}",
    "/loading": b"""<!doctype html><base href="/assets/">
<script id="first">
  const first = document.currentScript;
  window.w7 = {order:[first.id, first.async, document.readyState,
                     document.body === null, document.querySelector('#later') === null]};
  const nested = document.createElement('script');
  nested.text = 'w7.order.push(document.currentScript === nested)';
  first.parentNode.append(nested);
  w7.order.push(document.currentScript === first);
  nested.remove(); first.parentNode.append(nested, nested.cloneNode(true));
  document.addEventListener('DOMContentLoaded', () => w7.order.push('dcl', document.readyState));
  window.addEventListener('load', () => {
    const child = document.getElementById('parsed');
    w7.load = [document.readyState, document.currentScript === null,
      window.asyncSeen === true, child.contentDocument.readyState,
      child.contentWindow.parsed, child.contentWindow === frames[0]];
  });
</script>
<script defer src="deferred.js"></script>
<script async src="async.js"></script>
<script id="blocking" src="blocking.js"></script>
<body><i id="later"></i>
<iframe id="parsed" srcdoc="<script>window.parsed=parent===top</script>"></iframe>
<script>w7.order.push('end', document.readyState, !!document.getElementById('later'))</script>""",
    "/assets/blocking.js": b"""w7.order.push(document.currentScript.id,
        document.currentScript.src.endsWith('/assets/blocking.js'),
        document.getElementById('later') === null, document.readyState);
        Promise.resolve().then(() => w7.order.push('micro'))""",
    "/assets/async.js": b"window.asyncSeen = document.currentScript.async",
    "/assets/deferred.js": b"w7.order.push('defer',document.currentScript.defer,document.readyState)",
    "/assets/dynamic.js": b"w7.external.push(document.currentScript.id)",
    "/assets/child": b"""<!doctype html><title>child</title>
        <script>window.nesting = [parent !== window, top !== parent, frameElement.id]</script>""",
}

PROBE_LOADING = """void (async () => {
  const state = globalThis.w7;
  const wait = target => new Promise(resolve =>
    target.addEventListener('load', resolve, {once:true}));
  state.external = [];
  const external = id => {
    const el = document.createElement('script');
    state.external.push(el.async);
    el.async = false; el.id = id; el.src = 'dynamic.js?' + id;
    const ready = wait(el); document.body.append(el); return ready;
  };
  await Promise.all([external('one'),external('two')]);
  const bad = document.createElement('script');
  await new Promise(resolve => {
    bad.onerror = e => {state.failure = [e.type, e.target === bad]; resolve()};
    bad.src = 'missing.js'; document.body.append(bad);
  });

  const frame = document.createElement('iframe');
  document.body.append(frame);
  const proxy = frame.contentWindow, initial = frame.contentDocument;
  state.blank = [length, frames[1] === proxy, initial.URL, initial.defaultView === proxy,
    initial instanceof proxy.Document, initial instanceof Document, proxy.parent === window,
    proxy.top === window, proxy.frameElement === frame];
  const load = async change => {const ready = wait(frame); change(); await ready};
  await load(() => {frame.srcdoc = '<title>inline</title><iframe id="inner" src="child"></iframe>'});
  const inline = frame.contentDocument, grandchild = proxy.frames[0];
  state.srcdoc = [frame.contentWindow === proxy, inline !== initial, inline.URL, inline.title,
    inline.baseURI === document.baseURI, grandchild.parent === proxy, grandchild.top === window,
    grandchild.document.title, grandchild.nesting];
  frame.id = 'direct'; frame.src = 'child';
  state.precedence = frame.contentDocument === inline;
  await load(() => frame.removeAttribute('srcdoc'));
  state.http = [frame.contentWindow === proxy, frame.contentDocument !== inline,
    frame.contentDocument.URL === frame.src, proxy.nesting, proxy.length];
  const peer = (await (await fetch('/dir/peer')).json()).origin;
  await load(() => {frame.src = peer + '/foreign'});
  let blocked;
  try { frame.contentWindow.document } catch (e) { blocked = e.name }
  state.cross = [frame.contentWindow === proxy, frame.contentDocument === null, blocked];
  const check = f => { try { return f() } catch (e) { return e.name } };
  const loc = proxy.location;
  const describe = object => Reflect.ownKeys(object).map(key => {
    const d = Object.getOwnPropertyDescriptor(object, key);
    return [String(key), d.enumerable, d.configurable, d.writable, d.get?.name, d.set?.name,
      typeof d.value, typeof d.value === 'function' && [d.value.name, d.value.length, d.value === object[key]]];
  });
  state.remote = [proxy.window === proxy, proxy.frames === proxy, proxy.self === proxy,
    proxy.parent === window, proxy.top === window, proxy.opener === null, proxy.closed,
    proxy.length, proxy.nested === proxy[0], proxy[0].top === window,
    Object.getPrototypeOf(proxy) === null, Object.keys(proxy), describe(proxy), describe(loc),
    proxy.location === loc, proxy.postMessage === proxy.postMessage,
    Object.getOwnPropertyDescriptor(proxy, 'top').get.call(proxy) === window,
    check(() => proxy.name), check(() => loc.href), check(() => 'document' in proxy),
    check(() => Reflect.set(proxy, 'name', 'other')), check(() => delete proxy.document),
    check(() => proxy[1]), check(() => proxy[Symbol.iterator]), proxy.then === undefined,
    check(() => Object.getOwnPropertyDescriptor(window, 'document').get.call(proxy))];
  const response = new Promise(resolve => addEventListener('message', e => {
    if (e.source === proxy) resolve([e.origin === peer, e.data]);
  }, {once:true}));
  proxy.postMessage('ping', peer);
  state.up = await response;
  await load(() => loc.replace('/assets/child'));
  state.back = [frame.contentWindow === proxy, proxy.document === frame.contentDocument,
    document.location === location, document.implementation.createHTMLDocument().location === null,
    proxy.document.location === proxy.location, proxy.location instanceof proxy.Location,
    proxy.location.href === document.baseURI + 'child', proxy.location !== loc, proxy.parent === window];
  await load(() => {proxy.location.href = peer + '/foreign'});
  state.replaced = [frame.contentWindow === proxy, frame.contentDocument === null,
    check(() => proxy.document), check(() => proxy.location.href)];
  frame.remove();
  state.removed = [length, frames[1] === undefined, frame.contentWindow === null,
    frame.contentDocument === null, proxy.closed];
  frame.srcdoc = '<title>again</title>';
  await load(() => document.body.append(frame));
  state.again = [frame.contentWindow !== proxy, frames[1] === frame.contentWindow,
    frame.contentDocument.title, length];
  frame.remove();
  globalThis.w7Done = true;
})().catch(error => {globalThis.w7Error = String(error)})"""


def probe_loading(page, url):
    page.goto(url.removesuffix("/start") + "/loading")
    page.evaluate(PROBE_LOADING)
    deadline = monotonic() + 5
    while True:
        state, done, error = json.loads(
            page.evaluate("JSON.stringify([globalThis.w7, globalThis.w7Done, globalThis.w7Error])")
        )
        if error:
            raise RuntimeError(f"Document load probe failed: {error}, {state}")
        if done:
            return state
        if monotonic() >= deadline:
            raise TimeoutError(f"Document load probe did not complete: {state}")
        sleep(0.01)


class Fixture(BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        pass

    def json_reply(self, value):
        data = json.dumps(value, separators=(",", ":")).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        if self.path == "/cors" and self.headers.get("Origin"):
            self.send_header("Access-Control-Allow-Origin", self.headers["Origin"])
            self.send_header("Access-Control-Allow-Credentials", "true")
            self.send_header("Access-Control-Expose-Headers", "X-Public")
            self.send_header("X-Public", "visible")
            self.send_header("X-Private", "hidden")
        self.send_header("X-Reply", "test")
        self.send_header("Set-Cookie", "internal=1; Path=/; HttpOnly")
        if self.path == "/dir/echo":
            self.send_header("Set-Cookie", "fresh=2; Path=/dir")
            self.send_header("Set-Cookie", "hidden=3; Path=/elsewhere")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_POST(self):
        if self.path != "/dir/echo":
            self.send_error(404)
            return
        self.json_reply(
            [
                list(self.rfile.read(int(self.headers["Content-Length"]))),
                self.headers.get("X-Fixture"),
                "internal=1" in self.headers.get("Cookie", ""),
            ]
        )

    def do_OPTIONS(self):
        if self.path != "/cors" or self.headers.get("Access-Control-Request-Headers") != "x-mode":
            self.send_error(403)
            return
        self.send_response(204)
        self.send_header("Access-Control-Allow-Origin", self.headers["Origin"])
        self.send_header("Access-Control-Allow-Credentials", "true")
        self.send_header("Access-Control-Allow-Headers", "X-Mode")
        self.end_headers()

    def do_GET(self):
        path = self.path.partition("?")[0]
        if path in LOADING:
            body = LOADING[path]
            self.send_response(200)
            types = {".js": "text/javascript", ".css": "text/css"}
            self.send_header("Content-Type", types.get(Path(path).suffix, "text/html"))
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        if self.path == "/dir/peer":
            self.json_reply({"origin": self.server.peer})
            return
        if self.path == "/cors":
            self.json_reply(
                [self.headers.get("X-Mode"), "internal=1" in self.headers.get("Cookie", "")]
            )
            return
        if self.path == "/dir/data":
            self.json_reply({"value": 42})
            return
        if self.path == "/dir/jump":
            self.send_response(302)
            self.send_header("Location", "data")
            self.end_headers()
            return
        if self.path == "/start":
            self.send_response(302)
            self.send_header("Location", "/dir/page")
            self.send_header("Set-Cookie", "visible=1; Path=/")
            self.send_header("Set-Cookie", "internal=1; Path=/; HttpOnly")
            self.end_headers()
            return
        if self.path not in ("/dir/page", "/dir/asset.js", "/dir/defer.js"):
            self.send_error(404)
            return
        if set(self.headers.get("Cookie", "").split("; ")) != {"visible=1", "internal=1"}:
            self.send_error(403, "redirect or subresource cookie lost")
            return
        if self.path.endswith(".js"):
            body = b"sequence.push('asset:' + document.getElementById('fixture').textContent)"
            if self.path.endswith("defer.js"):
                body = b"sequence.push('defer:' + document.readyState)"
            mime = "text/javascript"
        else:
            body = HTML
            mime = "text/html"
        self.send_response(200)
        self.send_header("Content-Type", mime + ";charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


@contextmanager
def local_server():
    with ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as server:
        runner = threading.Thread(target=server.serve_forever)
        runner.start()
        try:
            yield server
        finally:
            server.shutdown()
            runner.join()


@contextmanager
def fixture():
    with local_server() as server, local_server() as peer:
        server.peer = f"http://127.0.0.1:{peer.server_port}"
        yield f"http://127.0.0.1:{server.server_port}/start"


def probe(page, url, reflection, deep_fixture=False):
    page.goto(url)
    extra = {"deep": json.loads(page.evaluate(PROBE_DEEP))} if deep_fixture else {}
    result = json.loads(page.evaluate(PROBE_PAGE))
    after = json.loads(page.evaluate("JSON.stringify(n4Events)"))
    deadline = monotonic() + 5
    while True:
        text = json.loads(page.evaluate("JSON.stringify(globalThis.n4Text ?? null)"))
        if text is not None:
            break
        if monotonic() >= deadline:
            raise TimeoutError("Blob.text() did not resolve")
        sleep(0.01)
    page.evaluate(PROBE_TIMERS)
    deadline = monotonic() + 5
    while True:
        timers = json.loads(page.evaluate("JSON.stringify(w3Timers)"))
        if timers["done"]:
            break
        if monotonic() >= deadline:
            raise TimeoutError(f"Timers did not complete: {timers}")
        sleep(0.01)
    dispatch = json.loads(page.evaluate(PROBE_DISPATCH))
    page.evaluate(PROBE_MUTATIONS)
    # Read after the same script's checkpoint, including any reentrant notifications.
    mutations = json.loads(page.evaluate("JSON.stringify(w4Mutations)"))
    page.evaluate(PROBE_DATA)
    deadline = monotonic() + 5
    while True:
        data = json.loads(page.evaluate("JSON.stringify(w5Data)"))
        if data is not None:
            if "error" in data:
                raise RuntimeError(f"Data object probe failed: {data}")
            break
        if monotonic() >= deadline:
            raise TimeoutError("Blob and File reads did not complete")
        sleep(0.01)
    page.evaluate(PROBE_NETWORK)
    deadline = monotonic() + 5
    while True:
        network = json.loads(page.evaluate("JSON.stringify(globalThis.w6Network ?? null)"))
        if network is not None:
            if "error" in network:
                raise RuntimeError(f"Network probe failed: {network}")
            break
        if monotonic() >= deadline:
            raise TimeoutError("Network probe did not complete")
        sleep(0.01)
    return {
        **extra,
        "network": network,
        "page": result,
        "timers": timers,
        "dispatch": dispatch,
        "mutations": mutations,
        "data": data,
        "after": after,
        "text": text,
        "w0": json.loads(page.evaluate(PROBE_W0)),
        "dom": json.loads(page.evaluate(PROBE_DOM)),
        "document_all": json.loads(page.evaluate(PROBE_DOCUMENT_ALL)),
        "interfaces": json.loads(page.evaluate(reflection)),
        "loading": probe_loading(page, url),
        "styles": probe_styles(page, url),
        "capabilities": probe_capabilities(page),
    }


def chrome(executable, version, reflection, url, deep_fixture=False):
    from playwright.sync_api import sync_playwright

    with sync_playwright() as pw:
        browser = pw.chromium.launch(executable_path=str(executable.resolve()))
        try:
            if browser.version != version:
                raise ValueError(f"expected {version}, got {browser.version}")
            page = browser.new_page()
            return probe(page, url, reflection, deep_fixture)
        finally:
            browser.close()


def check_trace(path, mode, deep_fixture):
    from pyv8c import TraceReader

    reader = TraceReader(path)
    events = list(reader.events())
    report = reader.report()
    assert report.total == len(events)
    assert report.exceptions == sum(e["outcome"] == "throw" for e in events)
    assert report.unimplemented == sum(
        e["route"] in ("unimplemented", "unimplemented_promise") for e in events
    )
    assert any((e.get("script") or "").endswith("/dir/asset.js") for e in events)
    assert {e["kind"] for e in events if e["route"] != "property"} >= {"construct", "method", "get"}
    probes = [e for e in events if e["route"] == "property"]
    assert report.probes == len(probes) and bool(probes) == (mode == "deep")
    if mode == "deep" and deep_fixture:
        kinds = {
            e["kind"] for e in probes if e["interface"] == "DOMRect" and e["member"] == "extra"
        }
        assert kinds >= {"has", "descriptor", "get", "set", "define", "delete"}, kinds


def host(idl, url, trace_mode="off", fixture_name="basic"):
    from pyv8c import Browser

    options = {}
    if trace_mode != "off":
        from pyv8c import TraceConfig

        options["trace"] = TraceConfig(mode=trace_mode)
    deep_fixture = fixture_name == "deep"
    import tempfile

    with tempfile.TemporaryDirectory() as directory:
        trace_path = Path(directory) / "trace.jsonl"
        if trace_mode != "off":
            from pyv8c import LogConfig

            options["log"] = LogConfig(output=trace_path, format="jsonl")
        with Browser(idl_path=idl, **options) as browser:
            page = browser.new_profile().new_page()
            result = probe(page, url, sys.stdin.read(), deep_fixture)
            if trace_mode != "off":
                browser.logs.flush()
                check_trace(trace_path, trace_mode, deep_fixture)
            print(json.dumps(result))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--idl", type=Path, required=True)
    parser.add_argument("--chrome", type=Path, help="Capture a fresh local reference")
    parser.add_argument("--python", type=Path, help="Use pyv8c installed in this interpreter")
    parser.add_argument("--trace-mode", choices=("bindings", "deep"), help="Check host events")
    parser.add_argument("--deep-fixture", action="store_true", help="Compare property semantics")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if not args.chrome and not args.python:
        parser.error("expected --chrome or --python")
    with ZipFile(args.idl) as archive:
        exposure = json.loads(archive.read("exposure.json"))
    version = exposure["chromium_version"]
    realm = next(r for r in exposure["bindings"]["realms"] if r["name"] == "Window")
    names = list(realm["interfaces"])
    sys.path.insert(0, str(ROOT))
    from tools.environment.compare import PROBE

    # Bind the reflection helpers once. Otherwise the diagnostic script itself
    # reads Window.Object / Symbol on every key and exhausts the trace buffer.
    reflection = (
        "(({Object, Reflect, Symbol, String, Array, JSON, globalThis}) => "
        f"{PROBE}({json.dumps(names)}))(globalThis)"
    )
    folder = args.output / version
    if args.deep_fixture:
        folder /= "deep"
    folder.mkdir(parents=True, exist_ok=True)
    reference = folder / "chrome.json"
    with fixture() as url:
        if args.chrome:
            data = chrome(args.chrome, version, reflection, url, args.deep_fixture)
            if set(data["interfaces"]) != set(names):
                raise ValueError("Chrome exposure differs from archive")
            reference.write_text(json.dumps(data), encoding="utf-8")
            print(version, len(names), "interfaces", data["page"], data["after"])
        if not args.python:
            return
        expected = json.loads(reference.read_text(encoding="utf-8"))
        result = subprocess.run(
            [
                str(args.python.resolve()),
                "-I",
                "-X",
                "utf8",
                __file__,
                "host",
                str(args.idl.resolve()),
                url,
                args.trace_mode or "off",
                "deep" if args.deep_fixture else "basic",
            ],
            input=reflection,
            text=True,
            encoding="utf-8",
            stdout=subprocess.PIPE,
            timeout=60,
            check=True,
        )
    actual = json.loads(result.stdout)
    suffix = f"-{args.trace_mode}" if args.trace_mode else ""
    (folder / f"host-{args.python.parents[1].name}{suffix}.json").write_text(
        json.dumps(actual), encoding="utf-8"
    )
    diffs = [
        name for name in names if actual["interfaces"].get(name) != expected["interfaces"][name]
    ]
    if actual != expected:
        for key in sorted((actual.keys() | expected.keys()) - {"interfaces"}):
            if key not in actual or key not in expected or actual[key] != expected[key]:
                print(key, "Chrome", expected.get(key), "Host", actual.get(key))
        raise SystemExit(f"{version}: {len(diffs)} differing interfaces: {diffs[:20]}")
    print(
        f"{version}: {len(names)} interfaces, navigation, DOM, geometry, events, timers, "
        "mutations, data objects, networking, scripts, frames, styles, layout, storage, "
        "canvas, SVG and media queries matched"
    )
    if args.deep_fixture:
        print("Window installation, prototypes and dynamic properties matched")
    if args.trace_mode:
        print(f"Host trace checks passed ({args.trace_mode})")


if __name__ == "__main__":
    if sys.argv[1:2] == ["host"]:
        host(*sys.argv[2:])
    else:
        main()
