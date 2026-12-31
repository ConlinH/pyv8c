"""Run with each clean interpreter after installing the isolated wheel."""

import asyncio
import gc
import json
import sys
import sysconfig
import tempfile
import threading
import weakref
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from pyv8c import Browser, LogConfig, NativeError, Response, WebAPI, _pyv8c
from pyv8c.async_api import Browser as AsyncBrowser


def check_sync():
    root = Path(__file__).resolve().parents[2]
    with tempfile.TemporaryDirectory() as tmp:
        invalid = Path(tmp) / "invalid.zip"
        invalid.write_bytes(b"not a zip")
        try:
            Browser(idl_path=invalid)
        except NativeError:
            pass
        else:
            raise AssertionError("Invalid IDL was accepted")
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "copy.zip"
        path.write_bytes((root / "idls/145.0.7632.162.zip").read_bytes())
        with Browser(idl_path=path) as frozen:
            path.write_bytes(b"changed after construction")
            assert frozen.new_page().evaluate("1+1") == "2"
    with Browser() as modern, Browser(idl_path=root / "idls/145.0.7632.162.zip") as old:
        assert modern.idl_version == "154.0.8030.0"
        assert old.idl_version == "145.0.7632.162"
        first = modern.new_profile(environment={"navigator": {"language": "de-DE"}})
        second = modern.new_profile()
        a, b, c = first.new_page(), second.new_page(), old.new_page()
        assert a.evaluate("1+1") == "2"
        op = a.submit("6*7")
        assert op.result() == "42" and op.result(timeout=0) == "42"
        running = a.submit("while(true){}", timeout=None)
        try:
            running.result(timeout=0.01)
        except TimeoutError:
            pass
        else:
            raise AssertionError("waiter budget ignored")
        running.cancel()
        try:
            running.result(timeout=1)
        except NativeError:
            pass
        else:
            raise AssertionError("cancelled script unexpectedly succeeded")
        for page in (a, c):
            assert (
                page.evaluate(
                    """(() => {
                    const el = document.body, fail = {toString() { throw 42; }};
                    const typeError = f => { try { f(); } catch (e) { return e instanceof TypeError; } };
                    if (!typeError(() => el.setAttribute(fail)) ||
                        !typeError(() => el.getAttribute.call({}, fail)) ||
                        !typeError(() => el.contains(Object.create(Node.prototype))) ||
                        !typeError(() => el.contains()) || !typeError(() => el.getRootNode(1))) return false;
                    el.setAttribute('data-text', 'ok', fail);
                    const e = new DOMException('missing', 'NotFoundError');
                    return el.getAttribute('data-text') === 'ok' && !el.contains(undefined) &&
                        e instanceof Error && e instanceof DOMException && e.code === 8 &&
                        e.message === 'missing' && e.name === 'NotFoundError';
                })()"""
                )
                == "true"
            )
        assert a.evaluate("window") == "[object Window]"
        assert a.evaluate("window === globalThis") == "true"
        assert a.evaluate("navigator.language") == "de-DE"
        assert b.evaluate("navigator.language") == modern.environment["navigator"]["language"]
        with ThreadPoolExecutor(max_workers=3) as workers:
            values = workers.map(
                lambda p: p.evaluate("globalThis.value = (globalThis.value || 0) + 1"), (a, b, c)
            )
            assert list(values) == ["1", "1", "1"]
        assert a.evaluate("++value") == "2"
        assert b.evaluate("value") == "1"
        try:
            a.evaluate("while (true) {}", timeout=0.05)
        except TimeoutError:
            pass
        else:
            raise AssertionError("infinite script ignored its budget")
        assert a.evaluate("1 + 2") == "3"
        first.close()
        try:
            a.evaluate("1")
        except NativeError:
            pass
        else:
            raise AssertionError("profile close retained page")
        assert b.evaluate("value") == "1"
        assert c.evaluate("value") == "1"
        try:
            a.evaluate("1\0+2")
        except ValueError:
            pass
        else:
            raise AssertionError("NUL source must be rejected before V8 execution")


def check_evaluate_contracts():
    with Browser() as browser:
        page, other = browser.new_page(), browser.new_page()
        source = "globalThis.effects = (globalThis.effects || 0) + 1; Promise.resolve().then(() => effects++); effects"
        for i in range(4):
            assert page.evaluate(source) == str(1 + i * 2)
        assert page.evaluate("effects") == "8"
        assert other.evaluate("typeof effects") == "undefined"
        lexical = "let cachedLexical = 42; cachedLexical"
        assert page.evaluate(lexical) == "42"
        try:
            page.evaluate(lexical)
        except NativeError as error:
            assert "already been declared" in str(error), error
        else:
            raise AssertionError("Script reuse skipped lexical instantiation")
        assert other.evaluate(lexical) == "42"
        for name in ("first.js", "second.js", "first.js"):
            stack = page.evaluate(
                "try { throw new Error('origin'); } catch (e) { e.stack; }", filename=name
            )
            assert name in stack, stack
        for _ in range(2):
            assert page.evaluate(r"'a\0b'") == "a\0b"
            assert page.evaluate(r"'\ud800'") == "\ufffd"
            assert page.evaluate(r"'\u6c49\ud83d\ude00'") == "\u6c49\U0001f600"
            assert page.evaluate("'x'.repeat(1048576)") == "x" * 1048576
        # Exercise entry eviction and one-shot sources above the source limit.
        for i in range(80):
            assert page.evaluate(f"{i};/*{'x' * 4000}*/") == str(i)
        assert page.evaluate("1;/*" + "x" * 70000 + "*/") == "1"
        assert page.evaluate("effects") == "8"
        page.replace_document()
        assert page.evaluate(lexical) == "42"
        assert page.evaluate("typeof effects") == "undefined"

    # A queued synchronous timeout must not terminate another active ticket.
    # Closing then wakes the synchronous caller before a late callback returns.
    with Browser() as browser, ThreadPoolExecutor(max_workers=3) as pool:
        for _ in range(5):
            profile = browser.new_profile()
            entered, release = threading.Event(), threading.Event()

            class Document(WebAPI):
                def hasFocus(self):
                    entered.set()
                    assert release.wait(5)
                    return True

            profile.overrides.register(Document)

            page = profile.new_page()
            active = pool.submit(page.evaluate, "document.hasFocus()", timeout=None)
            closing = None
            try:
                assert entered.wait(3)
                expired = pool.submit(page.evaluate, "globalThis.lateRan = true", timeout=0.02)
                try:
                    expired.result(timeout=2)
                except TimeoutError:
                    assert expired.done(), "Caller remained blocked after its budget"
                else:
                    raise AssertionError("Queued script ignored its deadline")
                release.set()
                assert active.result(timeout=3) == "true"
                assert page.evaluate("typeof lateRan") == "undefined"
                entered.clear()
                release.clear()
                active = pool.submit(page.evaluate, "document.hasFocus()", timeout=None)
                assert entered.wait(3)
                closing = pool.submit(page.close)
                try:
                    active.result(timeout=3)
                except NativeError:
                    pass
                else:
                    raise AssertionError("Close reported success for interrupted evaluation")
            finally:
                release.set()
                if closing is not None:
                    closing.result(timeout=4)
            profile.close()


def check_override_contracts():
    with Browser() as browser:
        profile = browser.new_profile()
        overrides = profile.overrides
        try:
            overrides.configure(
                {"Navigator.vendor": "must roll back", "Navigator.hardwareConcurrency": -1}
            )
        except NativeError:
            pass
        else:
            raise AssertionError("Invalid environment override was accepted")
        assert (
            profile.environment["navigator"]["vendor"] == browser.environment["navigator"]["vendor"]
        )

        try:
            overrides.configure({"Navigator.languages": ["it"], "Window.navigator": None})
        except NativeError:
            pass
        else:
            raise AssertionError("Protected Window identity accepted")
        assert profile.environment == browser.environment
        language = ["fr-FR", "fr"]
        overrides.configure({"Navigator.languages": language, "NetworkInformation.rtt": 275})
        language[0] = "changed"
        assert profile.environment["navigator"]["connection"] == {
            **browser.environment["navigator"]["connection"],
            "rtt": 275,
        }
        assert profile.environment["navigator"]["language"] == "fr-FR"
        assert profile.environment["navigator"]["languages"] == ["fr-FR", "fr"]
        page = profile.new_page()
        assert page.evaluate("navigator.connection.rtt") == "275"
        assert (
            page.evaluate("navigator.language + ':' + navigator.languages.join(',')")
            == "fr-FR:fr-FR,fr"
        )
        assert (
            page.evaluate(
                "navigator.languages === navigator.languages && Object.isFrozen(navigator.languages)"
            )
            == "true"
        )
        if hasattr(_pyv8c, "Network"):
            observed = []
            profile2 = browser.new_profile(
                loader=lambda request: observed.append(request.headers) or Response(200)
            )
            profile2.overrides.configure({"Navigator.language": "de-DE"})
            page2 = profile2.new_page()
            page2.request("https://fixture.invalid/header")
            headers = dict(observed[-1])
            assert headers["accept-language"] == "de-DE"

        try:

            class Document(WebAPI):
                def notARealMethod(self):
                    return None

            with browser.new_profile() as invalid:
                invalid.overrides.register(Document)
        except NativeError:
            pass
        else:
            raise AssertionError("Unknown override was accepted")

        profile3 = browser.new_profile()

        class Document(WebAPI):
            def hasFocus(self):
                return "x" * (1024 * 1024 + 1)

        profile3.overrides.register(Document)
        try:
            profile3.new_page().evaluate("document.hasFocus()")
        except NativeError as error:
            assert "1 MiB" in str(error) or "1 MiB" in str(error.__cause__)
        else:
            raise AssertionError("Oversized override result was accepted")


def check_callbacks():
    with Browser() as browser:
        profile = browser.new_profile()
        overrides = profile.overrides
        overrides.configure({"Navigator.vendor": "local", "AudioContext.baseLatency": 0.25})

        class Document(WebAPI):
            def requestStorageAccess(self):
                return "custom"

            @property
            def title(self):
                return "示例"

            def hasFocus(self):
                page.evaluate("1")

        overrides.register(Document)

        page = profile.new_page()
        assert page.evaluate("document.title + navigator.vendor") == "示例local"
        assert "reenter" in page.evaluate("try { document.hasFocus() } catch(e) {e.message}")
        assert page.evaluate("42") == "42"
        sibling = profile.new_page()
        assert page.replace_document() == 2
        assert page.evaluate("document.title") == "示例"
        for current in (page, sibling):
            assert (
                current.evaluate("document.exitPointerLock() === undefined && document.title")
                == "示例"
            )
        assert profile.unimplemented(reset=True) == {"Document.exitPointerLock.method": 2}
        assert profile.unimplemented() == {}
        assert page.evaluate("new AudioContext().baseLatency") == "0.25"
        page.evaluate("document.requestStorageAccess().then(v => globalThis.custom = v)")
        assert page.evaluate("custom") == "custom"
        assert profile.unimplemented() == {"AudioContext.constructor": 1}

        # A registered callback may close over its page. Only Python owns that
        # cycle, so an otherwise unreferenced Profile must be collectible.
        def cycle():
            isolated = browser.new_profile()

            class Document(WebAPI):
                @property
                def title(self):
                    return "alive" if target.profile is isolated else "lost"

            isolated.overrides.register(Document)

            target = isolated.new_page()
            assert target.evaluate("document.title") == "alive"
            return weakref.ref(target)

        reference = cycle()
        gc.collect()
        assert reference() is None


def check_requests():
    calls = []

    def interceptor(request):
        calls.append(request.method)

    def loader(request):
        if request.url.endswith("/error"):
            raise RuntimeError("error from loader")
        return Response(201, request.body, (("x-test", b"one"), ("x-test", b"two")))

    with Browser() as browser:
        profile = browser.new_profile(interceptor=interceptor, loader=loader)
        page = profile.new_page()
        result = page.request("https://fixture.invalid/post", method="POST", body=b"\x00\xff")
        assert result.status == 201 and result.body == b"\x00\xff"
        assert result.headers == (("x-test", b"one"), ("x-test", b"two"))
        assert calls == ["POST"]
        payload = bytes(range(256)) * 1024
        submitted = page.submit_request("https://fixture.invalid/post", method="POST", body=payload)
        with ThreadPoolExecutor(max_workers=2) as workers:
            replies = [workers.submit(submitted.result, timeout=3) for _ in range(2)]
            for reply in replies:
                received = reply.result()
                assert received.status == result.status and received.body == payload
                assert received.headers == result.headers and received.url == result.url
        assert calls == ["POST", "POST"]
        try:
            page.request("https://fixture.invalid/error")
        except NativeError as error:
            assert "error from loader" in str(error), error
        else:
            raise AssertionError("Expected loader error")

        started = threading.Event()
        release = threading.Event()

        def slow(_request):
            started.set()
            release.wait(5)
            return Response(200, b"late")

        blocked = browser.new_profile(loader=slow).new_page()
        try:
            pending = blocked.submit_request("https://fixture.invalid/late")
            assert started.wait(3)
            blocked.close()
            try:
                pending.result(timeout=1)
            except NativeError as error:
                assert error.status == 4
            else:
                raise AssertionError("Close did not revoke a pending response")
        finally:
            release.set()

    for action in ("replace", "about-blank", "close"):
        entered = threading.Event()
        release = threading.Event()

        def late(_request):
            entered.set()
            release.wait(5)
            return Response(200, b"stale")

        with Browser() as browser:
            page = browser.new_profile(loader=late).new_page()
            pending = page.submit_request("https://fixture.invalid/document-pending")
            assert entered.wait(3)
            if action == "replace":
                page.replace_document()
            elif action == "about-blank":
                assert page.goto("about:blank") == "about:blank"
            else:
                page.close()
            try:
                pending.result(1)
            except NativeError as error:
                assert error.status == (4 if action == "close" else 11), (action, error)
            else:
                raise AssertionError(f"Old document request survived {action}")
            release.set()


def check_close():
    # Race profile reservation with close. Only pre-close pages may escape, and
    # all of them must be unusable once both callers observe close completion.
    with ThreadPoolExecutor(max_workers=3) as pool, Browser() as browser:
        for _ in range(5):
            profile = browser.new_profile()
            start = threading.Barrier(3)

            def race(fn):
                start.wait(timeout=5)
                return fn()

            create = pool.submit(race, profile.new_page)
            stops = [pool.submit(race, profile.close) for _ in range(2)]
            for stop in stops:
                stop.result(timeout=10)
            try:
                page = create.result(timeout=5)
                page.evaluate("1")
            except NativeError as error:
                assert "closed" in str(error).lower(), error
            else:
                raise AssertionError("Profile close missed a racing page")


def check_data_objects():
    with Browser() as browser:
        page = browser.new_page()
        failures = page.evaluate("""
            const kept = Uint8Array.of(42), other = new ArrayBuffer(1), marker = {};
            let reads = 0;
            function attempt(value, ...transfer) {
                try { structuredClone(value, {transfer}); }
                catch (e) { return e; }
            }
            const duplicate = attempt(null, kept.buffer, kept.buffer);
            const thrown = attempt({get x() { reads++; throw marker; }}, kept.buffer);
            const nested = attempt({get x() {
                structuredClone(other, {transfer:[other]});
                return 1;
            }}, kept.buffer, other);
            [duplicate?.name, thrown === marker, reads, nested?.name, other.byteLength, kept[0]].join()
        """)
        assert failures == "DataCloneError,true,1,DataCloneError,0,42"
        assert (
            page.evaluate("""
            const err = attempt({get a() { throw marker; }}, kept.buffer, other);
            let later = false;
            try {
                new URLSearchParams([['short'], {[Symbol.iterator]() { throw marker; }}]);
            } catch (e) { later = e === marker; }
            err === marker && kept[0] === 42 && later
        """)
            == "true"
        )

        # Snapshot just the view, mutate the source, then transfer its whole buffer.
        result = page.evaluate("""
            const url = new URL('https://example.test/'), params = url.searchParams;
            url.search = '?x=%E2%82%AC';
            params.append('x', 'a b');
            const raw = new TextEncoder().encode('[' + params.get('x') + ']');
            const view = new DataView(raw.buffer, 1, 3);
            const blob = new Blob([view]), file = new File([blob], 'euro', {lastModified:17});
            raw.set([65, 66, 67], 1);
            const copy = structuredClone({raw, view, blob, file, alias:file}, {transfer:[raw.buffer]});
            const fileLog = [];
            copy.file.text().then(text => fileLog.push(text));
            Promise.resolve().then(() => fileLog.push(1)).then(() => fileLog.push(2));
            [url.search, raw.byteLength, copy.raw.buffer === copy.view.buffer,
             new TextDecoder().decode(copy.view), copy.blob !== blob, copy.file !== file,
             Object.getPrototypeOf(copy.blob) === Blob.prototype,
             Object.getPrototypeOf(copy.file) === File.prototype, copy.alias === copy.file,
             copy.file.name, copy.file.lastModified].join()
        """)
        assert result == "?x=%E2%82%AC&x=a+b,0,true,ABC,true,true,true,true,true,euro,17"
        assert page.evaluate("fileLog.join()") == "1,2,€"

        profile = browser.new_profile()

        class Blob(WebAPI):
            def text(self):
                return "override"

            def bytes(self):
                raise ValueError("rejection")

        profile.overrides.register(Blob)

        page = profile.new_page()
        assert (
            page.evaluate("""
            const value = new Blob().text();
            value instanceof Promise && !!value.then(v => globalThis.resolved = v)
        """)
            == "true"
        )
        assert page.evaluate("resolved") == "override"
        page.evaluate("new Blob().bytes().catch(e => globalThis.rejected = e.message)")
        assert "rejection" in page.evaluate("rejected")


def check_dom_events():
    with Browser() as browser:
        profile = browser.new_profile()
        queued, stale = threading.Event(), threading.Event()

        class Document(WebAPI):
            @property
            def title(self):
                queued.set()
                return ""

            def hasFocus(self):
                stale.set()
                return False

        profile.overrides.register(Document)

        page = profile.new_page()
        sync = page.evaluate("""
            const left = document.createElement('div'), right = document.createElement('div');
            const leaf = left.appendChild(document.createElement('span')), log = globalThis.eventLog = [];
            document.body.append(left, right);
            const observer = new MutationObserver(records => {
                for (const r of records) {
                    if (r.target === left && r.removedNodes[0] === leaf) log.push('remove');
                    if (r.target === right && r.addedNodes[0] === leaf) log.push('insert');
                }
            });
            observer.observe(document.body, {childList:true, subtree:true});
            left.addEventListener('move', () => { log.push('capture'); right.appendChild(leaf); }, true);
            leaf.addEventListener('move', () => log.push('target'));
            left.addEventListener('move', () => log.push('left'));
            right.addEventListener('move', () => log.push('right'));
            Promise.resolve().then(() => log.push('promise'));
            leaf.dispatchEvent(new Event('move', {bubbles:true}));
            leaf.dispatchEvent(new Event('move', {bubbles:true}));
            queueMicrotask(() => log.push('microtask'));
            log.join()
        """)
        assert sync == "capture,target,left,target,right"
        assert page.evaluate("eventLog.join()") == sync + ",promise,remove,insert,microtask"

        # The first mutation queues one notification for the entire frame tree.
        page.evaluate("""
            const frame = document.body.appendChild(document.createElement('iframe'));
            const child = frame.contentWindow, childBody = child.document.body, changes = [];
            const watch = (owner, node, label) => {
                const mo = new owner.MutationObserver(rs => {
                    if (!(rs instanceof Array)) throw Error('wrong callback Realm');
                    for (const r of rs) changes.push(label + ':' + r.attributeName);
                });
                mo.observe(node, {attributes:true});
            };
            watch(window, left, 'parent');
            watch(child, childBody, 'child');
            left.id = 'before';
            Promise.resolve().then(() => changes.push('promise'));
            childBody.id = 'before';
        """)
        assert page.evaluate("changes.join()") == "parent:id,child:id,promise"

        # Cancelling a running microtask discards its V8 queue. All observers
        # sharing that queue must receive the next batch without stale records.
        interrupted = page.submit("""
            queueMicrotask(() => { document.title; while (true) {} });
            const attrObserver = new MutationObserver(rs => eventLog.push(...rs.map(r => r.attributeName)));
            attrObserver.observe(left, {attributes:true});
            left.id = "interrupted";
            childBody.id = 'interrupted';
        """)
        assert queued.wait(3)
        interrupted.cancel()
        page.evaluate("left.className = childBody.className = 'recovered'")
        assert page.evaluate("eventLog.slice(-2).join()") == "microtask,class"
        assert (
            page.evaluate("changes.join()") == "parent:id,child:id,promise,parent:class,child:class"
        )

        # Stop JS after queuing a record but before the microtask checkpoint.
        for close in (False, True):
            queued.clear()
            pending = page.submit("""
                const old = document;
                const waiting = new MutationObserver(() => old.hasFocus());
                waiting.observe(old.body, {attributes:true});
                old.body.setAttribute('id', 'changed');
                new Blob(['stale']).text().then(() => old.hasFocus());
                old.title;
                while (true) {}
            """)
            assert queued.wait(3)
            if close:
                page.close()
            else:
                pending.cancel()
                page.goto("about:blank")
                assert page.evaluate("document.body.id") == ""
            assert not stale.is_set()


def check_timers():
    with Browser() as browser:
        profile = browser.new_profile()
        tick = threading.Event()
        calls = []

        class Document(WebAPI):
            def hasFocus(self):
                calls.append(1)
                tick.set()
                return True

        profile.overrides.register(Document)

        page = profile.new_page()
        origin = float(
            page.evaluate("""
            const p = performance;
            setInterval(() => document.hasFocus(), 2);
            p.timeOrigin
        """)
        )
        assert tick.wait(3)  # No evaluate loop to drive the owner.
        assert page.replace_document() == 2
        before = len(calls)
        tick.clear()
        assert float(page.evaluate("performance.timeOrigin")) > origin
        page.evaluate("""
            const order = [];
            const id = setInterval(() => {
                order.push("timer");
                Promise.resolve().then(() => {
                    order.push("promise");
                    clearTimeout(id);
                    queueMicrotask(() => order.push("micro"));
                });
            }, 0);
            setTimeout(() => document.hasFocus(), 25);
        """)
        assert tick.wait(3)
        assert page.evaluate("order.join()") == "timer,promise,micro"
        assert len(calls) == before + 1  # No old interval or extra tick.
        tick.clear()
        page.evaluate("""
            setTimeout(() => document.hasFocus(), 2 ** 30);
            setTimeout(() => { document.hasFocus(); while (true) {} }, 0);
        """)
        assert tick.wait(3)
        page.close()  # Interrupt the active callback and drop the far deadline.
        assert profile.new_page().evaluate("1 + 1") == "2"
        assert len(calls) == before + 2


def check_messaging():
    completed = threading.Event()
    calls = 0

    with Browser() as browser:
        profile = browser.new_profile()

        class Document(WebAPI):
            @property
            def title(self):
                nonlocal calls
                calls += 1
                completed.set()
                return ""

        profile.overrides.register(Document)

        page = profile.new_page()
        result = page.evaluate("""
            const channel = new MessageChannel(), received = globalThis.received = [];
            globalThis.messageTrusted = [];
            const old = channel.port2;
            const moved = structuredClone(old, {transfer:[old]});
            let oldUsable = true;
            try { old.start(); old.postMessage('detached'); old.close(); }
            catch (_) { oldUsable = false; }
            channel.port1.onmessage = event => {
                received.push(event.data);
                messageTrusted.push(event.isTrusted);
                if (received.length === 2) document.title;
            };
            moved.postMessage(1); moved.postMessage(2);
            JSON.stringify({oldUsable, brand: old instanceof MessagePort, received});
        """)
        assert completed.wait(3), "MessagePort messages did not wake the owner"
        # Read the synchronous result via a global since evaluate itself returns
        # only once the script's microtask checkpoint has completed.
        snapshot = json.loads(result)
        assert snapshot["oldUsable"] and snapshot["brand"]
        assert json.loads(page.evaluate("JSON.stringify(received)")) == [1, 2]
        trusted = json.loads(page.evaluate("JSON.stringify(messageTrusted)"))
        assert trusted == [True, True], trusted
        assert calls == 1
        completed.clear()
        assert (
            page.evaluate("""
            const events = [], order = [], test = new MessageChannel();
            function save(e) { events.push(e); if (events.length === 2) document.title; }
            test.port1.onmessage = e => order.push('stale');
            test.port2.postMessage('port');
            const active = structuredClone(test.port1, {transfer:[test.port1]});
            active.onmessage = save;
            addEventListener('message', e => {
                order.push('A'); Promise.resolve().then(() => order.push('microtask'));
            });
            addEventListener('message', e => { order.push('B'); save(e); });
            postMessage('window', '*');
            const closed = new MessageChannel().port1;
            closed.close();
            if (!(structuredClone(closed, {transfer:[closed]}) instanceof MessagePort)) throw Error();
            const pair = [1,2], signal = AbortSignal.abort(pair);
            signal.reason === pair && new CustomEvent('x',{detail:pair}).detail === pair
        """)
            == "true"
        )
        assert completed.wait(3)
        assert (
            page.evaluate("""
            order.join() === 'A,microtask,B' && events.map(e => e.data).sort().join() === 'port,window'
                && events.find(e => e.data === 'port').origin === ''
                && events.every(e => Object.isFrozen(e.ports) && (e.source === window) === (e.data === 'window'))
        """)
            == "true"
        )

        if not hasattr(_pyv8c, "Network"):
            return

        requests = []

        def load(request):
            requests.append((request.url, dict(request.headers).get("cookie")))
            if request.url.endswith("/worker.js"):
                return Response(
                    200,
                    b"onmessage=e=>postMessage({value:e.data,origin:e.origin,sourceIsNull:e.source===null})",
                    (("content-type", b"text/javascript"),),
                )
            if request.url.endswith("/missing.js"):
                return Response(
                    404,
                    b"",
                    (("content-type", b"text/javascript"),),
                )
            return Response(
                200,
                b"<title>messaging</title>",
                (("set-cookie", b"sid=present; Path=/"),),
            )

        # Use a fresh Profile so the loader observes both worker script requests.
        profile.close()
        profile = browser.new_profile(loader=load)

        class Document(WebAPI):
            @property
            def title(self):
                completed.set()
                return ""

        profile.overrides.register(Document)

        page = profile.new_page()
        page.goto("https://fixture.invalid/start")
        for credentials in ("omit", "same-origin"):
            completed.clear()
            page.evaluate(
                """
                {
                const worker = new Worker('/worker.js', {credentials:arguments[0]});
                worker.onmessage = event => {
                    globalThis.workerResult = [event.origin, event.data.origin,
                        event.data.value, event.source === worker, event.source === null, event.isTrusted,
                        event.data.sourceIsNull];
                    document.title;
                };
                worker.onerror = event => {
                    globalThis.workerError = [event.type, event.isTrusted];
                    document.title;
                };
                worker.postMessage('ping');
                }
                """.replace("arguments[0]", json.dumps(credentials))
            )
            woke = completed.wait(3)
            observed = page.evaluate("JSON.stringify([typeof workerResult, typeof workerError])")
            assert woke, f"Worker message did not wake the owner: {requests}, {observed}"
            assert json.loads(page.evaluate("JSON.stringify(workerResult)")) == [
                "https://fixture.invalid",
                "https://fixture.invalid",
                "ping",
                False,
                True,
                True,
                True,
            ]

        completed.clear()
        page.evaluate("""
            const failed = new Worker('/missing.js');
            failed.onerror = event => {
                globalThis.workerFailure = [event.type, event.isTrusted, event.target === failed,
                    event instanceof Event, event instanceof ErrorEvent];
                document.title;
            };
        """)
        assert completed.wait(3), "Worker error did not wake the owner"
        assert json.loads(page.evaluate("JSON.stringify(workerFailure)")) == [
            "error",
            True,
            True,
            True,
            False,
        ]
        worker_requests = [item for item in requests if item[0].endswith("/worker.js")]
        assert len(worker_requests) == 2, worker_requests
        assert worker_requests[0][1] is None, worker_requests
        assert worker_requests[1][1] == "sid=present", worker_requests


def check_stylesheets():
    requests = []

    def load(request):
        requests.append(request.url)
        if request.url.endswith("/cross.css"):
            return Response(
                200,
                b"#target { color: rgb(12, 34, 56); }",
                (("content-type", b"text/css"),),
            )
        return Response(
            200,
            b"<!doctype html><link rel='stylesheet' href='https://cdn.fixture.invalid/cross.css'>"
            b"<div id='target'>styled</div>",
            (("content-type", b"text/html"),),
        )

    with Browser() as browser:
        page = browser.new_profile(loader=load).new_page()
        page.goto("https://fixture.invalid/page")
        result = json.loads(
            page.evaluate("""JSON.stringify((() => {
            const link = document.querySelector('link');
            let rules;
            try { rules = link.sheet.cssRules.length; } catch (error) { rules = error.name; }
            return [getComputedStyle(document.getElementById('target')).color, rules];
        })())""")
        )
        assert result == ["rgb(12, 34, 56)", "SecurityError"], (result, requests)
        assert "https://cdn.fixture.invalid/cross.css" in requests, requests


def check_navigation():
    started = threading.Event()
    redirect = threading.Event()
    finish = threading.Event()
    requests = []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            requests.append(
                (self.path, self.headers.get("Cookie"), self.headers.get("Accept-Language"))
            )
            if self.path == "/start":
                started.set()
                if not redirect.wait(5):
                    return
                self.send_response(302)
                self.send_header("Location", "/page")
                self.send_header("Set-Cookie", "seen=1; Path=/")
                self.end_headers()
                return
            if self.path == "/pending":
                started.set()
                finish.wait(8)
                return
            if self.path == "/page":
                body = b"""<title>Result</title><script>
                    window.trace=[document.readyState];
                    document.addEventListener('readystatechange',()=>trace.push(document.readyState));
                    document.addEventListener('DOMContentLoaded',()=>{
                        trace.push('dcl');
                        Promise.resolve().then(()=>trace.push('between'));
                    });
                    document.addEventListener('DOMContentLoaded',()=>trace.push('next'));
                    window.addEventListener('load',()=>trace.push('load'));
                    Promise.resolve().then(()=>trace.push('micro'));
                    ({toString(){trace.push('coerced')}})
                </script><script src="/external.js" defer></script>
                <script>trace.push('inline')</script>"""
            elif self.path == "/fallback":
                body = (
                    b"<script nomodule>document.title = 'classic fallback'</script>"
                    b"<script type='module'>document.title = 'module'</script>"
                )
            elif self.path == "/external.js":
                body = b"trace.push('defer');window.seenByScript=document.cookie"
            else:
                self.send_error(404)
                return
            self.send_response(200)
            if self.path == "/external.js" and self.headers.get("Cookie") == "seen=1":
                self.send_header("Set-Cookie", "seen=2; Path=/")
                self.send_header("Set-Cookie", "hidden=3; Path=/; HttpOnly")
            if self.path == "/fallback":
                self.send_header("Set-Cookie", "seen=4; Path=/")
            self.send_header(
                "Content-Type",
                "text/html" if self.path in ("/page", "/fallback") else "text/javascript",
            )
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        base = f"http://127.0.0.1:{server.server_port}"
        try:
            with Browser(environment={"navigator": {"language": "fr"}}) as browser:
                profile = browser.new_profile()

                class Document(WebAPI):
                    def hasFocus(self):
                        redirect.set()
                        return True

                profile.overrides.register(Document)

                page = profile.new_page()
                assert json.loads(
                    page.evaluate("""JSON.stringify((() => {
                    const initial = document.createElement('script');
                    const attribute = document.createElement('script');
                    attribute.setAttribute('async', '');
                    attribute.removeAttribute('async');
                    const property = document.createElement('script');
                    property.async = false;
                    property.setAttribute('async', '');
                    property.removeAttribute('async');
                    return [initial.async, attribute.async, property.async];
                })())""")
                ) == [True, False, False]
                assert (
                    page.evaluate("""(() => {
                  const node = document.createElement('p'), live = document.body.children;
                  node.id = 'old-node';
                  node.append('a', new Text('b'));
                  document.body.append(node);
                  window.old = document.querySelectorAll('body > #old-node');
                  node.remove();
                  if (live.length || old[0] !== node || node.textContent !== 'ab') return false;
                  document.body.append(node);
                  return live[0] === node && node.closest('body') === document.body;
                })()""")
                    == "true"
                )
                # The old document stays active until commit. Its timer releases
                # the redirect, so the next time origin must include that delay.
                with ThreadPoolExecutor(max_workers=1) as workers:
                    pending = workers.submit(page.goto, base + "/start", 6)
                    assert started.wait(3)
                    page.evaluate("setTimeout(() => document.hasFocus(), 30)")
                    assert pending.result(timeout=5) == base + "/page"
                assert float(page.evaluate("performance.now()")) >= 29
                assert (
                    page.evaluate(
                        "typeof old === 'undefined' && !document.querySelector('#old-node')"
                    )
                    == "true"
                )
                assert page.evaluate("document.title") == "Result"
                assert page.evaluate("seenByScript") == "seen=2"
                assert page.evaluate("document.cookie") == "seen=2"
                order = page.evaluate("trace.join()")
                assert order == (
                    "loading,micro,inline,interactive,defer,dcl,between,next,complete,load"
                ), order
                assert requests[1:] == [
                    ("/page", "seen=1", "fr"),
                    ("/external.js", "seen=1", "fr"),
                ], requests
                peer = profile.new_page()
                assert peer.goto(base + "/fallback") == base + "/fallback"
                assert peer.evaluate("document.title") == "module"
                assert page.evaluate("document.cookie") == "seen=4"
                peer.close()
                isolated = browser.new_profile().new_page()
                isolated.goto(base + "/page")
                assert isolated.evaluate("document.cookie") == ""
                with ThreadPoolExecutor(max_workers=1) as workers:
                    for cancel in (lambda: page.goto(base + "/page"), page.close):
                        started.clear()
                        wait = workers.submit(page.goto, base + "/pending", 6)
                        assert started.wait(3)
                        assert page.evaluate("42", timeout=1) == "42"
                        cancel()
                        try:
                            wait.result(timeout=2)
                        except NativeError:
                            pass
                        else:
                            raise AssertionError("Pending navigation reported success")
        finally:
            redirect.set()
            finish.set()
            server.shutdown()
            thread.join()


def check_logging():
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        text_path = root / "text.log"
        json_path = root / "events.jsonl"
        with Browser(log=LogConfig(output=text_path, level="INFO")) as browser:
            assert browser.logs is not None
            stats = browser.logs.stats()
            assert stats.state == "open"
            first = browser.logs.write(
                "app.started", message="runtime ready", level="INFO", fields={"pages": 2}
            )
            assert first.publish_sequence == 1
            assert browser.logs.flush() == first.publish_sequence
            stats = browser.logs.stats()
            assert stats.published == stats.written == stats.durable == 1
            assert stats.pending_records == 0
        text = text_path.read_text(encoding="utf-8")
        assert " | INFO     | Thread-" in text
        assert " | app | __main__:check_logging:" in text
        assert text.endswith(" | runtime ready pages=2\n")
        with Browser(log=LogConfig(output=root / "stub.log", level="TRACE")) as browser:
            page = browser.new_page()
            page.evaluate("try { new AudioContext() } catch {}")
            assert browser.logs.flush() >= 1
        stub_text = (root / "stub.log").read_text(encoding="utf-8")
        assert " | WARNING  | Thread-" in stub_text
        assert " | web_api | pyv8c.bindings:unimplemented:- | AudioContext.constructor" in stub_text
        assert "AudioContext.constructor" in stub_text
        with Browser(log=LogConfig(output=json_path, format="jsonl")) as browser:
            assert browser.logs is not None
            browser.logs.write("app.json", fields={"ok": True})
        records = [json.loads(line) for line in json_path.read_text(encoding="utf-8").splitlines()]
        assert len(records) == 1 and records[0]["name"] == "app.json"
        assert records[0]["fields"] == {"ok": True}

        normal_path = root / "normal" / "published.log"
        normal_path.parent.mkdir()
        with Browser(log=LogConfig(output=normal_path, level="INFO")) as browser:
            for value in range(512):
                browser.logs.write("app.before_close", fields={"value": value})
            assert browser.logs.flush() == 512
        lines = normal_path.read_text(encoding="utf-8").splitlines()
        assert len(lines) == 512


async def check_async():
    loop = asyncio.get_running_loop()
    loop.set_default_executor(ThreadPoolExecutor(max_workers=1))
    async with AsyncBrowser() as browser:
        profile = await browser.new_profile()
        page = await profile.new_page()
        assert await page.evaluate("1 + 1") == "2"
        await page.evaluate("document.exitPointerLock()")
        assert await profile.unimplemented(reset=True) == {"Document.exitPointerLock.method": 1}
        assert await profile.unimplemented() == {}
        if hasattr(_pyv8c, "Network"):
            new = await browser.new_profile(loader=lambda _: Response(200, b"loaded"))
            active = await new.new_page()
        started = asyncio.Event()
        release = threading.Event()

        def block():
            loop.call_soon_threadsafe(started.set)
            release.wait(8)

        occupying = loop.run_in_executor(None, block)
        await started.wait()
        try:
            assert await asyncio.wait_for(page.evaluate("2+3"), timeout=3) == "5"
            if hasattr(_pyv8c, "Network"):
                assert (
                    await asyncio.wait_for(active.request("https://fixture.invalid/"), timeout=3)
                ).body == b"loaded"
                assert (
                    await asyncio.wait_for(active.goto("about:blank"), timeout=3) == "about:blank"
                )
            abandoned = asyncio.create_task(page.close())
            abandoned.cancel()
            await asyncio.wait_for(page.close(), timeout=3)
        finally:
            release.set()
            await occupying

    if hasattr(_pyv8c, "Network"):
        # A waiter is cancelled after registration but before native completion.
        with Browser() as sync_browser:
            entered = asyncio.Event()
            unblock = threading.Event()
            profile = sync_browser.new_profile()

            class Document(WebAPI):
                def hasFocus(self):
                    loop.call_soon_threadsafe(entered.set)
                    unblock.wait(5)
                    return True

            profile.overrides.register(Document)

            shared = profile.new_page().submit("document.hasFocus()")
            skipped = asyncio.create_task(shared.wait())
            try:
                await asyncio.wait_for(entered.wait(), timeout=3)
                skipped.cancel()
                await asyncio.gather(skipped, return_exceptions=True)
                assert skipped.cancelled()
            finally:
                unblock.set()
            assert await asyncio.gather(shared.wait(), shared.wait()) == ["true", "true"]

    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "async.log"
        async with AsyncBrowser(log=LogConfig(output=path)) as browser:
            assert browser.logs is not None
            receipt = await browser.logs.write("async.finished", fields={"ok": True})
            assert await browser.logs.flush() == receipt.publish_sequence
        assert "async.finished" in path.read_text(encoding="utf-8")


if __name__ == "__main__":
    if len(sys.argv) > 1:
        assert sys.implementation.name == "cpython" and not sysconfig.get_config_var(
            "Py_GIL_DISABLED"
        )
        assert "%d%d" % sys.version_info[:2] == sys.argv[1]
        assert hasattr(_pyv8c, "Network") == (sys.argv[2] == "navigation")
    check_sync()
    check_evaluate_contracts()
    check_override_contracts()
    check_close()
    check_data_objects()
    if hasattr(_pyv8c, "Network"):
        check_callbacks()
        check_requests()
        check_navigation()
        check_stylesheets()
        check_dom_events()
        check_timers()
    check_messaging()
    check_logging()
    asyncio.run(check_async())
    print(sys.version, "abi3 OK")
