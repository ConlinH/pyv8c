"""Explicit object access must stay local to a single V8 invocation."""

import subprocess
import sys
import weakref
from concurrent.futures import ThreadPoolExecutor
from threading import Barrier

import pytest

from pyv8c import (
    Browser,
    LogConfig,
    NativeError,
    TraceConfig,
    TraceReader,
    WebAPI,
    WebObject,
    undefined,
)


def test_class_override_identity_original_and_realm():
    saved = []
    with Browser() as browser, browser.new_profile() as profile, ThreadPoolExecutor(1) as pool:

        class Document(WebAPI):
            def elementFromPoint(self, x, y):
                assert self._this is self._document
                assert self._window.navigator is self._document.defaultView.navigator
                assert self._this.interface in ("Document", "HTMLDocument")
                if x == 1:
                    saved.extend((self._this, self))
                    with pytest.raises(ReferenceError):
                        pool.submit(lambda: self._document.body).result(timeout=2)
                    with pytest.raises(NativeError):
                        page.evaluate("1")
                if x == 2:
                    return saved[0]
                if x == 3:
                    return self._this.elementFromPoint(x, y)
                return self._this.querySelector("#target")

            @property
            def defaultView(self):
                return self._window

        class Node(WebAPI):
            def appendChild(self, node):
                assert isinstance(node, WebObject) and node.interface == "HTMLSpanElement"
                node.id = "child"
                node.setAttribute("data-ok", "1")
                assert self._original() is node
                return node

        profile.overrides.register(Document, Node)
        page = profile.new_page()
        page.set_content('<div id="target"></div><iframe></iframe>', url="https://example.test/")
        assert page.evaluate_json("""
            const target = document.getElementById('target'), order = [];
            target.extra = 42;
            const hit = document.elementFromPoint(1,0);
            new MutationObserver(() => order.push('mutation')).observe(hit, {childList:true});
            const child = document.createElement('span');
            const added = hit.appendChild(child);
            order.push('sync');
            queueMicrotask(() => order.push('micro'));
            const win = document.querySelector('iframe').contentWindow;
            const doc = win.document;
            doc.body.innerHTML = '<div id="target"></div>';
            const inner = Document.prototype.elementFromPoint.call(doc,0,0);
            [target === hit, hit.extra, child === added, hit.firstChild === child,
             child.id, child.getAttribute('data-ok'), doc.defaultView === win,
             inner === doc.getElementById('target'), inner instanceof win.HTMLDivElement,
             inner !== hit]
        """) == [True, 42, True, True, "child", "1", True, True, True, True]
        assert page.evaluate_json("order") == ["sync", "mutation", "micro"]
        with pytest.raises(ReferenceError):
            _ = saved[0].body
        with pytest.raises(ReferenceError):
            _ = saved[1]._document
        assert page.evaluate_json("""
            [2,3].map(x => {try {document.elementFromPoint(x,0)} catch(e){return e.name}})
        """) == ["Error", "RangeError"]
        page.set_content('<p id="target">next</p>')
        assert page.evaluate("document.elementFromPoint(0,0).textContent") == "next"


def test_class_override_values_and_exceptions():
    with Browser() as browser, browser.new_profile() as profile:

        class Document(WebAPI):
            def hasFocus(self, item, *args):
                if len(args) > 32:
                    assert args[-1] is item
                    return args[32]
                if args == ("named",):
                    return item("named")
                if args == ("call",):
                    return item()
                if args:
                    assert args == (undefined, None, item)
                return item

            def querySelector(self, selector):
                if selector == "new":
                    return self._document.createElement("div")
                return self._original()

        class Blob(WebAPI):
            def text(self):
                return self._original()

        profile.overrides.register(Document, Blob)
        page = profile.new_page()
        assert page.evaluate_json("""
            const echo = v => document.hasFocus(v);
            const obj = {toJSON(){throw Error("unexpected toJSON")}};
            obj.self = obj;
            const check = [null, undefined, 0, -0, NaN, Infinity, 0n, 12n, -(10n**5000n), Symbol(), obj, [obj],
                () => {}, document.body, navigator].every(v => Object.is(v,echo(v)));
            const many = Array.from({length:64}, () => ({}));
            const same = document.hasFocus(obj,...many,obj) === many[32];
            const bare = document.hasFocus(function(){'use strict'; return this}, "call");
            let error;
            try {document.querySelector('[')} catch(e) {error=e.name}
            Blob.prototype.text.call({}).catch(e=>globalThis.invocationError=e.name);
            new Blob(['ok']).text().then(s=>globalThis.blobText=s);
            [check,same,bare===undefined,document.hasFocus(obj,undefined,null,obj)===obj,error,
             document.querySelector('new') instanceof HTMLDivElement]
        """) == [True, True, True, True, "SyntaxError", True]
        assert page.evaluate_json("[blobText,invocationError]") == ["ok", "TypeError"]
        assert (
            page.evaluate(
                "document.body.id='named';document.hasFocus(document.all,'named')===document.body"
            )
            == "true"
        )


def test_js_override_installation_and_trace(tmp_path):
    path = tmp_path / "overrides.jsonl"
    with Browser(
        trace=TraceConfig(routes="javascript_override"), log=LogConfig(output=path, format="jsonl")
    ) as browser:
        with browser.new_profile() as profile:
            overrides = profile.overrides
            with pytest.raises(NativeError):
                overrides.javascript(
                    {
                        "Document.hasFocus": "() => false",
                        "Document.title": "() => 'not a method'",
                    }
                )
            with pytest.raises(TypeError):
                overrides.javascript({"Document.title": {"read": "() => ''"}})
            overrides.javascript(
                {
                    "Document.elementFromPoint": "function(x,y){return this.body}",
                    "Document.hasFocus": "(()=>{let n=0;return function(){return ++n===1}})()",
                    "Document.title": {
                        "get": "function(){return this.saved || 'empty'}",
                        "set": "function(v){this.saved=v}",
                    },
                    "Blob.text": "function(){throw new TypeError('bad')}",
                    "HTMLAllCollection.item": "function(){return document.body}",
                    "Element.classList": {"get": "function(){return {owner:this}}"},
                }
            )
            page = profile.new_page()
            assert page.evaluate_json("""
                const d=Object.getOwnPropertyDescriptor(Document.prototype,'elementFromPoint');
                const a=document.body.classList;
                document.title="updated";
                new Blob().text().catch(e=>globalThis.failure=e.name);
                [d.value.name,d.value.length,d.enumerable,document.elementFromPoint(0,0)===document.body,
                 document.title,a===document.body.classList,a.owner===document.body]
            """) == ["elementFromPoint", 2, True, True, "updated", True, True]
            assert page.evaluate("failure") == "TypeError"
            assert (
                page.evaluate(
                    "document.all.item(0)===document.body && document.all(0)===document.documentElement"
                )
                == "true"
            )
            assert page.evaluate_json("[document.hasFocus(),document.hasFocus()]") == [True, False]
            page.set_content("<iframe></iframe>")
            assert page.evaluate("document.title") == "empty"
            assert (
                page.evaluate("""
                const w=document.querySelector('iframe').contentWindow;
                document.hasFocus() && Document.prototype.hasFocus.call(w.document) &&
                !w.document.hasFocus() && w.document.elementFromPoint(0,0)===w.document.body
            """)
                == "true"
            )
        browser.logs.flush()
    assert any(
        e["member"] == "elementFromPoint" and e["route"] == "javascript_override"
        for e in TraceReader(path).events()
    )


def test_class_receiver_initialization_and_native_access():
    saved = []
    attached = []

    class Base(WebAPI):
        @property
        def host(self):
            return self._native.host

        @host.setter
        def host(self, value):
            self._native.host = value

    class URL(Base):
        def __init__(self, url, base=None):
            saved.append(self)
            self._initial = url
            if url == "https://reject.test/":
                raise ValueError("reject")

        def __attach__(self):
            attached.append(self._native.href)
            if len(attached) == 1:
                raise ValueError("retry")
            self._initial = "parsed"

        def toString(self):
            return self._initial + " -> " + self._native.toString()

        @staticmethod
        def canParse(*args):
            return False

    with Browser() as browser, browser.new_profile() as profile:
        profile.overrides.register(URL)
        page = profile.new_page()
        assert page.evaluate_json("""
            class Child extends URL {}
            const a=new Child('/a?t=1','https://first.test'), b=new URL('https://other.test');
            a.host='cdn.test:8443';
            const parsed=URL.parse('https://ok.test');
            const error=f=>{try{f()}catch(e){return e.name}};
            [a instanceof Child,a instanceof URL,a.host,a.href,b.host,a.toString(),
             URL.canParse('https://ok.test'), error(()=>URL('https://ok.test')),
             error(()=>new URL('not a url')),error(()=>new URL('https://reject.test/')),
             error(()=>Object.getOwnPropertyDescriptor(URL.prototype,'host').get.call({})),
             error(()=>parsed.host),parsed.toString()]
        """) == [
            True,
            True,
            "cdn.test:8443",
            "https://cdn.test:8443/a?t=1",
            "other.test",
            "/a?t=1 -> https://cdn.test:8443/a?t=1",
            False,
            "TypeError",
            "TypeError",
            "Error",
            "TypeError",
            "Error",
            "parsed -> https://ok.test/",
        ]
        assert len(saved) == 3 and attached == ["https://ok.test/"] * 2
        with pytest.raises(ReferenceError):
            _ = saved[0]._native


def test_class_object_factory_realm_promise_and_callable():
    class Navigator(WebAPI):
        @property
        def gpu(self):
            return GPU()

    class GPU(WebAPI):
        def requestAdapter(self, wrong=False):
            return GPU() if wrong else GPUAdapter()

    class GPUAdapter(WebAPI):
        pass

    class HTMLAllCollection(WebAPI):
        def __call__(self, *args):
            return self._this.item(*args) if args else self._document.body

        def item(self, index):
            return self._native.item(index) if not index else self._document.body

    with Browser() as browser, browser.new_profile() as profile:
        profile.overrides.register(Navigator, GPU, GPUAdapter, HTMLAllCollection)
        page = profile.new_page()
        page.set_content("<iframe></iframe>", url="https://example.test/")
        assert page.evaluate_json("""
            const g=navigator.gpu, w=document.querySelector('iframe').contentWindow;
            const promise=g.requestAdapter();
            promise.then(v=>globalThis.adapter=v);
            g.requestAdapter(true).catch(e=>globalThis.rejection=e.name);
            let invalid;try{new GPU()}catch(e){invalid=e.name}
            [g===navigator.gpu,g instanceof GPU,w.navigator.gpu instanceof w.GPU,
             w.navigator.gpu!==g,promise instanceof Promise,invalid,
             document.all()===document.body,document.all.item(0)===document.documentElement]
        """) == [True, True, True, True, True, "TypeError", True, True]
        assert page.evaluate("document.all(1)===document.body") == "true"
        assert page.evaluate_json("[adapter instanceof GPUAdapter, rejection]") == [
            True,
            "TypeError",
        ]


def test_class_atomic_registration_and_retirement():
    refs = []

    class Navigator(WebAPI):
        language = "fr-FR"

    class URL(WebAPI):
        def canParse(self, value):
            return True

    class Document(WebAPI):
        def __init__(self):
            refs.append(weakref.ref(self))

        def hasFocus(self):
            return self._document is self._this

    with Browser() as browser, browser.new_profile() as profile:
        api = profile.overrides
        with pytest.raises(NativeError, match="static"):
            api.register(Navigator, URL)
        api.register(Navigator, Document)
        with pytest.raises(NativeError, match="duplicate"):
            api.javascript({"Document.hasFocus": "() => false"})
        with pytest.raises(NativeError, match="Duplicate"):
            api.register(Document)
        page = profile.new_page()
        with pytest.raises(NativeError, match="before creating"):
            api.register(URL)
        assert page.evaluate_json(
            "[navigator.language,document.hasFocus(),document.hasFocus()]"
        ) == ["fr-FR", True, True]
        assert len(refs) == 1 and refs[0]() is not None
        page.set_content("<p>next</p>")
        assert page.evaluate("document.hasFocus()") == "true"
        assert len(refs) == 2 and refs[0]() is None
        page.close()
        assert refs[1]() is None
        assert browser.new_page().evaluate("navigator.language") != "fr-FR"


def test_class_result_has_a_single_page_owner():
    barrier = Barrier(2)

    class GPU(WebAPI):
        pass

    shared = GPU()

    class Navigator(WebAPI):
        @property
        def gpu(self):
            barrier.wait(timeout=3)
            return shared

    with Browser() as browser, browser.new_profile() as profile, ThreadPoolExecutor(2) as pool:
        profile.overrides.register(GPU, Navigator)
        pages = [profile.new_page(), profile.new_page()]
        for page in pages:
            page.set_content("", url="https://example.test/")
        results = list(
            pool.map(
                lambda page: page.evaluate("""
            (()=>{try{return navigator.gpu instanceof GPU ? 'bound' : 'invalid'}
            catch(e){return /Web API instance/.test(e.message) ? 'busy' : e.message}})()
        """),
                pages,
            )
        )
        assert sorted(results) == ["bound", "busy"]


def test_extension_finalizer_can_close_ancestors():
    # A regression deadlocks the calling thread. Bound the isolated interpreter.
    subprocess.run(
        [
            sys.executable,
            "-I",
            "-c",
            """
import gc, weakref
from pyv8c import Browser, WebAPI

browser = Browser()
profile = browser.new_profile()
released = []
class Document(WebAPI):
    def hasFocus(self):
        return True
    def __del__(self):
        profile.close()
        browser.close()
        released.append(True)

profile.overrides.register(Document)
ref = weakref.ref(Document)
del Document
page = profile.new_page()
assert page.evaluate('document.hasFocus()') == 'true'
browser.close()
gc.collect()
assert released == [True] and ref() is None
""",
        ],
        check=True,
        timeout=10,
    )
