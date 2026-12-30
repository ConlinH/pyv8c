"""Binding events must be passive and remain scoped to the owning page."""

import asyncio
import re
import subprocess
import sys
from pathlib import Path
from tempfile import TemporaryDirectory

import pytest

from pyv8c import Browser, LogConfig, Response, TraceConfig, TraceReader
from pyv8c.async_api import Browser as AsyncBrowser


def test_trace_publishes_to_browser_log_and_is_recoverable():
    with TemporaryDirectory() as directory:
        path = Path(directory) / "session.jsonl"
        with Browser(trace=True, log=LogConfig(output=path, format="jsonl")) as browser:
            page = browser.new_page()
            assert page.evaluate("JSON.stringify(navigator.language)", filename="startup.js")
            assert browser.logs.flush() >= 2
        events = list(TraceReader(path).events())
        assert [(event["interface"], event["member"]) for event in events] == [
            ("Window", "navigator"),
            ("Navigator", "language"),
        ]
        assert all(event["script"] == "startup.js" for event in events)
        assert TraceReader(path).report().total == 2


def test_trace_configuration_filters_and_call_phases():
    with TemporaryDirectory() as directory:
        path = Path(directory) / "trace.jsonl"
        with Browser(
            trace=TraceConfig(events="get", interfaces="Navigator", record_calls=True),
            log=LogConfig(output=path, format="jsonl"),
        ) as browser:
            page = browser.new_page()
            page.evaluate("navigator.language", filename="filtered.js")
            browser.logs.flush()
        events = list(TraceReader(path).events())
        assert [event["member"] for event in events] == ["language", "language"]
        assert [event["phase"] for event in events] == ["enter", "complete"]
        assert events[0]["call_id"] == events[1]["call_id"] != 0


def test_call_entry_marks_truncated_argument_previews():
    with TemporaryDirectory() as directory:
        path = Path(directory) / "trace.jsonl"
        with Browser(
            trace=TraceConfig(
                interfaces="DOMRect",
                events="construct",
                record_calls=True,
                max_string_length=4,
            ),
            log=LogConfig(output=path, format="jsonl"),
        ) as browser:
            page = browser.new_page()
            page.evaluate("new DOMRect('abcdefgh', ...Array.from({length: 19}, (_, i) => i))")
            browser.logs.flush()
        events = [event for event in TraceReader(path).events() if event["member"] == "constructor"]
        assert [event["phase"] for event in events] == ["enter", "complete"]
        assert all(event["truncated"] for event in events)
        assert len(events[0]["arguments"]) == 16
        assert events[0]["arguments"][0] == "abcd"
        assert events[0]["call_id"] == events[1]["call_id"]


def test_trace_defaults_to_console_and_does_not_need_manual_drain(capfd):
    with Browser(trace=True) as browser:
        page = browser.new_page()
        page.evaluate("navigator.language")
        assert browser.logs is not None
        browser.logs.flush()
    stderr = capfd.readouterr().err
    assert "navigator.language" in stderr and "pyv8c.trace::-" not in stderr


def test_trace_text_styles_are_page_local_and_passive(tmp_path):
    path = tmp_path / "trace.log"
    source = "https://fixture.invalid/js/app.js?v=1"
    with Browser(log=LogConfig(output=path), trace=True) as browser:
        standard = browser.new_page()
        standard.evaluate('document.title = "hello"; navigator.language', filename=source)
        compact = browser.new_page(trace=TraceConfig(style="compact"))
        compact.evaluate('document.createElement("div")', filename=source)
        detailed = browser.new_page(trace=TraceConfig(style="detailed", mode="deep"))
        assert (
            detailed.evaluate(
                """let hits = 0;
            const r = new DOMRect();
            const obj = { get constructor() { hits++; }, toString() { hits++; } };
            r.custom = new Proxy(obj, { get() { hits++; } });
            r.custom = obj;
            r.custom = new Uint8Array(3);
            r.custom = [1, 2];
            const all = document.all;
            r.custom = all;
            r.custom = function example() {};
            r.wrapped = new Proxy(all, { get() { hits++; } });
            void all.length;
            r.password = 'private-data';
            hits""",
                filename=source,
            )
            == "0"
        )
    text = path.read_text(encoding="utf-8")
    assert "\x1b" not in text and "private-data" not in text and "#0" not in text
    assert 'SET  | document.title = "hello" | app.js' in text
    assert 'GET  | navigator.language → "' in text
    call = next(line for line in text.splitlines() if 'document.createElement("div")' in line)
    assert "→ HTMLDivElement" in call and "Thread-" not in call and "app.js" not in call
    for value in ("Proxy", "Object", "Uint8Array(3)", "Array(2)", "ƒ example()"):
        assert f".custom = {value} | {source}:" in text
    collection = re.search(r"HTMLDocument#\d+\.all → (HTMLAllCollection#[1-9]\d*) \|", text)
    assert collection and f".custom = {collection[1]} |" in text
    assert f"GET  | {collection[1]}.length → " in text
    assert ".wrapped = Proxy |" in text
    assert "DOMRect#" in text and ".password = [redacted]" in text


def test_detailed_anonymous_frames_keep_their_own_positions(tmp_path):
    path = tmp_path / "origin.jsonl"
    with Browser(
        trace=TraceConfig(style="detailed", interfaces="Navigator", events="get"),
        log=LogConfig(output=path, format="jsonl"),
    ) as browser:
        page = browser.new_page()
        page.evaluate("\n\neval('navigator.language')", filename="outer.js")
        page.evaluate("new Function('return navigator.language')()", filename="function.js")
        page.evaluate(r"eval('navigator.language\n//# sourceURL=inner.js')", filename="outer.js")
        page.evaluate(
            "eval('Promise.resolve().then(()=>navigator.language)');void 0", filename="async.js"
        )
        filtered = browser.new_page(
            trace=TraceConfig(style="detailed", interfaces="Navigator", scripts="outer.js")
        )
        for script in ("excluded.js", "outer.js"):
            filtered.evaluate("eval('navigator.language')", filename=script)
    direct, generated, named, later, selected = TraceReader(path).events(member="language")
    for event in (direct, generated, later, selected):
        assert event["script"] is None and event["script_id"] > 0
        assert event["line"] > 0 and event["column"] > 0
    assert direct["is_eval"] and (direct["line"], direct["column"]) == (1, 11)
    assert direct["caller"]["script"] == "outer.js" and direct["caller"]["line"] == 3
    assert generated["caller"]["script"] == "function.js"
    assert named["script"] == "inner.js" and "caller" not in named
    assert "caller" not in later
    assert selected["caller"]["script"] == "outer.js"


def test_async_trace_origin_and_navigation():
    def loader(req):
        if req.url.endswith("/bundle.js?v=1"):
            return Response(200, b"function read(){return document.title}")
        return Response(200, b"<title>ok</title><script>document.title</script>")

    async def run():
        with TemporaryDirectory() as directory:
            path = Path(directory) / "trace.jsonl"
            async with AsyncBrowser(
                trace=TraceConfig(interfaces="Document", events="get"),
                log=LogConfig(output=path, format="jsonl"),
            ) as browser:
                profile = await browser.new_profile(loader=loader)
                page = await profile.new_page()
                await page.goto("https://fixture.invalid/start")
                await page.evaluate("document.title", filename="local.js")
                await browser.logs.flush()
            events = list(TraceReader(path).events())
            assert events
            assert all(
                event["interface"] == "Document" and event["kind"] == "get" for event in events
            )

    asyncio.run(run())


def test_deep_probes_are_passive_and_separate_from_bindings():
    with TemporaryDirectory() as directory:
        path = Path(directory) / "trace.jsonl"
        with Browser(
            trace=TraceConfig(mode="deep", interfaces="DOMRect", events=("has", "descriptor")),
            log=LogConfig(output=path, format="jsonl"),
        ) as browser:
            page = browser.new_page()
            assert (
                page.evaluate(
                    "(() => { const r=new DOMRect(); return ['x' in r,!!Object.getOwnPropertyDescriptor(r,'x')].join() })()"
                )
                == "true,false"
            )
            browser.logs.flush()
        events = list(TraceReader(path).events())
        probes = [e for e in events if e.get("route") == "property"]
        assert [(e["kind"], e["member"], e["value"]) for e in probes] == [
            ("has", "x", True),
            ("descriptor", "x", False),
        ]


def test_text_merges_probe_unknown_but_jsonl_keeps_both_events(tmp_path, capfd):
    config = TraceConfig(mode="deep", style="detailed", default_filter=False, events="get")
    script = "const input = document.createElement('input'); document.body.appendChild(input); input.nodeName;"

    jsonl_path = tmp_path / "trace.jsonl"
    with Browser(
        trace=config,
        log=LogConfig(output=jsonl_path, format="jsonl", console=True),
    ) as browser:
        browser.new_page().evaluate(script, filename="unknown.js")
        browser.logs.flush()
    console = capfd.readouterr().err
    events = [event for event in TraceReader(jsonl_path).events() if event["member"] == "nodeName"]
    assert [(event["route"], event["value"]) for event in events] == [
        ("property", {"type": "unknown"}),
        ("rust_service", "INPUT"),
    ]
    assert "HTMLInputElement#" in console
    assert 'nodeName → "INPUT"' in console
    assert "nodeName → <unknown>" not in console

    text_path = tmp_path / "trace.log"
    with Browser(trace=config, log=LogConfig(output=text_path)) as browser:
        browser.new_page().evaluate(script, filename="unknown.js")
    lines = [
        line for line in text_path.read_text(encoding="utf-8").splitlines() if "nodeName" in line
    ]
    assert len(lines) == 1
    assert 'nodeName → "INPUT"' in lines[0]
    assert "<unknown>" not in lines[0]


@pytest.mark.parametrize("style", ["standard", "compact", "detailed"])
def test_assignment_probes_only_in_jsonl(tmp_path, capfd, monkeypatch, style):
    monkeypatch.setenv("NO_COLOR", "1")
    config = TraceConfig(
        mode="deep",
        style=style,
        interfaces=("HTMLInputElement", "Window", "WindowProperties", "Navigator"),
        events=("set", "has", "descriptor"),
        routes="property",
    )
    script = """const input = document.createElement("input");
input.content = "action";
void ("content" in input);
Object.getOwnPropertyDescriptor(input, "content");
Object.getOwnPropertyDescriptor(input, "absent");
void ("absent" in input);
window.testA = 1; void ("testA" in window); Object.getOwnPropertyDescriptor(window, "testA");
navigator.sendBeacon = 1;
for (let i=0; i<3; ++i) document.createElement("input").probeField = i;"""
    path = tmp_path / "probe.jsonl"
    with Browser(trace=config, log=LogConfig(output=path, format="jsonl", console=True)) as browser:
        browser.new_page().evaluate(script, filename="assignment.js")
        browser.logs.flush()
        events = list(TraceReader(path).events())
    console = capfd.readouterr().err
    assert [
        e["kind"] for e in events[:7]
    ] == "set descriptor has has descriptor descriptor has".split()
    assert [e["value"] for e in events[:7]] == ["action", False, False, True, True, False, False]
    assert [(e["interface"], e["kind"]) for e in events[7:13]] == [
        ("Window", "set"),
        ("WindowProperties", "has"),
        ("Window", "descriptor"),
        ("Window", "has"),
        ("Window", "has"),
        ("Window", "descriptor"),
    ]
    assert [e["value"] for e in events[7:13]] == [1, False, False, False, True, True]
    assert [e["value"] for e in events[13:16]] == [1, False, True]
    # V8 can omit HAS when adding the same key to subsequent fresh receivers.
    assert [
        e["kind"] for e in events[16:]
    ] == "set descriptor has set descriptor set descriptor".split()
    assert [e["sequence"] for e in events] == list(range(1, 24))
    assert [(e["sequence"], e["probe_origin"]) for e in events if "probe_origin" in e] == [
        (i, "assignment_resolution") for i in (2, 3, 9, 10, 11, 15, 16, 18, 19, 21, 23)
    ]
    if style != "detailed":
        assert all("line" not in e and "column" not in e for e in events)

    text = tmp_path / "probe.log"
    with Browser(trace=config, log=LogConfig(output=text)) as browser:
        browser.new_page().evaluate(script, filename="assignment.js")
    for output in (console, text.read_text(encoding="utf-8")):
        lines = [line for line in output.splitlines() if re.search(r"\| P\d+:R\d+ \|", line)]
        verbs = [line.split("|")[2 if style == "compact" else 4].strip() for line in lines]
        assert verbs == "SET HAS DESC DESC HAS SET HAS DESC SET SET SET SET".split()
        assert "[assignment-resolution]" not in output
        if style != "detailed":
            continue
        assert "HTMLInputElement#" in lines[0]
        assert 'content = "action" | assignment.js:2:' in lines[0]
        assert "true | assignment.js:3:" in lines[1]
        assert "<present> | assignment.js:4:" in lines[2]
        assert "undefined | assignment.js:5:" in lines[3]
        assert "false | assignment.js:6:" in lines[4]


def test_assignment_with_partial_probe_selection(tmp_path):
    path = tmp_path / "partial.jsonl"
    script = """const a = document.createElement("input");
a.custom = "long value"; void ("custom" in a);"""
    with Browser(log=LogConfig(output=path, format="jsonl")) as browser:
        for events in (("set", "has"), ("has",)):
            config = TraceConfig(
                mode="deep", interfaces="HTMLInputElement", events=events, max_string_length=3
            )
            browser.new_page(trace=config).evaluate(script)
        browser.logs.flush()
    queries = [e for e in TraceReader(path).events() if e["kind"] == "has"]
    assert [(e["value"], e.get("probe_origin")) for e in queries] == [
        (False, "assignment_resolution"),
        (True, None),
        (False, None),
        (True, None),
    ]


@pytest.mark.parametrize("style", ["standard", "compact", "detailed"])
def test_trace_distinguishes_missing_and_undefined_without_repeating_getters(
    tmp_path, capfd, style
):
    path = tmp_path / "lookups.jsonl"
    config = TraceConfig(
        mode="deep",
        style=style,
        default_filter=False,
        interfaces=("Window", "WindowProperties"),
        events="get",
        routes="property",
    )
    with Browser(trace=config, log=LogConfig(output=path, format="jsonl", console=True)) as browser:
        page = browser.new_page()
        result = page.evaluate(
            """(() => {
              window.__pyv8cTraceUndefined = undefined;
              window.__pyv8cTraceGetterCalls = 0;
              Object.defineProperty(window, "__pyv8cTraceGetter", {
                configurable: true,
                get() { window.__pyv8cTraceGetterCalls += 1; return 7; }
              });
              const missing = typeof window.__pyv8cTraceMissing__;
              const undefinedValue = window.__pyv8cTraceUndefined;
              const getterValue = window.__pyv8cTraceGetter;
              return JSON.stringify([missing, undefinedValue === undefined,
                                     getterValue, window.__pyv8cTraceGetterCalls]);
            })()""",
            filename="lookups.js",
        )
        assert result == '["undefined",true,7,1]'
        browser.logs.flush()
    console = capfd.readouterr().err
    events = [
        event
        for event in TraceReader(path).events()
        if event["kind"] == "get"
        and event["member"]
        in {"__pyv8cTraceMissing__", "__pyv8cTraceUndefined", "__pyv8cTraceGetter"}
    ]
    missing = [event for event in events if event["member"] == "__pyv8cTraceMissing__"]
    undefined = [event for event in events if event["member"] == "__pyv8cTraceUndefined"]
    accessor = [event for event in events if event["member"] == "__pyv8cTraceGetter"]
    assert len(missing) == 1 and missing[0]["value"] == {"type": "missing"}
    assert len(undefined) == 1 and undefined[0]["value"] == {"type": "undefined"}
    # Native observation reads only property metadata, so the JS getter still runs once.
    assert len(accessor) == 1 and accessor[0]["value"] == {"type": "unknown"}
    assert "<missing>" in console
    assert "<unknown>" in console


def test_trace_toggle_survives_navigation_and_keeps_generation():
    with TemporaryDirectory() as directory:
        path = Path(directory) / "trace.jsonl"

        async def run():
            async with AsyncBrowser(
                trace=TraceConfig(interfaces="Document", events="get"),
                log=LogConfig(output=path, format="jsonl"),
            ) as browser:
                profile = await browser.new_profile(
                    loader=lambda _: Response(200, b"<!doctype html><title>ok</title>")
                )
                page = await profile.new_page()
                await page.evaluate("document.title", filename="first.js")
                await page.set_trace(False)
                await page.evaluate("document.title", filename="off.js")
                await page.set_trace(True)
                await page.evaluate("document.title", filename="last.js")
                await browser.logs.flush()

        asyncio.run(run())
        events = list(TraceReader(path).events())
        assert [e["script"] for e in events if e["member"] == "title"] == ["first.js", "last.js"]


def test_trace_writer_flushes_published_records_on_normal_close(tmp_path):
    path = tmp_path / "trace.jsonl"
    code = (
        "from pyv8c import Browser,LogConfig; "
        f"b=Browser(trace=True,log=LogConfig(output={str(path)!r},format='jsonl')); "
        "p=b.new_page(); p.evaluate('navigator.language',filename='trace.js'); "
        "b.logs.flush(); b.close()"
    )
    result = subprocess.run([sys.executable, "-c", code], capture_output=True, timeout=30)
    assert result.returncode == 0, result.stderr.decode(errors="replace")
    assert TraceReader(path).report().total == 2
    assert [e["member"] for e in TraceReader(path).events()] == ["navigator", "language"]


def test_trace_requires_logging_before_runtime_start():
    with Browser() as browser:
        page = browser.new_page()
        try:
            page.set_trace(True)
        except RuntimeError as error:
            assert "Browser(trace=True)" in str(error)
        else:
            raise AssertionError(
                "late Trace activation cannot attach a writer to an existing V8 session"
            )


def test_trace_global_read_filters_and_explicit_precedence(tmp_path):
    path = tmp_path / "filter.jsonl"
    code = """(() => {
        const r = new DOMRect(); r.Array = 4; r.猫咪 = 3;
        const n = window.parseInt('5') + r.Array + r.猫咪;
        const ok = 'Array' in window && Object.getOwnPropertyDescriptor(window, 'Array').value === window.Array;
        window.$app = n; void window.eval; void window.Function;
        void screen.width; void navigator.language;
        window.Array = 42; delete window.Array;
        return ok && window.$app;
    })()"""
    with Browser(
        log=LogConfig(output=path, format="jsonl"), trace=TraceConfig(mode="deep", style="detailed")
    ) as browser:
        for filename, config in [
            ("default.js", None),
            ("all.js", TraceConfig(mode="deep", default_filter=False)),
            (
                "custom.js",
                TraceConfig(
                    mode="deep",
                    keep_members=("Window.Array", "Window.parseInt"),
                    exclude_interfaces="Screen",
                    exclude_members=("Window.parse*", "Navigator.lang?age", "DOM*.猫*"),
                ),
            ),
        ]:
            page = browser.new_page(trace=config)
            assert page.evaluate(code, filename=filename) == "12"
            page.close()

    def keys(script):
        return {
            (e["interface"], e["kind"], e["member"])
            for e in TraceReader(path).events(script=script)
        }

    normal, full, custom = map(keys, ("default.js", "all.js", "custom.js"))
    array_reads = {("Window", k, "Array") for k in ("has", "descriptor", "get")}
    assert array_reads <= full and array_reads <= custom and not array_reads & normal
    assert ("Window", "get", "parseInt") in full - normal - custom
    assert {("Window", "get", key) for key in ("eval", "Function", "$app")} <= normal
    assert {
        ("Window", "set", "Array"),
        ("Window", "delete", "Array"),
        ("DOMRect", "get", "Array"),
    } <= normal
    assert {
        ("Navigator", "get", "language"),
        ("Screen", "get", "width"),
        ("DOMRect", "get", "猫咪"),
    } <= normal - custom


def test_trace_large_preview_and_filter_before_key_truncation(tmp_path):
    path = tmp_path / "large.jsonl"
    with Browser(
        log=LogConfig(output=path, format="jsonl"),
        trace=TraceConfig(
            mode="deep", style="detailed", max_string_length=65536, exclude_members="Window.*secret"
        ),
    ) as browser:
        page = browser.new_page()
        page.evaluate(
            "self.large = '测'.repeat(62000); self['x'.repeat(5000)+'secret']='omitted'; self.after=1"
        )
        browser.logs.flush()
        assert browser.logs.stats().last_error is None
    events = {e["member"]: e for e in TraceReader(path).events() if e["kind"] == "set"}
    assert "large" in events and "after" in events
    assert not any(k.startswith("xxx") for k in events)
    assert "测" * 62000 in str(events["large"])


def test_trace_worker_inherits_active_filters(tmp_path):
    path = tmp_path / "worker.jsonl"

    def loader(req):
        return Response(
            200,
            b"self.value = self.parseInt('12'); postMessage(self.value + self.Array.isArray([]))",
            (("content-type", b"application/javascript"),),
        )

    with Browser(
        trace=TraceConfig(mode="deep", keep_members="*.Array"),
        log=LogConfig(output=path, format="jsonl"),
    ) as browser:
        page = browser.new_profile(loader=loader).new_page()
        page.set_content("<body>", url="https://fixture.invalid/")
        for name in ("on", "off", "again"):
            page.set_trace(name != "off")
            page.evaluate(
                f"globalThis.result=0;globalThis.w=new Worker('/{name}.js');w.onmessage=e=>globalThis.result=e.data;void 0"
            )
            page.wait_for("globalThis.result===13", timeout=3)
            page.evaluate("w.terminate()")
    reader = TraceReader(path)
    members = {e["member"] for e in reader.events(script="https://fixture.invalid/on.js")}
    assert {"Array", "value"} <= members and "parseInt" not in members
    assert not list(reader.events(script="https://fixture.invalid/off.js"))
    assert members == {
        e["member"] for e in reader.events(script="https://fixture.invalid/again.js")
    }
