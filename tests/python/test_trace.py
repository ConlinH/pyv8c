"""Binding events must be passive and remain scoped to the owning page."""

import asyncio
import subprocess
import sys
import time
from pathlib import Path
from tempfile import TemporaryDirectory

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
    assert "web_api.trace" in stderr or "Navigator.language" in stderr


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


def test_trace_writer_drains_published_records_after_host_process_exit(tmp_path):
    path = tmp_path / "trace.jsonl"
    code = (
        "import ctypes, os, sys; "
        "from pyv8c import Browser,LogConfig; "
        f"b=Browser(trace=True,log=LogConfig(output={str(path)!r},format='jsonl')); "
        "p=b.new_page(); p.evaluate('navigator.language',filename='crash.js'); "
        "ctypes.windll.kernel32.TerminateProcess(ctypes.windll.kernel32.GetCurrentProcess(), 0) "
        "if sys.platform == 'win32' else os._exit(0)"
    )
    result = subprocess.run([sys.executable, "-c", code], capture_output=True, timeout=30)
    assert result.returncode == 0, result.stderr.decode(errors="replace")
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline and (
        not path.exists() or TraceReader(path).report().total < 2
    ):
        time.sleep(0.05)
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
