"""Run the same behavioral checks used by the installed wheel verifier."""

import asyncio
import json
import threading
import time
from concurrent.futures import ThreadPoolExecutor

import pytest

from pyv8c import Browser, NativeError, Response
from pyv8c.async_api import Browser as AsyncBrowser
from src.tests import wheel

test_isolation = wheel.check_sync
test_evaluate_contracts = wheel.check_evaluate_contracts
test_overrides = wheel.check_override_contracts
test_close_races = wheel.check_close
test_callbacks = wheel.check_callbacks
test_requests = wheel.check_requests
test_navigation = wheel.check_navigation
test_data_objects = wheel.check_data_objects
test_dom_events = wheel.check_dom_events
test_timers = wheel.check_timers
test_messaging = wheel.check_messaging
test_stylesheets = wheel.check_stylesheets


def test_navigator_profile_environment():
    mime = {"type": "application/example", "suffixes": "ex"}
    plugins = [
        {"name": "Reader", "mime_types": [mime]},
        {"name": "备用", "mime_types": [mime, {"type": "text/example"}]},
    ]
    defaults = {
        "navigator": {
            "plugins": plugins,
            "connection": {"rtt": 150, "downlink": 0.4, "effective_type": "2g", "save_data": True},
            "battery": {"charging": False, "charging_time": None, "discharging_time": 600},
        }
    }
    with Browser(environment=defaults) as browser:
        with pytest.raises(NativeError, match="duplicate"):
            browser.new_profile(environment={"navigator": {"plugins": plugins * 2}})
        with pytest.raises(NativeError, match="duplicate"):
            browser.new_profile(
                environment={"navigator": {"plugins": [{"name": "X", "mime_types": [mime, mime]}]}}
            )
        with pytest.raises(NativeError, match=r"navigator\.battery\.level"):
            browser.new_profile(environment={"navigator": {"battery": {"level": 2}}})
        with pytest.raises(NativeError, match=r"navigator\.connection"):
            browser.new_profile(environment={"navigator": {"connection": None}})
        base = browser.new_page()
        profile = browser.new_profile(
            environment={
                "navigator": {
                    "plugins": [],
                    "connection": {"rtt": 320},
                    "battery": {"level": 0.35},
                },
                "window": {"inner_width": 960, "inner_height": 640, "device_pixel_ratio": 1.5},
                "screen": {"width": 1920},
            }
        )
        assert base.evaluate("navigator.connection.rtt") == "150"
        page = profile.new_page()
        assert page.evaluate_json("[innerWidth, innerHeight, devicePixelRatio, screen.width]") == [
            960,
            640,
            1.5,
            1920,
        ]
        page.set_content("<body></body>", url="https://fixture.invalid/")
        assert page.evaluate_json(
            "[...navigator.plugins, ...navigator.mimeTypes, navigator.pdfViewerEnabled]"
        ) == [False]
        assert page.evaluate_json("""(() => {
            const c = navigator.connection;
            return [c.rtt, c.downlink, c.effectiveType, c.saveData];
        })()""") == [320, 0.4, "2g", True]
        page.evaluate("""navigator.getBattery().then(b => globalThis.batteryState = [
            b instanceof BatteryManager, b.charging, b.level, b.chargingTime === Infinity,
            b.dischargingTime]); void 0""")
        assert page.evaluate_json("batteryState") == [True, False, 0.35, True, 600]
        assert base.evaluate_json("""(() => {
            const m = navigator.mimeTypes, p = navigator.plugins;
            return [[...p].map(x => x.name), [...m].map(x => x.type), m[0].enabledPlugin === p.Reader,
                m[1].enabledPlugin === p['备用'], p[1][0].enabledPlugin === p[1], m[0].suffixes,
                navigator.pdfViewerEnabled];
        })()""") == [
            ["Reader", "备用"],
            ["application/example", "text/example"],
            True,
            True,
            True,
            "ex",
            False,
        ]


def test_resource_handoff_keeps_clone_bytes_and_headers_after_consumption():
    completed = threading.Event()
    payload = bytes([0, 1, 128, 255]) * (256 * 1024)

    def loader(request):
        if request.url.endswith("/bytes"):
            return Response(201, payload, (("x-byte", bytes([255])),))
        return Response(200, b"<body>ready</body>")

    with Browser() as browser:
        profile = browser.new_profile(loader=loader)

        @profile.web_api_overrides.method("Document", "hasFocus")
        def finish():
            completed.set()
            return True

        page = profile.new_page()
        for _ in range(3):
            page.goto("https://fixture.invalid/start")
            completed.clear()
            page.evaluate("""
                fetch('/bytes').then(async response => {
                    const clone = response.clone();
                    const writable = new Uint8Array(await response.arrayBuffer());
                    writable[0] = 77;
                    const original = new Uint8Array(await clone.arrayBuffer());
                    globalThis.handoff = [response.status, response.headers.get('x-byte'),
                        original.byteLength, original[0], original[2], original[original.length - 1],
                        response.bodyUsed, clone.bodyUsed].join('|');
                    document.hasFocus();
                });
            """)
            assert completed.wait(3)
            assert page.evaluate("handoff") == "201|ÿ|1048576|0|128|255|true|true"


def test_close_retries_failed_child_and_rejects_new_work():
    async def scenario():
        browser = AsyncBrowser()
        page = await browser.new_page()
        other = await browser.new_page()
        close = page._native.close
        attempts = 0

        def fail_once():
            nonlocal attempts
            attempts += 1
            if attempts == 1:
                raise NativeError("join failed")
            close()

        page._native.close = fail_once
        assert not browser.closed and not page.profile.closed and not page.closed
        with pytest.raises(NativeError, match="join failed"):
            await browser.close()
        assert not browser.closed and not page.profile.closed and not page.closed
        with pytest.raises(NativeError, match="closed"):
            await page.profile.new_page()
        with pytest.raises(NativeError, match="closed"):
            await other.evaluate("1")
        await asyncio.gather(browser.close(), browser.close())
        assert attempts == 2
        assert browser.closed and page.profile.closed and page.closed and other.closed

    asyncio.run(scenario())

    # Trace startup takes Browser state while new_page owns Profile state.
    # Closing must release Browser state before waiting for that Profile.
    with Browser() as browser, ThreadPoolExecutor(max_workers=2) as pool:
        profile = browser.new_profile()
        entered, release, closing = threading.Event(), threading.Event(), threading.Event()
        ensure = browser._ensure_trace_logging
        close = profile.close

        def start_trace():
            entered.set()
            assert release.wait(3)
            ensure()

        def close_profile():
            closing.set()
            close()

        browser._ensure_trace_logging = start_trace
        profile.close = close_profile
        pending = pool.submit(profile.new_page, trace=True)
        try:
            assert entered.wait(3)
            shutdown = pool.submit(browser.close)
            assert closing.wait(3)
        finally:
            release.set()
        with pytest.raises(NativeError, match="closed"):
            pending.result(timeout=3)
        shutdown.result(timeout=3)


def test_transport_snapshots_and_profile_isolation(tmp_path):
    source = tmp_path / "transport.json"
    source.write_text('{"read_timeout_ms":500}')
    with Browser(transport=source) as browser:
        capabilities = browser.transport_capabilities
        assert capabilities["tls_fields"][-1] == "grease"
        assert capabilities["certificate_compression"] == ["brotli"]
        assert capabilities["alpn_protocols"] == ["h2", "http/1.1"]
        assert capabilities["alps_protocols"] == ["h2", "http/1.1"]
        assert {"mldsa44", "mldsa65", "mldsa87"} <= set(capabilities["sigalgs"])
        assert capabilities["cipher_suites"]["tls13"] == [
            "TLS_AES_128_GCM_SHA256",
            "TLS_AES_256_GCM_SHA384",
            "TLS_CHACHA20_POLY1305_SHA256",
        ]
        source.write_text('{"connect_timeout_ms":1000}')
        first = browser.new_profile(transport=source)
        source.write_text('{"tls":{"max_version":"1.3"}}')
        second = browser.new_profile(transport=source)
        assert first.transport["connect_timeout_ms"] == 1000
        assert first.transport["read_timeout_ms"] == 500
        assert second.transport["tls"]["max_version"] == "1.3"
        assert browser.new_page().profile.transport == browser.transport
        first.transport["read_timeout_ms"] = 1
        assert first.transport["read_timeout_ms"] == 500
        second.transport["tls"]["max_version"] = "1.2"
        assert second.transport["tls"]["max_version"] == "1.3"
        with pytest.raises(NativeError, match="transport.tls.verify"):
            browser.new_profile(transport={"tls": {"verify": False}})
        assert second.transport["read_timeout_ms"] == 500


def test_tls_profile_catalog_is_loaded_per_browser(tmp_path):
    profiles = tmp_path / "tls_profiles.json"
    iana = "TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256"
    canonical = "ECDHE-RSA-AES128-GCM-SHA256"
    profiles.write_text(
        json.dumps(
            {
                "schema_version": 1,
                "profiles": {
                    "local_test": {
                        "metadata": {"browser": "Fixture", "version": "1"},
                        "tls": {
                            "grease": False,
                            "curves": ["P-256"],
                            "cipher_suites": {"tls12": [iana, "AES128-SHA"]},
                            "trust_anchors": ["aa", "0011"],
                        },
                    }
                },
            }
        ),
        encoding="utf-8",
    )
    with Browser(tls_profiles_path=profiles) as custom:
        assert custom.transport_capabilities["tls_profiles"] == ["local_test"]
        caps = custom.transport_capabilities
        assert caps["tls12_iana_names"][iana] == canonical
        allowed = set(caps["cipher_suites"]["tls12"])
        assert canonical in allowed and "AES128-SHA" in allowed
        for name in caps["cipher_suites"]["tls12"]:
            selected_suite = custom.new_profile(
                transport={"tls": {"cipher_suites": {"tls12": [name]}}}
            )
            assert selected_suite.transport["tls"]["cipher_suites"]["tls12"] == [name]
        selected = {"tls_profile": "local_test"}
        snapshot = custom.new_profile(transport=selected).transport["tls"]
        assert snapshot["curves"] == ["P-256"]
        assert snapshot["cipher_suites"]["tls12"] == [canonical, "AES128-SHA"]
        assert snapshot["trust_anchors"] == ["aa", "0011"]
        order = list(reversed(caps["cipher_suites"]["tls12"]))
        override = {**selected, "tls": {"cipher_suites": {"tls12": order}}}
        with custom.new_profile(transport=override) as profile:
            assert profile.transport["tls"]["cipher_suites"]["tls12"] == order
        for names, reason in [
            ([iana, canonical], "duplicate"),
            ([canonical + ":ALL"], "unsupported"),
        ]:
            with pytest.raises(NativeError, match=reason):
                custom.new_profile(transport={"tls": {"cipher_suites": {"tls12": names}}})
        assert custom.new_profile(transport=selected).transport["tls"] == snapshot
        with pytest.raises(NativeError, match="unsupported transport.tls_profile"):
            custom.new_profile(transport={"tls_profile": "chrome154"})
    with Browser() as default:
        assert set(default.transport_capabilities["tls_profiles"]) == {
            "chrome145",
            "chrome154",
            "chrome159",
        }

    profiles.write_text(profiles.read_text().replace(iana, "UNKNOWN"), encoding="utf-8")
    with pytest.raises(NativeError, match=r"local_test.*cipher_suites.tls12\[0\].*UNKNOWN"):
        Browser(tls_profiles_path=profiles)
    profiles.write_text('{"schema_version":1,"schema_version":1,"profiles":{}}', encoding="utf-8")
    with pytest.raises(NativeError, match="invalid TLS profiles"):
        Browser(tls_profiles_path=profiles)

    async def concurrent_profiles():
        options = {"proxy": "http://127.0.0.1:1"}
        async with AsyncBrowser(transport=options) as browser:
            options.clear()
            # A local response must not contact the configured, unreachable proxy.
            profiles = await asyncio.gather(
                *(
                    browser.new_profile(
                        transport={"proxy": route}, loader=lambda _: Response(200, b"ok")
                    )
                    for route in (None, browser.transport["proxy"])
                )
            )
            assert [p.transport.get("proxy") for p in profiles] == [None, "http://127.0.0.1:1"]
            pages = await asyncio.gather(*(p.new_page() for p in profiles))
            results = await asyncio.gather(*(p.request("https://fixture.invalid/") for p in pages))
            assert [r.body for r in results] == [b"ok", b"ok"]

    asyncio.run(concurrent_profiles())


def test_transport_preset_switch_and_clear_keep_only_explicit_fields():
    tls = {"min_version": "1.3", "grease": False, "curves": ["P-256"]}
    with Browser(transport={"tls_profile": "chrome145", "tls": tls}) as browser:
        original = browser.transport
        assert original["tls"]["sigalgs"]
        assert "mldsa44" not in original["tls"]["sigalgs"]
        assert original["tls"]["certificate_compression"] == ["brotli"]
        assert original["tls"]["permute_extensions"] is True
        assert original["tls"]["alps_protocols"] == ["h2"]
        assert "trust_anchors" not in original["tls"]
        with browser.new_profile(transport={"tls": {"alpn_protocols": ["http/1.1"]}}) as h1:
            assert "alps_protocols" not in h1.transport["tls"]
            assert "alps_use_new_codepoint" not in h1.transport["tls"]
        with browser.new_profile(transport={"tls_profile": None}) as cleared:
            assert cleared.transport == {"tls": tls}

        custom = {"grease_sigalgs": True, "extension_order": ["supported_groups"]}
        with browser.new_profile(transport={"tls_profile": "chrome154", "tls": custom}) as profile:
            effective = profile.transport["tls"]
            assert effective["sigalgs"] == [
                "mldsa44",
                "mldsa65",
                "mldsa87",
                *original["tls"]["sigalgs"],
            ]
            assert not effective.get("permute_extensions")
            assert effective["trust_anchors"]
            assert effective["grease_sigalgs"] and not effective["grease"]

        reset = {
            "curves": [],
            "sigalgs": [],
            "certificate_compression": [],
            "permute_extensions": None,
        }
        switched = {"tls_profile": "chrome154", "tls": reset}
        with browser.new_profile(transport=switched) as profile:
            snapshot = profile.transport
            assert snapshot["tls_profile"] == "chrome154"
            assert snapshot["tls"]["min_version"] == "1.3"
            assert snapshot["tls"]["grease"] is False
            assert not snapshot["tls"].get("curves")
            assert not snapshot["tls"].get("sigalgs")
            assert not snapshot["tls"].get("grease_sigalgs")
            assert "certificate_compression" not in snapshot["tls"]
            assert "permute_extensions" not in snapshot["tls"]
            with pytest.raises(NativeError, match=r"transport[.]tls[.]permute_extensions"):
                browser.new_profile(transport={"tls": {**custom, "permute_extensions": True}})
            with pytest.raises(NativeError, match=r"transport[.]tls"):
                browser.new_profile(transport={"tls_profile": None, "tls": {"max_version": "1.2"}})
            assert profile.transport == snapshot
        assert browser.new_profile().transport == browser.transport == original


def test_storage_lifetimes_and_atomic_writes():
    def loader(_request):
        return Response(200, b"<!doctype html><body>")

    origin = "https://fixture.invalid/"
    with Browser() as browser:
        profile = browser.new_profile(loader=loader)
        a, b = profile.new_page(), profile.new_page()
        other = browser.new_profile(loader=loader).new_page()
        for page in [a, b, other]:
            page.goto(origin)
        result = a.evaluate(r"""
            const s = localStorage, key = '\ud800\n"';
            s[key] = '\udfff'; s.k = 1; sessionStorage.k = 2;
            const frame = document.body.appendChild(document.createElement('iframe'));
            const child = frame.contentWindow.localStorage;
            let quota, retired;
            try { s.k = 'x'.repeat(5 * 1024 * 1024) } catch (e) { quota = e.name }
            try { child.k = { toString() { frame.remove(); return 'late' } } }
            catch (e) { retired = e.name }
            JSON.stringify([quota, retired, s.k, s.getItem(key).charCodeAt(0),
                            Object.keys(s).includes(key), s.length])
        """)
        assert json.loads(result) == ["QuotaExceededError", "SecurityError", "1", 0xDFFF, True, 2]
        read = "JSON.stringify([localStorage.k, sessionStorage.k])"
        assert json.loads(b.evaluate(read)) == ["1", None]
        assert json.loads(other.evaluate(read)) == [None, None]
        with ThreadPoolExecutor(2) as pool:
            writes = [
                pool.submit(p.evaluate, f"localStorage['p{i}'] = {i}") for i, p in enumerate((a, b))
            ]
            assert [r.result(timeout=5) for r in writes] == ["0", "1"]
        a.goto("https://other.invalid/")
        assert json.loads(a.evaluate(read)) == [None, None]
        a.goto(origin + "again")
        assert json.loads(a.evaluate(read)) == ["1", "2"]
        assert a.evaluate("localStorage.p0 + localStorage.p1") == "01"
        a.close()
        b.close()
        reopened = profile.new_page()
        reopened.goto(origin)
        assert json.loads(reopened.evaluate(read)) == ["1", None]


def test_style_lifetime_after_adoption():
    with Browser() as browser:
        page = browser.new_page()
        result = page.evaluate("""
            const frame = document.body.appendChild(document.createElement('iframe'));
            const child = frame.contentDocument;
            const box = child.body.appendChild(child.createElement('div'));
            box.style = 'width: 17px';
            const inline = box.style, live = frame.contentWindow.getComputedStyle(box);
            const rects = box.getClientRects(), records = [];
            const foreign = inline instanceof frame.contentWindow.CSSStyleDeclaration &&
                !(inline instanceof CSSStyleDeclaration);
            document.body.appendChild(document.adoptNode(box));
            frame.remove();
            const observer = new MutationObserver(rs => {
                for (const r of rs) records.push([r.target === box, r.attributeName, r.oldValue]);
            });
            observer.observe(box, {attributes: true, attributeOldValue: true});
            let calls = 0, invalid, readonly;
            const value = {toString() { calls++; return '23px' }};
            try { getComputedStyle(document, value) } catch (e) { invalid = e.name }
            inline.extra = value;
            inline.width = value;
            try { live.width = '31px' } catch (e) { readonly = e.name }
            JSON.stringify({
                identity: [foreign, inline === box.style, inline.extra === value],
                conversion: [calls, invalid, readonly],
                live: [inline[0], inline.width, live.width],
                geometry: [rects[0].width, box.getBoundingClientRect().width],
            })
        """)
        assert json.loads(result) == {
            "identity": [True, True, True],
            "conversion": [1, "TypeError", "NoModificationAllowedError"],
            "live": ["width", "23px", "23px"],
            "geometry": [17, 23],
        }
        assert json.loads(page.evaluate("JSON.stringify(records)")) == [
            [True, "style", "width: 17px;"]
        ]


def test_fetch_cancellation_and_retirement():
    entered, release, returned = threading.Event(), threading.Event(), threading.Event()
    stale, delivered = threading.Event(), threading.Event()
    cookies = []

    def load(request):
        if request.url.endswith("/blocked"):
            entered.set()
            if not release.wait(5):
                raise TimeoutError("owner did not release the pending request")
            returned.set()
            return Response(200, b"late", (("set-cookie", b"late=1; Path=/"),))
        if request.url.endswith("/live"):
            cookies.append(dict(request.headers).get("cookie"))
            return Response(200, b"done")
        return Response(200, b"<title>start</title>")

    with Browser() as browser:
        profile = browser.new_profile(loader=load)

        @profile.web_api_overrides.method("Document", "hasFocus")
        def unexpected():
            stale.set()
            return False

        @profile.web_api_overrides.getter("Document", "title")
        def complete():
            delivered.set()
            return ""

        for action in ("abort", "navigate", "close"):
            for signal in entered, release, returned, delivered:
                signal.clear()
            page = profile.new_page()
            page.goto("https://fixture.invalid/start")
            try:
                page.evaluate("""
                    const control = new AbortController();
                    fetch('/blocked', { signal: control.signal }).then(
                        () => document.hasFocus(),
                        error => {
                            if (!control.signal.aborted) document.hasFocus();
                            globalThis.reason = error.name;
                        }
                    );
                """)
                assert entered.wait(3)
                assert page.evaluate("6 * 7", timeout=2) == "42"
                if action == "abort":
                    page.evaluate("control.abort()")
                    assert page.evaluate("reason") == "AbortError"
                elif action == "navigate":
                    page.goto("https://fixture.invalid/next", timeout=2)
                else:
                    page.close()
            finally:
                release.set()
            assert returned.wait(3)
            if action == "close":
                page = profile.new_page()
                page.goto("https://fixture.invalid/next")
            page.evaluate("""
                fetch('/live').then(r => r.text()).then(text => {
                    globalThis.body = text;
                    document.title;
                });
            """)
            assert delivered.wait(3)
            assert page.evaluate("body") == "done"
            assert not stale.is_set()
            page.close()
        assert cookies == [None, None, None]

        # A parent handler can still observe a child's network error during replacement.
        for signal in entered, release, returned, delivered:
            signal.clear()
        page = profile.new_page()
        page.goto("https://fixture.invalid/start")
        try:
            page.evaluate("""
                const frame = document.body.appendChild(document.createElement('iframe'));
                const old = frame.contentDocument, ErrorType = frame.contentWindow.TypeError;
                const sequence = [];
                frame.contentWindow.fetch('/blocked').then(() => document.hasFocus(), e => {
                    sequence.push(e instanceof ErrorType, frame.contentDocument === old);
                });
                frame.addEventListener('load', () => { sequence.push('load'); document.title; });
            """)
            assert entered.wait(3)
            page.evaluate(
                "frame.srcdoc = '<p>next</p>'; queueMicrotask(() => sequence.push('micro'))"
            )
            assert delivered.wait(3)
            assert page.evaluate("sequence.join()") == "micro,true,true,load"
        finally:
            release.set()
        assert returned.wait(3)
        assert not stale.is_set()
        page.close()


def test_document_resource_cancellation():
    entered, release, returned = threading.Event(), threading.Event(), threading.Event()
    stale = threading.Event()
    base = "https://fixture.invalid/"

    def load(request):
        path = request.url.removeprefix(base)
        if path in ("pending.js", "pending.html", "pending.css"):
            entered.set()
            if not release.wait(5):
                raise TimeoutError("owner did not cancel the pending document resource")
            returned.set()
            if path == "pending.css":
                return Response(200, b"body{color:red}", (("content-type", b"text/css"),))
            body = b"document.hasFocus()"
            if path.endswith(".html"):
                body = b"<script>" + body + b"</script>"
            return Response(200, body)
        return Response(
            200,
            {
                "script": b"<script src='pending.js'></script><i id='later'></i>",
                "frame": b"<iframe id='child' src='pending.html'></iframe>",
                "style": (
                    b"<link id='child' rel='stylesheet' href='pending.css'>"
                    b"<script>window.resumed = true</script>"
                ),
                "spin": b"<body><script>document.title;while(true){}</script><script>document.hasFocus()</script>",
                "recover.js": b"document.title",
                "next": b"<script>window.fresh = true</script>",
            }[path],
        )

    with Browser() as browser, ThreadPoolExecutor(max_workers=1) as pool:
        profile = browser.new_profile(loader=load)

        @profile.web_api_overrides.method("Document", "hasFocus")
        def unexpected():
            stale.set()
            return False

        progress = threading.Event()

        @profile.web_api_overrides.getter("Document", "title")
        def mark():
            progress.set()
            return ""

        for resource, action in (
            ("script", "navigate"),
            ("frame", "remove"),
            ("frame", "close"),
            ("style", "remove"),
        ):
            for signal in entered, release, returned:
                signal.clear()
            page = profile.new_page()
            pending = pool.submit(page.goto, base + resource, 6)
            try:
                assert entered.wait(3)
                assert not pending.done()
                if resource == "script":
                    assert (
                        page.evaluate(
                            "document.readyState === 'loading' && !document.getElementById('later')",
                            timeout=2,
                        )
                        == "true"
                    )
                if resource == "style":
                    blocked = page.evaluate("""
                        const link = document.getElementById('child');
                        link.addEventListener('load', () => document.hasFocus());
                        link.addEventListener('error', () => document.hasFocus());
                        document.readyState === 'loading' && !window.resumed && link.sheet === null
                    """)
                    assert blocked == "true"
                if action == "remove":
                    page.evaluate("document.getElementById('child').remove()", timeout=2)
                    assert pending.result(timeout=2) == base + resource
                    if resource == "style":
                        assert page.evaluate("resumed && !document.styleSheets.length") == "true"
                    else:
                        assert page.evaluate("window.length") == "0"
                else:
                    if action == "navigate":
                        page.goto(base + "next", timeout=2)
                    else:
                        page.close()
                    try:
                        pending.result(timeout=2)
                    except NativeError:
                        pass
                    else:
                        raise AssertionError("retired navigation reported success")
            finally:
                release.set()
            assert returned.wait(3)
            if action == "close":
                page = profile.new_page()
            if action != "navigate":
                page.goto(base + "next")
            assert page.evaluate("fresh && document.readyState === 'complete'") == "true"
            assert not stale.is_set()
            page.close()

        # Interrupting a parser script cancels its continuation, not the
        # ability to execute new dynamic scripts on the committed document.
        page = profile.new_page()
        try:
            page.goto(base + "spin", timeout=1)
        except TimeoutError:
            assert progress.is_set()
        else:
            raise AssertionError("interrupted script reported a successful navigation")
        progress.clear()
        page.evaluate("""
            const dynamic = document.createElement('script');
            dynamic.src = 'recover.js'; document.body.append(dynamic);
        """)
        assert progress.wait(2)
        assert not stale.is_set()


def test_navigation_wait_until_load_state_and_url_origin():
    from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

    blocking_entered = threading.Event()
    blocking_release = threading.Event()
    async_entered = threading.Event()
    async_release = threading.Event()

    def reset_events():
        for event in (blocking_entered, blocking_release, async_entered, async_release):
            event.clear()

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            if self.path == "/start":
                self.send_response(302)
                self.send_header("Location", "/page?from=redirect")
                self.end_headers()
                return
            if self.path == "/page?from=redirect":
                body = (
                    b"<!doctype html><html><head><title>H1</title>"
                    b"<script>window.trace=['inline:'+document.readyState]</script>"
                    b"<script src='/slow-blocking.js'></script>"
                    b"<script src='/defer.js' defer></script>"
                    b"<script src='/slow-async.js' async></script>"
                    b"<script>"
                    b"document.addEventListener('DOMContentLoaded',()=>trace.push('dcl:'+document.readyState));"
                    b"window.addEventListener('load',()=>trace.push('load:'+document.readyState));"
                    b"</script></head><body><div id='after'>ok</div></body></html>"
                )
                content_type = "text/html"
            elif self.path == "/slow-blocking.js":
                blocking_entered.set()
                blocking_release.wait(5)
                body = b"trace.push('blocking:'+document.readyState)"
                content_type = "text/javascript"
            elif self.path == "/defer.js":
                body = b"trace.push('defer:'+document.readyState)"
                content_type = "text/javascript"
            elif self.path == "/slow-async.js":
                async_entered.set()
                async_release.wait(5)
                body = b"trace.push('async:'+document.readyState)"
                content_type = "text/javascript"
            elif self.path == "/next":
                body = b"<!doctype html><title>Next</title><body>next</body>"
                content_type = "text/html"
            else:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        base = f"http://127.0.0.1:{server.server_port}"
        expected_url = f"{base}/page?from=redirect"
        try:
            with Browser() as browser:
                page = browser.new_page()
                assert page.url == "about:blank"
                assert page.origin == "null"
                with pytest.raises(AttributeError):
                    page.url = "https://other.invalid/"
                with pytest.raises(AttributeError):
                    page.origin = "https://other.invalid"
                assert page.wait_for_load_state("load", timeout=1) is None
                with pytest.raises(ValueError, match="wait_until"):
                    page.goto(base + "/next", wait_until="invalid")
                with pytest.raises(ValueError, match="state"):
                    page.wait_for_load_state("invalid")

                # Stage 1: wait_until="commit" returns after redirect while blocking script is held.
                try:
                    assert (
                        page.goto(base + "/start", timeout=6, wait_until="commit") == expected_url
                    )
                    assert page.url == expected_url
                    assert page.origin == base
                    assert blocking_entered.wait(3)
                    assert page.evaluate("document.readyState") == "loading"
                    assert page.evaluate("document.getElementById('after') === null") == "true"
                    with pytest.raises(TimeoutError):
                        page.wait_for_load_state("domcontentloaded", timeout=0.05)

                    # Timeout above must not cancel loading.
                    blocking_release.set()
                    assert async_entered.wait(3)
                    page.wait_for_load_state("domcontentloaded", timeout=5)
                    assert page.evaluate("document.readyState") == "interactive"
                    dcl_trace = json.loads(page.evaluate("JSON.stringify(trace)"))
                    assert dcl_trace == [
                        "inline:loading",
                        "blocking:loading",
                        "defer:interactive",
                        "dcl:interactive",
                    ]
                    with pytest.raises(TimeoutError):
                        page.wait_for_load_state("load", timeout=0.05)

                    async_release.set()
                    page.wait_for_load_state("load", timeout=5)
                    assert page.evaluate("document.readyState") == "complete"
                    load_trace = json.loads(page.evaluate("JSON.stringify(trace)"))
                    assert load_trace == [
                        "inline:loading",
                        "blocking:loading",
                        "defer:interactive",
                        "dcl:interactive",
                        "async:interactive",
                        "load:complete",
                    ]
                    assert page.wait_for_load_state("load", timeout=1) is None
                finally:
                    blocking_release.set()
                    async_release.set()

                # Stage 2: wait_until="domcontentloaded" returns while async script is still held.
                reset_events()
                blocking_release.set()
                try:
                    assert (
                        page.goto(base + "/start", timeout=6, wait_until="domcontentloaded")
                        == expected_url
                    )
                    assert page.url == expected_url and page.origin == base
                    assert async_entered.wait(3)
                    assert page.evaluate("document.readyState") == "interactive"
                    async_release.set()
                    page.wait_for_load_state("load", timeout=5)
                    assert page.evaluate("document.readyState") == "complete"
                finally:
                    blocking_release.set()
                    async_release.set()

                # Pre-commit failure keeps previous committed URL and origin intact.
                def fail_loader(_request):
                    raise RuntimeError("boom")

                fail_page = browser.new_profile(loader=fail_loader).new_page()
                with pytest.raises(NativeError, match="boom"):
                    fail_page.goto("https://failed.invalid/", wait_until="commit")
                assert fail_page.url == "about:blank" and fail_page.origin == "null"
                fail_page.close()

                # Replacing document (via goto or replace_document) fails stale load waiters.
                for action in ("goto", "replace", "close"):
                    reset_events()
                    blocking_release.set()
                    target = browser.new_page()
                    try:
                        assert target.goto(base + "/start", wait_until="commit") == expected_url
                        assert async_entered.wait(3)
                        pending = target._wait_for_load_state("load", timeout=5)
                        if action == "goto":
                            assert target.goto(base + "/next", wait_until="load") == f"{base}/next"
                            assert target.url == f"{base}/next" and target.origin == base
                        elif action == "replace":
                            target.replace_document()
                            assert target.url == "about:blank" and target.origin == "null"
                        else:
                            target.close()
                        with pytest.raises(NativeError) as info:
                            pending.result(timeout=2)
                        assert info.value.status == (4 if action == "close" else 11)
                    finally:
                        blocking_release.set()
                        async_release.set()
                        if not target.closed:
                            target.close()
        finally:
            blocking_release.set()
            async_release.set()
            server.shutdown()
            thread.join()


def test_page_context_manager_and_closed_properties():
    with Browser() as browser:
        assert not browser.closed
        with pytest.raises(AttributeError):
            browser.closed = True
        with browser.new_profile() as profile:
            assert not profile.closed
            with pytest.raises(AttributeError):
                profile.closed = True
            sibling = profile.new_page()
            with profile.new_page() as page:
                assert not page.closed and not sibling.closed
                with pytest.raises(AttributeError):
                    page.closed = True
                assert page.evaluate("1 + 2") == "3"
            assert page.closed
            assert not profile.closed and not sibling.closed
            assert sibling.evaluate("2 + 2") == "4"
            # Double close is idempotent.
            page.close()
            assert page.closed

            # Failed page close keeps closed=False and attaches note on active exception.
            failing = profile.new_page()
            real_page = failing._page
            attempts = 0

            class FailOncePage:
                def close(self):
                    nonlocal attempts
                    attempts += 1
                    if attempts == 1:
                        raise NativeError("page join failed")
                    real_page.close()

            failing._page = FailOncePage()
            with pytest.raises(ValueError, match="body boom") as exc_info:
                with failing:
                    raise ValueError("body boom")
            assert any("page join failed" in note for note in exc_info.value.__notes__)
            assert not failing.closed
            failing.close()
            assert failing.closed
            assert attempts == 2
        assert profile.closed and sibling.closed
    assert browser.closed


def test_h1_async():
    from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

    async_entered = threading.Event()
    async_release = threading.Event()

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            if self.path == "/page":
                body = (
                    b"<!doctype html><script src='/slow.js' async></script>"
                    b"<script>window.dcl=true</script><body>ok</body>"
                )
                content_type = "text/html"
            elif self.path == "/slow.js":
                async_entered.set()
                async_release.wait(5)
                body = b"window.slowDone=true"
                content_type = "text/javascript"
            else:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    async def scenario():
        loop = asyncio.get_running_loop()
        loop.set_default_executor(ThreadPoolExecutor(max_workers=1))
        started = asyncio.Event()
        release_exec = threading.Event()

        def block():
            loop.call_soon_threadsafe(started.set)
            release_exec.wait(8)

        with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            base = f"http://127.0.0.1:{server.server_port}"
            try:
                async with AsyncBrowser() as browser:
                    async with await browser.new_profile() as profile:
                        sibling = await profile.new_page()
                        async with await profile.new_page() as page:
                            assert not browser.closed and not profile.closed and not page.closed
                            assert page.url == "about:blank" and page.origin == "null"
                            final = await page.goto(
                                base + "/page", timeout=6, wait_until="domcontentloaded"
                            )
                            assert final == base + "/page"
                            assert page.url == base + "/page" and page.origin == base
                            assert async_entered.wait(3)
                            occupying = loop.run_in_executor(None, block)
                            await started.wait()
                            try:
                                # Read-only properties must not wait on the default executor.
                                assert page.url == base + "/page"
                                assert page.origin == base
                                assert not page.closed and not browser.closed
                                task = asyncio.create_task(
                                    page.wait_for_load_state("load", timeout=5)
                                )
                                await asyncio.sleep(0.02)
                                task.cancel()
                                await asyncio.gather(task, return_exceptions=True)
                                assert task.cancelled()
                                async_release.set()
                                await asyncio.wait_for(
                                    page.wait_for_load_state("load", timeout=5), timeout=5
                                )
                                assert await page.evaluate("window.slowDone === true") == "true"
                            finally:
                                release_exec.set()
                                await occupying
                        assert page.closed
                        assert not sibling.closed and not profile.closed
                        assert await sibling.evaluate("1 + 1") == "2"
                    assert profile.closed and sibling.closed
                assert browser.closed
            finally:
                async_release.set()
                release_exec.set()
                server.shutdown()
                thread.join()

    asyncio.run(scenario())


def test_h2_set_content_wait_for_selector_and_evaluate_json():
    import time
    from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

    requested_paths: list[str] = []
    rel_entered = threading.Event()
    rel_release = threading.Event()
    defer_entered = threading.Event()
    defer_release = threading.Event()
    lock = threading.Lock()

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            with lock:
                requested_paths.append(self.path)
            if self.path == "/dir/rel.js":
                rel_entered.set()
                rel_release.wait(5)
                body = (
                    b"window.trace.push('rel');"
                    b"setTimeout(() => {"
                    b"  const el = document.createElement('div');"
                    b"  el.id = 'late';"
                    b"  el.setAttribute('data-state', 'ready');"
                    b"  document.getElementById('root').appendChild(el);"
                    b"  window.ready = true;"
                    b"  Promise.resolve().then(() => window.microDone = true);"
                    b"}, 25);"
                )
                content_type = "text/javascript"
            elif self.path == "/dir/defer.js":
                defer_entered.set()
                defer_release.wait(5)
                body = b"window.trace.push('defer');"
                content_type = "text/javascript"
            else:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    html = (
        "<!doctype html><html><head>"
        "<script>window.trace=['inline'];window.ready=false;window.microDone=false;</script>"
        "<script src='rel.js'></script>"
        "<script defer src='./defer.js'></script>"
        "</head><body><div id='root'></div></body></html>"
    )

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        base = f"http://127.0.0.1:{server.server_port}"
        target_url = f"{base}/dir/index.html"
        try:
            with Browser() as browser:
                page = browser.new_page()

                # Invalid URL fails without replacing current document; invalid wait_until raises ValueError.
                with pytest.raises(NativeError):
                    page.set_content("<p>bad</p>", url="not a url")
                assert page.url == "about:blank" and page.origin == "null"
                with pytest.raises(ValueError, match="wait_until"):
                    page.set_content("<p>bad</p>", wait_until="invalid")

                # Default about:blank still parses and runs injected scripts.
                assert (
                    page.set_content("<script>window.blankRan = 41 + 1</script><p id='x'></p>")
                    is None
                )
                assert page.url == "about:blank" and page.origin == "null"
                assert page.evaluate_json("window.blankRan") == 42
                assert page.wait_for_selector("#x", timeout=1) is None

                # Staged commit -> domcontentloaded -> load without requesting /dir/index.html.
                try:
                    assert page.set_content(html, url=target_url, wait_until="commit") is None
                    assert page.url == target_url and page.origin == base
                    assert rel_entered.wait(3)
                    assert page.evaluate("document.readyState") == "loading"
                    rel_release.set()
                    assert defer_entered.wait(3)
                    defer_release.set()
                    page.wait_for_load_state("load", timeout=5)
                finally:
                    rel_release.set()
                    defer_release.set()

                with lock:
                    assert "/dir/index.html" not in requested_paths
                    assert "/dir/rel.js" in requested_paths
                    assert "/dir/defer.js" in requested_paths
                assert page.evaluate_json("window.trace") == ["inline", "rel", "defer"]

                # wait_for and wait_for_selector wait on timers and microtasks.
                assert page.wait_for("window.ready", timeout=5) is None
                assert page.wait_for("window.microDone", timeout=2) is None
                assert (
                    page.wait_for_selector("#root > #late[data-state='ready']", timeout=5) is None
                )

                # Time-based wait_for without timers.
                assert page.wait_for("performance.now() >= 30", timeout=5) is None

                # wait_until="domcontentloaded" early return + background completion.
                rel_entered.clear()
                rel_release.clear()
                defer_entered.clear()
                defer_release.clear()
                rel_release.set()
                defer_release.set()
                assert page.set_content(html, url=target_url, wait_until="domcontentloaded") is None
                assert page.url == target_url and page.origin == base
                page.wait_for_load_state("load", timeout=5)

                # wait_for JS truthiness, falsy timeouts, tamper resistance, immediate errors.
                for falsy in ("false", "0", "-0", "''", "null", "undefined", "NaN"):
                    with pytest.raises(TimeoutError):
                        page.wait_for(falsy, timeout=0.05)
                page.evaluate("window.Boolean = () => false; globalThis.JSON = null;")
                assert page.wait_for("'false'", timeout=1) is None
                assert page.wait_for("({toString(){throw new Error('no')}})", timeout=1) is None
                for expr in ("missingSymbol", "if (", "(() => { throw new Error('boom'); })()"):
                    start = time.monotonic()
                    with pytest.raises(NativeError):
                        page.wait_for(expr, timeout=5)
                    assert time.monotonic() - start < 2
                with pytest.raises(TimeoutError):
                    page.wait_for("while (true) {}", timeout=0.05)
                assert page.evaluate_json("1 + 2") == 3

                # wait_for_selector invalid selectors, tamper resistance, timeout & recovery.
                for bad in ("", "div[", ":::bad"):
                    start = time.monotonic()
                    with pytest.raises(NativeError, match="SyntaxError"):
                        page.wait_for_selector(bad, timeout=5)
                    assert time.monotonic() - start < 2
                page.evaluate("document.querySelector = () => { throw new Error('tampered'); }")
                assert (
                    page.wait_for_selector("#root > #late[data-state='ready']", timeout=1) is None
                )
                with pytest.raises(TimeoutError):
                    page.wait_for_selector("#does-not-exist", timeout=0.05)
                assert page.evaluate_json("2 + 3") == 5

                # evaluate_json types, single evaluation, filename, NUL, errors, recovery.
                data = page.evaluate_json(
                    """
                    globalThis.jsonCalls = (globalThis.jsonCalls || 0) + 1;
                    const a = 2;
                    ({
                        i: a,
                        f: 1.5,
                        s: "hello",
                        t: true,
                        fa: false,
                        n: null,
                        omitted: undefined,
                        arr: [1, undefined, null, false, "x"],
                    });
                    """
                )
                assert data == {
                    "i": 2,
                    "f": 1.5,
                    "s": "hello",
                    "t": True,
                    "fa": False,
                    "n": None,
                    "arr": [1, None, None, False, "x"],
                }
                assert type(data["t"]) is bool and type(data["fa"]) is bool
                assert type(data["i"]) is int and type(data["f"]) is float
                assert page.evaluate_json("globalThis.jsonCalls") == 1
                assert page.evaluate_json("null") is None
                stack = page.evaluate_json(
                    "try { throw new Error('origin'); } catch (e) { e.stack; }",
                    filename="custom.js",
                )
                assert "custom.js" in stack
                with pytest.raises(ValueError, match="NUL"):
                    page.evaluate_json("1\0+2")
                with pytest.raises(ValueError, match="NUL"):
                    page.wait_for("true\0")
                for bad in (
                    "undefined",
                    "() => 1",
                    "Symbol('x')",
                    "({toJSON(){return undefined}})",
                    "(() => { const o = {}; o.self = o; return o; })()",
                    "1n",
                ):
                    with pytest.raises(NativeError):
                        page.evaluate_json(bad)
                with pytest.raises(TimeoutError):
                    page.evaluate_json("while (true) {}", timeout=0.05)
                assert page.evaluate_json("1 + 2") == 3

                # Document replacement and close fail pending wait_for / wait_for_selector.
                for kind in ("expr", "selector"):
                    for action in ("replace", "close"):
                        target = browser.new_page()
                        pending = (
                            target._wait_for("false", timeout=5)
                            if kind == "expr"
                            else target._wait_for_selector("#never", timeout=5)
                        )
                        if action == "replace":
                            target.replace_document()
                        else:
                            target.close()
                        with pytest.raises(NativeError) as info:
                            pending.result(timeout=2)
                        assert info.value.status == (4 if action == "close" else 11)
                        if not target.closed:
                            target.close()
        finally:
            rel_release.set()
            defer_release.set()
            server.shutdown()
            thread.join()


def test_h2_async():
    async def scenario():
        loop = asyncio.get_running_loop()
        loop.set_default_executor(ThreadPoolExecutor(max_workers=1))
        started = asyncio.Event()
        release_exec = threading.Event()

        def block():
            loop.call_soon_threadsafe(started.set)
            release_exec.wait(8)

        async with AsyncBrowser() as browser:
            async with await browser.new_profile() as profile:
                async with await profile.new_page() as page:
                    occupying = loop.run_in_executor(None, block)
                    await started.wait()
                    try:
                        await asyncio.wait_for(
                            page.set_content(
                                "<!doctype html><script>"
                                "window.ready=false;"
                                "setTimeout(()=>{"
                                "  const d=document.createElement('div'); d.id='async-el';"
                                "  document.body.appendChild(d); window.ready=true;"
                                "}, 20);"
                                "</script><body></body>",
                                url="https://offline.invalid/app/index.html",
                            ),
                            timeout=5,
                        )
                        assert page.url == "https://offline.invalid/app/index.html"
                        assert page.origin == "https://offline.invalid"
                        # Cancelling one waiter must not cancel another waiter or break the page.
                        cancelled_expr = asyncio.create_task(page.wait_for("false", timeout=5))
                        cancelled_sel = asyncio.create_task(
                            page.wait_for_selector("#never", timeout=5)
                        )
                        await asyncio.sleep(0.02)
                        cancelled_expr.cancel()
                        cancelled_sel.cancel()
                        await asyncio.gather(cancelled_expr, cancelled_sel, return_exceptions=True)
                        assert cancelled_expr.cancelled() and cancelled_sel.cancelled()

                        await asyncio.wait_for(
                            asyncio.gather(
                                page.wait_for("window.ready", timeout=5),
                                page.wait_for_selector("#async-el", timeout=5),
                            ),
                            timeout=5,
                        )
                        value = await asyncio.wait_for(
                            page.evaluate_json("({ok: true, n: 7, empty: null})"), timeout=5
                        )
                        assert value == {"ok": True, "n": 7, "empty": None}
                    finally:
                        release_exec.set()
                        await occupying

    asyncio.run(scenario())


def test_h3_request_response_cookies_and_fetch():
    import json
    import time
    from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

    binary_payload = bytes([0x00, 0x01, 0x7F, 0x80, 0xFE, 0xFF])
    slow_entered = threading.Event()
    slow_release = threading.Event()
    slow_finished = threading.Event()
    lock = threading.Lock()
    received: list[dict] = []

    def make_handler(is_cross_origin: bool):
        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def _record(self, body: bytes):
                with lock:
                    received.append(
                        {
                            "peer": is_cross_origin,
                            "method": self.command,
                            "path": self.path,
                            "headers": [(k.lower(), v) for k, v in self.headers.items()],
                            "body": body,
                        }
                    )

            def _send(
                self,
                status: int,
                body: bytes,
                headers: list[tuple[str, str]] | None = None,
            ):
                self.send_response(status)
                for key, value in headers or []:
                    self.send_header(key, value)
                self.send_header("Content-Length", str(len(body)))
                self.send_header("Cache-Control", "no-store")
                self.end_headers()
                if body:
                    self.wfile.write(body)

            def do_OPTIONS(self):
                if is_cross_origin and self.path.startswith("/cors-allow"):
                    origin = self.headers.get("Origin", "*")
                    self._send(
                        204,
                        b"",
                        [
                            ("Access-Control-Allow-Origin", origin),
                            ("Access-Control-Allow-Methods", "GET, POST, OPTIONS"),
                            ("Access-Control-Allow-Headers", "Content-Type, X-Custom"),
                        ],
                    )
                    return
                self._send(403, b"forbidden")

            def do_GET(self):
                self._record(b"")
                if self.path == "/page":
                    self._send(
                        200,
                        b"<!doctype html><html><head><title>H3</title></head><body>ok</body></html>",
                        [("Content-Type", "text/html; charset=utf-8")],
                    )
                elif self.path.startswith("/echo"):
                    payload = json.dumps(
                        {
                            "method": "GET",
                            "path": self.path,
                            "cookie": self.headers.get("Cookie", ""),
                            "wrapped": self.headers.get("X-Wrapped", ""),
                        }
                    ).encode("utf-8")
                    self._send(200, payload, [("Content-Type", "application/json")])
                elif self.path == "/dup-headers":
                    self._send(
                        200,
                        b"dup",
                        [
                            ("Content-Type", "text/plain"),
                            ("X-Multi", "first"),
                            ("X-Multi", "second"),
                        ],
                    )
                elif self.path == "/latin1":
                    self._send(
                        200,
                        "caf\xe9".encode("latin-1"),
                        [("Content-Type", "text/plain; charset=latin-1")],
                    )
                elif self.path == "/bad-utf8":
                    self._send(200, b"\xff\xfe", [("Content-Type", "text/plain; charset=utf-8")])
                elif self.path == "/bad-json":
                    self._send(200, b"{oops", [("Content-Type", "application/json")])
                elif self.path == "/err-json":
                    self._send(
                        422,
                        json.dumps({"error": "invalid", "code": 422}).encode("utf-8"),
                        [("Content-Type", "application/json")],
                    )
                elif self.path == "/set-cookies":
                    self._send(
                        200,
                        b"cookies-set",
                        [
                            ("Content-Type", "text/plain"),
                            ("Set-Cookie", "vis=1; Path=/"),
                            ("Set-Cookie", "hid=2; Path=/; HttpOnly"),
                            ("Set-Cookie", "app=3; Path=/app"),
                            ("Set-Cookie", "appsub=4; Path=/app/sub"),
                            ("Set-Cookie", "apple=5; Path=/apple"),
                        ],
                    )
                elif self.path == "/slow":
                    slow_entered.set()
                    slow_release.wait(5)
                    try:
                        self._send(
                            200,
                            b"late",
                            [
                                ("Content-Type", "text/plain"),
                                ("Set-Cookie", "late=should_not_store; Path=/"),
                            ],
                        )
                    except OSError:
                        pass
                    finally:
                        slow_finished.set()
                elif self.path == "/cors-allow":
                    origin = self.headers.get("Origin", "*")
                    self._send(
                        200,
                        b'{"cors":"ok"}',
                        [
                            ("Content-Type", "application/json"),
                            ("Access-Control-Allow-Origin", origin),
                            ("Access-Control-Expose-Headers", "X-Exposed"),
                            ("X-Exposed", "visible"),
                            ("X-Hidden", "secret"),
                        ],
                    )
                elif self.path == "/cors-deny":
                    self._send(200, b"nope", [("Content-Type", "text/plain")])
                else:
                    self._send(404, b"not found")

            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0"))
                body = self.rfile.read(length)
                self._record(body)
                if self.path == "/binary":
                    self._send(
                        200,
                        binary_payload,
                        [
                            ("Content-Type", "application/octet-stream"),
                            ("X-Received-Len", str(len(body))),
                        ],
                    )
                elif self.path.startswith("/echo"):
                    payload = json.dumps(
                        {
                            "method": "POST",
                            "path": self.path,
                            "contentType": self.headers.get("Content-Type", ""),
                            "wrapped": self.headers.get("X-Wrapped", ""),
                            "body": body.decode("utf-8", errors="replace"),
                            "cookie": self.headers.get("Cookie", ""),
                        }
                    ).encode("utf-8")
                    self._send(200, payload, [("Content-Type", "application/json")])
                else:
                    self._send(404, b"not found")

        return Handler

    server_a = ThreadingHTTPServer(("127.0.0.1", 0), make_handler(False))
    server_b = ThreadingHTTPServer(("127.0.0.1", 0), make_handler(True))
    thread_a = threading.Thread(target=server_a.serve_forever, daemon=True)
    thread_b = threading.Thread(target=server_b.serve_forever, daemon=True)
    thread_a.start()
    thread_b.start()
    origin_a = f"http://127.0.0.1:{server_a.server_port}"
    origin_b = f"http://127.0.0.1:{server_b.server_port}"
    try:
        with Browser() as browser:
            with browser.new_profile() as profile:
                page = profile.new_page()
                sibling = profile.new_page()
                other_profile = browser.new_profile()
                other_page = other_profile.new_page()

                assert page.goto(origin_a + "/page") == origin_a + "/page"
                assert sibling.goto(origin_a + "/page") == origin_a + "/page"
                assert other_page.goto(origin_a + "/page") == origin_a + "/page"

                # 1. page.request & submit_request: params, fragment, json, explicit header, binary, errors.
                res = page.request(
                    origin_a + "/echo?existing=1#frag",
                    params={"q": "a b", "tag": ["x", "y"], "flag": True},
                )
                assert (
                    res.ok
                    and res.status == 200
                    and res.url == origin_a + "/echo?existing=1&q=a+b&tag=x&tag=y&flag=true#frag"
                )
                echo = res.json()
                assert echo["path"] == "/echo?existing=1&q=a+b&tag=x&tag=y&flag=true"

                res_pairs = page.request(
                    origin_a + "/echo",
                    params=[("k", "1"), ("k", "2"), ("u", "中文")],
                )
                assert res_pairs.json()["path"] == "/echo?k=1&k=2&u=%E4%B8%AD%E6%96%87"

                for bad_value in (False, 0, "", [], {}):
                    jres = page.request(origin_a + "/echo", method="POST", json=bad_value)
                    jdata = jres.json()
                    assert jdata["contentType"] == "application/json"
                    assert json.loads(jdata["body"]) == bad_value

                explicit_ct = page.request(
                    origin_a + "/echo",
                    method="POST",
                    headers=[
                        ("Content-Type", "text/plain"),
                        ("X-Multi-Req", "1"),
                        ("X-Multi-Req", "2"),
                    ],
                    json={"a": 1},
                )
                assert explicit_ct.json()["contentType"] == "text/plain"
                assert json.loads(explicit_ct.json()["body"]) == {"a": 1}

                with pytest.raises(ValueError, match="json and body"):
                    page.request(origin_a + "/echo", method="POST", json={"a": 1}, body=b"x")
                with pytest.raises(ValueError):
                    page.request(origin_a + "/echo", method="POST", json=float("nan"))

                # submit_request shares options and supports JSON & params.
                handle = page.submit_request(
                    origin_a + "/echo?base=1",
                    method="POST",
                    params={"p": "2"},
                    json={"via": "submit"},
                )
                sres = handle.result(timeout=5)
                assert sres.ok and sres.json()["path"] == "/echo?base=1&p=2"
                assert json.loads(sres.json()["body"]) == {"via": "submit"}

                # Binary, duplicate response headers, charset, error JSON, invalid JSON/UTF-8.
                bres = page.request(origin_a + "/binary", method="POST", body=binary_payload)
                assert bres.ok and bres.body == binary_payload
                assert dict((k.lower(), v) for k, v in bres.headers)["x-received-len"] == b"6"
                with lock:
                    assert received[-1]["body"] == binary_payload

                dres = page.request(origin_a + "/dup-headers")
                multis = [v for k, v in dres.headers if k.lower() == "x-multi"]
                assert multis == [b"first", b"second"]

                lres = page.request(origin_a + "/latin1")
                assert lres.text == "caf\xe9"

                ures = page.request(origin_a + "/bad-utf8")
                assert "\ufffd" in ures.text
                with pytest.raises(UnicodeDecodeError):
                    ures.json()

                bad_json = page.request(origin_a + "/bad-json")
                with pytest.raises(json.JSONDecodeError):
                    bad_json.json()

                err_json = page.request(origin_a + "/err-json")
                assert not err_json.ok and err_json.status == 422
                assert err_json.json() == {"error": "invalid", "code": 422}

                # submit_request cancellation.
                slow_entered.clear()
                slow_release.clear()
                slow_finished.clear()
                pending_req = page.submit_request(origin_a + "/slow", timeout=5)
                assert slow_entered.wait(3)
                pending_req.cancel()
                with pytest.raises(NativeError) as exc_info:
                    pending_req.result(timeout=2)
                assert exc_info.value.status == 4
                slow_release.set()
                assert slow_finished.wait(3)

                # 2. profile.cookies sharing, isolation, HttpOnly boundary, scoped clear & validation.
                with pytest.raises(AttributeError):
                    profile.cookies = None  # type: ignore[misc]
                set_res = page.request(origin_a + "/set-cookies")
                assert set_res.ok

                host_cookies = profile.cookies.get(origin_a + "/app/sub")
                host_names = [c.name for c in host_cookies]
                assert (
                    "hid" in host_names
                    and "vis" in host_names
                    and "app" in host_names
                    and "appsub" in host_names
                )
                assert "apple" not in host_names
                script_cookies = profile.cookies.get(origin_a + "/app/sub", include_http_only=False)
                assert "hid" not in [c.name for c in script_cookies]
                assert "hid=2" in profile.cookies.header_for(origin_a + "/")
                assert "hid=2" not in profile.cookies.header_for(
                    origin_a + "/", include_http_only=False
                )
                doc_cookie = page.evaluate("document.cookie")
                assert "vis=1" in doc_cookie and "hid=2" not in doc_cookie
                # Shared across pages in the same Profile, isolated across Profiles.
                assert "vis=1" in sibling.evaluate("document.cookie")
                assert "vis=1" in sibling.request(origin_a + "/echo").json()["cookie"]
                assert "hid=2" in sibling.request(origin_a + "/echo").json()["cookie"]
                assert other_page.evaluate("document.cookie") == ""
                assert other_profile.cookies.get(origin_a + "/") == ()

                # Scoped clear validation and exact path matching.
                with pytest.raises(ValueError):
                    profile.cookies.clear(url=origin_a + "/", domain="127.0.0.1")
                with pytest.raises(ValueError):
                    profile.cookies.clear(url=origin_a + "/", path="/")
                with pytest.raises(ValueError):
                    profile.cookies.clear(url="about:blank")
                with pytest.raises(ValueError):
                    profile.cookies.clear(domain="")
                with pytest.raises(ValueError):
                    profile.cookies.clear(path="app")
                with pytest.raises(ValueError):
                    profile.cookies.clear(name="")

                # Clearing path=/app removes app and appsub, NOT apple.
                assert profile.cookies.clear(path="/app") == 2
                remaining = {c.name for c in profile.cookies.get(origin_a + "/apple")}
                assert remaining == {"vis", "hid", "apple"}
                assert profile.cookies.clear(url=origin_a + "/apple", name="apple") == 1
                assert profile.cookies.clear(domain="127.0.0.1", name="hid") == 1
                assert profile.cookies.header_for(origin_a + "/") == "vis=1"
                assert profile.cookies.clear() == 1
                assert profile.cookies.get(origin_a + "/") == ()

                # Re-seed for page.fetch checks.
                assert page.request(origin_a + "/set-cookies").ok

                # 3. page.fetch: relative URL, params, json, explicit header, binary, CORS, wrapper.
                fres = page.fetch(
                    "/echo?from=fetch",
                    params={"k": "a b", "dup": ["1", "2"]},
                )
                assert fres.ok and fres.status == 200
                fdata = fres.json()
                assert fdata["path"] == "/echo?from=fetch&k=a+b&dup=1&dup=2"
                assert "vis=1" in fdata["cookie"] and "hid=2" in fdata["cookie"]

                fpost = page.fetch(
                    "/echo",
                    method="POST",
                    headers={"Content-Type": "text/plain"},
                    json={"hello": "world"},
                )
                assert fpost.json()["contentType"] == "text/plain"
                assert json.loads(fpost.json()["body"]) == {"hello": "world"}

                fstr = page.fetch("/echo", method="POST", body="plain-text")
                assert fstr.json()["body"] == "plain-text"

                fbin = page.fetch("/binary", method="POST", body=binary_payload)
                assert fbin.ok and fbin.body == binary_payload
                with lock:
                    assert received[-1]["body"] == binary_payload

                ferr = page.fetch("/err-json")
                assert not ferr.ok and ferr.status == 422
                assert ferr.json() == {"error": "invalid", "code": 422}

                with pytest.raises(ValueError, match="json and body"):
                    page.fetch("/echo", method="POST", json={"a": 1}, body=b"x")
                with pytest.raises(ValueError, match="mode"):
                    page.fetch("/echo", mode="invalid")  # type: ignore[arg-type]

                # Cross-origin CORS allow / expose-headers / deny / no-cors opaque.
                cors_ok = page.fetch(origin_b + "/cors-allow")
                assert cors_ok.ok and cors_ok.json() == {"cors": "ok"}
                cors_headers = {k.lower(): v for k, v in cors_ok.headers}
                assert cors_headers.get("x-exposed") == b"visible"
                assert "x-hidden" not in cors_headers

                with pytest.raises(NativeError):
                    page.fetch(origin_b + "/cors-deny")

                opaque = page.fetch(origin_b + "/cors-deny", mode="no-cors")
                assert not opaque.ok and opaque.status == 0
                assert opaque.body == b"" and opaque.headers == () and opaque.url == ""

                # Custom JS window.fetch wrapper: only page.fetch passes through it.
                page.evaluate(
                    """
                    window.__fetchCalls = 0;
                    const __origFetch = window.fetch.bind(window);
                    window.fetch = (url, init = {}) => {
                        window.__fetchCalls += 1;
                        const headers = new Headers(init.headers || []);
                        headers.set("X-Wrapped", "yes-" + window.__fetchCalls);
                        return __origFetch(url, { ...init, headers });
                    };
                    """
                )
                wrapped_res = page.fetch("/echo")
                assert wrapped_res.json()["wrapped"] == "yes-1"
                assert page.evaluate_json("window.__fetchCalls") == 1
                bypass_res = page.request(origin_a + "/echo")
                assert bypass_res.json()["wrapped"] == ""
                assert page.evaluate_json("window.__fetchCalls") == 1

                # Timeout aborts underlying fetch (no late Set-Cookie).
                slow_entered.clear()
                slow_release.clear()
                slow_finished.clear()
                start = time.monotonic()
                with pytest.raises(TimeoutError):
                    page.fetch("/slow", timeout=0.1)
                assert time.monotonic() - start < 2.0
                # Wait for the queued owner-thread abort and resource drain before releasing the server.
                assert page.evaluate_json("1 + 2") == 3
                slow_release.set()
                assert slow_finished.wait(3)
                time.sleep(0.05)
                assert all(c.name != "late" for c in profile.cookies.get(origin_a + "/"))

                # Document replacement and close fail pending page._fetch with status 11 / 4.
                for action in ("replace", "close"):
                    slow_entered.clear()
                    slow_release.clear()
                    slow_finished.clear()
                    target = profile.new_page()
                    assert target.goto(origin_a + "/page") == origin_a + "/page"
                    pending_fetch = target._fetch("/slow", timeout=5)
                    assert slow_entered.wait(3)
                    if action == "replace":
                        target.replace_document()
                    else:
                        target.close()
                    with pytest.raises(NativeError) as exc_info:
                        pending_fetch.result(timeout=2)
                    assert exc_info.value.status == (4 if action == "close" else 11)
                    slow_release.set()
                    assert slow_finished.wait(3)
                    if not target.closed:
                        target.close()

                other_profile.close()
            # Closed Profile cookies reject with status=4.
            with pytest.raises(NativeError) as exc_info:
                profile.cookies.get(origin_a + "/")
            assert exc_info.value.status == 4
            with pytest.raises(NativeError) as exc_info:
                profile.cookies.clear()
            assert exc_info.value.status == 4
    finally:
        slow_release.set()
        server_a.shutdown()
        server_b.shutdown()
        server_a.server_close()
        server_b.server_close()
        thread_a.join()
        thread_b.join()


def test_h3_async():
    import json
    from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

    slow_entered = threading.Event()
    slow_release = threading.Event()

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            if self.path == "/page":
                body = b"<!doctype html><body>ok</body></html>"
                headers = [("Content-Type", "text/html")]
            elif self.path.startswith("/echo"):
                body = json.dumps(
                    {"path": self.path, "cookie": self.headers.get("Cookie", "")}
                ).encode("utf-8")
                headers = [("Content-Type", "application/json")]
            elif self.path.startswith("/cookie"):
                body = b"ok"
                headers = [("Content-Type", "text/plain"), ("Set-Cookie", "a=1; Path=/")]
            elif self.path == "/slow":
                slow_entered.set()
                slow_release.wait(5)
                body = b"done"
                headers = [("Content-Type", "text/plain")]
            else:
                self.send_error(404)
                return
            self.send_response(200)
            for k, v in headers:
                self.send_header(k, v)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            try:
                self.wfile.write(body)
            except OSError:
                pass

    async def scenario():
        loop = asyncio.get_running_loop()
        loop.set_default_executor(ThreadPoolExecutor(max_workers=1))
        started = asyncio.Event()
        release_exec = threading.Event()

        def block():
            loop.call_soon_threadsafe(started.set)
            release_exec.wait(8)

        with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            base = f"http://127.0.0.1:{server.server_port}"
            try:
                async with AsyncBrowser() as browser:
                    async with await browser.new_profile() as profile:
                        async with await profile.new_page() as page:
                            await page.goto(base + "/page")
                            occupying = loop.run_in_executor(None, block)
                            await started.wait()
                            try:
                                r = await asyncio.wait_for(
                                    page.request(base + "/cookie", params={"v": "1"}), timeout=5
                                )
                                assert r.ok
                                # profile.cookies does not block on the default executor.
                                assert profile.cookies.header_for(base + "/") == "a=1"
                                f = await asyncio.wait_for(
                                    page.fetch("/echo", params={"q": "x"}), timeout=5
                                )
                                assert f.ok and f.json() == {"path": "/echo?q=x", "cookie": "a=1"}

                                task = asyncio.create_task(page.fetch("/slow", timeout=5))
                                for _ in range(300):
                                    if slow_entered.is_set():
                                        break
                                    await asyncio.sleep(0.01)
                                assert slow_entered.is_set()
                                task.cancel()
                                await asyncio.gather(task, return_exceptions=True)
                                assert task.cancelled()
                                assert await page.evaluate_json("1 + 1") == 2
                                assert profile.cookies.clear() == 1
                                await page.evaluate("""globalThis.fetch = async url => ({
                                    status: 200, text: async () => url
                                })""")
                                urls = [f"{base}/virtual/{i}" for i in range(24)]
                                responses = await asyncio.gather(*(page.fetch(u) for u in urls))
                                assert [r.body.decode() for r in responses] == urls
                                assert not await page.evaluate_json(
                                    'Object.hasOwn(globalThis, Symbol.for("__pyv8c_host_fetch__"))'
                                )
                            finally:
                                release_exec.set()
                                slow_release.set()
                                await occupying
            finally:
                slow_release.set()
                release_exec.set()
                server.shutdown()
                thread.join()

    asyncio.run(scenario())


def test_wapi1_dom_window_location_and_history():
    from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            if self.path.startswith("/page"):
                body = (
                    b"<!doctype html><html><head><title>WAPI1</title></head><body>"
                    b"<div id='box' class='alpha beta' data-user-id='42'>hi</div>"
                    b"<form id='f1'></form><img id='i1' src='about:blank'>"
                    b"<a id='a1' href='/dest'>go</a><a id='a2'>nohref</a>"
                    b"<script id='s1'></script>"
                    b"<iframe id='same' src='/child'></iframe>"
                    b"<iframe id='sandboxed' sandbox='allow-scripts' src='/child'></iframe>"
                    b"<iframe id='quirks' src='/quirks'></iframe>"
                    b"</body></html>"
                )
            elif self.path == "/child":
                body = b"<!doctype html><html><body><p>child</p></body></html>"
            elif self.path == "/quirks":
                body = b"<html><body><p>quirks</p></body></html>"
            else:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(body)

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        base = f"http://127.0.0.1:{server.server_port}"
        try:
            with Browser() as browser:
                blank = browser.new_page()
                assert blank.evaluate("navigator === clientInformation") == "true"
                assert blank.evaluate_json(
                    "[window.origin, window.isSecureContext, document.domain]"
                ) == ["null", False, ""]
                blank.close()
                page = browser.new_page()
                assert page.goto(base + "/page?a=1#init") == base + "/page?a=1#init"

                result = page.evaluate_json(
                    """
                    (() => {
                        const out = {};
                        // Read the alias first on a fresh Window. Neither getter may
                        // replace the cached Document or the child Realm's Navigator.
                        const alias = window.clientInformation;
                        const child = document.getElementById("same").contentWindow;
                        out.alias = alias === navigator && alias instanceof Navigator &&
                            child.navigator === child.clientInformation && child.navigator !== alias;
                        const link = document.createElement("a");
                        const changes = new MutationObserver(() => {});
                        changes.observe(link, {attributes:true, attributeOldValue:true});
                        link.href = "../a b?q=1#frag";
                        link.pathname = "/updated path";
                        out.anchor = [link.href, link.getAttribute("href"),
                            changes.takeRecords().map(r => [r.attributeName, r.oldValue])];
                        // Window, Location, History
                        out.winOrigin = window.origin;
                        out.secure = window.isSecureContext;
                        window.name = "main-win";
                        out.winName = window.name;
                        out.locSame = window.location === document.location;
                        out.histSame = window.history === window.history;
                        out.loc = {
                            href: location.href,
                            origin: location.origin,
                            protocol: location.protocol,
                            host: location.host,
                            hostname: location.hostname,
                            port: location.port,
                            pathname: location.pathname,
                            search: location.search,
                            hash: location.hash,
                            str: location.toString(),
                        };
                        location.hash = "updated";
                        out.afterHash = [location.hash, location.href, document.URL, document.documentURI];
                        out.histLen = history.length;
                        out.histState = history.state;
                        out.scrollDefault = history.scrollRestoration;
                        history.scrollRestoration = "manual";
                        out.scrollManual = history.scrollRestoration;
                        let scrollErr = "none";
                        try { history.scrollRestoration = "invalid-mode"; } catch (e) { scrollErr = e.name; }
                        out.scrollInvalid = [scrollErr, history.scrollRestoration];

                        // Active & detached Document metadata and live collections
                        out.docMeta = {
                            charset: document.characterSet,
                            charsetAlias: document.charset,
                            inputEncoding: document.inputEncoding,
                            contentType: document.contentType,
                            compatMode: document.compatMode,
                            scrollingIsHtml: document.scrollingElement === document.documentElement,
                            domain: document.domain,
                            referrer: document.referrer,
                            hidden: document.hidden,
                            visibilityState: document.visibilityState,
                            hasFocus: document.hasFocus(),
                        };
                        document.dir = "RTL";
                        out.docDir = [document.dir, document.documentElement.dir];
                        out.sameCollections = [
                            document.scripts === document.scripts,
                            document.forms === document.forms,
                            document.images === document.images,
                            document.links === document.links,
                        ];
                        out.colCountsBefore = [
                            document.scripts.length,
                            document.forms.length,
                            document.images.length,
                            document.links.length,
                        ];
                        document.getElementById("a2").setAttribute("href", "/now");
                        out.linksAfterHref = document.links.length;

                        const off = document.implementation.createHTMLDocument("off");
                        out.offDoc = {
                            loc: off.location,
                            hidden: off.hidden,
                            vis: off.visibilityState,
                            focus: off.hasFocus(),
                            compat: off.compatMode,
                            domain: off.domain,
                            referrer: off.referrer,
                        };

                        // Iframes: same-origin, sandboxed opaque, quirks mode
                        const same = document.getElementById("same");
                        out.sameFrame = {
                            locSame: same.contentWindow.location === same.contentDocument.location,
                            origin: same.contentWindow.origin,
                            secure: same.contentWindow.isSecureContext,
                            referrer: same.contentDocument.referrer,
                            domain: same.contentDocument.domain,
                        };
                        const sb = document.getElementById("sandboxed");
                        let sbCrossErr = "none";
                        try { void sb.contentWindow.origin; } catch (e) { sbCrossErr = e.name; }
                        out.sbCrossErr = sbCrossErr;
                        const quirks = document.getElementById("quirks");
                        out.quirks = {
                            compatMode: quirks.contentDocument.compatMode,
                            scrollingIsBody: quirks.contentDocument.scrollingElement === quirks.contentDocument.body,
                        };

                        // Node remaining methods
                        const norm = document.createElement("div");
                        norm.appendChild(document.createTextNode("a"));
                        norm.appendChild(document.createTextNode(""));
                        norm.appendChild(document.createTextNode("b"));
                        norm.normalize();
                        out.normCount = norm.childNodes.length;
                        out.normText = norm.firstChild.data;

                        const eq1 = document.createElement("div");
                        eq1.setAttribute("a", "1");
                        eq1.setAttribute("b", "2");
                        eq1.textContent = "x";
                        const eq2 = document.createElement("div");
                        eq2.setAttribute("b", "2");
                        eq2.setAttribute("a", "1");
                        eq2.textContent = "x";
                        out.equal = [eq1.isEqualNode(eq2), eq1.isEqualNode(null), eq1.isEqualNode(document.createElement("span"))];

                        const box = document.getElementById("box");
                        const form = document.getElementById("f1");
                        out.cmp = [
                            box.compareDocumentPosition(box),
                            document.body.compareDocumentPosition(box),
                            box.compareDocumentPosition(document.body),
                            box.compareDocumentPosition(form),
                            form.compareDocumentPosition(box),
                            (box.compareDocumentPosition(eq1) & 1) === 1,
                        ];

                        const xmlEl = document.createElementNS("urn:example", "ex:root");
                        xmlEl.setAttributeNS("http://www.w3.org/2000/xmlns/", "xmlns", "urn:def");
                        xmlEl.setAttributeNS("http://www.w3.org/2000/xmlns/", "xmlns:foo", "urn:foo");
                        out.ns = [
                            xmlEl.lookupNamespaceURI("ex"),
                            xmlEl.lookupNamespaceURI("foo"),
                            xmlEl.lookupNamespaceURI(null),
                            xmlEl.lookupPrefix("urn:foo"),
                            xmlEl.isDefaultNamespace("urn:example"),
                            xmlEl.isDefaultNamespace("urn:def"),
                        ];

                        // Element.classList / DOMTokenList
                        out.classSame = box.classList === box.classList;
                        box.classList.add("gamma", "alpha");
                        out.classAfterAdd = [box.classList.length, box.classList.value, box.classList[0], box.classList.item(2), box.classList.contains(""), box.classList.contains("a b")];
                        out.classIter = [...box.classList];
                        out.classToggle = [box.classList.toggle("beta"), box.classList.toggle("beta", false), box.classList.toggle("delta", true)];
                        out.classReplace = [box.classList.replace("missing", "z"), box.classList.replace("alpha", "omega")];
                        box.classList.remove("gamma");
                        out.classToString = box.classList.toString();
                        box.classList = "one two";
                        out.classPutForwards = box.getAttribute("class");
                        out.classErrors = [];
                        for (const fn of [
                            () => box.classList.add(""),
                            () => box.classList.add("a b"),
                            () => box.classList.supports("x"),
                        ]) {
                            try { fn(); out.classErrors.push("ok"); } catch (e) { out.classErrors.push(e.name); }
                        }

                        // HTMLElement.dataset / DOMStringMap
                        out.dataSame = box.dataset === box.dataset;
                        out.dataInit = [box.dataset.userId, "userId" in box.dataset, Object.keys(box.dataset)];
                        box.dataset.newKey = "val";
                        box.dataset.nullVal = null;
                        box.dataset[0] = "zero";
                        out.dataAttr = [box.getAttribute("data-new-key"), box.getAttribute("data-null-val"), box.dataset[0]];
                        delete box.dataset.userId;
                        out.dataDeleted = ["userId" in box.dataset, box.hasAttribute("data-user-id")];
                        out.dataErrors = [];
                        for (const fn of [
                            () => { box.dataset["bad-a"] = "1"; },
                            () => { box.dataset["bad key"] = "1"; },
                        ]) {
                            try { fn(); out.dataErrors.push("ok"); } catch (e) { out.dataErrors.push(e.name); }
                        }
                        const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
                        svg.dataset.svgTest = "ok";
                        out.svgData = svg.getAttribute("data-svg-test");

                        // getAttributeNames (mutable), *AttributeNS, insertAdjacent*, innerHTML/outerHTML, HTMLElement attrs
                        const names = box.getAttributeNames();
                        names.push("mutated");
                        out.attrNamesMutable = names.includes("mutated") && !box.getAttributeNames().includes("mutated");
                        box.setAttributeNS("urn:ns", "p:item", "v1");
                        out.nsAttrs = [
                            box.hasAttributeNS("urn:ns", "item"),
                            box.getAttributeNS("urn:ns", "item"),
                            box.getAttribute("p:item"),
                        ];
                        box.removeAttributeNS("urn:ns", "item");
                        out.nsRemoved = box.hasAttributeNS("urn:ns", "item");

                        const host = document.createElement("div");
                        host.innerHTML = "<p>a &amp; b<br><p>second</p><script>window.__innerScriptRan = true;</script>";
                        out.innerScriptRan = Boolean(window.__innerScriptRan);
                        out.innerHtml = host.innerHTML;
                        const span = document.createElement("span");
                        host.firstChild.insertAdjacentElement("beforebegin", span);
                        host.firstChild.insertAdjacentText("afterend", "txt");
                        host.firstChild.insertAdjacentHTML("beforeend", "<b>bold</b>");
                        out.adjacent = host.innerHTML;
                        host.firstChild.outerHTML = "<em>replaced</em>";
                        out.outer = host.innerHTML;
                        host.innerHTML = null;
                        out.innerCleared = host.innerHTML;
                        host.innerHTML = undefined;
                        out.innerUndefined = host.innerHTML;

                        try { document.documentElement.outerHTML = "<x></x>"; out.outerDocErr = "ok"; } catch (e) { out.outerDocErr = e.name; }

                        box.title = "tip";
                        box.lang = "en";
                        box.dir = "AUTO";
                        out.htmlAttrs = [box.title, box.lang, box.dir];

                        // Illegal receiver checks
                        out.illegal = [];
                        for (const fn of [
                            () => Object.getOwnPropertyDescriptor(window.location, "href").get.call({}),
                            () => Object.getOwnPropertyDescriptor(History.prototype, "length").get.call({}),
                            () => DOMTokenList.prototype.contains.call({}, "a"),
                            () => Element.prototype.getAttributeNames.call({}),
                        ]) {
                            try { fn(); out.illegal.push("ok"); } catch (e) { out.illegal.push(e.name); }
                        }

                        // Remove iframe and verify retired doc state
                        const oldSameDoc = same.contentDocument;
                        const oldSameLoc = same.contentWindow.location;
                        same.remove();
                        out.retiredDoc = [oldSameDoc.location, oldSameDoc.hidden, oldSameDoc.hasFocus(), oldSameLoc.href, oldSameLoc.origin];
                        return out;
                    })()
                    """
                )

                assert result["alias"] is True
                updated = base + "/updated%20path?q=1#frag"
                assert result["anchor"] == [
                    updated,
                    updated,
                    [["href", None], ["href", "../a b?q=1#frag"]],
                ]
                assert result["winOrigin"] == base
                assert result["secure"] is True
                assert result["winName"] == "main-win"
                assert result["locSame"] is True and result["histSame"] is True
                assert result["loc"] == {
                    "href": base + "/page?a=1#init",
                    "origin": base,
                    "protocol": "http:",
                    "host": f"127.0.0.1:{server.server_port}",
                    "hostname": "127.0.0.1",
                    "port": str(server.server_port),
                    "pathname": "/page",
                    "search": "?a=1",
                    "hash": "#init",
                    "str": base + "/page?a=1#init",
                }
                assert result["afterHash"] == [
                    "#updated",
                    base + "/page?a=1#updated",
                    base + "/page?a=1#updated",
                    base + "/page?a=1#updated",
                ]
                assert result["histLen"] == 2 and result["histState"] is None
                assert result["scrollDefault"] == "auto"
                assert result["scrollManual"] == "manual"
                assert result["scrollInvalid"] == ["none", "manual"]
                assert result["docMeta"] == {
                    "charset": "UTF-8",
                    "charsetAlias": "UTF-8",
                    "inputEncoding": "UTF-8",
                    "contentType": "text/html",
                    "compatMode": "CSS1Compat",
                    "scrollingIsHtml": True,
                    "domain": "127.0.0.1",
                    "referrer": "",
                    "hidden": False,
                    "visibilityState": "visible",
                    "hasFocus": True,
                }
                assert result["docDir"] == ["rtl", "rtl"]
                assert result["sameCollections"] == [True, True, True, True]
                assert result["colCountsBefore"] == [1, 1, 1, 1]
                assert result["linksAfterHref"] == 2
                assert result["offDoc"] == {
                    "loc": None,
                    "hidden": True,
                    "vis": "hidden",
                    "focus": False,
                    "compat": "CSS1Compat",
                    "domain": "127.0.0.1",
                    "referrer": "",
                }
                assert result["sameFrame"] == {
                    "locSame": True,
                    "origin": base,
                    "secure": True,
                    "referrer": base + "/page?a=1",
                    "domain": "127.0.0.1",
                }
                assert result["sbCrossErr"] == "SecurityError"
                assert result["quirks"] == {"compatMode": "BackCompat", "scrollingIsBody": True}
                assert result["normCount"] == 1 and result["normText"] == "ab"
                assert result["equal"] == [True, False, False]
                assert result["cmp"] == [0, 20, 10, 4, 2, True]
                assert result["ns"] == ["urn:example", "urn:foo", "urn:def", "foo", False, True]
                assert result["classSame"] is True
                assert result["classAfterAdd"] == [
                    3,
                    "alpha beta gamma",
                    "alpha",
                    "gamma",
                    False,
                    False,
                ]
                assert result["classIter"] == ["alpha", "beta", "gamma"]
                assert result["classToggle"] == [False, False, True]
                assert result["classReplace"] == [False, True]
                assert result["classToString"] == "omega delta"
                assert result["classPutForwards"] == "one two"
                assert result["classErrors"] == [
                    "SyntaxError",
                    "InvalidCharacterError",
                    "TypeError",
                ]
                assert result["dataSame"] is True
                assert result["dataInit"] == ["42", True, ["userId"]]
                assert result["dataAttr"] == ["val", "null", "zero"]
                assert result["dataDeleted"] == [False, False]
                assert result["dataErrors"] == ["SyntaxError", "InvalidCharacterError"]
                assert result["svgData"] == "ok"
                assert result["attrNamesMutable"] is True
                assert result["nsAttrs"] == [True, "v1", "v1"]
                assert result["nsRemoved"] is False
                assert result["innerScriptRan"] is False
                assert (
                    result["innerHtml"]
                    == "<p>a &amp; b<br></p><p>second</p><script>window.__innerScriptRan = true;</script>"
                )
                assert (
                    result["adjacent"]
                    == "<span><b>bold</b></span>txt<p>a &amp; b<br></p><p>second</p><script>window.__innerScriptRan = true;</script>"
                )
                assert (
                    result["outer"]
                    == "<em>replaced</em>txt<p>a &amp; b<br></p><p>second</p><script>window.__innerScriptRan = true;</script>"
                )
                assert result["innerCleared"] == ""
                assert result["innerUndefined"] == "undefined"
                assert result["outerDocErr"] == "NoModificationAllowedError"
                assert result["htmlAttrs"] == ["tip", "en", "auto"]
                assert result["illegal"] == ["TypeError", "TypeError", "TypeError", "TypeError"]
                assert result["retiredDoc"] == [None, True, False, base + "/child", base]

                # MutationObserver observes dataset and normalize edits.
                obs = page.evaluate_json(
                    """
                    (() => {
                        window.__obs = [];
                        const target = document.createElement("div");
                        const observer = new MutationObserver(records => {
                            for (const r of records) window.__obs.push([r.type, r.attributeName, r.oldValue]);
                        });
                        observer.observe(target, { attributes: true, attributeOldValue: true });
                        target.dataset.fooBar = "1";
                        target.dataset.fooBar = "2";
                        delete target.dataset.fooBar;
                        return true;
                    })()
                    """
                )
                assert obs is True
                assert page.evaluate_json("window.__obs") == [
                    ["attributes", "data-foo-bar", None],
                    ["attributes", "data-foo-bar", "1"],
                    ["attributes", "data-foo-bar", "2"],
                ]
                page.close()
        finally:
            server.shutdown()
            thread.join()


def test_wapi2_forms_cookies_and_state_pseudoclasses(tmp_path):
    import json
    from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

    from pyv8c import LogConfig

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            if self.path.startswith("/page"):
                body = (
                    b"<!doctype html><html><body>"
                    b"<datalist id='dl1'><option value='a'></datalist>"
                    b"<form id='f' name='myform' target='_self' accept-charset='utf-8'>"
                    b"<fieldset id='fs1' name='grpfs'>"
                    b"<label id='lbl1' for='t1'>Name</label>"
                    b"<label id='lblEmpty'>NoControl</label>"
                    b"<input id='t1' name='user' value='init' list='dl1'>"
                    b"<input id='h1' type='hidden' name='tok' value='v'>"
                    b"<input id='cb1' type='checkbox' name='agree' checked>"
                    b"<input id='r1' type='radio' name='grp' value='r1' checked>"
                    b"<input id='r2' type='radio' name='grp' value='r2'>"
                    b"<textarea id='ta1' name='bio'>hello\r\nworld</textarea>"
                    b"<select id='sel1' name='pick'>"
                    b"<optgroup id='og1' label='G1'><option id='o1' value='v1'>  One  \n two </option>"
                    b"<option id='o2' label='Custom2'>Two</option></optgroup></select>"
                    b"<button id='b1' name='act' value='go'>Go</button>"
                    b"</fieldset>"
                    b"<option id='looseOpt'>Loose</option>"
                    b"</form>"
                    b"<input id='extInp' form='f' name='ext' required>"
                    b"<button id='extSub' form='f' type='submit'>Ext</button>"
                    b"<iframe id='sb' sandbox='allow-scripts' src='/sb'></iframe>"
                    b"</body></html>"
                )
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Set-Cookie", "sec_from_http=orig; Path=/; HttpOnly")
                self.send_header("Set-Cookie", "vis_from_http=1; Path=/")
            elif self.path == "/sb":
                body = (
                    b"<!doctype html><html><body><script>"
                    b"try { document.cookie = 'x=1'; window.__sbCookieErr = 'ok'; }"
                    b"catch (e) { window.__sbCookieErr = e.name; }"
                    b"</script></body></html>"
                )
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
            elif self.path == "/echo":
                body = self.headers.get("Cookie", "").encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "text/plain")
            else:
                self.send_error(404)
                return
            self.send_header("Cache-Control", "no-store")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    log_path = tmp_path / "wapi2_cookies.jsonl"
    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        base = f"http://127.0.0.1:{server.server_port}"
        try:
            with Browser(log=LogConfig(output=log_path, format="jsonl", level="TRACE")) as browser:
                with browser.new_profile() as profile:
                    with profile.new_page() as page:
                        assert page.goto(base + "/page") == base + "/page"
                        result = page.evaluate_json(
                            r"""
                            (() => {
                              const out = {};
                              out.cookieInit = document.cookie;
                              document.cookie = "js1=hello; Path=/";
                              document.cookie = "js_http=bad; Path=/; HttpOnly";
                              document.cookie = "sec_from_http=hacked; Path=/";
                              document.cookie = "sec_from_http=; Max-Age=0; Path=/";
                              document.cookie = "js_del=temp; Path=/";
                              out.cookieMid = document.cookie;
                              document.cookie = "js_del=; Max-Age=0; Path=/";
                              document.cookie = "js_sec=1; Path=/; Secure";
                              out.cookieAfter = document.cookie;

                              const off = document.implementation.createHTMLDocument("off");
                              let offSetErr = "none";
                              try { off.cookie = "off=1"; } catch (e) { offSetErr = e.name; }
                              out.offCookie = [off.cookie, offSetErr];

                              const sb = document.getElementById("sb");
                              out.sbDocIsNull = sb.contentDocument === null;

                              const form = document.getElementById("f");
                              out.formMeta = [
                                form.name, form.method, form.enctype, form.encoding, form.target,
                                form.noValidate, form.acceptCharset, form.autocomplete, form.action,
                                form.length, form.elements === form.elements, form.elements.length,
                                form[0] === form.elements[0], [...form].length,
                              ];
                              const badForm = document.createElement("form");
                              badForm.setAttribute("method", "BOGUS");
                              badForm.setAttribute("enctype", "BOGUS");
                              badForm.setAttribute("autocomplete", "BOGUS");
                              out.formInvalidEnums = [
                                badForm.method, badForm.enctype, badForm.encoding,
                                badForm.autocomplete, badForm.action,
                              ];

                              const rnl = form.elements.namedItem("grp");
                              out.rnl = [
                                rnl instanceof RadioNodeList,
                                form.elements.grp === rnl,
                                form.grp === rnl,
                                rnl.length,
                                rnl.value,
                              ];
                              rnl.value = "r2";
                              out.rnlAfterSet = [
                                rnl.value,
                                document.getElementById("r1").checked,
                                document.getElementById("r2").checked,
                              ];
                              rnl.value = "missing";
                              out.rnlAfterMissing = [rnl.value, document.getElementById("r2").checked];

                              const btn = document.getElementById("b1");
                              const btnDef = document.createElement("button");
                              const btnBad = document.createElement("button");
                              btnBad.setAttribute("type", "bogus");
                              btnBad.setAttribute("formmethod", "bogus");
                              btnBad.setAttribute("formenctype", "bogus");
                              out.btn = [
                                btn.form === form, btn.name, btn.value, btn.type,
                                btnDef.type, btnDef.formMethod, btnDef.formEnctype, btnDef.formAction,
                                btnBad.type, btnBad.formMethod, btnBad.formEnctype,
                              ];

                              const inp = document.getElementById("t1");
                              const hid = document.getElementById("h1");
                              const extInp = document.getElementById("extInp");
                              const extSub = document.getElementById("extSub");
                              let sizeErr = "none"; try { inp.size = 0; } catch (e) { sizeErr = e.name; }
                              let maxLenErr = "none"; try { inp.maxLength = -2; } catch (e) { maxLenErr = e.name; }
                              out.inp = [
                                inp.form === form, inp.defaultValue, inp.value, inp.size,
                                inp.maxLength, inp.minLength, sizeErr, maxLenErr,
                                hid.labels === null ? null : hid.labels.length,
                                inp.labels.length, inp.labels[0] === document.getElementById("lbl1"),
                                inp.list === document.getElementById("dl1"),
                                extInp.form === form, extSub.form === form,
                              ];

                              const ta = document.getElementById("ta1");
                              ta.rows = 0; ta.cols = 0;
                              let taMaxErr = "none"; try { ta.maxLength = -1; } catch (e) { taMaxErr = e.name; }
                              out.ta = [
                                ta.form === form, ta.type, ta.defaultValue, ta.value, ta.textLength,
                                ta.rows, ta.cols, ta.getAttribute("rows"), ta.getAttribute("cols"),
                                ta.maxLength, ta.minLength, taMaxErr, ta.wrap,
                              ];

                              const sel = document.getElementById("sel1");
                              const opt1 = document.getElementById("o1");
                              const opt2 = document.getElementById("o2");
                              const looseOpt = document.getElementById("looseOpt");
                              out.sel = [
                                sel.form === form, sel.type, sel.size, sel.length, sel.selectedIndex,
                                sel.options === sel.options, sel.options.length, sel.options.selectedIndex,
                                sel.selectedOptions === sel.selectedOptions, sel.selectedOptions.length,
                                sel[0] === opt1, [...sel].length, sel.item(1) === opt2,
                                sel.namedItem("o2") === opt2, opt1.form === form,
                                opt1.index, opt2.index, opt1.text, opt1.label, opt2.text, opt2.label,
                                looseOpt.form, looseOpt.index,
                              ];
                              sel.selectedIndex = -1;
                              out.selNone = [sel.selectedIndex, sel.value, sel.selectedOptions.length];
                              sel.selectedIndex = 1;
                              out.selIdx1 = [sel.selectedIndex, sel.value, opt2.selected];
                              sel.options.length = 1;
                              out.selTrunc = [sel.length, sel.options.length];
                              sel.options.length = 3;
                              out.selGrow = [sel.length, sel.options[2].tagName];
                              sel.remove(2);
                              out.selAfterRemove = sel.length;

                              const lbl1 = document.getElementById("lbl1");
                              const lblEmpty = document.getElementById("lblEmpty");
                              const fs = document.getElementById("fs1");
                              const og = document.getElementById("og1");
                              out.lblFs = [
                                lbl1.htmlFor, lbl1.control === inp, lbl1.form === form,
                                lblEmpty.control, lblEmpty.form,
                                fs.form === form, fs.name, fs.type, fs.elements === fs.elements,
                                fs.elements.length, og.label,
                              ];

                              const cb = document.getElementById("cb1");
                              cb.checked = true;
                              cb.indeterminate = true;
                              const phEmpty = document.createElement("input");
                              phEmpty.setAttribute("placeholder", "");
                              location.hash = "t1";
                              const targetOn = inp.matches(":target");
                              location.hash = "other";
                              const targetOff = inp.matches(":target");
                              out.pseudo = {
                                btnOptional: btn.matches(":optional"),
                                hidOptional: hid.matches(":optional"),
                                cbCheckedWhenIndet: cb.matches(":checked"),
                                cbIndet: cb.matches(":indeterminate"),
                                phEmptyShown: phEmpty.matches(":placeholder-shown"),
                                extSubDefault: extSub.matches(":default"),
                                btnDefault: btn.matches(":default"),
                                formInvalidWhenExtEmpty: form.matches(":invalid"),
                                targetOn,
                                targetOff,
                              };
                              extInp.value = "filled";
                              out.pseudo.formValidWhenExtFilled = form.matches(":valid");

                              inp.value = "changed";
                              cb.checked = false;
                              ta.value = "changed-ta";
                              let cancelCount = 0;
                              const cancelFn = e => { cancelCount += 1; e.preventDefault(); };
                              form.addEventListener("reset", cancelFn);
                              form.reset();
                              out.resetCanceled = [cancelCount, inp.value, cb.checked, ta.value];
                              form.removeEventListener("reset", cancelFn);

                              let resetCount = 0;
                              form.onreset = () => {
                                resetCount += 1;
                                form.reset();
                              };
                              form.reset();
                              out.afterReset = [resetCount, inp.value, cb.checked, cb.indeterminate, ta.value];
                              form.onreset = null;

                              out.illegal = [];
                              for (const fn of [
                                () => Object.getOwnPropertyDescriptor(HTMLFormElement.prototype, "elements").get.call({}),
                                () => HTMLFormElement.prototype.reset.call({}),
                                () => Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "selectedIndex").get.call({}),
                                () => Object.getOwnPropertyDescriptor(RadioNodeList.prototype, "value").get.call({}),
                                () => Object.getOwnPropertyDescriptor(HTMLOptionsCollection.prototype, "length").get.call({}),
                              ]) {
                                try { fn(); out.illegal.push("ok"); } catch (e) { out.illegal.push(e.name); }
                              }
                              return out;
                            })()
                            """
                        )
                        assert result["cookieInit"] == "vis_from_http=1"
                        assert result["cookieMid"] == "vis_from_http=1; js1=hello; js_del=temp"
                        assert result["cookieAfter"] == "vis_from_http=1; js1=hello; js_sec=1"
                        assert result["offCookie"] == ["", "none"]
                        assert result["sbDocIsNull"] is True
                        assert result["formMeta"] == [
                            "myform",
                            "get",
                            "application/x-www-form-urlencoded",
                            "application/x-www-form-urlencoded",
                            "_self",
                            False,
                            "utf-8",
                            "on",
                            base + "/page",
                            11,
                            True,
                            11,
                            True,
                            11,
                        ]
                        assert result["formInvalidEnums"] == [
                            "get",
                            "application/x-www-form-urlencoded",
                            "application/x-www-form-urlencoded",
                            "on",
                            base + "/page",
                        ]
                        assert result["rnl"] == [True, True, True, 2, "r1"]
                        assert result["rnlAfterSet"] == ["r2", False, True]
                        assert result["rnlAfterMissing"] == ["r2", True]
                        assert result["btn"] == [
                            True,
                            "act",
                            "go",
                            "submit",
                            "submit",
                            "",
                            "",
                            base + "/page",
                            "submit",
                            "get",
                            "application/x-www-form-urlencoded",
                        ]
                        assert result["inp"] == [
                            True,
                            "init",
                            "init",
                            20,
                            -1,
                            -1,
                            "IndexSizeError",
                            "IndexSizeError",
                            None,
                            1,
                            True,
                            True,
                            True,
                            True,
                        ]
                        assert result["ta"] == [
                            True,
                            "textarea",
                            "hello\nworld",
                            "hello\nworld",
                            11,
                            2,
                            20,
                            "2",
                            "20",
                            -1,
                            -1,
                            "IndexSizeError",
                            "",
                        ]
                        assert result["sel"] == [
                            True,
                            "select-one",
                            0,
                            2,
                            0,
                            True,
                            2,
                            0,
                            True,
                            1,
                            True,
                            2,
                            True,
                            True,
                            True,
                            0,
                            1,
                            "One two",
                            "One two",
                            "Two",
                            "Custom2",
                            None,
                            0,
                        ]
                        assert result["selNone"] == [-1, "", 0]
                        assert result["selIdx1"] == [1, "Two", True]
                        assert result["selTrunc"] == [1, 1]
                        assert result["selGrow"] == [3, "OPTION"]
                        assert result["selAfterRemove"] == 2
                        assert result["lblFs"] == [
                            "t1",
                            True,
                            True,
                            None,
                            None,
                            True,
                            "grpfs",
                            "fieldset",
                            True,
                            8,
                            "G1",
                        ]
                        assert result["pseudo"] == {
                            "btnOptional": True,
                            "hidOptional": True,
                            "cbCheckedWhenIndet": False,
                            "cbIndet": True,
                            "phEmptyShown": True,
                            "extSubDefault": False,
                            "btnDefault": True,
                            "formInvalidWhenExtEmpty": True,
                            "targetOn": True,
                            "targetOff": False,
                            "formValidWhenExtFilled": True,
                        }
                        assert result["resetCanceled"] == [1, "changed", False, "changed-ta"]
                        assert result["afterReset"] == [1, "init", True, True, "hello\nworld"]
                        assert result["illegal"] == ["TypeError"] * 5

                        wire = page.fetch("/echo", timeout=5)
                        assert (
                            wire.text == "sec_from_http=orig; vis_from_http=1; js1=hello; js_sec=1"
                        )
                        req = page.request(base + "/echo", timeout=5)
                        assert (
                            req.text == "sec_from_http=orig; vis_from_http=1; js1=hello; js_sec=1"
                        )
                        assert (
                            profile.cookies.header_for(base + "/", include_http_only=False)
                            == "vis_from_http=1; js1=hello; js_sec=1"
                        )
                        assert (
                            profile.cookies.header_for(base + "/", include_http_only=True)
                            == "sec_from_http=orig; vis_from_http=1; js1=hello; js_sec=1"
                        )

                    # Sibling page in same profile sees script-written cookies.
                    with profile.new_page() as sibling:
                        assert sibling.goto(base + "/page") == base + "/page"
                        assert (
                            sibling.evaluate("document.cookie")
                            == "vis_from_http=1; js1=hello; js_sec=1"
                        )

                # Separate profile is isolated.
                with browser.new_profile() as other:
                    with other.new_page() as other_page:
                        assert other_page.goto(base + "/page") == base + "/page"
                        assert other_page.evaluate("document.cookie") == "vis_from_http=1"

            rows = [json.loads(line) for line in log_path.read_text(encoding="utf8").splitlines()]
            cookie_results = [r for r in rows if r["name"] == "cookie.store.result"]
            cookie_rejects = [r for r in rows if r["name"] == "cookie.rejected"]
            assert any(
                r["fields"].get("source") == "script" and r["fields"].get("name") == "js1"
                for r in cookie_results
            )
            assert any(
                r["fields"].get("source") == "script"
                and r["fields"].get("action") == "rejected_http_only_overwrite"
                for r in cookie_results
            )
            assert any(
                r["fields"].get("source") == "script"
                and r["fields"].get("reason") == "http_only_from_script"
                for r in cookie_rejects
            )
        finally:
            server.shutdown()
            thread.join()


def test_wapi3_performance_events_promises_and_scripts():
    import base64
    import json
    import time
    from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

    data_b64 = base64.b64encode(b"window.__wapi3Log.push('data-b64');").decode("ascii")
    slow_entered = threading.Event()
    slow_release = threading.Event()
    opaque_result: dict = {}
    opaque_done = threading.Event()

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            if self.path == "/opaque":
                length = int(self.headers.get("Content-Length", "0"))
                opaque_result.update(json.loads(self.rfile.read(length).decode("utf-8")))
                opaque_done.set()
                self.send_response(204)
                self.send_header("Access-Control-Allow-Origin", "*")
                self.end_headers()
                return
            self.send_error(404)

        def do_GET(self):
            if self.path == "/page":
                body = (
                    b"<!doctype html><html><head><meta charset='utf-8'></head><body></body></html>"
                )
                ctype = "text/html; charset=utf-8"
            elif self.path == "/throw.js":
                body = b"throw new RangeError('boom');\n"
                ctype = "application/javascript"
            elif self.path == "/syntax.js":
                body = b"const = ;\n"
                ctype = "application/javascript"
            elif self.path == "/slow.js":
                slow_entered.set()
                slow_release.wait(3)
                body = b"window.__wapi3Late = true;"
                ctype = "application/javascript"
            elif self.path == "/ord1.js":
                time.sleep(0.05)
                body = b"window.__ord.push(1);"
                ctype = "application/javascript"
            elif self.path == "/ord2.js":
                body = b"window.__ord.push(2);"
                ctype = "application/javascript"
            elif self.path == "/worker.js":
                body = (
                    b"self.onmessage = async () => {"
                    b"  performance.mark('wm');"
                    b"  const est = await navigator.storage.estimate();"
                    b"  const dig = new Uint8Array(await crypto.subtle.digest('SHA-256', new TextEncoder().encode('abc')));"
                    b"  postMessage({"
                    b"    marks: performance.getEntriesByType('mark').length,"
                    b"    quotaOk: est.quota > 0,"
                    b"    uuidOk: /^[0-9a-f-]{36}$/.test(crypto.randomUUID()),"
                    b"    sha256Len: dig.byteLength,"
                    b"  });"
                    b"};"
                )
                ctype = "application/javascript"
            else:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Type", ctype)
            self.send_header("Cache-Control", "no-store")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            try:
                self.wfile.write(body)
            except OSError:
                pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    base = f"http://127.0.0.1:{server.server_port}"
    try:
        with Browser() as browser:
            with browser.new_profile() as profile:
                with profile.new_page() as page:
                    assert page.goto(base + "/page", timeout=10) == base + "/page"
                    script = f"""(async () => {{
                      const out = {{}};
                      // 1. Performance Timeline
                      const orig = {{ a: 1 }};
                      const m1 = performance.mark("m1", {{ startTime: 60, detail: orig }});
                      orig.a = 99;
                      const m2 = performance.mark("m2", {{ startTime: 42.5, detail: null }});
                      const standalone = new PerformanceMark("standalone", {{ startTime: 7, detail: {{ s: true }} }});
                      performance.mark("gc-me", {{ startTime: 1 }});
                      let negErr = "", cloneErr = "", badMeasErr = "", all3Err = "", odErr = "", oeErr = "";
                      try {{ performance.mark("neg", {{ startTime: -1 }}); }} catch (e) {{ negErr = e.name; }}
                      try {{ performance.mark("fn", {{ detail: () => {{}} }}); }} catch (e) {{ cloneErr = e.name; }}
                      try {{ performance.measure("bad", "nope"); }} catch (e) {{ badMeasErr = e.name; }}
                      try {{ performance.measure("a3", {{ start: 1, duration: 2, end: 3 }}); }} catch (e) {{ all3Err = e.name; }}
                      try {{ performance.measure("od", {{ duration: 5 }}); }} catch (e) {{ odErr = e.name; }}
                      try {{ performance.measure("oe", {{ start: 1 }}, "m1"); }} catch (e) {{ oeErr = e.name; }}
                      const dur1 = performance.measure("dur1", "m2", "m1");
                      const dur2 = performance.measure("dur2", {{ start: 10, end: 25, detail: "span" }});
                      const dur3 = performance.measure("dur3", {{ start: 5, duration: 12 }});
                      const dur4 = performance.measure("dur4", {{ duration: 10, end: 45 }});
                      const dur5 = performance.measure("dur5", null);
                      performance.mark("dup", {{ startTime: 10 }});
                      performance.mark("dup", {{ startTime: 25 }});
                      const dupM = performance.measure("dupM", "dup", "dup");
                      performance.onresourcetimingbufferfull = () => {{}};
                      const hasBufHandler = typeof performance.onresourcetimingbufferfull === "function";
                      performance.onresourcetimingbufferfull = null;
                      performance.setResourceTimingBufferSize(10);
                      performance.clearResourceTimings();
                      out.perf = {{
                        m1Ok: m1 instanceof PerformanceMark && m1 instanceof PerformanceEntry && m1.duration === 0 && m1.detail.a === 1 && m1.detail === m1.detail,
                        m2Null: m2.detail === null,
                        standaloneCount: performance.getEntriesByName("standalone").length,
                        standaloneOk: standalone instanceof PerformanceMark && standalone.startTime === 7 && standalone.detail.s === true,
                        sameIdentity: performance.getEntriesByName("m1")[0] === m1,
                        gcEntrySurvived: performance.getEntriesByName("gc-me").length === 1,
                        errs: [negErr, cloneErr, badMeasErr, all3Err, odErr, oeErr],
                        durOk: dur1.startTime === m2.startTime && dur1.duration === 17.5 && dur2.duration === 15 && dur2.detail === "span" && dur3.duration === 12 && dur4.startTime === 35 && dur5.startTime === 0 && dupM.startTime === 25,
                        byTypeMark: performance.getEntriesByType("mark").map(e => e.name),
                        byTypeMeasure: performance.getEntriesByType("measure").map(e => e.name),
                        toJsonOk: typeof performance.toJSON().timeOrigin === "number" && m2.toJSON().entryType === "mark",
                        hasBufHandler,
                      }};
                      performance.clearMarks("dup");
                      out.perf.afterClearDup = performance.getEntriesByName("dup").length;
                      performance.clearMarks();
                      performance.clearMeasures();
                      out.perf.afterClearAll = performance.getEntries().length;

                      // 2. Events & Abort
                      const ev = new Event("a");
                      let insideInit = null;
                      const et = new EventTarget();
                      et.addEventListener("a", e => {{ e.initEvent("b", true, true); insideInit = e.type; }});
                      et.dispatchEvent(ev);
                      ev.preventDefault();
                      ev.initEvent("c", true, true);
                      const ce = new CustomEvent("x", {{ detail: 1 }});
                      ce.initCustomEvent("y", true, false, 99);
                      const eeDef = new ErrorEvent("error");
                      const ee = new ErrorEvent("error", {{ message: "boom", filename: "a.js", lineno: 3, colno: 7, error: 42 }});
                      const ac = new AbortController();
                      let abortHits = 0;
                      const detachedTarget = new EventTarget();
                      let detachedHits = 0;
                      ac.signal.addEventListener("abort", () => {{ abortHits += 1; }});
                      detachedTarget.addEventListener("ping", () => {{ detachedHits += 1; }}, {{ signal: ac.signal }});
                      ac.abort("r1");
                      ac.abort("r2");
                      detachedTarget.dispatchEvent(new Event("ping"));
                      const anySig = AbortSignal.any([ac.signal, new AbortController().signal]);
                      const timed = AbortSignal.timeout(15);
                      await new Promise(r => timed.addEventListener("abort", r, {{ once: true }}));
                      out.events = {{
                        tsOk: typeof ev.timeStamp === "number" && ev.timeStamp >= 0,
                        init: [insideInit, ev.type, ev.bubbles, ev.cancelable, ev.defaultPrevented],
                        customInit: [ce.type, ce.bubbles, ce.cancelable, ce.detail],
                        eeDef: [eeDef.message, eeDef.filename, eeDef.lineno, eeDef.colno, eeDef.error === undefined],
                        ee: [ee instanceof ErrorEvent, ee.message, ee.filename, ee.lineno, ee.colno, ee.error, ee.isTrusted],
                        abort: [abortHits, ac.signal.reason, detachedHits, anySig.aborted, anySig.reason, timed.reason.name],
                      }};

                      // 3. StorageManager, Crypto, SubtleCrypto.digest
                      const est0 = await navigator.storage.estimate();
                      localStorage.setItem("k", "value123");
                      const est1 = await navigator.storage.estimate();
                      const persisted = await navigator.storage.persisted();
                      const persist = await navigator.storage.persist();
                      const uuid = crypto.randomUUID();
                      const u8 = new Uint8Array(16);
                      const sameView = crypto.getRandomValues(u8) === u8;
                      let rndFloat = "", rndBig = "", emptyAlg = "", nullAlg = "", md5Alg = "";
                      try {{ crypto.getRandomValues(new Float32Array(1)); }} catch (e) {{ rndFloat = e.name; }}
                      try {{ crypto.getRandomValues(new Uint8Array(65537)); }} catch (e) {{ rndBig = e.name; }}
                      const hex = ab => Array.from(new Uint8Array(ab)).map(b => b.toString(16).padStart(2, "0")).join("");
                      const enc = new TextEncoder().encode("abc");
                      const sha1 = hex(await crypto.subtle.digest("SHA-1", enc));
                      const sha256 = hex(await crypto.subtle.digest({{ name: "sha-256" }}, enc.buffer));
                      const sha384 = (await crypto.subtle.digest("SHA-384", enc)).byteLength;
                      const sha512 = (await crypto.subtle.digest("SHA-512", enc)).byteLength;
                      try {{ await crypto.subtle.digest({{}}, enc); }} catch (e) {{ emptyAlg = e.name; }}
                      try {{ await crypto.subtle.digest(null, enc); }} catch (e) {{ nullAlg = e.name; }}
                      try {{ await crypto.subtle.digest("MD5", enc); }} catch (e) {{ md5Alg = e.name; }}

                      // Opaque sandbox iframe StorageManager rejects with TypeError.
                      const opaque = document.createElement("iframe");
                      opaque.setAttribute("sandbox", "allow-scripts");
                      opaque.srcdoc = `<script>(async () => {{
                        const r = {{}};
                        for (const m of ["estimate", "persisted", "persist"]) {{
                          try {{ await navigator.storage[m](); r[m] = "ok"; }} catch (e) {{ r[m] = e.name; }}
                        }}
                        await fetch("{base}/opaque", {{ method: "POST", body: JSON.stringify(r) }});
                      }})();<\\/script>`;
                      document.body.appendChild(opaque);

                      // Retired iframe StorageManager & in-flight script cancellation.
                      const temp = document.createElement("iframe");
                      document.body.appendChild(temp);
                      const tempStorage = temp.contentWindow.navigator.storage;
                      temp.remove();
                      let retiredErr = "";
                      try {{ await tempStorage.estimate(); }} catch (e) {{ retiredErr = e.name; }}

                      // Worker exposes performance, crypto, navigator.storage.
                      const worker = new Worker("/worker.js");
                      const workerRes = await new Promise((res, rej) => {{
                        worker.onmessage = e => res(e.data);
                        worker.onerror = e => rej(e.message || "worker error");
                        worker.postMessage("go");
                      }});
                      worker.terminate();

                      out.promises = {{
                        storageSame: navigator.storage === navigator.storage,
                        usageGrew: est0.quota > 0 && est1.usage > est0.usage,
                        persisted,
                        persist,
                        retiredErr,
                        cryptoSame: window.crypto === window.crypto && crypto.subtle === crypto.subtle,
                        uuidOk: /^[0-9a-f]{{8}}-[0-9a-f]{{4}}-4[0-9a-f]{{3}}-[89ab][0-9a-f]{{3}}-[0-9a-f]{{12}}$/.test(uuid),
                        sameView,
                        rndErrs: [rndFloat, rndBig],
                        sha1,
                        sha256,
                        sha384,
                        sha512,
                        algErrs: [emptyAlg, nullAlg, md5Alg],
                        workerRes,
                      }};

                      // 4. Dynamic classic scripts & attributes
                      window.__wapi3Log = [];
                      window.__ord = [];
                      const probe = document.createElement("script");
                      const initAsync = probe.async;
                      probe.setAttribute("async", "");
                      probe.removeAttribute("async");
                      probe.crossOrigin = "use-credentials";
                      probe.referrerPolicy = "NO-REFERRER";
                      probe.fetchPriority = "HIGH";
                      probe.integrity = "sha256-abc";
                      probe.charset = "utf-8";
                      probe.event = "onload";
                      probe.htmlFor = "window";

                      const tc = document.createElement("script");
                      tc.textContent = "window.__wapi3Log.push('tc');";
                      document.body.appendChild(tc);
                      tc.cloneNode(true);
                      document.body.appendChild(tc.cloneNode(true));

                      const it = document.createElement("script");
                      it.innerText = "window.__wapi3Log.push('it');";
                      document.body.appendChild(it);

                      const emptySrc = document.createElement("script");
                      emptySrc.textContent = "window.__wapi3Log.push('empty-body');";
                      const emptyRes = await new Promise(res => {{
                        emptySrc.onload = () => res("load");
                        emptySrc.onerror = e => res(e.type);
                        emptySrc.setAttribute("src", "");
                        document.body.appendChild(emptySrc);
                      }});

                      const d1 = document.createElement("script");
                      await new Promise(res => {{ d1.onload = res; d1.src = "data:text/javascript,window.__wapi3Log.push('d1')%3B"; document.body.appendChild(d1); }});
                      const d2 = document.createElement("script");
                      await new Promise(res => {{ d2.onload = res; d2.src = "data:text/javascript;base64,{data_b64}"; document.body.appendChild(d2); }});
                      const miss = document.createElement("script");
                      const missRes = await new Promise(res => {{ miss.onload = () => res("load"); miss.onerror = e => res(e.type); miss.src = "/missing.js"; document.body.appendChild(miss); }});

                      // Ordered dynamic classic scripts (async=false).
                      const o1 = document.createElement("script");
                      const o2 = document.createElement("script");
                      o1.async = false;
                      o2.async = false;
                      const o1p = new Promise(res => {{ o1.onload = res; }});
                      const o2p = new Promise(res => {{ o2.onload = res; }});
                      o1.src = "/ord1.js";
                      o2.src = "/ord2.js";
                      document.body.appendChild(o1);
                      document.body.appendChild(o2);
                      await Promise.all([o1p, o2p]);

                      const errs = [];
                      window.onerror = (msg, src, line, col, err) => {{
                        errs.push(["onerror", String(msg), String(src).split("/").pop(), line, col, err && err.name, document.currentScript && document.currentScript.tagName]);
                        return true;
                      }};
                      const onErr = e => errs.push(["listener", e instanceof ErrorEvent, e.defaultPrevented, e.lineno, e.colno, e.error && e.error.name, document.currentScript && document.currentScript.tagName]);
                      window.addEventListener("error", onErr);
                      const throwRes = await new Promise(res => {{
                        const s = document.createElement("script");
                        s.src = "/throw.js";
                        s.onload = () => res("load");
                        s.onerror = () => res("error");
                        document.body.appendChild(s);
                      }});
                      const syntaxRes = await new Promise(res => {{
                        const s = document.createElement("script");
                        s.src = "/syntax.js";
                        s.onload = () => res("load");
                        s.onerror = () => res("error");
                        document.body.appendChild(s);
                      }});
                      window.removeEventListener("error", onErr);
                      window.onerror = null;

                      // Illegal receivers.
                      const illegal = [];
                      for (const fn of [
                        () => Performance.prototype.getEntries.call({{}}),
                        () => Object.getOwnPropertyDescriptor(PerformanceEntry.prototype, "name").get.call({{}}),
                        () => Object.getOwnPropertyDescriptor(ErrorEvent.prototype, "message").get.call({{}}),
                        () => Crypto.prototype.randomUUID.call({{}}),
                        () => StorageManager.prototype.estimate.call({{}}),
                      ]) {{
                        try {{ fn(); illegal.push("ok"); }} catch (e) {{ illegal.push(e.name); }}
                      }}
                      const rejectedIllegal = await StorageManager.prototype.estimate.call({{}}).then(() => "ok", e => e.name);

                      out.scripts = {{
                        initAsync,
                        afterRemoveAsync: probe.async,
                        attrs: [probe.crossOrigin, probe.referrerPolicy, probe.fetchPriority, probe.integrity, probe.charset, probe.event, probe.htmlFor, probe.getAttribute("for")],
                        supports: [HTMLScriptElement.supports("classic"), HTMLScriptElement.supports("CLASSIC"), HTMLScriptElement.supports("module")],
                        log: window.__wapi3Log,
                        emptyRes,
                        missRes,
                        ord: window.__ord,
                        throwRes,
                        syntaxRes,
                        errs,
                        illegal,
                        rejectedIllegal,
                      }};
                      return out;
                    }})()"""
                    page.evaluate(
                        "window.__r = null; window.__e = null;"
                        + script
                        + ".then(r => window.__r = r).catch(e => window.__e = String(e && e.stack || e));"
                    )
                    result = None
                    for _ in range(100):
                        st = page.evaluate_json("({ d: window.__r !== null, e: window.__e })")
                        assert st["e"] is None, st["e"]
                        if st["d"]:
                            result = page.evaluate_json("window.__r")
                            break
                        time.sleep(0.05)
                    assert result is not None

                    assert result["perf"]["m1Ok"] is True
                    assert result["perf"]["m2Null"] is True
                    assert result["perf"]["standaloneCount"] == 0
                    assert result["perf"]["standaloneOk"] is True
                    assert result["perf"]["sameIdentity"] is True
                    assert result["perf"]["gcEntrySurvived"] is True
                    assert result["perf"]["errs"] == [
                        "TypeError",
                        "DataCloneError",
                        "SyntaxError",
                        "TypeError",
                        "TypeError",
                        "TypeError",
                    ]
                    assert result["perf"]["durOk"] is True
                    assert result["perf"]["byTypeMark"] == ["gc-me", "dup", "dup", "m2", "m1"]
                    assert result["perf"]["byTypeMeasure"] == [
                        "dur5",
                        "dur3",
                        "dur2",
                        "dupM",
                        "dur4",
                        "dur1",
                    ]
                    assert result["perf"]["toJsonOk"] is True
                    assert result["perf"]["hasBufHandler"] is True
                    assert result["perf"]["afterClearDup"] == 0
                    assert result["perf"]["afterClearAll"] == 0

                    assert result["events"] == {
                        "tsOk": True,
                        "init": ["a", "c", True, True, False],
                        "customInit": ["y", True, False, 99],
                        "eeDef": ["", "", 0, 0, True],
                        "ee": [True, "boom", "a.js", 3, 7, 42, False],
                        "abort": [1, "r1", 0, True, "r1", "TimeoutError"],
                    }

                    assert result["promises"] == {
                        "storageSame": True,
                        "usageGrew": True,
                        "persisted": False,
                        "persist": False,
                        "retiredErr": "TypeError",
                        "cryptoSame": True,
                        "uuidOk": True,
                        "sameView": True,
                        "rndErrs": ["TypeMismatchError", "QuotaExceededError"],
                        "sha1": "a9993e364706816aba3e25717850c26c9cd0d89d",
                        "sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
                        "sha384": 48,
                        "sha512": 64,
                        "algErrs": ["TypeError", "NotSupportedError", "NotSupportedError"],
                        "workerRes": {"marks": 1, "quotaOk": True, "uuidOk": True, "sha256Len": 32},
                    }

                    assert opaque_done.wait(3)
                    assert opaque_result == {
                        "estimate": "TypeError",
                        "persisted": "TypeError",
                        "persist": "TypeError",
                    }
                    assert result["scripts"]["initAsync"] is True
                    assert result["scripts"]["afterRemoveAsync"] is False
                    assert result["scripts"]["attrs"] == [
                        "use-credentials",
                        "no-referrer",
                        "high",
                        "sha256-abc",
                        "utf-8",
                        "onload",
                        "window",
                        "window",
                    ]
                    assert result["scripts"]["supports"] == [True, False, True]
                    assert result["scripts"]["log"] == ["tc", "it", "d1", "data-b64"]
                    assert result["scripts"]["emptyRes"] == "error"
                    assert result["scripts"]["missRes"] == "error"
                    assert result["scripts"]["ord"] == [1, 2]
                    assert result["scripts"]["throwRes"] == "load"
                    assert result["scripts"]["syntaxRes"] == "load"
                    assert result["scripts"]["errs"] == [
                        [
                            "onerror",
                            "Uncaught RangeError: boom",
                            "throw.js",
                            1,
                            1,
                            "RangeError",
                            "SCRIPT",
                        ],
                        ["listener", True, True, 1, 1, "RangeError", "SCRIPT"],
                        [
                            "onerror",
                            "Uncaught SyntaxError: Unexpected token '='",
                            "syntax.js",
                            1,
                            7,
                            "SyntaxError",
                            "SCRIPT",
                        ],
                        ["listener", True, True, 1, 7, "SyntaxError", "SCRIPT"],
                    ]
                    assert result["scripts"]["illegal"] == [
                        "TypeError",
                        "TypeError",
                        "TypeError",
                        "TypeError",
                        "ok",
                    ]
                    assert result["scripts"]["rejectedIllegal"] == "TypeError"

                    # Replacing document cancels in-flight dynamic script cleanly.
                    slow_entered.clear()
                    slow_release.clear()
                    page.evaluate(
                        "const s = document.createElement('script'); s.src = '/slow.js'; document.body.appendChild(s);"
                    )
                    assert slow_entered.wait(2)
                    page.replace_document()
                    slow_release.set()
                    time.sleep(0.1)
                    assert page.evaluate_json("window.__wapi3Late === undefined") is True
    finally:
        slow_release.set()
        server.shutdown()
        thread.join()


def test_wapi4_formdata_http_and_xhr():
    import json
    import time
    from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

    slow_entered = threading.Event()
    slow_release = threading.Event()
    captured: list[dict] = []
    lock = threading.Lock()

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def _send(
            self,
            status: int,
            body: bytes,
            content_type: str = "application/octet-stream",
        ):
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            if body:
                self.wfile.write(body)

        def do_GET(self):
            if self.path == "/page":
                self._send(
                    200,
                    b"<!doctype html><html><head><meta charset='utf-8'></head><body></body></html>",
                    "text/html; charset=utf-8",
                )
            elif self.path == "/latin1":
                self._send(200, b"caf\xe9", "application/octet-stream")
            elif self.path == "/slow":
                slow_entered.set()
                slow_release.wait(5)
                try:
                    self._send(200, b"late", "text/plain")
                except OSError:
                    pass
            else:
                self._send(404, b"not found", "text/plain")

        def do_POST(self):
            length = int(self.headers.get("Content-Length", "0"))
            body = self.rfile.read(length)
            with lock:
                captured.append(
                    {
                        "path": self.path,
                        "contentType": self.headers.get("Content-Type", ""),
                        "length": len(body),
                        "body": body.decode("latin-1"),
                    }
                )
            if self.path == "/upload":
                self._send(
                    200,
                    json.dumps(
                        {
                            "contentType": self.headers.get("Content-Type", ""),
                            "length": len(body),
                        }
                    ).encode("utf-8"),
                    "application/json",
                )
            elif self.path == "/slow":
                slow_entered.set()
                slow_release.wait(5)
                try:
                    self._send(200, b"late", "text/plain")
                except OSError:
                    pass
            else:
                self._send(404, b"not found", "text/plain")

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    base = f"http://127.0.0.1:{server.server_port}"
    try:
        with Browser() as browser:
            with browser.new_profile() as profile:
                with profile.new_page() as page:
                    page.goto(base + "/page", timeout=10, wait_until="load")
                    script = """(async () => {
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
                      const allF = fd.getAll("f");
                      const keys = Array.from(fd.keys());
                      const entryNames = Array.from(fd.entries()).map(([k, v]) => [k, typeof v === "string" ? v : `File:${v.name}`]);
                      const valueTypes = Array.from(fd.values()).map(v => typeof v === "string" ? v : v.name);
                      const forEachOut = [];
                      fd.forEach((v, k, self) => {
                        forEachOut.push([k, typeof v === "string" ? v : v.name, self === fd]);
                      });
                      const iterTag = Object.prototype.toString.call(fd.entries());
                      fd.delete("b");
                      const afterDel = [fd.has("b"), fd.get("b"), fd.getAll("b").length];
                      out.crud = {
                        appendErrs,
                        keys,
                        entryNames,
                        valueTypes,
                        forEachOut,
                        iterTag,
                        blobCoerced: [gb1 instanceof File, gb1.name, gb1.type, gb1.size, gb1 === gb2],
                        fileIdentity: [gf === origFile, allF[0] === origFile],
                        renamed: [gr instanceof File, gr !== origFile, gr.name, gr.type, gr.size, gr.lastModified],
                        afterDel,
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
                          <textarea name="ta">a\nb</textarea>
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
                      const urlRes = new Response("a=1&b=hello+world", {
                        headers: { "Content-Type": "application/x-www-form-urlencoded" },
                      });
                      const parsedUrl = await urlRes.formData();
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
                        xhr.onabort = () => resolve({ xhr, uploadEvents, aborted: true });
                        xhr.onerror = () => resolve({ xhr, uploadEvents, failed: true });
                        xhr.send(body);
                      });

                      const latin = await runXhr("GET", "/latin1", null, x => {
                        x.overrideMimeType("text/plain; charset=iso-8859-1");
                      });
                      const latinText = latin.xhr.responseText;
                      const latinHeaderCt = latin.xhr.getResponseHeader("content-type");
                      let overrideDoneErr = "none";
                      try { latin.xhr.overrideMimeType("text/plain"); } catch (e) { overrideDoneErr = e.name; }
                      // Reopen on the same instance preserves overrideMimeType.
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
                      const uploadTypes = [
                        probeXhr.upload === probeXhr.upload,
                        probeXhr.upload instanceof XMLHttpRequestUpload,
                        probeXhr.upload instanceof XMLHttpRequestEventTarget,
                        probeXhr.upload instanceof EventTarget,
                      ];

                      const illegal = [];
                      for (const fn of [
                        () => FormData.prototype.get.call({}, "a"),
                        () => XMLHttpRequest.prototype.overrideMimeType.call({}, "text/plain"),
                        () => Object.getOwnPropertyDescriptor(XMLHttpRequest.prototype, "upload").get.call({}),
                      ]) {
                        try { fn(); illegal.push("ok"); } catch (e) { illegal.push(e.name); }
                      }

                      out.xhr = {
                        latinText,
                        latinHeaderCt,
                        overrideDoneErr,
                        afterReopenText,
                        badMimeBlobType: badMimeBlob.xhr.response.type,
                        getUploadEvents: latin.uploadEvents,
                        postUploadEvents: uploaded.uploadEvents,
                        uploadLenPositive: uploadMeta.length > 0 && uploadMeta.contentType.startsWith("multipart/form-data; boundary="),
                        uploadTypes,
                        illegal,
                      };
                      return out;
                    })()"""
                    page.evaluate(
                        "window.__r = null; window.__e = null;"
                        + script
                        + ".then(r => window.__r = r).catch(e => window.__e = String(e && e.stack || e));"
                    )
                    result = None
                    for _ in range(100):
                        st = page.evaluate_json("({ d: window.__r !== null, e: window.__e })")
                        assert st["e"] is None, st["e"]
                        if st["d"]:
                            result = page.evaluate_json("window.__r")
                            break
                        time.sleep(0.05)
                    assert result is not None

                    assert result["crud"] == {
                        "appendErrs": ["TypeError", "TypeError", "TypeError", "TypeError"],
                        "keys": ["k", "b", "f", "f_ren"],
                        "entryNames": [
                            ["k", "updated"],
                            ["b", "File:blob"],
                            ["f", "File:orig.bin"],
                            ["f_ren", "File:renamed.bin"],
                        ],
                        "valueTypes": ["updated", "blob", "orig.bin", "renamed.bin"],
                        "forEachOut": [
                            ["k", "updated", True],
                            ["b", "blob", True],
                            ["f", "orig.bin", True],
                            ["f_ren", "renamed.bin", True],
                        ],
                        "iterTag": "[object FormData Iterator]",
                        "blobCoerced": [True, "blob", "text/plain", 2, False],
                        "fileIdentity": [True, True],
                        "renamed": [
                            True,
                            True,
                            "renamed.bin",
                            "application/octet-stream",
                            3,
                            1700000000000,
                        ],
                        "afterDel": [False, None, 0],
                    }

                    expected_base = [
                        ["txt", "hello"],
                        ["leg", "keep"],
                        ["dl_in", "keep_dl"],
                        ["cb", "on"],
                        ["_charset_", "UTF-8"],
                        ["empty_h", ""],
                        ["upfile", "FILE", "", "application/octet-stream", 0],
                        ["ta", "a\nb"],
                        ["sel", "o1"],
                    ]
                    assert result["form"] == {
                        "base": expected_base,
                        "withSub": [*expected_base, ["sub", "go"]],
                        "withNamedImg": [["pic.x", "0"], ["pic.y", "0"]],
                        "withUnnamedImg": [["x", "0"], ["y", "0"]],
                        "undefFormIgnored": 0,
                        "formErrs": ["TypeError", "TypeError", "NotFoundError", "TypeError"],
                    }

                    assert result["http"] == {
                        "isMultipart": True,
                        "bodyUsed": True,
                        "secondErr": "TypeError",
                        "parsedTextRaw": None,
                        "parsedTextEscaped": "line1\r\nline2",
                        "parsedFile": [True, "a%22b.bin", "application/octet-stream", 3],
                        "urlEntries": [["a", "1"], ["b", "hello world"]],
                        "badCtErr": "TypeError",
                    }

                    assert result["xhr"]["latinText"] == "café"
                    assert result["xhr"]["latinHeaderCt"] == "application/octet-stream"
                    assert result["xhr"]["overrideDoneErr"] == "InvalidStateError"
                    assert result["xhr"]["afterReopenText"] == "café"
                    assert result["xhr"]["badMimeBlobType"] == "application/octet-stream"
                    assert result["xhr"]["getUploadEvents"] == []
                    with lock:
                        sent_len = captured[0]["length"]
                        assert b'name="hello"\r\n\r\nworld\r\n' in captured[0]["body"].encode(
                            "latin-1"
                        )
                    assert result["xhr"]["postUploadEvents"] == [
                        ["loadstart", True, 0, sent_len],
                        ["progress", True, sent_len, sent_len],
                        ["load", True, sent_len, sent_len],
                        ["loadend", True, sent_len, sent_len],
                    ]
                    assert result["xhr"]["uploadLenPositive"] is True
                    assert result["xhr"]["uploadTypes"] == [True, True, True, True]
                    assert result["xhr"]["illegal"] == ["TypeError", "TypeError", "TypeError"]

                    # Aborting an active POST fires upload abort + loadend before xhr abort + loadend.
                    slow_entered.clear()
                    slow_release.clear()
                    page.evaluate(
                        """
                        window.__abortLog = [];
                        const ax = new XMLHttpRequest();
                        for (const ev of ["abort", "loadend"]) {
                          ax.upload.addEventListener(ev, () => window.__abortLog.push("u:" + ev));
                          ax.addEventListener(ev, () => window.__abortLog.push("x:" + ev));
                        }
                        ax.open("POST", "/slow");
                        ax.send("payload");
                        window.__abortXhr = ax;
                        """
                    )
                    assert slow_entered.wait(2)
                    page.evaluate("window.__abortXhr.abort();")
                    assert page.evaluate_json("window.__abortLog") == [
                        "u:abort",
                        "u:loadend",
                        "x:abort",
                        "x:loadend",
                    ]
                    slow_release.set()
    finally:
        slow_release.set()
        server.shutdown()
        thread.join()


def test_wapi5_collections_messaging_and_workers():
    import time
    from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

    slow_entered = threading.Event()
    slow_release = threading.Event()
    opaque_done = threading.Event()
    opaque_result: dict = {}
    hits: list[str] = []
    lock = threading.Lock()

    worker_imp = """
    self.log = [];
    const res = {};
    res.empty = importScripts();
    try { importScripts("/side.js", "http://[invalid"); res.badUrl = "ok"; } catch (e) { res.badUrl = e.name; }
    res.afterBadUrl = self.log.slice();
    try { importScripts("/a.js", "/missing.js"); res.aThenMissing = "ok"; } catch (e) { res.aThenMissing = e.name; }
    res.afterAThenMissing = self.log.slice();
    importScripts("/a.js", "/b.js");
    try { importScripts("/throw.js", "/after.js"); res.throwImp = "ok"; } catch (e) { res.throwImp = e.name + ":" + e.message; }
    res.afterThrow = self.log.slice();
    const blobUrl = URL.createObjectURL(new Blob(["self.log.push('blob');"], {type:"text/javascript"}));
    importScripts(blobUrl);
    importScripts("data:text/javascript,self.log.push(%27data%27)%3B");
    try { importScripts("/bad_mime.txt"); res.badMime = "ok"; } catch (e) { res.badMime = e.name; }
    res.finalLog = self.log.slice();
    (async () => {
      const f = await (await fetch("/api")).json();
      res.fetchOk = f.ok;
      const bc = new BroadcastChannel("wch");
      bc.onmessage = e => {
        res.bcGot = [e.data, e.origin === self.origin, e.source === null];
        bc.postMessage("from-worker");
        postMessage(res);
      };
      postMessage({ ready: true });
    })();
    """

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def _send(self, status: int, body: bytes, ctype: str = "text/javascript"):
            self.send_response(status)
            self.send_header("Content-Type", ctype)
            self.send_header("Cache-Control", "no-store")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            if body:
                self.wfile.write(body)

        def do_POST(self):
            length = int(self.headers.get("Content-Length", "0"))
            body = self.rfile.read(length)
            if self.path == "/opaque":
                opaque_result.update(json.loads(body.decode("utf-8")))
                opaque_done.set()
                self.send_response(204)
                self.send_header("Access-Control-Allow-Origin", "*")
                self.end_headers()
                return
            self._send(404, b"not found", "text/plain")

        def do_GET(self):
            with lock:
                hits.append(self.path)
            if self.path == "/page":
                self._send(
                    200,
                    b"<!doctype html><html><head><meta charset='utf-8'></head><body></body></html>",
                    "text/html; charset=utf-8",
                )
            elif self.path == "/w_imp.js":
                self._send(200, worker_imp.encode("utf-8"))
            elif self.path == "/w_err.js":
                self._send(200, b'throw new RangeError("wboom");\n')
            elif self.path == "/w_err_handled.js":
                self._send(
                    200,
                    b"self.onerror = () => true;"
                    b' setTimeout(() => { throw new Error("suppressed"); }, 10);'
                    b' setTimeout(() => postMessage("alive"), 50);\n',
                )
            elif self.path == "/w_slow.js":
                self._send(200, b'importScripts("/slow.js"); postMessage("done");\n')
            elif self.path == "/slow.js":
                slow_entered.set()
                slow_release.wait(5)
                try:
                    self._send(200, b"self.slowDone = true;\n")
                except OSError:
                    pass
            elif self.path == "/a.js":
                self._send(200, b'self.log.push("a"); var fromA = 10;\n')
            elif self.path == "/b.js":
                self._send(200, b'self.log.push("b:" + fromA);\n')
            elif self.path == "/side.js":
                self._send(200, b'self.log.push("side");\n')
            elif self.path == "/throw.js":
                self._send(200, b'self.log.push("pre-throw"); throw new TypeError("imp-boom");\n')
            elif self.path == "/after.js":
                self._send(200, b'self.log.push("after");\n')
            elif self.path == "/bad_mime.txt":
                self._send(200, b'self.log.push("bad-mime");\n', "text/html")
            elif self.path == "/api":
                self._send(200, b'{"ok":true}', "application/json")
            else:
                self._send(404, b"no", "text/plain")

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    base = f"http://127.0.0.1:{server.server_port}"
    try:
        with Browser() as browser:
            with browser.new_profile() as profile, browser.new_profile() as other_profile:
                with (
                    profile.new_page() as page,
                    profile.new_page() as sibling,
                    other_profile.new_page() as other_page,
                ):
                    page.goto(base + "/page", timeout=10, wait_until="load")
                    sibling.goto(base + "/page", timeout=10, wait_until="load")
                    other_page.goto(base + "/page", timeout=10, wait_until="load")

                    sibling.evaluate(
                        """
                        window.__bcGot = [];
                        const sbc = new BroadcastChannel("cross");
                        sbc.onmessage = e => window.__bcGot.push(e.data);
                        """
                    )
                    other_page.evaluate(
                        """
                        window.__bcGot = [];
                        const obc = new BroadcastChannel("cross");
                        obc.onmessage = e => window.__bcGot.push(e.data);
                        """
                    )

                    script = f"""(async () => {{
                      const out = {{}};

                      // 1. NamedNodeMap & Attr
                      const el = document.createElement("div");
                      el.setAttribute("ID", "v1");
                      el.setAttribute("length", "lenval");
                      const a = el.getAttributeNode("ID");
                      const attrs = el.attributes;
                      const nm = {{
                        sameMap: el.attributes === attrs,
                        sameAttr: attrs[0] === a && attrs.item(0) === a && attrs.getNamedItem("ID") === a && attrs["id"] === a,
                        nonMaskingLength: typeof attrs.length === "number" && attrs.length === 2,
                        getLenAttr: attrs.getNamedItem("length").value,
                        inLength: "length" in attrs,
                        attrProps: [a.name, a.localName, a.prefix, a.namespaceURI, a.value, a.specified, a.ownerElement === el, a.nodeType, a.nodeName, a.nodeValue, a.textContent, a.parentNode, a.childNodes.length],
                      }};
                      a.value = "v2"; nm.afterVal = el.getAttribute("id");
                      a.nodeValue = "v3"; nm.afterNodeVal = el.getAttribute("id");
                      a.textContent = "v4"; nm.afterTC = el.getAttribute("id");
                      el.setAttribute("id", "v5"); nm.sameAfterSetAttr = [a.value, el.getAttributeNode("id") === a];
                      const el2 = document.createElement("span");
                      try {{ el2.setAttributeNode(a); nm.inUseErr = "ok"; }} catch (e) {{ nm.inUseErr = e.name; }}
                      nm.reSetSame = el.setAttributeNode(a) === a;
                      const a2 = document.createAttribute("ID");
                      nm.createdAttr = [a2.name, a2.value, a2.ownerElement, a2.ownerDocument === document];
                      const replaced = el.setAttributeNode(a2);
                      nm.replaced = [replaced === a, a.ownerElement, a.value, a2.ownerElement === el, el.getAttributeNode("id") === a2];
                      try {{ el.removeAttributeNode(a); nm.rmMissingNodeErr = "ok"; }} catch (e) {{ nm.rmMissingNodeErr = e.name; }}
                      try {{ attrs.removeNamedItem("nope"); nm.rmMissingItemErr = "ok"; }} catch (e) {{ nm.rmMissingItemErr = e.name; }}
                      const nsA = document.createAttributeNS("http://example.com/ns", "p:foo");
                      nsA.value = "nsv";
                      el.setAttributeNodeNS(nsA);
                      nm.ns = [
                        nsA.prefix, nsA.localName, nsA.name, nsA.namespaceURI,
                        attrs.getNamedItemNS("http://example.com/ns", "foo") === nsA,
                        attrs.getNamedItem("p:foo") === nsA,
                        attrs.removeNamedItemNS("http://example.com/ns", "foo") === nsA,
                        nsA.ownerElement === null,
                      ];
                      const clonedA = a2.cloneNode();
                      nm.cloned = [clonedA !== a2, clonedA.ownerElement === null, clonedA.name, clonedA.value];
                      try {{ document.createAttribute("a b"); nm.badCreate = "ok"; }} catch (e) {{ nm.badCreate = e.name; }}
                      nm.iter = Array.from(attrs).map(x => x.name);
                      out.namedNodeMap = nm;

                      // 2. FileList & input.files
                      const ti = document.createElement("input");
                      const fi = document.createElement("input"); fi.type = "file";
                      const fl1 = fi.files;
                      let setNullErr = "ok", setObjErr = "ok";
                      try {{ fi.files = null; }} catch (e) {{ setNullErr = e.name; }}
                      try {{ fi.files = {{}}; }} catch (e) {{ setObjErr = e.name; }}
                      fi.type = "text";
                      const filesWhenText = fi.files;
                      fi.type = "file";
                      const fl2 = fi.files;
                      out.fileList = {{
                        textInputFiles: ti.files,
                        isFileList: fl1 instanceof FileList,
                        sameObj: fi.files === fl2,
                        sameAfterToggle: fl1 === fl2,
                        lenAndItem: [fl1.length, fl1.item(0), fl1[0], Array.from(fl1).length],
                        setNullErr, setObjErr, filesWhenText,
                      }};

                      // 3. MessageEvent
                      const mc = new MessageChannel();
                      const meDef = new MessageEvent("message");
                      const pArr = [mc.port1];
                      const me = new MessageEvent("msg", {{ data: {{ k: 1 }}, origin: "https://a.test", lastEventId: "42", source: window, ports: pArr }});
                      let badSrc = "ok", badPort = "ok";
                      try {{ new MessageEvent("m", {{ source: el }}); }} catch (e) {{ badSrc = e.name; }}
                      try {{ new MessageEvent("m", {{ ports: [{{}}] }}); }} catch (e) {{ badPort = e.name; }}
                      meDef.initMessageEvent("m2", true, true, "hi", "https://b.test", "9", mc.port2, [mc.port1]);
                      const emptyEv = new MessageEvent("x");
                      let initDuring = null;
                      const et = new EventTarget();
                      et.addEventListener("m2", e => {{
                        e.initMessageEvent("ignored", false, false, "mutated", "https://bad.test", "0", null, []);
                        initDuring = [e.type, e.data, e.origin, e.lastEventId];
                      }});
                      et.dispatchEvent(meDef);
                      out.messageEvent = {{
                        def: [meDef.type, meDef.bubbles, meDef.cancelable, meDef.data, meDef.origin, meDef.lastEventId, meDef.source === mc.port2, meDef.ports.length, Object.isFrozen(meDef.ports)],
                        initEmpty: [emptyEv.data, emptyEv.origin, emptyEv.lastEventId, emptyEv.source, emptyEv.ports.length, Object.isFrozen(emptyEv.ports), emptyEv.ports === emptyEv.ports, emptyEv.isTrusted],
                        ctor: [me.type, me.data.k, me.origin, me.lastEventId, me.source === window, me.ports !== pArr, me.ports[0] === mc.port1, Object.isFrozen(me.ports)],
                        badSrc, badPort, initDuring,
                      }};

                      // 4. BroadcastChannel (same page + cross-page + opaque)
                      const crossSender = new BroadcastChannel("cross");
                      crossSender.postMessage("hello-sibling");
                      crossSender.close();
                      const bc1 = new BroadcastChannel("demo");
                      const bc2 = new BroadcastChannel("demo");
                      const bcOther = new BroadcastChannel("other");
                      const bcGot = [];
                      bc1.onmessage = e => bcGot.push(["bc1", e.data]);
                      bcOther.onmessage = e => bcGot.push(["other", e.data]);
                      const bcP = new Promise(r => bc2.onmessage = e => r([e.data, e.origin === location.origin, e.source === null, e.lastEventId, e.ports.length, Object.isFrozen(e.ports), e.isTrusted]));
                      bc1.postMessage({{ n: 7 }});
                      const bc2Msg = await bcP;
                      bc1.close();
                      bc1.close();
                      let closedPost = "ok";
                      try {{ bc1.postMessage("x"); }} catch (e) {{ closedPost = e.name; }}
                      const opFrame = document.createElement("iframe");
                      opFrame.setAttribute("sandbox", "allow-scripts");
                      opFrame.srcdoc = `<script>(async()=>{{
                        const a = new BroadcastChannel("op"); const b = new BroadcastChannel("op");
                        let got = false; b.onmessage = () => {{ got = true; }};
                        a.postMessage(1);
                        await new Promise(r => setTimeout(r, 80));
                        await fetch("{base}/opaque", {{ method: "POST", body: JSON.stringify({{ origin: window.origin, opaqueSelfDelivered: got }}) }});
                      }})();<\\/script>`;
                      document.body.appendChild(opFrame);
                      out.broadcast = {{ name: bc1.name, isET: bc1 instanceof EventTarget, bc2Msg, bcGot, closedPost }};
                      bc2.close(); bcOther.close();

                      // 5. structuredClone & MessagePort edge cases + cross-realm
                      const ab = new ArrayBuffer(8);
                      const mc2 = new MessageChannel();
                      let fnCloneErr = "ok", dupPortErr = "ok", badTrErr = "ok", selfPortErr = "ok", peerPortErr = "ok";
                      try {{ structuredClone({{ fn: () => {{}} }}, {{ transfer: [ab, mc2.port1] }}); }} catch (e) {{ fnCloneErr = e.name; }}
                      const abAliveAfterFn = ab.byteLength;
                      try {{ structuredClone(mc2.port1, {{ transfer: [mc2.port1, mc2.port1] }}); }} catch (e) {{ dupPortErr = e.name; }}
                      try {{ structuredClone(ab, {{ transfer: [ab, {{}}] }}); }} catch (e) {{ badTrErr = e.name; }}
                      try {{ mc2.port1.postMessage("x", [mc2.port1]); }} catch (e) {{ selfPortErr = e.name; }}
                      try {{ mc2.port1.postMessage("x", [mc2.port2]); }} catch (e) {{ peerPortErr = e.name; }}
                      const ifr = document.createElement("iframe");
                      document.body.appendChild(ifr);
                      const mc3 = new MessageChannel();
                      const ab2 = new ArrayBuffer(4);
                      const cr = ifr.contentWindow.structuredClone({{ ab: ab2, b: new Blob(["x"]), p: mc3.port1 }}, {{ transfer: [ab2, mc3.port1] }});
                      out.clone = {{
                        fnCloneErr, abAliveAfterFn, dupPortErr, badTrErr, selfPortErr, peerPortErr,
                        crossRealm: [
                          cr instanceof ifr.contentWindow.Object,
                          cr.ab instanceof ifr.contentWindow.ArrayBuffer,
                          cr.b instanceof ifr.contentWindow.Blob,
                          cr.p instanceof ifr.contentWindow.MessagePort,
                          ab2.byteLength === 0,
                        ],
                      }};

                      // 6. Worker importScripts + fetch + BroadcastChannel + errors
                      const wbc = new BroadcastChannel("wch");
                      const wbcBack = new Promise(r => wbc.onmessage = e => r(e.data));
                      const wRes = await new Promise(resolve => {{
                        const w = new Worker("/w_imp.js");
                        w.onmessage = e => {{
                          if (e.data && e.data.ready) wbc.postMessage("to-worker");
                          else {{ w.terminate(); resolve(e.data); }}
                        }};
                      }});
                      wRes.bcBack = await wbcBack;
                      wbc.close();
                      const wErr = await new Promise(resolve => {{
                        const w = new Worker("/w_err.js");
                        w.onerror = e => {{ w.terminate(); resolve([e instanceof ErrorEvent, e.type, e.message, e.filename.split("/").pop(), e.lineno, e.colno]); }};
                      }});
                      const wHandled = await new Promise(resolve => {{
                        const w = new Worker("/w_err_handled.js");
                        let parentErr = false;
                        w.onerror = () => {{ parentErr = true; }};
                        w.onmessage = e => {{ w.terminate(); resolve([e.data, parentErr]); }};
                      }});
                      out.worker = {{ wRes, wErr, wHandled }};
                      return out;
                    }})()"""
                    page.evaluate(
                        "window.__r = null; window.__e = null;"
                        + script
                        + ".then(r => window.__r = r).catch(e => window.__e = String(e && e.stack || e));"
                    )
                    result = None
                    for _ in range(160):
                        st = page.evaluate_json("({ d: window.__r !== null, e: window.__e })")
                        assert st["e"] is None, st["e"]
                        if st["d"]:
                            result = page.evaluate_json("window.__r")
                            break
                        time.sleep(0.05)
                    assert result is not None

                    assert opaque_done.wait(3)
                    assert opaque_result == {"origin": "null", "opaqueSelfDelivered": True}
                    assert sibling.wait_for("window.__bcGot.length === 1", timeout=3) is None
                    assert sibling.evaluate_json("window.__bcGot") == ["hello-sibling"]
                    time.sleep(0.1)
                    assert other_page.evaluate_json("window.__bcGot") == []

                    assert result["namedNodeMap"] == {
                        "sameMap": True,
                        "sameAttr": True,
                        "nonMaskingLength": True,
                        "getLenAttr": "lenval",
                        "inLength": True,
                        "attrProps": [
                            "id",
                            "id",
                            None,
                            None,
                            "v1",
                            True,
                            True,
                            2,
                            "id",
                            "v1",
                            "v1",
                            None,
                            0,
                        ],
                        "afterVal": "v2",
                        "afterNodeVal": "v3",
                        "afterTC": "v4",
                        "sameAfterSetAttr": ["v5", True],
                        "inUseErr": "InUseAttributeError",
                        "reSetSame": True,
                        "createdAttr": ["id", "", None, True],
                        "replaced": [True, None, "v5", True, True],
                        "rmMissingNodeErr": "NotFoundError",
                        "rmMissingItemErr": "NotFoundError",
                        "ns": [
                            "p",
                            "foo",
                            "p:foo",
                            "http://example.com/ns",
                            True,
                            True,
                            True,
                            True,
                        ],
                        "cloned": [True, True, "id", ""],
                        "badCreate": "InvalidCharacterError",
                        "iter": ["id", "length"],
                    }
                    assert result["fileList"] == {
                        "textInputFiles": None,
                        "isFileList": True,
                        "sameObj": True,
                        "sameAfterToggle": False,
                        "lenAndItem": [0, None, None, 0],
                        "setNullErr": "ok",
                        "setObjErr": "TypeError",
                        "filesWhenText": None,
                    }
                    assert result["messageEvent"] == {
                        "def": ["m2", True, True, "hi", "https://b.test", "9", True, 1, True],
                        "initEmpty": [None, "", "", None, 0, True, True, False],
                        "ctor": ["msg", 1, "https://a.test", "42", True, True, True, True],
                        "badSrc": "TypeError",
                        "badPort": "TypeError",
                        "initDuring": ["m2", "hi", "https://b.test", "9"],
                    }
                    assert result["broadcast"] == {
                        "name": "demo",
                        "isET": True,
                        "bc2Msg": [{"n": 7}, True, True, "", 0, True, True],
                        "bcGot": [],
                        "closedPost": "InvalidStateError",
                    }
                    assert result["clone"] == {
                        "fnCloneErr": "DataCloneError",
                        "abAliveAfterFn": 8,
                        "dupPortErr": "DataCloneError",
                        "badTrErr": "DataCloneError",
                        "selfPortErr": "DataCloneError",
                        "peerPortErr": "ok",
                        "crossRealm": [True, True, True, True, True],
                    }
                    assert result["worker"] == {
                        "wRes": {
                            "badUrl": "SyntaxError",
                            "afterBadUrl": [],
                            "aThenMissing": "NetworkError",
                            "afterAThenMissing": ["a"],
                            "throwImp": "TypeError:imp-boom",
                            "afterThrow": ["a", "a", "b:10", "pre-throw"],
                            "badMime": "NetworkError",
                            "finalLog": ["a", "a", "b:10", "pre-throw", "blob", "data"],
                            "fetchOk": True,
                            "bcGot": ["to-worker", True, True],
                            "bcBack": "from-worker",
                        },
                        "wErr": [True, "error", "Uncaught RangeError: wboom", "w_err.js", 1, 1],
                        "wHandled": ["alive", False],
                    }
                    with lock:
                        assert "/side.js" not in hits
                        assert "/after.js" not in hits

                    # Terminating a worker blocked inside importScripts must return promptly.
                    slow_entered.clear()
                    slow_release.clear()
                    page.evaluate('window.__sw = new Worker("/w_slow.js");')
                    assert slow_entered.wait(3)
                    t0 = time.monotonic()
                    page.evaluate("window.__sw.terminate();")
                    assert time.monotonic() - t0 < 2.0
                    slow_release.set()
    finally:
        slow_release.set()
        server.shutdown()
        thread.join()


def test_wapi6_cssom_geometry_canvas_and_svg():
    html = r"""<!doctype html><html><head><meta charset="utf-8">
    <style title="main">body { margin: 0; } .hid { width: 100px; height: 100px; overflow: hidden; } .in { width: 250px; height: 300px; }</style>
    <style>.plain { color: red; }</style>
    </head><body>
    <div id="sc" class="hid"><div class="in"></div></div>
    <div id="nosc" style="width:100px;height:100px;"></div>
    <svg id="s1" width="200" height="100" viewBox="0 0 100 50">
      <g id="g1" transform="translate(10, 20) scale(2)">
        <rect id="r1" x="5" y="6" width="10" height="20" transform="translate(3, 4)"></rect>
      </g>
    </svg>
    <svg id="s2" width="100" height="100"></svg>
    </body></html>"""
    with Browser() as browser, browser.new_profile() as profile, profile.new_page() as page:
        page.set_content(html)
        result = page.evaluate_json(r"""(() => {
          const out = {};

          // 1. CSS.escape & CSS.supports
          out.css = {
            esc: [
              CSS.escape(""), CSS.escape("1abc"), CSS.escape("-1abc"), CSS.escape("-"),
              CSS.escape("--a"), CSS.escape("a.b#c:d"), CSS.escape("a\0b"),
              CSS.escape("\x01\x1f\x7f"), CSS.escape("foo bar"), CSS.escape("-0"), CSS.escape("0"),
            ],
            sup2: [
              CSS.supports("display", "flex"), CSS.supports("display", "grid"),
              CSS.supports("display", "bogus"), CSS.supports("--foo", "bar"),
              CSS.supports("--foo", ""), CSS.supports("color", "red"),
              CSS.supports("color", "red !important"), CSS.supports("bogus-prop", "1"),
            ],
            sup1: [
              CSS.supports("(display: flex)"), CSS.supports("display: flex"),
              CSS.supports("not (display: bogus)"), CSS.supports("(display: flex) and (color: red)"),
              CSS.supports("(display: bogus) or (color: red)"), CSS.supports("(display: bogus) and (color: red)"),
              CSS.supports("((display: flex))"), CSS.supports("(color: red !important)"),
              CSS.supports("not (display: flex)"),
            ],
          };

          // 2. StyleSheet.title, addRule/removeRule, scrollTop/scrollLeft
          const sh0 = document.styleSheets[0];
          const sh1 = document.styleSheets[1];
          const addRet = sh1.addRule("div", "color: blue");
          const addRetIdx = sh1.addRule("span", "color: green", 0);
          const rulesAfterAdd = Array.from(sh1.cssRules).map(r => r.selectorText);
          sh1.removeRule(0);
          const rulesAfterRm0 = Array.from(sh1.cssRules).map(r => r.selectorText);
          sh1.removeRule();
          const rulesAfterRmDef = Array.from(sh1.cssRules).map(r => r.selectorText);
          let rmOob = "ok";
          try { sh1.removeRule(99); } catch (e) { rmOob = e.name; }
          const sc = document.getElementById("sc");
          const nosc = document.getElementById("nosc");
          const det = document.createElement("div");
          sc.scrollTop = 50; sc.scrollLeft = 40;
          const scValid = [sc.scrollTop, sc.scrollLeft];
          sc.scrollTop = -10; sc.scrollLeft = -5;
          const scNeg = [sc.scrollTop, sc.scrollLeft];
          sc.scrollTop = 9999; sc.scrollLeft = 9999;
          const scMax = [sc.scrollTop, sc.scrollLeft];
          sc.scrollTop = NaN; sc.scrollLeft = Infinity;
          const scNonFin = [sc.scrollTop, sc.scrollLeft];
          nosc.scrollTop = 20; det.scrollTop = 20;
          out.cssomScroll = {
            titles: [sh0.title, sh1.title],
            addRet, addRetIdx, rulesAfterAdd, rulesAfterRm0, rulesAfterRmDef, rmOob,
            scValid, scNeg, scMax, scNonFin, noscTop: nosc.scrollTop, detTop: det.scrollTop,
          };

          // 3. DOMMatrix / DOMMatrixReadOnly / DOMPoint.matrixTransform / DOMQuad
          const m2d = new DOMMatrix([1, 2, 3, 4, 5, 6]);
          const m3d = new DOMMatrix([1,0,0,0, 0,1,0,0, 0,0,1,0, 10,20,30,1]);
          const mStr = new DOMMatrix("translate(10px, 20px) scale(2)");
          let badSeq = "ok", badStr = "ok", badConflict = "ok", badIs2d = "ok", nanStrErr = "ok", pctErr = "ok";
          try { new DOMMatrix([1,2,3]); } catch (e) { badSeq = e.name; }
          try { new DOMMatrix("bogus(1)"); } catch (e) { badStr = e.name; }
          try { DOMMatrix.fromMatrix({ a: 2, m11: 3 }); } catch (e) { badConflict = e.name; }
          try { DOMMatrix.fromMatrix({ is2D: true, m13: 1 }); } catch (e) { badIs2d = e.name; }
          try { new DOMMatrix([NaN,0,0,1,0,0]).toString(); } catch (e) { nanStrErr = e.name; }
          try { new DOMMatrix("translate(10%)"); } catch (e) { pctErr = e.name; }
          const mMut = new DOMMatrix();
          mMut.m13 = 1; const is2dAfter = mMut.is2D; mMut.m13 = 0; const is2dReset = mMut.is2D;
          const mSing = new DOMMatrix([0,0,0,0,0,0]).inverse();
          const mNan = new DOMMatrix([NaN,0,0,1,0,0]);
          const mInv = new DOMMatrix([2,0,0,4,10,20]).inverse();
          const pt = new DOMPointReadOnly(1, 2, 3, 1).matrixTransform({ m41: 10, m42: 20, m43: 30 });
          const q = DOMQuad.fromRect({ x: 10, y: 20, width: 30, height: 40 });
          const qj = q.toJSON();
          q.p2.x = 50;
          const scM = structuredClone(m2d);
          const scQ = structuredClone(q);
          out.geom = {
            m2d: [m2d.a, m2d.b, m2d.c, m2d.d, m2d.e, m2d.f, m2d.is2D, m2d.isIdentity, m2d.toString()],
            m3d: [m3d.m41, m3d.m42, m3d.m43, m3d.is2D, m3d.toString()],
            mStr: [mStr.a, mStr.d, mStr.e, mStr.f, mStr.is2D],
            errs: [badSeq, badStr, badConflict, badIs2d, nanStrErr, pctErr],
            is2dSticky: [is2dAfter, is2dReset],
            sing: [Number.isNaN(mSing.m11), Number.isNaN(mSing.m44), mSing.is2D],
            nanJson: [Number.isNaN(mNan.toJSON().a), mNan.toJSON().is2D],
            inv: [mInv.a, mInv.d, mInv.e, mInv.f],
            f64: [m2d.toFloat64Array() instanceof Float64Array, DOMMatrix.fromFloat64Array(m2d.toFloat64Array()).e],
            pt: [pt.x, pt.y, pt.z, pt.w, pt instanceof DOMPoint],
            quad: [q.p1 === q.p1, qj.p1 === q.p1, q.getBounds().width, scM instanceof DOMMatrix, scM.e, scQ instanceof DOMQuad, scQ.p2.x],
          };

          // 4. Canvas2D + Gradient + ImageData
          const cv = document.createElement("canvas");
          cv.width = 10; cv.height = 10;
          const ctx = cv.getContext("2d");
          ctx.setLineDash([5, 3, 2]);
          const oddDash = ctx.getLineDash();
          ctx.setLineDash([-1, 2]);
          const afterNegDash = ctx.getLineDash();
          const g = ctx.createLinearGradient(0, 0, 10, 0);
          let badStopOff = "ok", badStopCol = "ok", badRad = "ok";
          try { g.addColorStop(1.5, "red"); } catch (e) { badStopOff = e.name; }
          try { g.addColorStop(0.5, "notacolor"); } catch (e) { badStopCol = e.name; }
          try { ctx.createRadialGradient(0,0,-1, 0,0,5); } catch (e) { badRad = e.name; }
          g.addColorStop(0, "#ff0000"); g.addColorStop(1, "#0000ff");
          ctx.fillStyle = g;
          const sameGrad = ctx.fillStyle === g;
          ctx.save(); ctx.fillStyle = "red"; ctx.restore();
          const gradRestored = ctx.fillStyle === g;
          ctx.fillRect(0, 0, 10, 10);
          const idata = ctx.getImageData(0, 0, 10, 1);
          const arr = new Uint8ClampedArray(16); arr[0] = 42; arr[3] = 255;
          const imgA = new ImageData(arr, 2);
          ctx.translate(3, 3);
          ctx.putImageData(imgA, 1, 1);
          const readBack = Array.from(ctx.getImageData(1, 1, 1, 1).data);
          const readOob = Array.from(ctx.getImageData(-1, -1, 1, 1).data);
          ctx.setTransform();
          const idTr = ctx.getTransform().isIdentity;
          ctx.beginPath(); ctx.rect(2, 2, 4, 4);
          const inPath = [ctx.isPointInPath(3, 3), ctx.isPointInPath(0, 0)];
          cv.width = 10;
          out.canvas = {
            oddDash, afterNegDash, sameGrad, gradRestored, badStopOff, badStopCol, badRad,
            gradPx0: Array.from(idata.data.slice(0, 4)),
            gradPx9: Array.from(idata.data.slice(36, 40)),
            imgSameArr: imgA.data === arr,
            readBack, readOob, idTr, inPath,
            afterResize: [ctx.fillStyle, ctx.getTransform().isIdentity],
          };

          // 5. SVG viewBox & getCTM & getScreenCTM & viewportElement
          const s1 = document.getElementById("s1");
          const g1 = document.getElementById("g1");
          const r1 = document.getElementById("r1");
          const detR = document.createElementNS("http://www.w3.org/2000/svg", "rect");
          const vb = s1.viewBox;
          const s1Ctm = s1.getCTM();
          const g1Ctm = g1.getCTM();
          const r1Ctm = r1.getCTM();
          const r1Sctm = r1.getScreenCTM();
          vb.baseVal.x = 5;
          const vbAttrAfterMut = s1.getAttribute("viewBox");
          let animMutErr = "ok";
          try { vb.animVal.x = 9; } catch (e) { animMutErr = e.name; }
          s1.setAttribute("viewBox", "1 2 50 25");
          out.svg = {
            sameVb: s1.viewBox === vb && vb.baseVal === vb.baseVal && vb.animVal === vb.animVal,
            vbAttrAfterMut, animMutErr,
            vbValAfterAttr: [vb.baseVal.x, vb.baseVal.y, vb.baseVal.width, vb.baseVal.height],
            s1Ctm: [s1Ctm.a, s1Ctm.b, s1Ctm.c, s1Ctm.d, s1Ctm.e, s1Ctm.f],
            g1Ctm: [g1Ctm.a, g1Ctm.b, g1Ctm.c, g1Ctm.d, g1Ctm.e, g1Ctm.f],
            r1Ctm: [r1Ctm.a, r1Ctm.b, r1Ctm.c, r1Ctm.d, r1Ctm.e, r1Ctm.f],
            r1Sctm: [r1Sctm.a, r1Sctm.b, r1Sctm.c, r1Sctm.d, r1Sctm.e, r1Sctm.f],
            detIsId: [detR.getCTM().a, detR.getCTM().d, detR.getCTM().e, detR.getCTM().f],
            vp: [s1.nearestViewportElement, r1.nearestViewportElement === s1, r1.farthestViewportElement === s1, detR.nearestViewportElement],
          };
          return out;
        })()""")
        assert result["css"] == {
            "esc": [
                "",
                "\\31 abc",
                "-\\31 abc",
                "\\-",
                "--a",
                "a\\.b\\#c\\:d",
                "a\ufffdb",
                "\\1 \\1f \\7f ",
                "foo\\ bar",
                "-\\30 ",
                "\\30 ",
            ],
            "sup2": [True, True, False, True, False, True, False, False],
            "sup1": [True, True, True, True, True, False, True, True, False],
        }
        assert result["cssomScroll"] == {
            "titles": ["main", None],
            "addRet": -1,
            "addRetIdx": -1,
            "rulesAfterAdd": ["span", ".plain", "div"],
            "rulesAfterRm0": [".plain", "div"],
            "rulesAfterRmDef": ["div"],
            "rmOob": "IndexSizeError",
            "scValid": [50, 40],
            "scNeg": [0, 0],
            "scMax": [200, 150],
            "scNonFin": [0, 0],
            "noscTop": 0,
            "detTop": 0,
        }
        assert result["geom"] == {
            "m2d": [1, 2, 3, 4, 5, 6, True, False, "matrix(1, 2, 3, 4, 5, 6)"],
            "m3d": [
                10,
                20,
                30,
                False,
                "matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 10, 20, 30, 1)",
            ],
            "mStr": [2, 2, 10, 20, True],
            "errs": [
                "TypeError",
                "SyntaxError",
                "TypeError",
                "TypeError",
                "InvalidStateError",
                "SyntaxError",
            ],
            "is2dSticky": [False, False],
            "sing": [True, True, False],
            "nanJson": [True, True],
            "inv": [0.5, 0.25, -5, -5],
            "f64": [True, 5],
            "pt": [11, 22, 33, 1, True],
            "quad": [True, True, 40, True, 5, True, 50],
        }
        c = result["canvas"]
        assert all(
            abs(a - b) <= 2 for a, b in zip(c.pop("gradPx0"), [242, 0, 12, 255], strict=True)
        )
        assert all(
            abs(a - b) <= 2 for a, b in zip(c.pop("gradPx9"), [13, 0, 242, 255], strict=True)
        )
        assert c == {
            "oddDash": [5, 3, 2, 5, 3, 2],
            "afterNegDash": [5, 3, 2, 5, 3, 2],
            "sameGrad": True,
            "gradRestored": True,
            "badStopOff": "IndexSizeError",
            "badStopCol": "SyntaxError",
            "badRad": "IndexSizeError",
            "imgSameArr": True,
            "readBack": [42, 0, 0, 255],
            "readOob": [0, 0, 0, 0],
            "idTr": True,
            "inPath": [True, False],
            "afterResize": ["#000000", True],
        }
        assert result["svg"] == {
            "sameVb": True,
            "vbAttrAfterMut": "5 0 100 50",
            "animMutErr": "NoModificationAllowedError",
            "vbValAfterAttr": [1, 2, 50, 25],
            "s1Ctm": [2, 0, 0, 2, 0, 0],
            "g1Ctm": [4, 0, 0, 4, 20, 40],
            "r1Ctm": [4, 0, 0, 4, 32, 56],
            "r1Sctm": [4, 0, 0, 4, 32, 256],
            "detIsId": [1, 1, 0, 0],
            "vp": [None, True, True, None],
        }


def test_async():
    asyncio.run(wheel.check_async())


def test_observable_array_invariants_and_cross_document_reactions():
    with Browser() as browser:
        page = browser.new_page()
        result = page.evaluate_json(r"""(() => {
          const s = new CSSStyleSheet(), t = new CSSStyleSheet();
          const a = document.adoptedStyleSheets;
          document.adoptedStyleSheets = [s, t];
          const check = fn => { try { return fn(); } catch (e) { return e.name; } };
          const edits = [
            Reflect.set(a, 4, t), Reflect.set(a, "length", 3),
            check(() => Reflect.set(a, "length", 1.1)),
            check(() => Reflect.defineProperty(a, "length", {})),
            Reflect.defineProperty(a, 0, {value:t, writable:false}),
            Reflect.deleteProperty(a, 0), Reflect.deleteProperty(a, 10),
            Reflect.defineProperty(a, "length", {writable:false}),
            Reflect.preventExtensions(a), a.length, document.adoptedStyleSheets[0] === s,
            Reflect.deleteProperty(a, 1), a.length, a.push(t), a[1] === t
          ];
          const events = [], pending = customElements.whenDefined("x-react");
          const shared = pending === customElements.whenDefined("x-react");
          const frame = document.createElement("iframe");
          document.body.appendChild(frame);
          const child = frame.contentDocument;
          customElements.define("x-react", class extends HTMLElement {
            static get observedAttributes() { return ["foo"]; }
            attributeChangedCallback(...args) { events.push(args); }
            connectedCallback() { events.push("in"); }
            disconnectedCallback() { events.push("out"); }
            adoptedCallback(a, b) { events.push([a === document, b === child]); }
          });
          const e = document.createElement("x-react");
          e.setAttribute("foo","bar");
          document.body.appendChild(e);
          child.body.appendChild(e);
          return {edits, shared, events};
        })()""")
        assert result["edits"] == [
            False,
            False,
            "RangeError",
            "RangeError",
            False,
            False,
            False,
            False,
            False,
            2,
            True,
            True,
            1,
            2,
            True,
        ]
        assert result["shared"] is True
        assert result["events"] == [["foo", None, "bar", None], "in", "out", [True, True], "in"]


def test_wapi7_shadow_custom_elements_forms_and_stylesheets():
    html = r"""<!doctype html><html><head><meta charset="utf-8">
    <style id="doc-style">body { margin: 0; } .imp-test { color: rgb(1, 1, 1) !important; }</style>
    </head><body><div id="mount"></div><x-pre id="pre" data-k="v1"></x-pre></body></html>"""
    with Browser() as browser, browser.new_profile() as profile, profile.new_page() as page:
        page.set_content(html)
        page.evaluate(r"""window.__wapi7 = (async () => {
          const out = {};
          const mount = document.getElementById("mount");

          // Shadow DOM
          const h1 = document.createElement("div");
          h1.className = "imp-test";
          mount.appendChild(h1);
          const sr1 = h1.attachShadow({ mode: "open", clonable: true });
          sr1.innerHTML = `<style>
            :host { display: block; width: 120px; }
            :host(.imp-test) { color: rgb(255, 0, 0) !important; }
            ::slotted(span) { display: block; height: 24px; }
          </style><div id="inner"><slot name="s0">fb</slot></div>`;
          const sl0 = sr1.querySelector("slot[name=s0]");
          const light = document.createElement("span");
          light.slot = "s0";
          const slotLog = [];
          sl0.addEventListener("slotchange", e => slotLog.push([e.target.name, e.bubbles, e.cancelable, e.composed, e.isTrusted]));
          h1.appendChild(light);
          slotLog.push("sync");
          await Promise.resolve();
          slotLog.push("after");
          const h1Clone = h1.cloneNode(true);
          let dupErr = "ok";
          try { h1.attachShadow({ mode: "open" }); } catch (e) { dupErr = e.name; }
          let inpErr = "ok";
          try { document.createElement("input").attachShadow({ mode: "open" }); } catch (e) { inpErr = e.name; }

          const hc = document.createElement("div");
          mount.appendChild(hc);
          const src = hc.attachShadow({ mode: "closed", slotAssignment: "manual" });
          const sm = document.createElement("slot");
          src.appendChild(sm);
          const outP = document.createElement("p");
          sm.assign(outP);
          const manualBefore = sm.assignedNodes().length;
          hc.appendChild(outP);
          const manualAfter = sm.assignedNodes().length;
          let closedPathAtBody = null;
          document.body.addEventListener("x-sl", e => { closedPathAtBody = e.composedPath().includes(src); });
          outP.dispatchEvent(new Event("x-sl", { bubbles: true, composed: true }));

          out.shadow = {
            dupErr, inpErr, slotLog,
            rootComposed: sr1.getRootNode({ composed: true }) === document,
            connected: sr1.isConnected,
            cloned: h1Clone.shadowRoot !== null && h1Clone.shadowRoot !== sr1,
            color: getComputedStyle(h1).color,
            hostW: h1.getBoundingClientRect().width,
            lightH: light.getBoundingClientRect().height,
            closed: [hc.shadowRoot, outP.assignedSlot, manualBefore, manualAfter, closedPathAtBody],
          };

          // Constructable CSSStyleSheet & adoptedStyleSheets
          const s1 = new CSSStyleSheet();
          s1.replaceSync('@import url("https://example.invalid/a.css"); .adp { color: rgb(11, 22, 33); }');
          const s2 = new CSSStyleSheet();
          const repSame = (await s2.replace(".adp2 { color: rgb(44, 55, 66); }")) === s2;
          const docStyle = document.getElementById("doc-style").sheet;
          let ncErr = "ok";
          try { docStyle.replaceSync(".x{}"); } catch (e) { ncErr = e.name; }
          const adpDiv = document.createElement("div");
          adpDiv.className = "adp";
          mount.appendChild(adpDiv);
          const pRef = document.adoptedStyleSheets;
          document.adoptedStyleSheets = [s1];
          const sameProxy = document.adoptedStyleSheets === pRef;
          const col1 = getComputedStyle(adpDiv).color;
          const s3 = new CSSStyleSheet();
          s3.replaceSync(".adp { color: rgb(77, 88, 99); }");
          document.adoptedStyleSheets.push(s3);
          const col2 = getComputedStyle(adpDiv).color;
          out.sheets = { s1Rules: s1.cssRules.length, repSame, ncErr, isArr: Array.isArray(pRef), sameProxy, col1, col2 };

          // Custom Elements
          const pre = document.getElementById("pre");
          const defBefore = pre.matches(":defined");
          const life = [];
          class XPre extends HTMLElement {
            constructor() { super(); life.push("ctor"); }
            connectedCallback() { life.push("connected"); }
            disconnectedCallback() { life.push("disconnected"); }
            adoptedCallback() { life.push("adopted"); }
            attributeChangedCallback(n, o, v) { life.push(`${n}:${o}->${v}`); }
          }
          Object.defineProperty(XPre, "observedAttributes", { get() { return ["data-k"]; } });
          const wp = customElements.whenDefined("x-pre");
          customElements.define("x-pre", XPre);
          const whenOk = (await wp) === XPre;
          const defAfter = pre.matches(":defined");
          pre.setAttribute("data-k", "v2");
          pre.remove();
          document.implementation.createHTMLDocument("other").adoptNode(pre);
          class XThrow extends HTMLElement { constructor() { super(); throw new Error("boom"); } }
          customElements.define("x-throw", XThrow);
          let errSeen = false;
          window.onerror = () => { errSeen = true; return true; };
          const bad = document.createElement("x-throw");
          window.onerror = null;
          out.ce = {
            defBefore, defAfter, whenOk, life,
            getOk: customElements.get("x-pre") === XPre,
            name: customElements.getName(XPre),
            bad: [errSeen, bad instanceof HTMLUnknownElement, bad instanceof HTMLElement, bad instanceof XThrow],
          };

          // Advanced Forms
          const form = document.createElement("form");
          const req = document.createElement("input");
          req.required = true;
          const chk = document.createElement("input");
          chk.type = "checkbox"; chk.id = "c1";
          const lbl = document.createElement("label");
          lbl.htmlFor = "c1";
          const sub = document.createElement("button");
          sub.type = "submit";
          form.appendChild(req); form.appendChild(chk); form.appendChild(lbl); form.appendChild(sub);
          mount.appendChild(form);
          let invCount = 0;
          req.addEventListener("invalid", e => { if (!e.bubbles && e.cancelable) invCount++; });
          const chkValid = req.checkValidity();
          let fdMut = null, recErr = "ok";
          form.addEventListener("formdata", e => {
            e.formData.append("x", "42");
            try { new FormData(form); } catch (err) { recErr = err.name; }
          });
          fdMut = new FormData(form).get("x");
          req.value = "ok";
          let subInfo = null;
          form.addEventListener("submit", e => { subInfo = [e instanceof SubmitEvent, e.submitter === sub]; e.preventDefault(); });
          form.requestSubmit(sub);
          chk.click();
          const c1 = chk.checked;
          lbl.click();
          const c2 = chk.checked;
          out.forms = { chkValid, invCount, fdMut, recErr, subInfo, c1, c2 };
          return out;
        })(); window.__done = null; window.__err = null;
        window.__wapi7.then(r => window.__done = r).catch(e => window.__err = String(e && e.stack || e));""")
        result = None
        for _ in range(100):
            st = page.evaluate_json("({ d: window.__done !== null, e: window.__err })")
            assert st["e"] is None, st["e"]
            if st["d"]:
                result = page.evaluate_json("window.__done")
                break
            time.sleep(0.05)
        assert result == {
            "shadow": {
                "dupErr": "NotSupportedError",
                "inpErr": "NotSupportedError",
                "slotLog": ["sync", ["s0", True, False, False, True], "after"],
                "rootComposed": True,
                "connected": True,
                "cloned": True,
                "color": "rgb(255, 0, 0)",
                "hostW": 120,
                "lightH": 24,
                "closed": [None, None, 0, 1, False],
            },
            "sheets": {
                "s1Rules": 1,
                "repSame": True,
                "ncErr": "NotAllowedError",
                "isArr": True,
                "sameProxy": True,
                "col1": "rgb(11, 22, 33)",
                "col2": "rgb(77, 88, 99)",
            },
            "ce": {
                "defBefore": False,
                "defAfter": True,
                "whenOk": True,
                "life": [
                    "ctor",
                    "data-k:null->v1",
                    "connected",
                    "data-k:v1->v2",
                    "disconnected",
                    "adopted",
                ],
                "getOk": True,
                "name": "x-pre",
                "bad": [True, True, True, False],
            },
            "forms": {
                "chkValid": False,
                "invCount": 1,
                "fdMut": "42",
                "recErr": "InvalidStateError",
                "subInfo": [True, True],
                "c1": True,
                "c2": False,
            },
        }


def test_h4_page_interaction_sync():
    html = """<!doctype html><html><head><style>
      html, body { margin: 0; padding: 0; }
      #btn { position: absolute; left: 20px; top: 20px; width: 100px; height: 40px; }
      #btn2 { position: absolute; left: 20px; top: 80px; width: 100px; height: 40px; }
      #cover { position: absolute; left: 20px; top: 80px; width: 100px; height: 40px; z-index: 5; }
      #hid { display: none; width: 50px; height: 50px; }
      #wrap { position: absolute; left: 20px; top: 140px; width: 160px; height: 40px; }
      #inp { width: 100px; height: 30px; }
      #cb { position: absolute; left: 20px; top: 200px; width: 20px; height: 20px; }
      #lbl { position: absolute; left: 50px; top: 200px; width: 60px; height: 20px; }
      #sub { position: absolute; left: 20px; top: 240px; width: 80px; height: 30px; }
      #subSpan { display: block; width: 60px; height: 20px; }
      #plain { position: absolute; left: 200px; top: 20px; width: 100px; height: 40px; }
    </style></head><body>
      <button id="btn">A</button>
      <button id="btn2">B</button>
      <div id="cover"></div>
      <div id="hid"></div>
      <div id="wrap"><input id="inp" type="text"></div>
      <form id="frm">
        <input id="cb" type="checkbox">
        <label id="lbl" for="cb">chk</label>
        <button id="sub" type="submit"><span id="subSpan">go</span></button>
      </form>
      <div id="plain"></div>
    </body></html>"""
    with Browser() as browser:
        with browser.new_profile() as profile:
            page = profile.new_page()
            page.set_content(html, url="http://h4.test/page")

            # Parameter validation
            for fn in (
                lambda: page.click("#btn", button="invalid"),
                lambda: page.click("#btn", click_count=0),
                lambda: page.click("#btn", delay=-0.1),
                lambda: page.click("#btn", timeout=0),
                lambda: page.mouse.move(float("nan"), 10),
                lambda: page.mouse.move(10, 10, steps=0),
            ):
                with pytest.raises(ValueError):
                    fn()

            # Invalid selector fails immediately (not timeout)
            t0 = time.monotonic()
            with pytest.raises(NativeError):
                page.click("div[", timeout=5)
            assert time.monotonic() - t0 < 2.0

            # Hover and click event order + trusted + pseudo-classes
            page.evaluate("""
                window.__log = [];
                const btn = document.getElementById("btn");
                for (const ev of [
                  "pointerover", "pointerenter", "mouseover", "mouseenter",
                  "pointermove", "mousemove", "pointerdown", "mousedown",
                  "focus", "focusin", "pointerup", "mouseup", "click",
                  "dblclick", "contextmenu", "pointerout", "pointerleave",
                  "mouseout", "mouseleave", "blur", "focusout",
                ]) {
                  btn.addEventListener(ev, e => window.__log.push([
                    ev,
                    e.isTrusted,
                    btn.matches(":hover"),
                    btn.matches(":active"),
                    btn.matches(":focus"),
                  ]));
                }
                const wrap = document.getElementById("wrap");
                const inp = document.getElementById("inp");
                window.__focusLog = [];
                inp.addEventListener("focus", e => window.__focusLog.push(["focus", wrap.matches(":focus-within"), e.relatedTarget?.id || null]));
                inp.addEventListener("blur", e => window.__focusLog.push(["blur", e.relatedTarget?.id || null]));
            """)
            page.hover("#btn")
            hover_state = page.evaluate_json(
                "[document.getElementById('btn').matches(':hover'), window.__log.map(x => x[0])]"
            )
            assert hover_state[0] is True
            assert hover_state[1] == [
                "pointerover",
                "pointerenter",
                "mouseover",
                "mouseenter",
                "pointermove",
                "mousemove",
            ]

            page.evaluate("window.__log = [];")
            page.click("#btn")
            click_log = page.evaluate_json(
                "[window.__log, document.activeElement.id, document.getElementById('btn').matches(':active')]"
            )
            events_seen = [row[0] for row in click_log[0]]
            assert events_seen == [
                "pointermove",
                "mousemove",
                "pointerdown",
                "mousedown",
                "focus",
                "focusin",
                "pointerup",
                "mouseup",
                "click",
            ]
            assert all(row[1] is True for row in click_log[0])
            assert any(row[0] == "pointerdown" and row[3] is True for row in click_log[0])
            assert click_log[1] == "btn"
            assert click_log[2] is False

            # mousedown.preventDefault() blocks focus change but does NOT cancel click
            page.evaluate("""{
                window.__inpDown = [];
                const inp = document.getElementById("inp");
                inp.addEventListener("mousedown", e => { window.__inpDown.push("md"); e.preventDefault(); }, { once: true });
                inp.addEventListener("click", () => window.__inpDown.push("click"));
            }""")
            page.click("#inp")
            md_res = page.evaluate_json("[window.__inpDown, document.activeElement.id]")
            assert md_res == [["md", "click"], "btn"]

            # Normal click on input moves focus and triggers :focus-within
            page.click("#inp")
            assert page.evaluate_json(
                "[document.activeElement.id, document.getElementById('wrap').matches(':focus-within'), window.__focusLog]"
            ) == ["inp", True, [["focus", True, "btn"]]]

            # Removing the focused element fires blur and focusout synchronously
            rem_res = page.evaluate_json("""(() => {
                const log = [];
                const t = document.createElement("button");
                t.id = "tmpFoc";
                document.body.appendChild(t);
                t.addEventListener("blur", e => log.push([e.type, e.bubbles, e.composed, e.relatedTarget]));
                t.addEventListener("focusout", e => log.push([e.type, e.bubbles, e.composed, e.relatedTarget]));
                t.focus();
                const before = document.activeElement.id;
                t.remove();
                return [before, document.activeElement.tagName, log];
            })()""")
            assert rem_res == [
                "tmpFoc",
                "BODY",
                [["blur", False, True, None], ["focusout", True, True, None]],
            ]

            # Checkbox, label forwarding, click preventDefault rollback, submit ancestor activation
            page.click("#cb")
            assert page.evaluate_json("document.getElementById('cb').checked") is True
            page.click("#lbl")
            assert page.evaluate_json("document.getElementById('cb').checked") is False
            page.evaluate("""{
                const cb = document.getElementById("cb");
                cb.addEventListener("click", e => e.preventDefault(), { once: true });
            }""")
            page.click("#cb")
            assert page.evaluate_json("document.getElementById('cb').checked") is False

            page.evaluate("""
                window.__sub = null;
                document.getElementById("frm").addEventListener("submit", e => {
                    window.__sub = [e.isTrusted, e.submitter?.id || null];
                    e.preventDefault();
                });
            """)
            page.click("#subSpan")
            assert page.evaluate_json("window.__sub") == [True, "sub"]

            # Double-click and right-click contextmenu + mouse.move steps + shared state
            page.evaluate("""
                window.__moves = [];
                window.__mouseEv = [];
                const plain = document.getElementById("plain");
                plain.addEventListener("dblclick", e => window.__mouseEv.push(["dbl", e.detail]));
                plain.addEventListener("contextmenu", e => window.__mouseEv.push(["ctx", e.button, e.buttons]));
                document.addEventListener("mousemove", e => window.__moves.push([e.clientX, e.clientY, e.button, e.which]));
            """)
            page.mouse.move(250, 40, steps=4)
            moves = page.evaluate_json("window.__moves")
            assert len(moves) == 4
            assert moves[-1] == [250, 40, 0, 0]
            page.mouse.click(250, 40, click_count=2)
            page.mouse.down(button="right")
            page.mouse.up(button="right")
            assert page.evaluate_json("window.__mouseEv") == [["dbl", 2], ["ctx", 2, 0]]

            # Obscured element times out when force=False, succeeds when force=True
            with pytest.raises(TimeoutError):
                page.click("#btn2", timeout=0.08)
            page.evaluate(
                "window.__b2 = 0; document.getElementById('btn2').addEventListener('click', () => window.__b2++);"
            )
            page.click("#btn2", force=True)
            assert page.evaluate_json("window.__b2") == 1

            # Missing / hidden elements time out
            with pytest.raises(TimeoutError):
                page.click("#does-not-exist", timeout=0.06)
            with pytest.raises(TimeoutError):
                page.click("#hid", timeout=0.06)

            # Detach during delay aborts cleanly and clears :active
            page.evaluate("""
                const d = document.createElement("button");
                d.id = "det";
                d.style.cssText = "position:absolute;left:200px;top:120px;width:80px;height:30px;";
                document.body.appendChild(d);
                setTimeout(() => d.remove(), 30);
            """)
            with pytest.raises(NativeError):
                page.click("#det", delay=0.2, timeout=2.0)
            assert page.evaluate_json("document.querySelectorAll(':active').length") == 0

            # Document replacement during delay fails with status=11 and sends no events to new doc
            page.evaluate("""
                const n = document.createElement("button");
                n.id = "navBtn";
                n.style.cssText = "position:absolute;left:200px;top:160px;width:80px;height:30px;";
                document.body.appendChild(n);
            """)
            handle = page._click("#navBtn", delay=0.3, timeout=2.0)
            time.sleep(0.05)
            page.replace_document()
            with pytest.raises(NativeError) as exc:
                handle.result(timeout=2.0)
            assert exc.value.status == 11

            # Closing page during delay fails with status=4
            page.set_content(html, url="http://h4.test/page2")
            handle2 = page._click("#btn", delay=0.5, timeout=2.0)
            time.sleep(0.05)
            page.close()
            with pytest.raises(NativeError) as exc2:
                handle2.result(timeout=2.0)
            assert exc2.value.status == 4


def test_h4_page_interaction_async():
    async def run():
        html = """<!doctype html><html><head><style>
          html, body { margin: 0; padding: 0; }
          #a { position: absolute; left: 10px; top: 10px; width: 100px; height: 40px; }
        </style></head><body><button id="a">go</button></body></html>"""
        async with AsyncBrowser() as browser:
            async with await browser.new_profile() as profile:
                page = await profile.new_page()
                await page.set_content(html, url="http://h4.test/async")
                await page.evaluate("""
                    window.__ev = [];
                    const a = document.getElementById("a");
                    a.addEventListener("mouseenter", () => window.__ev.push("enter"));
                    a.addEventListener("click", e => window.__ev.push(["click", e.isTrusted]));
                    a.addEventListener("dblclick", e => window.__ev.push(["dbl", e.detail]));
                """)
                await page.hover("#a")
                await page.click("#a")
                await page.mouse.move(60, 30, steps=2)
                await page.mouse.down(click_count=2)
                await page.mouse.up(click_count=2)
                assert await page.evaluate_json("window.__ev") == [
                    "enter",
                    ["click", True],
                    ["click", True],
                    ["dbl", 2],
                ]

    asyncio.run(run())


def test_h5_profile_persistence_sync(tmp_path):
    import http.server
    import os
    import shutil
    import subprocess
    import sys

    received = []

    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            if self.path == "/login":
                self.send_header("Set-Cookie", "sid=secret; Path=/; HttpOnly; Max-Age=3600")
                self.send_header("Set-Cookie", "sess=temp; Path=/")
                self.send_header(
                    "Set-Cookie", "old=gone; Path=/; Expires=Thu, 01 Jan 1970 00:00:00 GMT"
                )
            elif self.path == "/probe":
                received.append(self.headers.get("Cookie", ""))
            self.end_headers()
            self.wfile.write(b"<!doctype html><title>h5</title>")

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    base = f"http://127.0.0.1:{server.server_address[1]}"
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        # 1. Argument validation and in-memory default
        with Browser() as browser:
            mem = browser.new_profile()
            mem.flush()
            mem.close()
            with pytest.raises(ValueError, match="requires user_data_dir"):
                browser.new_profile(persist_session_cookies=True)
            with pytest.raises(ValueError, match="non-empty"):
                browser.new_profile(user_data_dir="")
            with pytest.raises(TypeError, match="bool"):
                browser.new_profile(user_data_dir=tmp_path / "t", persist_session_cookies=1)  # type: ignore[arg-type]
            bad_file = tmp_path / "not-a-dir"
            bad_file.write_bytes(b"file")
            with pytest.raises(NativeError):
                browser.new_profile(user_data_dir=bad_file)

        # 2. persist_session_cookies=False vs True + localStorage + sessionStorage + override reconfigure
        for keep_session in (False, True):
            received.clear()
            data_dir = tmp_path / f"sess-{int(keep_session)}"
            with Browser() as browser:
                with browser.new_profile(
                    user_data_dir=data_dir,
                    persist_session_cookies=keep_session,
                ) as profile:
                    # Header override reconfiguration must preserve lock, cookies, and localStorage
                    profile.web_api_overrides.configure({"Navigator.userAgent": "CustomUA/1.0"})
                    page = profile.new_page()
                    assert page.evaluate("navigator.userAgent") == "CustomUA/1.0"
                    page.goto(f"{base}/login", wait_until="load")
                    page.evaluate(
                        "document.cookie = 'vis=ok; Path=/; Max-Age=3600';"
                        "localStorage.setItem('k', '你好');"
                        "localStorage.setItem('rm', 'bye');"
                        "sessionStorage.setItem('tab', 'only-mem');"
                    )
                    peer = profile.new_page()
                    peer.set_content("<body></body>", url="https://other.test/")
                    peer.evaluate("localStorage.setItem('o', '1');")
                    page.evaluate("localStorage.removeItem('rm');")
                    profile.flush()

            with Browser() as browser:
                with browser.new_profile(
                    user_data_dir=str(data_dir),
                    persist_session_cookies=keep_session,
                ) as profile:
                    page = profile.new_page()
                    page.goto(f"{base}/probe", wait_until="load")
                    expected = ["sid=secret", "vis=ok"]
                    if keep_session:
                        expected.insert(1, "sess=temp")
                    assert received == ["; ".join(expected)]
                    assert page.evaluate("document.cookie") == "; ".join(expected[1:])
                    assert page.evaluate_json(
                        "[localStorage.getItem('k'), localStorage.getItem('rm'), sessionStorage.getItem('tab')]"
                    ) == ["你好", None, None]
                    page.set_content("<body></body>", url="https://other.test/")
                    assert page.evaluate_json("localStorage.getItem('o')") == "1"
                    assert page.evaluate_json("localStorage.getItem('k')") is None

        # Reopening session-cookie snapshot with persist_session_cookies=False omits session cookies
        received.clear()
        with Browser() as browser:
            with browser.new_profile(
                user_data_dir=tmp_path / "sess-1", persist_session_cookies=False
            ) as profile:
                page = profile.new_page()
                page.goto(f"{base}/probe", wait_until="load")
                assert received == ["sid=secret; vis=ok"]

        # 3. Intra-process lock, cross-process lock, and crash recovery
        crash_dir = tmp_path / "crash"
        child = """
import os, sys
from pyv8c import Browser, NativeError

with Browser() as browser:
    try:
        profile = browser.new_profile(user_data_dir=sys.argv[1])
    except NativeError as err:
        assert "already in use" in str(err), str(err)
        print("locked")
    else:
        page = profile.new_page()
        page.set_content("<body></body>", url="https://site.test/")
        page.evaluate("localStorage.setItem('st', 'committed');")
        profile.flush()
        page.evaluate("localStorage.setItem('st', 'uncommitted');")
        os._exit(31)
"""
        with Browser() as browser:
            profile = browser.new_profile(user_data_dir=crash_dir)
            with pytest.raises(NativeError, match="already in use"):
                browser.new_profile(user_data_dir=crash_dir / ".." / crash_dir.name)
            proc = subprocess.run(
                [sys.executable, "-c", child, str(crash_dir)],
                capture_output=True,
                text=True,
                timeout=30,
                env=os.environ.copy(),
            )
            assert (proc.returncode, proc.stdout.strip()) == (0, "locked"), proc.stderr
            profile.close()

        proc = subprocess.run(
            [sys.executable, "-c", child, str(crash_dir)],
            capture_output=True,
            text=True,
            timeout=30,
            env=os.environ.copy(),
        )
        assert proc.returncode == 31, proc.stderr
        with Browser() as browser:
            with browser.new_profile(user_data_dir=crash_dir) as profile:
                page = profile.new_page()
                page.set_content("<body></body>", url="https://site.test/")
                assert page.evaluate("localStorage.getItem('st')") == "committed"

        # 4. Corrupt DB and unsupported schema preserve bytes and release lock
        bad_dir = tmp_path / "bad"
        bad_dir.mkdir()
        state_file = bad_dir / "profile-state.json"
        for payload, match in (
            (b"not json", "Cannot read"),
            (b'{"schema_version":999,"cookies":[],"local_storage":[]}', "Unsupported"),
        ):
            state_file.write_bytes(payload)
            with Browser() as browser:
                with pytest.raises(NativeError, match=match):
                    browser.new_profile(user_data_dir=bad_dir)
            assert state_file.read_bytes() == payload
        state_file.unlink()
        with Browser() as browser:
            with browser.new_profile(user_data_dir=bad_dir):
                pass

        # 5. Failed flush / close retains lock and retries cleanly
        retry_dir = tmp_path / "retry"
        with Browser() as browser:
            profile = browser.new_profile(user_data_dir=retry_dir)
            page = profile.new_page()
            page.set_content("<body></body>", url="https://retry.test/")
            page.evaluate("localStorage.setItem('ok', 'yes');")
            blocker = retry_dir / "profile-state.json"
            blocker.mkdir()
            (blocker / "keep").write_bytes(b"1")
            with pytest.raises(NativeError, match="Cannot save"):
                profile.flush()
            with pytest.raises(NativeError, match="Cannot save"):
                profile.close()
            assert profile.closed is False
            with pytest.raises(NativeError, match="already in use"):
                browser.new_profile(user_data_dir=retry_dir)
            shutil.rmtree(blocker)
            profile.close()
            assert profile.closed is True

        with Browser() as browser:
            with browser.new_profile(user_data_dir=retry_dir) as profile:
                page = profile.new_page()
                page.set_content("<body></body>", url="https://retry.test/")
                assert page.evaluate("localStorage.getItem('ok')") == "yes"

        # 6. Concurrent flush calls stay consistent
        conc_dir = tmp_path / "concurrent"
        with Browser() as browser:
            with browser.new_profile(user_data_dir=conc_dir) as profile:
                page = profile.new_page()
                page.set_content("<body></body>", url="https://conc.test/")
                errors = []

                def writer(idx):
                    try:
                        for j in range(5):
                            page.evaluate(f"localStorage.setItem('t{idx}', '{j}');")
                            profile.flush()
                    except BaseException as exc:
                        errors.append(exc)

                with ThreadPoolExecutor(max_workers=4) as pool:
                    list(pool.map(writer, range(4)))
                assert not errors
                profile.flush()
        with Browser() as browser:
            with browser.new_profile(user_data_dir=conc_dir) as profile:
                page = profile.new_page()
                page.set_content("<body></body>", url="https://conc.test/")
                assert page.evaluate_json(
                    "[localStorage.getItem('t0'), localStorage.getItem('t1'), localStorage.getItem('t2'), localStorage.getItem('t3')]"
                ) == ["4", "4", "4", "4"]
    finally:
        server.shutdown()


def test_h5_profile_persistence_async(tmp_path):
    import http.server

    received = []

    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            if self.path == "/login":
                self.send_header("Set-Cookie", "sid=async; Path=/; HttpOnly; Max-Age=3600")
                self.send_header("Set-Cookie", "sess=tmp; Path=/")
            elif self.path == "/probe":
                received.append(self.headers.get("Cookie", ""))
            self.end_headers()
            self.wfile.write(b"<!doctype html><title>h5-async</title>")

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    base = f"http://127.0.0.1:{server.server_address[1]}"
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()

    async def run():
        data_dir = tmp_path / "async-profile"
        async with AsyncBrowser() as browser:
            async with await browser.new_profile(
                user_data_dir=data_dir,
                persist_session_cookies=True,
            ) as profile:
                page = await profile.new_page()
                await page.goto(f"{base}/login", wait_until="load")
                await page.evaluate(
                    "document.cookie = 'vis=1; Path=/; Max-Age=3600';"
                    "localStorage.setItem('a', 'b');"
                    "sessionStorage.setItem('s', 'tmp');"
                )
                await profile.flush()

        async with AsyncBrowser() as browser:
            async with await browser.new_profile(
                user_data_dir=data_dir,
                persist_session_cookies=True,
            ) as profile:
                page = await profile.new_page()
                await page.goto(f"{base}/probe", wait_until="load")
                assert received == ["sid=async; sess=tmp; vis=1"]
                assert await page.evaluate("document.cookie") == "sess=tmp; vis=1"
                assert await page.evaluate_json(
                    "[localStorage.getItem('a'), sessionStorage.getItem('s')]"
                ) == ["b", None]
                profile.cookies.clear()
                await profile.flush()

        async with AsyncBrowser() as browser:
            async with await browser.new_profile(
                user_data_dir=data_dir,
                persist_session_cookies=True,
            ) as profile:
                assert profile.cookies.header_for(base) == ""

    try:
        asyncio.run(run())
    finally:
        server.shutdown()


def test_es_modules_and_dynamic_import():
    """Verify static/dynamic ES modules, import maps, JSON modules, CORS, Worker, and cancellation."""
    import http.server
    from pathlib import Path

    cases = (Path(__file__).parents[1] / "chrome/module_cases.js").read_text(encoding="utf8")
    counts = {"hit404": 0}
    lock = threading.Lock()
    cross_reqs: list[tuple[str, str | None, str | None]] = []

    class CrossHandler(http.server.BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            with lock:
                cross_reqs.append(
                    (self.path, self.headers.get("Cookie"), self.headers.get("Origin"))
                )
            if self.path == "/no_cors.js":
                body = b"export const v = 1;"
                self.send_response(200)
                self.send_header("Content-Type", "text/javascript")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
            elif self.path in ("/cors_star.js", "/cors_dynamic.js"):
                body = b"export const v = 2;"
                self.send_response(200)
                self.send_header("Content-Type", "text/javascript")
                self.send_header("Access-Control-Allow-Origin", "*")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
            elif self.path == "/cors_cred.js":
                body = b"window.__credLoaded = true;"
                self.send_response(200)
                self.send_header("Content-Type", "text/javascript")
                self.send_header("Access-Control-Allow-Origin", self.headers.get("Origin", "*"))
                self.send_header("Access-Control-Allow-Credentials", "true")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
            else:
                self.send_error(404)

    class _HTTPServer(http.server.ThreadingHTTPServer):
        request_queue_size = 128

    cross_server = _HTTPServer(("127.0.0.1", 0), CrossHandler)
    cross_base = f"http://localhost:{cross_server.server_port}"
    threading.Thread(target=cross_server.serve_forever, daemon=True).start()

    html = """<!doctype html><html><head>
<script type="importmap">
{"imports":{"pkg":"./sub/pkg.js","mapped/":"./sub/","blocked":null},"scopes":{"/scoped/":{"pkg":"./scoped/pkg.js"}}}
</script>
<script>
window.log = [];
window.errs = [];
window.addEventListener('error', e => window.errs.push([e.error ? e.error.name : null, (e.filename || '').split('/').pop(), e.message]));
document.addEventListener('DOMContentLoaded', () => window.log.push('DCL'));
window.addEventListener('load', () => window.log.push('LOAD'));
window.tlaDone = new Promise(r => window.finishTla = r);
window.loaded = new Promise(r => window.addEventListener('load', () => r()));
</script>
<script nomodule>window.log.push('NOMODULE_RAN');</script>
<script type="module" nomodule>window.log.push('MOD_NOMODULE');</script>
<script defer src="/classic_defer1.js"></script>
<script type="module">
  import { val } from 'pkg';
  import { a } from 'mapped/a.js';
  import { x as cx } from './cycle_a.js';
  import { d } from './diamond_top.js';
  window.log.push('MOD_INLINE:' + (document.currentScript === null) + ':' + val + ':' + a + ':' + cx + ':' + d);
  window.metaInfo = {
    url: import.meta.url,
    protoNull: Object.getPrototypeOf(import.meta) === null,
    keys: Object.keys(import.meta).sort(),
    resolved: [import.meta.resolve('./sub/a.js'), import.meta.resolve('pkg')],
    fnMeta: [typeof import.meta.resolve, import.meta.resolve.length, import.meta.resolve.name],
  };
  let bad = [];
  for (const s of ['unmapped', 'blocked', 'mapped/../escape.js']) {
    try { import.meta.resolve(s); bad.push('ok'); } catch (e) { bad.push(e.name); }
  }
  window.metaBad = bad;
</script>
<script defer src="/classic_defer2.js"></script>
<script type="module" src="/scoped/entry.js"></script>
<script type="module" src="/mod_tla.js" id="s_tla"></script>
<script type="module" src="/mod_after_tla.js"></script>
<script type="module" src="/mod_syntax_err.js" id="s_syn"></script>
<script type="module" src="/mod_404.js" id="s_404"></script>
<script type="module" src="/mod_bad_mime.js" id="s_mime"></script>
<script type="module" src="/mod_runtime_err.js" id="s_run"></script>
<script type="module" src="/mod_link_err.js" id="s_link"></script>
<script type="module" src="/mod_bare_err.js" id="s_bare"></script>
<script type="module" src="/mod_tla_reject.js" id="s_tlarej"></script>
<script>
document.getElementById('s_tla').addEventListener('load', () => window.log.push('TLA_ONLOAD'));
for (const id of ['s_syn','s_404','s_mime','s_run','s_link','s_bare','s_tlarej']) {
  const el = document.getElementById(id);
  el.addEventListener('load', () => window.log.push(id + ':load'));
  el.addEventListener('error', () => window.log.push(id + ':error'));
}
</script>
</head><body></body></html>"""

    slow_import_started = threading.Event()
    slow_import_release = threading.Event()

    class MainHandler(http.server.BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            p = self.path
            if p == "/index.html":
                body, ct = html.encode("utf-8"), "text/html"
            elif p == "/classic_defer1.js":
                body, ct = b"window.log.push('DEFER1');", "text/javascript"
            elif p == "/classic_defer2.js":
                body, ct = b"window.log.push('DEFER2');", "text/javascript"
            elif p == "/sub/pkg.js":
                body, ct = b"export const val = 'top-pkg';", "text/javascript"
            elif p in ("/sri-pass.js", "/sri-fail.js"):
                body, ct = b"window.sriRuns++;", "text/javascript"
            elif p == "/sub/a.js":
                body, ct = b"export const a = 7;", "text/javascript"
            elif p == "/sub/second.js":
                body, ct = b"export const ok = 'second-ok';", "text/javascript"
            elif p == "/scoped/pkg.js":
                body, ct = b"export const val = 'scoped-pkg';", "text/javascript"
            elif p == "/scoped/entry.js":
                body, ct = b"import { val } from 'pkg'; window.scopedVal = val;", "text/javascript"
            elif p == "/cycle_a.js":
                body, ct = (
                    b"import { getA } from './cycle_b.js'; export const a = 1; export const x = getA();",
                    "text/javascript",
                )
            elif p == "/cycle_b.js":
                body, ct = (
                    b"import { a } from './cycle_a.js'; export function getA() { return a + 10; }",
                    "text/javascript",
                )
            elif p == "/diamond_top.js":
                body, ct = (
                    b"import { c1 } from './diamond_l.js'; import { c2 } from './diamond_r.js'; export const d = c1 + c2;",
                    "text/javascript",
                )
            elif p == "/diamond_l.js":
                body, ct = (
                    b"import { bump } from './diamond_base.js'; export const c1 = bump();",
                    "text/javascript",
                )
            elif p == "/diamond_r.js":
                body, ct = (
                    b"import { bump } from './diamond_base.js'; export const c2 = bump();",
                    "text/javascript",
                )
            elif p == "/diamond_base.js":
                body, ct = (
                    b"let n = 0; export function bump() { return ++n; }",
                    "text/javascript",
                )
            elif p == "/mod_tla.js":
                body, ct = (
                    b"window.log.push('TLA_START'); await window.loaded; window.log.push('TLA_END'); window.finishTla();",
                    "text/javascript",
                )
            elif p == "/mod_after_tla.js":
                body, ct = b"window.log.push('AFTER_TLA');", "text/javascript"
            elif p == "/mod_syntax_err.js":
                body, ct = b"export const = ;", "text/javascript"
            elif p == "/mod_bad_mime.js":
                body, ct = b"window.log.push('BAD_MIME');", "text/plain"
            elif p == "/mod_runtime_err.js":
                body, ct = b"throw new RangeError('mod_boom');", "text/javascript"
            elif p == "/mod_link_err.js":
                body, ct = (
                    b"import { missing } from '/sub/a.js'; window.log.push(missing);",
                    "text/javascript",
                )
            elif p == "/mod_bare_err.js":
                body, ct = b"import 'no-such-bare'; window.log.push('BARE_RAN');", "text/javascript"
            elif p == "/mod_tla_reject.js":
                body, ct = (
                    b"await Promise.resolve(); throw new Error('tla_rej');",
                    "text/javascript",
                )
            elif p == "/slow_mod.js":
                time.sleep(0.06)
                body, ct = b"window.__dynModOrder.push('slow');", "text/javascript"
            elif p == "/fast_mod.js":
                body, ct = b"window.__dynModOrder.push('fast');", "text/javascript"
            elif p == "/count_404.js":
                with lock:
                    counts["hit404"] += 1
                self.send_error(404)
                return
            elif p == "/redir_a.js":
                self.send_response(302)
                self.send_header("Location", "/redir_target.js")
                self.end_headers()
                return
            elif p == "/redir_target.js":
                body, ct = (
                    b"import { a } from './sub/a.js'; export const url = import.meta.url; export const rel = a;",
                    "text/javascript",
                )
            elif p == "/dyn_tla.js":
                body, ct = (
                    b"await new Promise(r => setTimeout(r, 20)); export const val = 'tla_ok';",
                    "text/javascript",
                )
            elif p == "/data.json":
                body, ct = b'{"hello":42}', "application/json"
            elif p == "/bad.json":
                body, ct = b'{"hello":42}', "text/plain"
            elif p == "/worker.js":
                body, ct = (
                    b"import('/sub/a.js').then(m => postMessage(m.a), e => postMessage('ERR:' + e.name));",
                    "text/javascript",
                )
            elif p == "/slow_import.js":
                slow_import_started.set()
                slow_import_release.wait(5)
                body, ct = b"export const late = 1;", "text/javascript"
            else:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Type", ct)
            self.send_header("Cache-Control", "no-store")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    main_server = _HTTPServer(("127.0.0.1", 0), MainHandler)
    base = f"http://127.0.0.1:{main_server.server_port}"
    threading.Thread(target=main_server.serve_forever, daemon=True).start()

    try:
        with Browser() as browser:
            with browser.new_profile() as profile:
                with profile.new_page() as page:
                    page.goto(f"{base}/index.html", wait_until="load", timeout=10)
                    page.wait_for("window.log.includes('TLA_END')", timeout=10)
                    static = page.evaluate_json(
                        "({ log: window.log, errs: window.errs, scopedVal: window.scopedVal, metaInfo: window.metaInfo, metaBad: window.metaBad })"
                    )
                    assert static["log"] == [
                        "MOD_NOMODULE",
                        "DEFER1",
                        "MOD_INLINE:true:top-pkg:7:11:3",
                        "DEFER2",
                        "TLA_START",
                        "TLA_ONLOAD",
                        "AFTER_TLA",
                        "s_syn:load",
                        "s_404:error",
                        "s_mime:error",
                        "s_run:load",
                        "s_link:load",
                        "s_bare:load",
                        "s_tlarej:load",
                        "DCL",
                        "LOAD",
                        "TLA_END",
                    ], static["log"]
                    assert static["scopedVal"] == "scoped-pkg"
                    assert static["metaInfo"] == {
                        "url": f"{base}/index.html",
                        "protoNull": True,
                        "keys": ["resolve", "url"],
                        "resolved": [f"{base}/sub/a.js", f"{base}/sub/pkg.js"],
                        "fnMeta": ["function", 1, "resolve"],
                    }
                    assert static["metaBad"] == ["TypeError", "TypeError", "TypeError"]
                    err_summary = [(n, f) for n, f, _ in static["errs"]]
                    assert err_summary == [
                        ("SyntaxError", "mod_syntax_err.js"),
                        ("RangeError", "mod_runtime_err.js"),
                        ("SyntaxError", "mod_link_err.js"),
                        ("TypeError", "index.html"),
                        ("Error", "mod_tla_reject.js"),
                    ], static["errs"]

                    page.evaluate(
                        f"""window.__dyn = null;
(async () => {{
  const dyn = {{}};
  dyn.supports = [
    HTMLScriptElement.supports('classic'),
    HTMLScriptElement.supports('module'),
    HTMLScriptElement.supports('importmap'),
    HTMLScriptElement.supports('MODULE'),
  ];
  const ds = document.createElement('script');
  ds.type = 'module';
  const inlineDone = new Promise(r => window.finishInline = r);
  ds.textContent = 'window.__dynInlineRan = true; window.finishInline();';
  window.__dynInlineRan = false;
  document.body.appendChild(ds);
  dyn.inlineSync = window.__dynInlineRan;
  await inlineDone;
  dyn.inlineAfterTick = window.__dynInlineRan;

  window.__dynModOrder = [];
  const p1 = new Promise(r => {{
    const s = document.createElement('script');
    s.type = 'module'; s.async = false; s.src = '/slow_mod.js';
    s.onload = r; document.body.appendChild(s);
  }});
  const p2 = new Promise(r => {{
    const s = document.createElement('script');
    s.type = 'module'; s.async = false; s.src = '/fast_mod.js';
    s.onload = r; document.body.appendChild(s);
  }});
  await Promise.all([p1, p2]);
  dyn.asyncFalseOrder = window.__dynModOrder;

  dyn.inlineBadDepEvent = await new Promise(r => {{
    const s = document.createElement('script');
    s.type = 'module'; s.textContent = "import '/missing_dep.js';";
    s.addEventListener('error', () => r('error'));
    s.addEventListener('load', () => r('load'));
    setTimeout(() => r('timeout'), 300);
    document.body.appendChild(s);
  }});

  dyn.retry404 = [
    await import('/count_404.js').then(() => 'ok', e => e.name),
    await import('/count_404.js').then(() => 'ok', e => e.name),
  ];

  const r1 = await import('/redir_a.js');
  const r2 = await import('/redir_target.js');
  dyn.redirSame = r1 === r2;
  dyn.redirMeta = [r1.url, r2.url, r1.rel];

  const t1 = await import('/dyn_tla.js');
  const t2 = await import('/dyn_tla.js');
  dyn.dynTla = [t1.val, t1 === t2];
  dyn.extra = await ({cases})('{cross_base}');

  const im2 = document.createElement('script');
  im2.type = 'importmap';
  im2.textContent = JSON.stringify({{imports: {{'second': './sub/second.js'}}}});
  document.head.appendChild(im2);
  dyn.secondImportMap = (await import('second')).ok;

  dyn.imSrc = await new Promise(r => {{
    const s = document.createElement('script');
    s.type = 'importmap'; s.src = '/sub/a.js';
    s.addEventListener('error', () => r('error'));
    s.addEventListener('load', () => r('load'));
    document.body.appendChild(s);
  }});

  const badImErrs = [];
  const onBadIm = e => badImErrs.push(e.error ? e.error.name : null);
  window.addEventListener('error', onBadIm);
  const imBad = document.createElement('script');
  imBad.type = 'importmap';
  imBad.textContent = '{{bad json';
  document.head.appendChild(imBad);
  window.removeEventListener('error', onBadIm);
  dyn.badImErrs = badImErrs;

  dyn.badAttr = await import('/sub/a.js', {{with: {{foo: 'bar'}}}}).then(() => 'ok', e => e.name);
  dyn.jsTypeAttr = await import('/sub/a.js', {{with: {{type: 'javascript'}}}}).then(() => 'ok', e => e.name);
  dyn.dataJs = await import('data:text/javascript,export const x=7;').then(m => m.x, e => e.name);
  dyn.dataPlain = await import('data:text/plain,export const x=7;').then(m => m.x, e => e.name);
  const bJs = URL.createObjectURL(new Blob(['export const y=9;'], {{type: 'text/javascript'}}));
  const bPlain = URL.createObjectURL(new Blob(['export const y=9;'], {{type: 'text/plain'}}));
  dyn.blobJs = await import(bJs).then(m => m.y, e => e.name);
  dyn.blobPlain = await import(bPlain).then(m => m.y, e => e.name);
  dyn.jsonMod = await import('/data.json', {{with: {{type: 'json'}}}}).then(m => m.default, e => e.name);
  dyn.jsonBadMime = await import('/bad.json', {{with: {{type: 'json'}}}}).then(m => m.default, e => e.name);

  dyn.noCors = await import('{cross_base}/no_cors.js').then(m => m.v, e => e.name);
  dyn.corsStar = await import('{cross_base}/cors_star.js').then(m => m.v, e => e.name);
  window.__credLoaded = false;
  dyn.credOk = await new Promise(r => {{
    const s = document.createElement('script');
    s.type = 'module'; s.crossOrigin = 'use-credentials'; s.src = '{cross_base}/cors_cred.js';
    s.onload = () => r(window.__credLoaded ? 'load' : 'missing');
    s.onerror = () => r('error');
    document.body.appendChild(s);
  }});

  dyn.workerMod = await new Promise(r => {{
    const w = new Worker('/worker.js');
    w.onmessage = e => {{ w.terminate(); r(e.data); }};
    w.onerror = () => {{ w.terminate(); r('onerror'); }};
  }});

  window.__dyn = dyn;
}})().catch(e => window.__dyn = {{ error: String(e && e.stack || e) }});"""
                    )
                    page.wait_for("window.__dyn !== null", timeout=10)
                    dyn = page.evaluate_json("window.__dyn")
                    assert dyn == {
                        "supports": [True, True, True, False],
                        "inlineSync": False,
                        "inlineAfterTick": True,
                        "asyncFalseOrder": ["slow", "fast"],
                        "inlineBadDepEvent": "error",
                        "retry404": ["TypeError", "TypeError"],
                        "redirSame": False,
                        "redirMeta": [
                            f"{base}/redir_target.js",
                            f"{base}/redir_target.js",
                            7,
                        ],
                        "extra": {
                            "fragment": 31,
                            "base64": 1,
                            "tla": [42, 42],
                            "integrity": ["error", "load", 1],
                            "credential": "TypeError",
                        },
                        "dynTla": ["tla_ok", True],
                        "secondImportMap": "second-ok",
                        "imSrc": "error",
                        "badImErrs": ["SyntaxError"],
                        "badAttr": "TypeError",
                        "jsTypeAttr": "TypeError",
                        "dataJs": 7,
                        "dataPlain": "TypeError",
                        "blobJs": 9,
                        "blobPlain": "TypeError",
                        "jsonMod": {"hello": 42},
                        "jsonBadMime": "TypeError",
                        "noCors": "TypeError",
                        "corsStar": 2,
                        "credOk": "load",
                        "workerMod": 7,
                    }, dyn
                    assert counts["hit404"] == 1

                    # A module can retire its own Realm while V8 is evaluating it.
                    page.evaluate("""window.retiredFrames = 0;
                      for (let i=0; i<5; ++i) {
                        const frame = document.createElement('iframe');
                        document.body.appendChild(frame);
                        const script = frame.contentDocument.createElement('script');
                        script.type = 'module';
                        script.textContent = "parent.retiredFrames++; window.frameElement.remove()";
                        frame.contentDocument.body.appendChild(script);
                      }""")
                    page.wait_for("retiredFrames === 5 && frames.length === 0", timeout=5)
                    assert page.evaluate("1+1") == "2"

                    # iframe.remove() cancels pending dynamic import cleanly
                    slow_import_started.clear()
                    slow_import_release.clear()
                    page.evaluate(
                        """window.__frameCancel = null;
const fr = document.createElement('iframe');
document.body.appendChild(fr);
const p = fr.contentWindow.eval("import('/slow_import.js')");
p.then(() => window.__frameCancel = 'ok', e => window.__frameCancel = e.name);
window.__fr = fr;"""
                    )
                    assert slow_import_started.wait(3)
                    page.evaluate("window.__fr.remove();")
                    page.wait_for("window.__frameCancel !== null", timeout=5)
                    assert page.evaluate_json("window.__frameCancel") == "TypeError"
                    slow_import_release.set()

                    # Navigation while dynamic import is in flight discards late result cleanly
                    slow_import_started.clear()
                    slow_import_release.clear()
                    page.evaluate(
                        "window.__navLate = false; import('/slow_import.js').then(() => window.__navLate = true, () => {});"
                    )
                    assert slow_import_started.wait(3)
                    page.goto(f"{base}/sub/a.js", wait_until="load", timeout=5)
                    slow_import_release.set()
                    time.sleep(0.05)
                    assert page.evaluate_json("typeof window.__navLate === 'undefined'")
    finally:
        slow_import_release.set()
        main_server.shutdown()
        cross_server.shutdown()


_OBSERVER_HTML = """<!doctype html><html><head><style>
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
    </body></html>"""


def _observe_frame(script):
    with Browser() as browser, browser.new_profile() as profile, profile.new_page() as page:
        page.set_content(_OBSERVER_HTML, url="http://obs.test/")
        page.evaluate(
            "window.__r = null; window.__e = null; (async () => { const out = {};"
            + script
            + "\nreturn out; })().then(v => window.__r = v).catch(e => window.__e = String(e));"
        )
        page.wait_for("window.__r !== null || window.__e !== null", timeout=10)
        err = page.evaluate_json("window.__e")
        assert err is None, err
        return page.evaluate_json("window.__r")


def test_animation_frame_callbacks():
    res = _observe_frame(r"""
      out.rafErrs = [
        (() => { try { requestAnimationFrame(); return "ok"; } catch (e) { return e.name; } })(),
        (() => { try { requestAnimationFrame(123); return "ok"; } catch (e) { return e.name; } })(),
        (() => { try { cancelAnimationFrame(); return "ok"; } catch (e) { return e.name; } })(),
      ];
      out.webkitAliases = [
        typeof webkitRequestAnimationFrame,
        typeof webkitCancelAnimationFrame,
        webkitRequestAnimationFrame === requestAnimationFrame,
        webkitCancelAnimationFrame === cancelAnimationFrame,
      ];
      let rafErrs = 0;
      const onErr = (e) => { if (e.message.includes("raf boom")) { rafErrs++; e.preventDefault(); } };
      window.addEventListener("error", onErr);
      const rafLog = [];
      let t1, t2;
      await new Promise((resolve) => {
        let id2;
        const id1 = requestAnimationFrame(function (ts) {
          t1 = ts;
          rafLog.push(["c1", this === window, typeof ts === "number" && ts >= 0]);
          cancelAnimationFrame(id2);
          requestAnimationFrame((tsNext) => {
            rafLog.push(["next", tsNext >= ts]);
            resolve();
          });
        });
        id2 = webkitRequestAnimationFrame(() => rafLog.push(["bad-cancel"]));
        requestAnimationFrame((ts) => { t2 = ts; rafLog.push(["throw", ts === t1]); throw new Error("raf boom"); });
        requestAnimationFrame((ts) => { rafLog.push(["after", ts === t1]); });
        const id5 = requestAnimationFrame(() => rafLog.push(["bad-webkit-cancel"]));
        webkitCancelAnimationFrame(id5);
        cancelAnimationFrame(0);
        cancelAnimationFrame(-1);
        cancelAnimationFrame(99999);
        out.idPos = id1 > 0 && id2 > id1 && id5 > id2;
      });
      window.removeEventListener("error", onErr);
      out.rafLog = rafLog;
      out.rafErrsCount = rafErrs;

      out.workerRaf = await new Promise((resolve) => {
        const blob = new Blob([`
          const id = requestAnimationFrame((ts) => {
            postMessage({ ok: id > 0 && typeof ts === "number", hasWebkit: typeof self.webkitRequestAnimationFrame });
          });
        `], { type: "text/javascript" });
        const w = new Worker(URL.createObjectURL(blob));
        w.onmessage = (e) => { w.terminate(); resolve(e.data); };
        w.onerror = (e) => { w.terminate(); resolve({ error: e.message }); };
      });
    """)
    assert res["rafErrs"] == ["TypeError", "TypeError", "TypeError"]
    assert res["webkitAliases"] == ["function", "function", False, False]
    assert res["idPos"] is True
    assert res["rafLog"] == [
        ["c1", True, True],
        ["throw", True],
        ["after", True],
        ["next", True],
    ]
    assert res["rafErrsCount"] == 1
    assert res["workerRaf"] == {"ok": True, "hasWebkit": "undefined"}


def test_resize_observer_box_modes_and_loop():
    res = _observe_frame(r"""
      const box = document.getElementById("box");
      const vmode = document.getElementById("vmode");

      out.roErrs = [
        (() => { try { new ResizeObserver(); return "ok"; } catch (e) { return e.name; } })(),
        (() => { try { ResizeObserver(() => {}); return "ok"; } catch (e) { return e.name; } })(),
        (() => { try { new ResizeObserverEntry(); return "ok"; } catch (e) { return e.name; } })(),
        (() => { try { new ResizeObserverSize(); return "ok"; } catch (e) { return e.name; } })(),
        (() => { try { new ResizeObserver(() => {}).observe(document); return "ok"; } catch (e) { return e.name; } })(),
        (() => { try { new ResizeObserver(() => {}).observe(box, { box: "bogus" }); return "ok"; } catch (e) { return e.name; } })(),
      ];
      out.roInit = await new Promise((resolve) => {
        const ro = new ResizeObserver(function (entries, obs) {
          const e = entries[0];
          resolve({
            thisIsObs: this === obs && obs === ro,
            sameBox: e.contentBoxSize === e.contentBoxSize,
            sameRect: e.contentRect === e.contentRect,
            frozen: Object.isFrozen(e.contentBoxSize) && Object.isFrozen(e.borderBoxSize) && Object.isFrozen(e.devicePixelContentBoxSize),
            cr: [e.contentRect.x, e.contentRect.y, e.contentRect.width, e.contentRect.height],
            cb: [e.contentBoxSize[0].inlineSize, e.contentBoxSize[0].blockSize],
            bb: [e.borderBoxSize[0].inlineSize, e.borderBoxSize[0].blockSize],
          });
          ro.disconnect();
        });
        ro.observe(box);
      });
      out.roVmode = await new Promise((resolve) => {
        const ro = new ResizeObserver((entries) => {
          const e = entries[0];
          resolve([e.contentBoxSize[0].inlineSize, e.contentBoxSize[0].blockSize]);
          ro.disconnect();
        });
        ro.observe(vmode);
      });
      out.roBoxMode = await (async () => {
        const el = document.createElement("div");
        el.style.cssText = "width:60px;height:40px;padding:5px;border:2px solid red;box-sizing:content-box;";
        document.body.appendChild(el);
        const log = [];
        const ro = new ResizeObserver((entries) => {
          log.push([entries[0].contentRect.width, entries[0].borderBoxSize[0].inlineSize]);
        });
        // rAF runs before resize delivery. Cross a full frame even when the
        // unchanged border box correctly produces no notification.
        const rendered = () => new Promise(resolve =>
          requestAnimationFrame(() => requestAnimationFrame(resolve)));
        ro.observe(el, { box: "border-box" });
        await rendered();
        el.style.width = "50px";
        el.style.height = "30px";
        el.style.padding = "10px";
        await rendered();
        el.style.width = "80px";
        await rendered();
        el.style.display = "none";
        await rendered();
        ro.disconnect();
        el.remove();
        return log;
      })();

      // ResizeObserver loop error when callback mutates a shallower/equal-depth target
      let loopErr = "";
      const onLoopErr = (e) => { if (e.message.includes("ResizeObserver loop")) { loopErr = e.message; e.preventDefault(); } };
      window.addEventListener("error", onLoopErr);
      await new Promise((resolve) => {
        const el = document.createElement("div");
        el.style.cssText = "width:40px;height:20px;";
        document.body.appendChild(el);
        let n = 0;
        const ro = new ResizeObserver(() => {
          if (++n < 4) el.style.width = (40 + n * 10) + "px";
          if (loopErr || n >= 4) { ro.disconnect(); el.remove(); resolve(); }
        });
        ro.observe(el);
        setTimeout(() => { ro.disconnect(); el.remove(); resolve(); }, 120);
      });
      window.removeEventListener("error", onLoopErr);
      out.loopErr = loopErr.includes("ResizeObserver loop");
    """)
    assert res["roErrs"] == ["TypeError"] * 6
    assert res["roInit"] == {
        "thisIsObs": True,
        "sameBox": True,
        "sameRect": True,
        "frozen": True,
        "cr": [20, 10, 100, 50],
        "cb": [100, 50],
        "bb": [150, 80],
    }
    assert res["roVmode"] == [40, 80]
    assert res["roBoxMode"] == [[60, 74], [80, 104], [0, 0]]
    assert res["loopErr"] is True


def test_intersection_observer_delivery():
    res = _observe_frame(r"""
      const box = document.getElementById("box");
      const scroller = document.getElementById("scroller");
      const inner = document.getElementById("inner");
      const zero = document.getElementById("zero");
      const tryIO = (opts) => {
        try {
          const io = new IntersectionObserver(() => {}, opts);
          return {
            ok: true,
            rm: io.rootMargin,
            sm: io.scrollMargin,
            th: Array.from(io.thresholds),
            frozen: Object.isFrozen(io.thresholds),
            same: io.thresholds === io.thresholds,
          };
        } catch (e) {
          return { ok: false, name: e.name };
        }
      };
      out.ioOpts = [
        tryIO(undefined),
        tryIO({ rootMargin: "-10px 20.5px -0px -5%", scrollMargin: "5%" }),
        tryIO({ rootMargin: "0" }),
        tryIO({ rootMargin: "1px 2px 3px 4px 5px" }),
        tryIO({ threshold: [0.8, 0.2, 0.5, 0.2] }),
        tryIO({ threshold: -0.1 }),
        tryIO({ threshold: 1.1 }),
        tryIO({ threshold: NaN }),
        tryIO({ root: document.createTextNode("x") }),
        tryIO({ trackVisibility: true }),
        tryIO({ trackVisibility: true, delay: 50 }),
        tryIO({ trackVisibility: true, delay: 100 }),
        tryIO({ delay: -5 }),
      ];

      out.ioZero = await new Promise((resolve) => {
        const io = new IntersectionObserver((es) => {
          const e = es[0];
          resolve([e.isIntersecting, e.intersectionRatio, e.isVisible, e.boundingClientRect === e.boundingClientRect, io.takeRecords().length]);
          io.disconnect();
        });
        io.observe(zero);
      });

      out.ioScroller = await new Promise((resolve) => {
        const log = [];
        const io = new IntersectionObserver((es) => {
          for (const e of es) log.push([e.isIntersecting, Math.round(e.intersectionRatio * 100) / 100]);
          if (log.length === 1) scroller.scrollTop = 50;
          else { io.disconnect(); scroller.scrollTop = 0; resolve(log); }
        }, { root: scroller, threshold: [0, 0.5, 1] });
        io.observe(inner);
      });

      out.ioScrollMargin = await new Promise((resolve) => {
        const io = new IntersectionObserver((es) => {
          const e = es[0];
          resolve([e.isIntersecting, Math.round(e.intersectionRatio * 100) / 100, e.rootBounds.height]);
          io.disconnect();
        }, { root: scroller, scrollMargin: "30px" });
        io.observe(inner);
      });

      // A second change observes the remaining interval after initial delivery.
      out.ioDelayed = await new Promise(resolve => {
        let initial;
        const io = new IntersectionObserver(([entry]) => {
          if (!initial) {
            initial = entry;
            box.style.marginTop = '2000px';
            return;
          }
          io.disconnect();
          box.style.marginTop = '';
          resolve(initial.isIntersecting && !entry.isIntersecting && entry.time - initial.time >= 45);
        }, {delay: 60});
        io.observe(box);
      });

      // takeRecords drains queued notification before second observer callback runs
      out.ioTakeRecords = await new Promise((resolve) => {
        let called2 = false;
        let drained = 0;
        let io2;
        const io1 = new IntersectionObserver(() => {
          drained = io2.takeRecords().length;
          io1.disconnect();
          io2.disconnect();
          setTimeout(() => resolve([drained, called2]), 40);
        });
        io2 = new IntersectionObserver(() => { called2 = true; });
        io1.observe(box);
        io2.observe(box);
      });

      // Detached element fires once with zeros / non-intersecting
      out.detached = await new Promise((resolve) => {
        const det = document.createElement("div");
        det.style.cssText = "width:50px;height:50px;";
        let roN = 0;
        const ioLog = [];
        const ro = new ResizeObserver(() => roN++);
        const io = new IntersectionObserver((es) => ioLog.push([es[0].isIntersecting, es[0].intersectionRatio]));
        ro.observe(det);
        io.observe(det);
        setTimeout(() => { ro.disconnect(); io.disconnect(); resolve([roN, ioLog]); }, 60);
      });
    """)
    assert res["ioOpts"][0] == {
        "ok": True,
        "rm": "0px 0px 0px 0px",
        "sm": "0px 0px 0px 0px",
        "th": [0],
        "frozen": True,
        "same": False,
    }
    assert res["ioOpts"][1]["rm"] == "-10px 20px 0px -5%"
    assert res["ioOpts"][1]["sm"] == "5% 5% 5% 5%"
    assert res["ioOpts"][2] == {"ok": False, "name": "SyntaxError"}
    assert res["ioOpts"][3] == {"ok": False, "name": "SyntaxError"}
    assert len(res["ioOpts"][4]["th"]) == 4
    assert res["ioOpts"][5] == {"ok": False, "name": "RangeError"}
    assert res["ioOpts"][6] == {"ok": False, "name": "RangeError"}
    assert res["ioOpts"][7] == {"ok": False, "name": "TypeError"}
    assert res["ioOpts"][8] == {"ok": False, "name": "TypeError"}
    assert res["ioOpts"][9] == {"ok": False, "name": "NotSupportedError"}
    assert res["ioOpts"][10] == {"ok": False, "name": "NotSupportedError"}
    assert res["ioOpts"][11]["ok"] is True
    assert res["ioOpts"][12]["ok"] is True
    assert res["ioZero"] == [True, 1, False, False, 0]
    assert res["ioScroller"] == [[False, 0], [True, 0.6]]
    assert res["ioScrollMargin"] == [True, 0.2, 100]
    assert res["ioDelayed"] is True
    assert res["ioTakeRecords"] == [1, False]
    assert res["detached"] == [1, [[False, 0]]]


def test_layout_observers_and_frame_order():
    res = _observe_frame(r"""
      const box = document.getElementById("box");
      out.order = await new Promise((resolve) => {
        const log = [];
        let roReady = false, ioReady = false;
        const ro = new ResizeObserver((es) => {
          if (!roReady) { roReady = true; return; }
          log.push("ro:" + es[0].contentRect.width);
          ro.disconnect();
        });
        const io = new IntersectionObserver((es) => {
          if (!ioReady) { ioReady = true; return; }
          log.push("io:" + es[0].boundingClientRect.width);
          io.disconnect();
        }, { threshold: [0, 0.5, 1] });
        ro.observe(box);
        io.observe(box);
        setTimeout(() => {
          requestAnimationFrame(() => {
            log.push("raf1");
            box.style.width = "200px";
            box.style.marginTop = "2000px";
            requestAnimationFrame(() => {
              log.push("raf2");
              box.style.width = "";
              box.style.marginTop = "";
              setTimeout(() => resolve(log), 40);
            });
          });
        }, 60);
      });
    """)
    assert res["order"] == ["raf1", "ro:200", "io:250", "raf2"]


def test_observer_reattachment_and_large_delay():
    with Browser() as browser, browser.new_page() as page:
        page.evaluate("""
            const el = document.createElement('div');
            el.style.cssText = 'width:40px;height:20px';
            const widths = [];
            const resize = new ResizeObserver(entries => {
                widths.push(entries[0].contentRect.width);
                if (widths.length === 1) document.body.appendChild(el);
            });
            resize.observe(el);
            let count = 0;
            const io = new IntersectionObserver(() => ++count, {delay: Number.MAX_VALUE});
            io.observe(el);
        """)
        page.wait_for("widths.length >= 2 && count === 1", timeout=5)
        assert page.evaluate_json("widths") == [0, 40]
        page.evaluate("resize.disconnect(); io.disconnect()")


def test_frame_retirement_and_close():
    with Browser() as browser, browser.new_profile() as profile, profile.new_page() as page:
        page.set_content(_OBSERVER_HTML, url="http://obs.test/")
        # iframe removal with pending rAF and observers must retire cleanly
        page.evaluate("""
            const fr = document.createElement("iframe");
            document.body.appendChild(fr);
            fr.contentWindow.requestAnimationFrame(() => { window.__staleRaf = true; });
            const ro = new fr.contentWindow.ResizeObserver(() => { window.__staleRo = true; });
            ro.observe(fr.contentDocument.body);
            fr.remove();
        """)
        time.sleep(0.05)
        assert page.evaluate_json("!window.__staleRaf && !window.__staleRo")

    # Async page + close race safety
    async def run_async():
        async with AsyncBrowser() as browser:
            async with await browser.new_profile() as profile:
                page = await profile.new_page()
                await page.set_content(_OBSERVER_HTML, url="http://obs.test/async")
                await page.evaluate(
                    "window.__a = null; new Promise(r => requestAnimationFrame(ts => r(typeof ts === 'number'))).then(v => window.__a = v);"
                )
                await page.wait_for("window.__a === true", timeout=5)
                await page.evaluate(
                    "requestAnimationFrame(() => {}); new ResizeObserver(() => {}).observe(document.getElementById('box'));"
                )

    asyncio.run(run_async())


def test_history_and_top_level_script_navigation():
    from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

    requests_seen: list[tuple[str, str]] = []
    req_lock = threading.Lock()
    slow_entered = threading.Event()
    slow_release = threading.Event()

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            path = self.path
            ref = self.headers.get("Referer", "")
            with req_lock:
                requests_seen.append((path, ref))
            if path == "/slow":
                slow_entered.set()
                slow_release.wait(5)
                body = b"slow-done"
                ctype = "text/plain"
            elif path.startswith("/frame"):
                body = (
                    f"<!doctype html><html><body><p>{path}</p>"
                    f"<script>window.__path={json.dumps(path)};window.__httpRef={json.dumps(ref)};</script>"
                    f"</body></html>"
                ).encode("utf-8")
                ctype = "text/html; charset=utf-8"
            else:
                body = (
                    f"<!doctype html><html><head><title>Page {path}</title></head><body>"
                    f"<script>"
                    f"window.__path={json.dumps(path)};"
                    f"window.__httpRef={json.dumps(ref)};"
                    f"window.__seq=Math.random();"
                    f"window.__events=[];"
                    f"window.addEventListener('popstate',e=>window.__events.push({{"
                    f"t:'popstate',state:e.state,eq:e.state===history.state,href:location.href,"
                    f"isTrusted:e.isTrusted,bubbles:e.bubbles,cancelable:e.cancelable,composed:e.composed"
                    f"}}));"
                    f"window.addEventListener('hashchange',e=>window.__events.push({{"
                    f"t:'hashchange',oldURL:e.oldURL,newURL:e.newURL,"
                    f"isTrusted:e.isTrusted,bubbles:e.bubbles,cancelable:e.cancelable,composed:e.composed"
                    f"}}));"
                    f"</script>"
                    f"<iframe id='f' src='/frame1'></iframe>"
                    f"</body></html>"
                ).encode("utf-8")
                ctype = "text/html; charset=utf-8"
            self.send_response(200)
            self.send_header("Content-Type", ctype)
            self.send_header("Cache-Control", "no-store")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    def wait_nav(page, expr, timeout=5.0):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            try:
                if page.evaluate_json(f"Boolean({expr})"):
                    remaining = max(0.1, deadline - time.monotonic())
                    page.wait_for_load_state("load", timeout=remaining)
                    return
            except NativeError as exc:
                if getattr(exc, "status", None) != 11:
                    raise
            time.sleep(0.02)
        raise AssertionError(f"Timed out waiting for navigation condition: {expr}")

    async def async_wait_nav(page, expr, timeout=5.0):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            try:
                if await page.evaluate_json(f"Boolean({expr})"):
                    remaining = max(0.1, deadline - time.monotonic())
                    await page.wait_for_load_state("load", timeout=remaining)
                    return
            except NativeError as exc:
                if getattr(exc, "status", None) != 11:
                    raise
            await asyncio.sleep(0.02)
        raise AssertionError(f"Timed out waiting for navigation condition: {expr}")

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        base = f"http://127.0.0.1:{server.server_port}"
        try:
            with Browser() as browser:
                with browser.new_page() as page:
                    # 1. Constructors, body handler reflection, pushState/replaceState, errors
                    assert (
                        page.goto(base + "/page1?q=1#init", timeout=10) == base + "/page1?q=1#init"
                    )
                    res = page.evaluate_json(
                        """
                        (() => {
                            const obj = { nested: [1, 2] };
                            const p = new PopStateEvent("popstate", { state: obj, hasUAVisualTransition: true });
                            obj.nested.push(3);
                            const h = new HashChangeEvent("hashchange", { oldURL: "http://a", newURL: "http://b" });
                            const h0 = new HashChangeEvent("hashchange");
                            const fn = () => {};
                            document.body.onpopstate = fn;
                            const reflected = window.onpopstate === fn;
                            window.onpopstate = null;
                            const cleared = document.body.onpopstate === null;
                            const orig = { a: [1] };
                            history.pushState(orig, "", "/pushed?x=2#h1");
                            orig.a.push(2);
                            const s1 = history.state;
                            const s2 = history.state;
                            const pushSnap = [history.length, location.href, document.URL, s1.a.length, s1 === s2];
                            const errs = {};
                            for (const [k, f] of [
                                ["fn", () => history.pushState(() => {}, "")],
                                ["sym", () => history.pushState(Symbol("x"), "")],
                                ["cross", () => history.pushState({}, "", "https://example.com/a")],
                                ["port", () => history.pushState({}, "", "http://127.0.0.1:1/a")],
                                ["bad", () => history.pushState({}, "", "http://[bad")],
                            ]) {
                                try { f(); errs[k] = "ok"; } catch (e) { errs[k] = e.name; }
                            }
                            history.pushState(undefined, "", "#h2");
                            const undefState = history.state === undefined;
                            history.replaceState({ r: 1 }, "", null);
                            return {
                                ctor: [p.state === obj, p.state.nested.length, p.hasUAVisualTransition, h.oldURL, h.newURL, h0.oldURL, h0.newURL],
                                reflect: [reflected, cleared],
                                push: pushSnap,
                                errs,
                                undefState,
                                repNull: [history.length, location.href, history.state],
                            };
                        })()
                        """
                    )
                    assert res["ctor"] == [True, 3, True, "http://a", "http://b", "", ""]
                    assert res["reflect"] == [True, True]
                    assert res["push"] == [
                        2,
                        base + "/pushed?x=2#h1",
                        base + "/pushed?x=2#h1",
                        1,
                        True,
                    ]
                    assert res["errs"] == {
                        "fn": "DataCloneError",
                        "sym": "DataCloneError",
                        "cross": "SecurityError",
                        "port": "SecurityError",
                        "bad": "SecurityError",
                    }
                    assert res["undefState"] is True
                    assert res["repNull"] == [3, base + "/pushed?x=2#h2", {"r": 1}]
                    assert page.url == base + "/pushed?x=2#h2"

                    # 2. Same-document fragment nav + back/forward/go + scrollRestoration
                    frag = page.evaluate_json(
                        """
                        (() => {
                            window.__events.length = 0;
                            history.scrollRestoration = "manual";
                            history.replaceState({ k: 0 }, "", "/page1#s0");
                            window.__s0 = history.state;
                            history.pushState({ k: 1 }, "", "/page1#s1");
                            const srInherited = history.scrollRestoration;
                            history.scrollRestoration = "auto";
                            history.pushState({ k: 2 }, "", "/page1#s2");
                            const lenPush = history.length;
                            location.hash = "s3";
                            const syncHash = [location.hash, history.length - lenPush, [...window.__events]];
                            location.hash = "s3";
                            const sameHashLen = history.length;
                            location.replace("#s4");
                            const repLen = history.length;
                            history.go(-2);
                            return { srInherited, lenPush, syncHash, sameHashLen, repLen };
                        })()
                        """
                    )
                    assert frag["srInherited"] == "manual"
                    assert frag["syncHash"][0] == "#s3"
                    assert frag["syncHash"][1] == 1
                    assert (
                        len(frag["syncHash"][2]) == 1 and frag["syncHash"][2][0]["t"] == "popstate"
                    )
                    assert frag["sameHashLen"] == frag["repLen"]
                    page.wait_for("location.hash === '#s1'", timeout=5)
                    after_go = page.evaluate_json(
                        "({hash: location.hash, state: history.state, sr: history.scrollRestoration, events: window.__events})"
                    )
                    assert after_go["hash"] == "#s1"
                    assert after_go["state"] == {"k": 1}
                    assert after_go["sr"] == "auto"
                    types = [e["t"] for e in after_go["events"]]
                    assert "popstate" in types and "hashchange" in types
                    pop_idx = next(
                        i
                        for i, e in enumerate(after_go["events"])
                        if e["t"] == "popstate" and e["state"] == {"k": 1}
                    )
                    assert after_go["events"][pop_idx]["eq"] is True
                    assert after_go["events"][pop_idx + 1]["t"] == "hashchange"

                # 3. Cross-document top-level script navigation, last-wins, cancel old timer/fetch, history.back/forward
                with browser.new_page() as page:
                    page.goto(base + "/doc1", timeout=10)
                    page.evaluate(
                        """
                        window.name = "persist-name";
                        history.replaceState({ doc: 1 }, "");
                        window.__oldTimer = false;
                        setTimeout(() => { window.__oldTimer = true; fetch("/old-timer-fired").catch(() => {}); }, 150);
                        fetch("/slow").catch(() => {});
                        """
                    )
                    assert slow_entered.wait(5)
                    page.evaluate(
                        """
                        location.href = "/stale-ignored";
                        location.href = "/doc2?via=href";
                        """
                    )
                    wait_nav(page, "window.__path === '/doc2?via=href'", timeout=5)
                    time.sleep(0.25)
                    d2 = page.evaluate_json(
                        "({href: location.href, len: history.length, state: history.state, name: window.name, ref: document.referrer, httpRef: window.__httpRef, oldTimer: window.__oldTimer === true})"
                    )
                    assert d2["href"] == base + "/doc2?via=href"
                    assert d2["len"] == 2
                    assert d2["state"] is None
                    assert d2["name"] == "persist-name"
                    assert d2["ref"] == base + "/doc1"
                    assert d2["httpRef"] == base + "/doc1"
                    assert d2["oldTimer"] is False
                    assert page.url == base + "/doc2?via=href"
                    with req_lock:
                        assert not any(p == "/stale-ignored" for p, _ in requests_seen)
                        assert not any(p == "/old-timer-fired" for p, _ in requests_seen)

                    page.evaluate("location.replace('/doc2?via=replace')")
                    wait_nav(page, "window.__path === '/doc2?via=replace'", timeout=5)
                    assert page.evaluate_json("history.length") == 2
                    assert page.evaluate_json("document.referrer") == base + "/doc2?via=href"

                    page.evaluate(
                        "history.replaceState({ keep: 42 }, ''); window.__prevSeq = window.__seq; location.reload();"
                    )
                    wait_nav(page, "window.__prevSeq === undefined", timeout=5)
                    assert page.evaluate_json(
                        "[history.length, history.state, document.referrer]"
                    ) == [
                        2,
                        {"keep": 42},
                        base + "/doc2?via=replace",
                    ]

                    page.evaluate("history.back()")
                    wait_nav(page, "window.__path === '/doc1'", timeout=5)
                    assert page.evaluate_json("[history.length, history.state, window.name]") == [
                        2,
                        {"doc": 1},
                        "persist-name",
                    ]

                    page.evaluate("history.forward()")
                    wait_nav(page, "window.__path === '/doc2?via=replace'", timeout=5)
                    assert page.evaluate_json("history.state") == {"keep": 42}

                    # window.location, document.location, location.search, location.pathname, history.go(0)
                    page.evaluate("window.location = '/wloc?a=1'")
                    wait_nav(page, "window.__path === '/wloc?a=1'", timeout=5)
                    page.evaluate("document.location = '/dloc?a=1'")
                    wait_nav(page, "window.__path === '/dloc?a=1'", timeout=5)
                    page.evaluate("location.search = '?b=2'")
                    wait_nav(page, "window.__path === '/dloc?b=2'", timeout=5)
                    page.evaluate("location.pathname = '/ploc'")
                    wait_nav(page, "window.__path === '/ploc?b=2'", timeout=5)
                    page.evaluate("location.assign('/aloc')")
                    wait_nav(page, "window.__path === '/aloc'", timeout=5)
                    prev_len = page.evaluate_json("history.length")
                    page.evaluate("window.__marker = 1; history.go(0);")
                    wait_nav(page, "window.__marker === undefined", timeout=5)
                    assert page.evaluate_json("history.length") == prev_len
        finally:
            slow_release.set()
            server.shutdown()
            thread.join()

    # Async verification
    async def run_async():
        with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            base = f"http://127.0.0.1:{server.server_port}"
            try:
                async with AsyncBrowser() as browser:
                    async with await browser.new_profile() as profile:
                        page = await profile.new_page()
                        await page.goto(base + "/async1", timeout=10)
                        await page.evaluate(
                            "history.replaceState({ a: 1 }, ''); location.href = '/async2';"
                        )
                        await async_wait_nav(page, "window.__path === '/async2'", timeout=5)
                        assert await page.evaluate_json("document.referrer") == base + "/async1"
                        await page.evaluate("history.back()")
                        await async_wait_nav(page, "window.__path === '/async1'", timeout=5)
                        assert await page.evaluate_json("history.state") == {"a": 1}
            finally:
                slow_release.set()
                server.shutdown()
                thread.join()

    asyncio.run(run_async())


def test_keyboard_wheel_input_and_promise_rejection():
    html = """<!doctype html><html><head><style>
      body { margin: 0; }
      input, textarea, button { display: block; width: 120px; height: 24px; }
      #sc { position: absolute; left: 300px; top: 0; width: 100px; height: 100px; overflow: auto; }
      #modBox { position: absolute; left: 10px; top: 250px; width: 40px; height: 40px; }
    </style></head><body>
      <input id="inp" value="ab" maxlength="10">
      <input id="ro" readonly value="keep">
      <input id="dis" disabled value="nope">
      <textarea id="ta">hi</textarea>
      <button id="btn">ok</button>
      <input id="chk" type="checkbox">
      <form id="frm"><input id="fi" value="v"><button id="sub" type="submit">go</button></form>
      <div id="sc"><div style="width:400px;height:400px"></div></div>
      <div id="modBox"></div>
    </body></html>"""

    # Sync verification: constructors, host keyboard/wheel/fill/press/type, modifiers, rejection lifecycle
    with Browser() as browser:
        with browser.new_profile() as profile:
            page = profile.new_page()
            page.set_content(html, url="http://input.test/main")

            # Parameter validation
            for fn in (
                lambda: page.keyboard.down(""),
                lambda: page.keyboard.up(""),
                lambda: page.keyboard.press(""),
                lambda: page.keyboard.press("a", delay=-1),
                lambda: page.mouse.wheel(float("nan"), 10),
                lambda: page.press("#inp", ""),
            ):
                with pytest.raises(ValueError):
                    fn()

            # Web API constructors & reflection
            ctor_res = page.evaluate_json("""
                (() => {
                    const k0 = new KeyboardEvent("keydown");
                    const k1 = new KeyboardEvent("keydown", {
                        key: "a", code: "KeyA", location: 1, ctrlKey: true, shiftKey: true,
                        metaKey: true, repeat: true, isComposing: true, keyCode: 65, charCode: 97,
                        modifierCapsLock: true, modifierAltGraph: true,
                        modifierNumLock: true, modifierScrollLock: true, modifierFn: true, modifierSymbol: true,
                    });
                    const w = new WheelEvent("wheel", { deltaX: 50, deltaY: -80, deltaZ: 2, deltaMode: 1 });
                    const i0 = new InputEvent("input");
                    const i1 = new InputEvent("beforeinput", { data: "x", inputType: "insertText", isComposing: true });
                    const pOk = Promise.resolve(1);
                    const pr = new PromiseRejectionEvent("unhandledrejection", { promise: pOk, reason: "r" });
                    const prErrs = [];
                    for (const f of [
                        () => new PromiseRejectionEvent("x"),
                        () => new PromiseRejectionEvent("x", {}),
                        () => new PromiseRejectionEvent("x", { promise: undefined }),
                    ]) {
                        try { f(); prErrs.push("ok"); } catch (e) { prErrs.push(e.name); }
                    }
                    const fn = () => {};
                    document.body.onunhandledrejection = fn;
                    const refU = window.onunhandledrejection === fn;
                    window.onunhandledrejection = null;
                    const clrU = document.body.onunhandledrejection === null;
                    document.body.onrejectionhandled = fn;
                    const refH = window.onrejectionhandled === fn;
                    window.onrejectionhandled = null;
                    const clrH = document.body.onrejectionhandled === null;
                    return {
                        k0: [k0.key, k0.code, k0.location, k0.keyCode, k0.charCode, k0.which, k0.isTrusted],
                        k1: [k1.key, k1.code, k1.location, k1.keyCode, k1.charCode, k1.which, k1.getModifierState("CapsLock"), k1.getModifierState("AltGraph"), k1.getModifierState("NumLock"), k1.getModifierState("ScrollLock"), k1.getModifierState("Fn"), k1.getModifierState("Symbol")],
                        w: [w.deltaX, w.deltaY, w.deltaZ, w.deltaMode, w.wheelDelta, w.wheelDeltaX, w.wheelDeltaY, w.momentum],
                        i: [i0.data, i0.inputType, i0.isComposing, i0.getTargetRanges().length, i1.data, i1.inputType, i1.isComposing],
                        pr: [pr.promise === pOk, pr.reason, pr.isTrusted, prErrs],
                        bodyReflect: [refU, clrU, refH, clrH],
                    };
                })()
            """)
            assert ctor_res["k0"] == ["", "", 0, 0, 0, 0, False]
            assert ctor_res["k1"] == [
                "a",
                "KeyA",
                1,
                65,
                97,
                65,
                True,
                True,
                True,
                True,
                True,
                True,
            ]
            assert ctor_res["w"] == [50, -80, 2, 1, -80, 50, -80, False]
            assert ctor_res["i"] == [None, "", False, 0, "x", "insertText", True]
            assert ctor_res["pr"] == [True, "r", False, ["TypeError", "TypeError", "TypeError"]]
            assert ctor_res["bodyReflect"] == [True, True, True, True]

            # Host keyboard type / press / chord / Backspace / Enter / Space / Fill / modifiers shared with click
            page.evaluate("""
                window.__klog = [];
                window.__clicks = 0;
                window.__submits = 0;
                window.__changes = [];
                const inp = document.getElementById("inp");
                for (const t of ["keydown", "keypress", "beforeinput", "input", "keyup", "change"]) {
                    inp.addEventListener(t, e => window.__klog.push([t, e.key ?? null, e.code ?? null, e.data ?? null, e.inputType ?? null, e.isTrusted, inp.value]));
                }
                inp.addEventListener("keydown", e => { if (e.key === "x") e.preventDefault(); });
                inp.addEventListener("beforeinput", e => { if (e.data === "y") e.preventDefault(); });
                document.getElementById("btn").addEventListener("click", () => { window.__clicks++; });
                document.getElementById("frm").addEventListener("submit", e => { e.preventDefault(); window.__submits++; });
                document.getElementById("inp").addEventListener("change", () => window.__changes.push(document.getElementById("inp").value));
                window.__modClick = null;
                document.getElementById("modBox").addEventListener("click", e => { window.__modClick = [e.shiftKey, e.ctrlKey]; });
            """)
            page.type("#inp", "c")
            page.press("#inp", "Backspace")
            page.press("#inp", "Shift+KeyD")
            page.press("#inp", "x")
            page.press("#inp", "y")
            page.keyboard.insert_text("!")
            page.press("#ta", "Enter")
            page.press("#btn", "Enter")
            page.press("#chk", "Space")
            page.press("#fi", "Enter")
            page.keyboard.down("Shift")
            page.keyboard.down("Control")
            page.click("#modBox")
            page.keyboard.up("Control")
            page.keyboard.up("Shift")
            page.fill("#inp", "filled")
            with pytest.raises(NativeError):
                page.fill("#ro", "bad")
            with pytest.raises(NativeError):
                page.fill("#dis", "bad")

            # Wheel scroll & scroll event & preventDefault
            page.evaluate("""
                window.__scrolls = 0;
                window.__wheelLog = [];
                const sc = document.getElementById("sc");
                sc.addEventListener("wheel", e => {
                    window.__wheelLog.push([e.deltaX, e.deltaY, e.wheelDeltaX, e.wheelDeltaY, e.isTrusted]);
                    if (e.deltaY < 0) e.preventDefault();
                });
                sc.addEventListener("scroll", () => { window.__scrolls++; });
            """)
            page.mouse.move(320, 20)
            page.mouse.wheel(30, 50)
            page.mouse.wheel(0, -10)

            state = page.evaluate_json("""
                ({
                    inp: document.getElementById("inp").value,
                    ta: document.getElementById("ta").value,
                    chk: document.getElementById("chk").checked,
                    clicks: window.__clicks,
                    submits: window.__submits,
                    changes: window.__changes,
                    modClick: window.__modClick,
                    scrollTop: document.getElementById("sc").scrollTop,
                    scrollLeft: document.getElementById("sc").scrollLeft,
                    scrolls: window.__scrolls,
                    wheelLog: window.__wheelLog,
                    klog: window.__klog,
                })
            """)
            assert state["inp"] == "filled"
            assert state["ta"] == "hi\n"
            assert state["chk"] is True
            assert state["clicks"] == 1
            assert state["submits"] == 1
            assert "abD!" in state["changes"] and "filled" in state["changes"]
            assert state["modClick"] == [True, True]
            assert state["scrollLeft"] == 30 and state["scrollTop"] == 50
            assert state["scrolls"] == 1
            assert state["wheelLog"] == [[30, 50, -90, -150, True], [0, -10, 0, 30, True]]
            # Verify preventDefault on keydown('x') & beforeinput('y') stopped mutation
            assert any(e[0] == "input" and e[6] == "abD!" for e in state["klog"])
            assert not any(e[0] == "input" and e[3] in ("x", "y") for e in state["klog"])

            # Promise rejection lifecycle: immediate, microtask, unhandled + handled, catch-inside, iframe, worker, TLA
            page.evaluate("""
                window.__rlog = [];
                window.addEventListener("unhandledrejection", e => {
                    window.__rlog.push(["u", e.reason, e.cancelable, e.isTrusted]);
                    if (e.reason === "inside") e.promise.catch(() => {});
                });
                window.addEventListener("rejectionhandled", e => {
                    window.__rlog.push(["h", e.reason, e.cancelable, e.isTrusted]);
                });
                Promise.reject("imm").catch(() => {});
                const pm = Promise.reject("micro");
                queueMicrotask(() => pm.catch(() => {}));
                window.__pLater = Promise.reject("later");
                Promise.reject("inside");
            """)
            page.wait_for("window.__rlog.length >= 2", timeout=5)
            page.evaluate("window.__pLater.catch(() => {});")
            page.wait_for("window.__rlog.length === 3", timeout=5)
            assert page.evaluate_json("window.__rlog") == [
                ["u", "later", True, True],
                ["u", "inside", True, True],
                ["h", "later", False, True],
            ]

            # Top-level await rejection should not double-fire unhandledrejection
            page.set_content(
                """<!doctype html><html><body>
                <iframe id="f" srcdoc="<script>window.__u=[];window.addEventListener(&quot;unhandledrejection&quot;,e=>window.__u.push(e.reason));Promise.reject(&quot;in-frame&quot;);</script>"></iframe>
                <script>
                  window.__topU = [];
                  window.__topE = [];
                  window.addEventListener("unhandledrejection", e => window.__topU.push(e.reason));
                  window.addEventListener("error", e => window.__topE.push(String(e.error)));
                </script>
                <script type="module">await Promise.reject("tla-err");</script>
                </body></html>""",
                url="http://input.test/tla",
            )
            page.wait_for("document.getElementById('f').contentWindow.__u?.length === 1", timeout=5)
            time.sleep(0.05)
            tla_res = page.evaluate_json(
                "({topU: window.__topU, topE: window.__topE, frameU: document.getElementById('f').contentWindow.__u})"
            )
            assert tla_res["topU"] == []
            assert tla_res["topE"] == ["tla-err"]
            assert tla_res["frameU"] == ["in-frame"]

            # Worker unhandledrejection + rejectionhandled
            page.evaluate("""
                window.__wRes = null;
                const code = `
                  const log = [];
                  self.addEventListener("unhandledrejection", e => log.push(["u", e.reason, e.cancelable, e.isTrusted]));
                  self.addEventListener("rejectionhandled", e => log.push(["h", e.reason, e.cancelable, e.isTrusted]));
                  const p = Promise.reject("w-err");
                  setTimeout(() => { p.catch(() => {}); setTimeout(() => postMessage(log), 20); }, 20);
                `;
                const w = new Worker(URL.createObjectURL(new Blob([code], { type: "text/javascript" })));
                w.onmessage = e => { w.terminate(); window.__wRes = e.data; };
            """)
            page.wait_for("window.__wRes !== null", timeout=5)
            assert page.evaluate_json("window.__wRes") == [
                ["u", "w-err", True, True],
                ["h", "w-err", False, True],
            ]

            # Navigation cancels pending rejection task cleanly
            page.evaluate("Promise.reject('stale-nav');")
            page.set_content(
                "<!doctype html><html><body>fresh</body></html>", url="http://input.test/fresh"
            )
            assert page.evaluate_json("document.body.textContent") == "fresh"

    # Async host API verification
    async def run_async():
        async with AsyncBrowser() as browser:
            async with await browser.new_profile() as profile:
                page = await profile.new_page()
                await page.set_content(html, url="http://input.test/async")
                await page.fill("#inp", "a")
                await page.type("#inp", "b")
                await page.press("#inp", "Shift+KeyC")
                await page.keyboard.insert_text("!")
                await page.mouse.move(320, 20)
                await page.mouse.wheel(10, 25)
                res = await page.evaluate_json(
                    "[document.getElementById('inp').value, document.getElementById('sc').scrollLeft, document.getElementById('sc').scrollTop]"
                )
                assert res == ["abC!", 10, 25]

    asyncio.run(run_async())


def _ws_recv_exact(conn, n):
    buf = bytearray()
    while len(buf) < n:
        chunk = conn.recv(n - len(buf))
        if not chunk:
            return None
        buf.extend(chunk)
    return bytes(buf)


def _ws_send_frame(conn, fin, opcode, payload):
    import struct

    b0 = (0x80 if fin else 0) | opcode
    length = len(payload)
    if length < 126:
        header = bytes([b0, length])
    elif length <= 0xFFFF:
        header = bytes([b0, 126]) + struct.pack("!H", length)
    else:
        header = bytes([b0, 127]) + struct.pack("!Q", length)
    conn.sendall(header + payload)


def _ws_recv_frame(conn):
    import struct

    head = _ws_recv_exact(conn, 2)
    if not head:
        return None
    opcode = head[0] & 0x0F
    masked = (head[1] & 0x80) != 0
    length = head[1] & 0x7F
    if length == 126:
        ext = _ws_recv_exact(conn, 2)
        if not ext:
            return None
        length = struct.unpack("!H", ext)[0]
    elif length == 127:
        ext = _ws_recv_exact(conn, 8)
        if not ext:
            return None
        length = struct.unpack("!Q", ext)[0]
    mask = _ws_recv_exact(conn, 4) if masked else b""
    if masked and mask is None:
        return None
    data = _ws_recv_exact(conn, length)
    if data is None:
        return None
    if masked:
        data = bytes(b ^ mask[i & 3] for i, b in enumerate(data))
    return opcode, data


class _LoopbackWsServer:
    def __init__(self):
        import socket

        self._sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        self._sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self._sock.bind(("127.0.0.1", 0))
        self._sock.listen(128)
        self._sock.settimeout(0.2)
        self.port = self._sock.getsockname()[1]
        self._stop = threading.Event()
        self._threads = []
        self._lock = threading.Lock()
        self._accept = threading.Thread(target=self._serve, daemon=True)

    def __enter__(self):
        self._accept.start()
        return self

    def __exit__(self, *args):
        self._stop.set()
        self._accept.join(timeout=2)
        self._sock.close()
        with self._lock:
            threads = list(self._threads)
        for t in threads:
            t.join(timeout=2)

    def _serve(self):
        import socket

        while not self._stop.is_set():
            try:
                conn, _ = self._sock.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            t = threading.Thread(target=self._handle, args=(conn,), daemon=True)
            with self._lock:
                self._threads.append(t)
            t.start()

    def _handle(self, conn):
        import base64
        import hashlib
        import struct

        conn.settimeout(5.0)
        try:
            raw = bytearray()
            while b"\r\n\r\n" not in raw:
                chunk = conn.recv(4096)
                if not chunk:
                    return
                raw.extend(chunk)
                if len(raw) > 65536:
                    return
            header_text = raw.split(b"\r\n\r\n", 1)[0].decode("latin-1")
            lines = header_text.split("\r\n")
            path = lines[0].split(" ", 2)[1]
            headers = {}
            for line in lines[1:]:
                if ":" in line:
                    k, v = line.split(":", 1)
                    headers[k.strip().lower()] = v.strip()
            key = headers.get("sec-websocket-key", "")
            accept = base64.b64encode(
                hashlib.sha1((key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()
            ).decode()
            if path == "/hang":
                self._stop.wait(2.0)
                return
            extra = []
            if path == "/proto":
                req = [p.strip() for p in headers.get("sec-websocket-protocol", "").split(",")]
                if "chat" in req:
                    extra.append("Sec-WebSocket-Protocol: chat")
            elif path == "/mismatch":
                extra.append("Sec-WebSocket-Protocol: wrong-proto")
            elif path == "/cookie":
                extra.append("Set-Cookie: ws_resp=from_ws; Path=/")
            resp = "\r\n".join(
                [
                    "HTTP/1.1 101 Switching Protocols",
                    "Upgrade: websocket",
                    "Connection: Upgrade",
                    f"Sec-WebSocket-Accept: {accept}",
                    *extra,
                    "",
                    "",
                ]
            )
            conn.sendall(resp.encode("latin-1"))
            if path == "/drop":
                frame = _ws_recv_frame(conn)
                if frame is not None:
                    return
                return
            if path == "/cookie":
                payload = json.dumps(
                    {
                        "origin": headers.get("origin", ""),
                        "cookie": headers.get("cookie", ""),
                    }
                ).encode("utf-8")
                _ws_send_frame(conn, True, 1, payload)
            if path == "/frag-ping":
                got = _ws_recv_frame(conn)
                if got is None:
                    return
                _ws_send_frame(conn, False, 1, b"Hel")
                _ws_send_frame(conn, True, 9, b"pg")
                _ws_send_frame(conn, True, 0, b"lo")
                pong = _ws_recv_frame(conn)
                if pong and pong[0] == 10:
                    _ws_send_frame(conn, True, 1, b"pong:" + pong[1])
                close_f = _ws_recv_frame(conn)
                if close_f and close_f[0] == 8:
                    _ws_send_frame(conn, True, 8, close_f[1])
                return
            while not self._stop.is_set():
                frame = _ws_recv_frame(conn)
                if frame is None:
                    break
                op, data = frame
                if op == 8:
                    if len(data) >= 2:
                        code = struct.unpack("!H", data[:2])[0]
                        _ws_send_frame(conn, True, 8, struct.pack("!H", code) + data[2:])
                    else:
                        _ws_send_frame(conn, True, 8, b"")
                    break
                if op in (1, 2):
                    _ws_send_frame(conn, True, op, data)
                elif op == 9:
                    _ws_send_frame(conn, True, 10, data)
        except OSError:
            pass
        finally:
            conn.close()


def test_websocket_and_close_event():
    from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

    class _Server(ThreadingHTTPServer):
        request_queue_size = 128

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            if self.path == "/page":
                body = b"<!doctype html><html><body>ws</body></html>"
                ctype = "text/html; charset=utf-8"
            elif self.path == "/ws_worker.js":
                body = (
                    b"self.onmessage = e => {\n"
                    b"  const ws = new WebSocket(e.data);\n"
                    b"  ws.binaryType = 'arraybuffer';\n"
                    b"  const out = [];\n"
                    b"  ws.onopen = () => { ws.send('w-text'); ws.send(new Uint8Array([9,8,7])); };\n"
                    b"  ws.onmessage = m => {\n"
                    b"    if (typeof m.data === 'string') out.push(['t', m.data, m.origin]);\n"
                    b"    else { out.push(['b', Array.from(new Uint8Array(m.data))]); ws.close(1000, 'w-done'); }\n"
                    b"  };\n"
                    b"  ws.onclose = c => postMessage({ out, close: [c.wasClean, c.code, c.reason], state: ws.readyState });\n"
                    b"};\n"
                )
                ctype = "text/javascript"
            else:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Type", ctype)
            if self.path == "/page":
                self.send_header("Set-Cookie", "wsc=ok123; Path=/")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    with (
        _LoopbackWsServer() as ws_srv,
        _Server(("127.0.0.1", 0), Handler) as http_srv,
        Browser() as browser,
    ):
        thread = threading.Thread(target=http_srv.serve_forever, daemon=True)
        thread.start()
        try:
            http_port = http_srv.server_address[1]
            base = f"http://127.0.0.1:{http_port}"
            ws_base = f"ws://127.0.0.1:{ws_srv.port}"
            with browser.new_profile() as profile:
                page = profile.new_page()
                page.goto(base + "/page")
                page.evaluate(f"""
                window.__wsResult = null;
                (async () => {{
                  const out = {{}};
                  const c0 = new CloseEvent("close");
                  const c1 = new CloseEvent("close", {{ wasClean: true, code: 70000, reason: "r", bubbles: true }});
                  out.closeEvent = [c0.wasClean, c0.code, c0.reason, c0.isTrusted, c1.wasClean, c1.code, c1.reason, c1.bubbles];
                  const err = fn => {{ try {{ fn(); return "ok"; }} catch (e) {{ return e.name; }} }};
                  out.ctor = [
                    err(() => new WebSocket()),
                    err(() => new WebSocket("ftp://example.com/")),
                    err(() => new WebSocket("ws://example.com/a#")),
                    err(() => new WebSocket("ws://example.com/", ["a", "a"])),
                    err(() => new WebSocket("ws://example.com/", [""])),
                    err(() => new WebSocket("ws://example.com/", ["a b"])),
                  ];

                  // Subprotocol negotiation + relative/http scheme resolution + echo (text, ArrayBuffer, subarray, Blob)
                  out.echo = await new Promise(resolve => {{
                    const ws = new WebSocket("http://127.0.0.1:{ws_srv.port}/proto", ["nope", "chat"]);
                    const init = [ws.url, ws.readyState, ws.binaryType, WebSocket.CONNECTING, WebSocket.OPEN, WebSocket.CLOSING, WebSocket.CLOSED];
                    ws.binaryType = "invalid";
                    const ignored = ws.binaryType;
                    const sendEarly = err(() => ws.send("x"));
                    const closeErr = [err(() => ws.close(-1)), err(() => ws.close(1001, "x".repeat(130))), err(() => ws.close(1000, "a".repeat(124)))];
                    const msgs = [];
                    ws.onopen = () => {{
                      const proto = ws.protocol;
                      const ext = ws.extensions;
                      const before = ws.bufferedAmount;
                      ws.send("hello \\u{{1F680}}");
                      const after = ws.bufferedAmount;
                      ws.send(new Uint8Array([1, 2, 3, 4]).subarray(1, 3));
                      ws.send(new Uint8Array([10, 20]).buffer);
                      ws.send(new Blob([new Uint8Array([30, 40])]));
                      ws._meta = {{ init, ignored, sendEarly, closeErr, proto, ext, before, after }};
                    }};
                    ws.onmessage = async e => {{
                      if (typeof e.data === "string") {{
                        msgs.push(["text", e.data, e.origin, e.lastEventId, e.source === null, Object.isFrozen(e.ports), e.ports.length, e.isTrusted]);
                        ws.binaryType = "arraybuffer";
                      }} else if (e.data instanceof ArrayBuffer) {{
                        const arr = Array.from(new Uint8Array(e.data));
                        msgs.push(["ab", arr]);
                        if (arr[0] === 10) ws.binaryType = "blob";
                      }} else if (e.data instanceof Blob) {{
                        const bytes = Array.from(new Uint8Array(await e.data.arrayBuffer()));
                        msgs.push(["blob", e.data.type, bytes]);
                        ws.close(1000, "done");
                        msgs.push(["sendAfterClose", err(() => ws.send("noop")), ws.readyState]);
                      }}
                    }};
                    ws.onclose = e => resolve({{ meta: ws._meta, msgs, close: [e.wasClean, e.code, e.reason, ws.readyState] }});
                  }});

                  // Origin + Cookie + Set-Cookie
                  out.cookie = await new Promise(resolve => {{
                    const ws = new WebSocket("{ws_base}/cookie");
                    let msg = null;
                    ws.onmessage = e => {{ msg = JSON.parse(e.data); ws.close(1000, "ok"); }};
                    ws.onclose = () => resolve({{ msg, docCookie: document.cookie }});
                  }});

                  // Fragmented text + interleaved Ping (verified server saw Pong)
                  out.frag = await new Promise(resolve => {{
                    const ws = new WebSocket("{ws_base}/frag-ping");
                    const got = [];
                    ws.onopen = () => ws.send("go");
                    ws.onmessage = e => {{
                      got.push(e.data);
                      if (got.length === 2) ws.close(1000, "ok");
                    }};
                    ws.onclose = e => resolve({{ got, close: [e.wasClean, e.code] }});
                  }});

                  // Subprotocol mismatch -> error then close 1006
                  out.mismatch = await new Promise(resolve => {{
                    const ws = new WebSocket("{ws_base}/mismatch", ["chat"]);
                    const ev = [];
                    ws.onerror = () => ev.push(["error", ws.readyState]);
                    ws.onclose = e => {{ ev.push(["close", e.wasClean, e.code, e.reason, ws.readyState]); resolve(ev); }};
                  }});

                  // Abrupt drop -> close 1006 without error
                  out.drop = await new Promise(resolve => {{
                    const ws = new WebSocket("{ws_base}/drop");
                    const ev = [];
                    ws.onopen = () => ws.send("bye");
                    ws.onerror = () => ev.push("error");
                    ws.onclose = e => {{ ev.push(["close", e.wasClean, e.code, e.reason]); resolve(ev); }};
                  }});

                  // Abort while CONNECTING
                  out.abort = await new Promise(resolve => {{
                    const ws = new WebSocket("{ws_base}/hang");
                    const ev = [];
                    ws.onopen = () => ev.push("open");
                    ws.onerror = () => ev.push(["error", ws.readyState]);
                    ws.onclose = e => {{ ev.push(["close", e.wasClean, e.code, e.reason, ws.readyState]); resolve(ev); }};
                    ws.close(3005, "cancel-early");
                    ev.push(["sync", ws.readyState]);
                  }});

                  // Worker WebSocket
                  out.worker = await new Promise(resolve => {{
                    const w = new Worker("/ws_worker.js");
                    w.onmessage = e => {{ w.terminate(); resolve(e.data); }};
                    w.postMessage("{ws_base}/echo");
                  }});

                  window.__wsResult = out;
                }})();
                """)
                page.wait_for("window.__wsResult !== null", timeout=15)
                res = page.evaluate_json("window.__wsResult")
                assert res["closeEvent"] == [False, 0, "", False, True, 4464, "r", True]
                assert res["ctor"] == [
                    "TypeError",
                    "SyntaxError",
                    "SyntaxError",
                    "SyntaxError",
                    "SyntaxError",
                    "SyntaxError",
                ]
                assert res["echo"]["meta"]["init"] == [
                    f"{ws_base}/proto",
                    0,
                    "blob",
                    0,
                    1,
                    2,
                    3,
                ]
                assert res["echo"]["meta"]["ignored"] == "blob"
                assert res["echo"]["meta"]["sendEarly"] == "InvalidStateError"
                assert res["echo"]["meta"]["closeErr"] == [
                    "InvalidAccessError",
                    "InvalidAccessError",
                    "SyntaxError",
                ]
                assert res["echo"]["meta"]["proto"] == "chat"
                assert res["echo"]["meta"]["ext"] == ""
                assert res["echo"]["meta"]["before"] == 0
                assert res["echo"]["meta"]["after"] == len("hello \U0001f680".encode())
                assert res["echo"]["msgs"][0] == [
                    "text",
                    "hello \U0001f680",
                    ws_base,
                    "",
                    True,
                    True,
                    0,
                    True,
                ]
                assert res["echo"]["msgs"][1] == ["ab", [2, 3]]
                assert res["echo"]["msgs"][2] == ["ab", [10, 20]]
                assert res["echo"]["msgs"][3] == ["blob", "", [30, 40]]
                assert res["echo"]["msgs"][4] == ["sendAfterClose", "ok", 2]
                assert res["echo"]["close"] == [True, 1000, "done", 3]
                assert res["cookie"]["msg"] == {"origin": base, "cookie": "wsc=ok123"}
                assert "wsc=ok123" in res["cookie"]["docCookie"]
                assert "ws_resp=from_ws" in res["cookie"]["docCookie"]
                assert res["frag"] == {"got": ["Hello", "pong:pg"], "close": [True, 1000]}
                assert res["mismatch"] == [["error", 3], ["close", False, 1006, "", 3]]
                assert res["drop"] == [["close", False, 1006, ""]]
                assert res["abort"] == [["sync", 2], ["error", 3], ["close", False, 1006, "", 3]]
                assert res["worker"] == {
                    "out": [["t", "w-text", ws_base], ["b", [9, 8, 7]]],
                    "close": [True, 1000, "w-done"],
                    "state": 3,
                }
                # Ensure open socket is torn down cleanly on navigation and close
                page.evaluate(f'window.__dangling = new WebSocket("{ws_base}/hang");')
                page.set_content("<!doctype html><html><body>done</body></html>", url=base + "/end")
                assert page.evaluate_json("document.body.textContent") == "done"
        finally:
            http_srv.shutdown()
            thread.join(timeout=2)
