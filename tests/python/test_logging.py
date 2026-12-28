import asyncio
import json
import subprocess
import sys
import time

import pytest

from pyv8c import Browser, LogConfig
from pyv8c.async_api import Browser as AsyncBrowser
from pyv8c.logging import _record


def test_log_record_validation_is_bounded():
    with pytest.raises(ValueError, match="non-finite"):
        _record("event", "", "INFO", {"value": float("nan")})
    fields = []
    fields.append(fields)
    with pytest.raises(ValueError, match="cycles"):
        _record("event", "", "INFO", {"value": fields})
    with pytest.raises(ValueError, match="64 KiB"):
        _record("event", "", "INFO", {"value": "x" * (64 * 1024)})


def test_logging_publish_flush_and_error_fields(tmp_path):
    path = tmp_path / "runtime.log"
    with Browser(log=LogConfig(output=path)) as browser:
        assert browser.logs is not None
        receipt = browser.logs.bind(ok=True).info("test.{}", "published")
        assert receipt.event_id and receipt.publish_sequence == 1
        assert browser.logs.flush() == 1
        stats = browser.logs.stats()
        assert stats.state == "open"
        assert stats.published == stats.written == stats.durable == 1
    text = path.read_text(encoding="utf-8")
    assert "test.published ok=true" in text
    assert " | app | " in text and " | Thread-" in text
    assert ":test_logging_publish_flush_and_error_fields:" in text


def test_relative_log_output_is_resolved_at_configuration_time(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    config = LogConfig(output="session.txt")
    elsewhere = tmp_path / "other"
    elsewhere.mkdir()
    monkeypatch.chdir(elsewhere)
    with Browser(log=config) as browser:
        browser.logs.info("session started")
    assert "session started" in (tmp_path / "session.txt").read_text(encoding="utf-8")
    assert not list(elsewhere.iterdir())


def test_concurrent_publication_matches_file_order(tmp_path):
    from concurrent.futures import ThreadPoolExecutor

    path = tmp_path / "concurrent.jsonl"
    with Browser(log=LogConfig(output=path, format="jsonl")) as browser:
        logs = browser.logs
        with ThreadPoolExecutor(max_workers=4) as pool:
            receipts = list(pool.map(lambda i: logs.write("test", fields={"i": i}), range(500)))
    rows = [json.loads(line) for line in path.read_bytes().splitlines()]
    assert len(rows) == logs.stats().durable == 500
    for seq, row in enumerate(rows, 1):
        assert row["local"] == receipts[row["fields"]["i"]].publish_sequence == seq


def test_broken_console_reports_failure_on_flush_and_close():
    code = """
import sys
from pyv8c import Browser, LogConfig, LogError
browser = Browser(log=LogConfig(console=True))
logs = browser.logs
print("ready", flush=True)
input()
logs.warning("broken pipe")
for action in (logs.flush, browser.close, browser.close):
    try:
        action()
    except LogError as exc:
        assert exc.stage == "console", exc
    else:
        raise AssertionError("unreported stderr error")
assert browser.closed
assert logs.stats().state == "failed" and logs.stats().last_error
"""
    with subprocess.Popen(
        [sys.executable, "-I", "-c", code],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    ) as child:
        try:
            assert child.stdout.readline().strip() == b"ready"
            child.stderr.close()
            child.stdin.write(b"go\n")
            child.stdin.flush()
            assert child.wait(timeout=10) == 0
        finally:
            if child.poll() is None:
                child.kill()


@pytest.mark.parametrize("format", ["loguru", "jsonl"])
def test_writer_flushes_published_batch_on_normal_close(tmp_path, format):
    path = tmp_path / "terminated.log"
    script = """
import sys
from pyv8c import Browser, LogConfig
with Browser(log=LogConfig(output=sys.argv[1], format=sys.argv[2])) as browser:
    for i in range(512):
        receipt = browser.logs.write("before-close", message=f"record-{i:04}", fields={"i": i})
    assert receipt.publish_sequence == 512
    assert browser.logs.flush() == 512
"""
    subprocess.run([sys.executable, "-c", script, str(path), format], check=True, timeout=20)
    deadline = time.monotonic() + 10
    while True:
        text = path.read_text(encoding="utf-8")
        lines = text.splitlines()
        if len(lines) == 512 and text.endswith("\n"):
            break
        assert time.monotonic() < deadline, f"writer only wrote {len(lines)} records"
        time.sleep(0.01)
    if format == "jsonl":
        assert [json.loads(line)["fields"]["i"] for line in lines] == list(range(512))
    else:
        assert all(f"record-{i:04} i={i}" in line for i, line in enumerate(lines))


def test_logging_jsonl_and_async_publication(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    path = tmp_path / "nested" / "runtime.jsonl"

    async def run():
        async with AsyncBrowser(
            log=LogConfig(output="nested/runtime.jsonl", format="jsonl")
        ) as browser:
            assert browser.logs is not None
            task = asyncio.create_task(browser.logs.write("test.async", fields={"ok": 1}))
            receipt = await asyncio.wait_for(task, timeout=5)
            assert receipt.publish_sequence == 1
            assert await browser.logs.flush(timeout=5) == 1
            logs = browser.logs
            assert logs.info("app.started", message="开始加载").publish_sequence == 2
            page = logs.bind(page=2)
            page.success("加载 {} 完成，用时 {ms:.1f} ms", "首页", ms=1.25)
            try:
                raise ValueError("失败")
            except ValueError:
                page.exception("加载失败")
            logs.log("CRITICAL", "结束 {message}", message="测试")

    asyncio.run(run())
    rows = [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines()]
    first, started, success, error, critical = rows
    assert first["name"] == "test.async" and first["fields"] == {"ok": 1}
    assert first["thread"].startswith("Thread-")
    assert "thread" not in first["fields"]
    assert started["name"] == "app.started" and started["message"] == "开始加载"
    assert started["level"] == "INFO" and started["function"] == "run"
    assert success["level"] == "SUCCESS" and success["fields"] == {"page": 2}
    assert success["message"] == "加载 首页 完成，用时 1.2 ms"
    assert error["level"] == "ERROR" and error["function"] == "run"
    assert "Traceback" in error["message"] and "ValueError: 失败" in error["message"]
    assert critical["level"] == "CRITICAL" and critical["fields"] == {}
    assert critical["message"] == "结束 测试"


def test_console_logging_and_jsonl_mirror(tmp_path, monkeypatch):
    with pytest.raises(ValueError, match="output"):
        LogConfig()
    with pytest.raises(ValueError, match="output"):
        LogConfig(output="")
    monkeypatch.delenv("NO_COLOR", raising=False)
    monkeypatch.setenv("FORCE_COLOR", "1")
    path = tmp_path / "mirror.jsonl"
    script = """
import sys
from pyv8c import Browser, LogConfig

with Browser(log=LogConfig(console=True)) as browser:
    logs = browser.logs
    logs.warning("控制台")
    assert logs.flush() == 1
    assert logs.stats().written == 1 and logs.stats().durable == 0

with Browser(log=LogConfig(console=True, output=sys.argv[1], format="jsonl")) as browser:
    logs = browser.logs
    logs.error("双输出")
    assert logs.flush() == 1
    assert logs.stats().durable == 1
assert logs.stats().console_dropped == 0
"""
    result = subprocess.run(
        [sys.executable, "-c", script, str(path)],
        cwd=tmp_path,
        check=True,
        capture_output=True,
        timeout=30,
    )
    text = result.stderr.decode("utf-8")
    assert not result.stdout and "\x1b[33;1mWARNING " in text and "\x1b[31;1mERROR   " in text
    assert text.count("控制台") == text.count("双输出") == 1
    assert json.loads(path.read_bytes())["message"] == "双输出"
    assert list(tmp_path.iterdir()) == [path]


def test_stalled_console_does_not_block_file(tmp_path):
    path = tmp_path / "blocked.jsonl"
    script = """
import sys
from pyv8c import Browser, LogConfig

with Browser(log=LogConfig(console=True, output=sys.argv[1], format="jsonl")) as browser:
    logs = browser.logs
    for i in range(1024):
        logs.write("blocked", message="x"*1024, fields={"i": i})
    assert logs.flush(timeout=5) == 1024
    assert logs.stats().durable == 1024
assert logs.stats().console_dropped > 0
"""
    # Keep the pipe open without reading while the in-process writer drains.
    with subprocess.Popen(
        [sys.executable, "-c", script, str(path)], stderr=subprocess.PIPE
    ) as child:
        try:
            assert child.wait(timeout=15) == 0
        finally:
            if child.poll() is None:
                child.kill()
    rows = [json.loads(line) for line in path.read_bytes().splitlines()]
    assert [row["fields"]["i"] for row in rows] == list(range(1024))
    assert all(row["message"] == "x" * 1024 for row in rows)


@pytest.mark.parametrize("level", ["INFO", "DEBUG", "TRACE"])
def test_framework_logs_follow_browser_context_and_level(tmp_path, level):
    from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
    from threading import Thread

    from pyv8c.network import Response

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            if self.path.startswith("/start"):
                self.send_response(302)
                self.send_header("Location", "/page?token=url-secret")
                self.send_header("Set-Cookie", "session=cookie-secret; Path=/; SameSite=Lax")
                body = b""
            elif self.path.startswith("/page"):
                self.send_response(200)
                self.send_header("Content-Type", "text/html")
                body = b"""<!doctype html><body><script>
                globalThis.done = 0;
                const target = document.createElement('div'); document.body.appendChild(target);
                target.addEventListener('probe', () => {}, {once:true});
                target.dispatchEvent(new Event('probe', {bubbles:true}));
                new MutationObserver(() => done++).observe(target, {attributes:true});
                target.setAttribute('data-a', '1');
                setTimeout(() => done++, 0);
                queueMicrotask(() => {});
                const frame = document.createElement('iframe');
                frame.srcdoc = '<body>child'; document.body.appendChild(frame);
                const worker = new Worker(URL.createObjectURL(new Blob(['postMessage(1)'])));
                worker.onmessage = () => { done++; worker.terminate(); };
                fetch('/data?token=url-secret').then(r=>r.text()).then(()=>done++);
                </script>"""
            else:
                self.send_response(200)
                body = b"data"
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    thread = Thread(target=server.serve_forever)
    thread.start()
    paths = [tmp_path / f"{i}.jsonl" for i in range(2)]
    from concurrent.futures import ThreadPoolExecutor

    def run(index):
        path = paths[index]

        def interceptor(request):
            if request.url.endswith("/hook"):
                return Response(200, b"hook")
            return None

        with Browser(log=LogConfig(output=path, format="jsonl", level=level)) as browser:
            profile = browser.new_profile(interceptor=interceptor)
            page = profile.new_page()
            page.goto(f"http://127.0.0.1:{server.server_port}/start?token=url-secret")
            deadline = time.monotonic() + 5
            while page.evaluate("done >= 4") != "true":
                assert time.monotonic() < deadline
                time.sleep(0.001)
            assert page.request(f"http://127.0.0.1:{server.server_port}/hook").body == b"hook"
            assert page.evaluate("document.cookie") == "session=cookie-secret"
            page.evaluate("document.querySelector('iframe').remove()")
            page.evaluate("document.dispatchEvent(new Event('界'.repeat(10000)))")
            browser.logs.info("case.marker", message="", fields={"index": index})

    try:
        with ThreadPoolExecutor(max_workers=2) as pool:
            list(pool.map(run, range(2)))
    finally:
        server.shutdown()
        server.server_close()
        thread.join()

    runs = []
    for index, path in enumerate(paths):
        text = path.read_text(encoding="utf8")
        assert "url-secret" not in text
        rows = [json.loads(line) for line in text.splitlines()]
        assert len({row["run"] for row in rows}) == 1
        runs.append(rows[0]["run"])
        markers = [row for row in rows if row["name"] == "case.marker"]
        assert [row["fields"]["index"] for row in markers] == [index]
        names = {row["name"] for row in rows}
        assert "web_api.trace" not in names  # log TRACE does not enable API Trace
        if level == "INFO":
            assert names == {"case.marker"}
            continue
        assert {
            "network.request.started",
            "network.request.redirect",
            "network.request.finished",
            "cookie.store.result",
            "navigation.document.committed",
            "document.load.finished",
            "iframe.navigation.started",
            "worker.create.requested",
            "event.dispatch.finished",
            "page.closed",
            "profile.closed",
            "browser.resources.closed",
        } <= names
        network = [row for row in rows if row["name"] == "network.request.started"]
        assert all("request_id" in row["fields"] for row in network)
        cookies = [row for row in rows if row["name"] == "cookie.store.result"]
        assert all("request_id" in row["fields"] for row in cookies)
        assert any(row["fields"].get("value") == "cookie-secret" for row in cookies)
        assert any(row["fields"].get("truncated") for row in rows)
        if level == "TRACE":
            assert {
                "event.dispatch.started",
                "network.response.headers",
                "network.hook.finished",
                "worker.owner.started",
                "timer.scheduled",
                "task.selected",
                "mutation_observer.batch",
                "event.listener.invoke",
            } <= names
        else:
            assert not any(row["level"] == "TRACE" for row in rows)
            assert "event.dispatch.started" not in names
    assert runs[0] != runs[1]


def test_log_cancelled_navigation_and_late_loader_result(tmp_path):
    from concurrent.futures import ThreadPoolExecutor
    from threading import Event

    from pyv8c import NativeError, Response

    entered, release = Event(), Event()
    path = tmp_path / "cancel.jsonl"

    def loader(_):
        entered.set()
        assert release.wait(5)
        return Response(200, b"late")

    with Browser(log=LogConfig(output=path, format="jsonl", level="DEBUG")) as browser:
        profile = browser.new_profile(loader=loader)
        page = profile.new_page()
        with ThreadPoolExecutor(max_workers=1) as pool:
            pending = pool.submit(page.goto, "https://fixture.invalid/late")
            try:
                assert entered.wait(3)
                profile.close()
                with pytest.raises(NativeError):
                    pending.result(timeout=3)
            finally:
                release.set()
        deadline = time.monotonic() + 5
        while True:
            browser.logs.flush()
            if b"network.hook.late_result_discarded" in path.read_bytes():
                break
            assert time.monotonic() < deadline
            time.sleep(0.005)
    rows = [json.loads(line) for line in path.read_bytes().splitlines()]
    assert sum(r["name"] == "network.hook.late_result_discarded" for r in rows) == 1
    failures = [r["fields"] for r in rows if r["name"] == "network.operation.failed"]
    assert len(failures) == 1
    assert failures[0]["closed"] or failures[0]["cancelled"]
    assert not failures[0]["timed_out"]
    assert not any(r["name"] == "network.request.cancelled" for r in rows)
