"""Crossing into V8 runs without the GIL, and callbacks take it back."""

import sys
import threading
import time

from pyv8c import pyv8


class Window:
    pass


def run_javascript_for(context, milliseconds, timeout=5.0):
    return context.exec_js(
        "var t = Date.now(); while (Date.now() - t < %d) {} 'done'" % milliseconds,
        timeout=timeout,
    )


def test_the_execution_window_releases_the_gil():
    context = pyv8.Context(Window())
    previous = sys.getswitchinterval()
    # With no preemption for the length of the test, a thread that makes progress
    # while JavaScript runs can only have done so because the window gave the GIL
    # up: the interpreter itself would not have taken it away.
    sys.setswitchinterval(5.0)
    try:
        release = threading.Event()
        observed = []

        def worker():
            release.wait(2.0)
            observed.append(time.monotonic())

        thread = threading.Thread(target=worker, daemon=True)
        thread.start()
        time.sleep(0.05)
        release.set()
        started = time.monotonic()
        assert run_javascript_for(context, 400) == "done"
        elapsed = time.monotonic() - started
        thread.join(2.0)
        assert observed, "the other thread never ran at all"
        assert observed[0] < started + elapsed, (
            "the other thread only ran after JavaScript finished: the window kept the GIL"
        )
    finally:
        sys.setswitchinterval(previous)
        context.close()


def test_a_callback_gets_the_gil_back():
    context = pyv8.Context(Window())
    seen = []

    def ping(value):
        seen.append(threading.get_ident())
        return value

    context.expose(ping=ping)
    try:
        assert context.exec_js("ping(7)") == 7
        assert seen == [threading.get_ident()]
    finally:
        context.close()


def test_two_isolates_run_on_two_threads_at_the_same_time():
    first = pyv8.Isolate()
    second = pyv8.Isolate()
    first_context = first.context(Window)
    second_context = second.context(Window)
    results = {}

    def run(name, context):
        results[name] = run_javascript_for(context, 300)

    try:
        threads = [
            threading.Thread(target=run, args=("first", first_context)),
            threading.Thread(target=run, args=("second", second_context)),
        ]
        started = time.monotonic()
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join(5.0)
        elapsed = time.monotonic() - started
        assert results == {"first": "done", "second": "done"}, results
        # Serialised work would take about twice as long.
        assert elapsed < 0.55, elapsed
    finally:
        first_context.close()
        second_context.close()
        first.close()
        second.close()

def test_concurrent_first_isolate_free_threaded():
    import subprocess
    import sysconfig
    import textwrap

    import pytest

    if not sysconfig.get_config_var("Py_GIL_DISABLED"):
        pytest.skip("requires a free-threaded interpreter")

    # The singleton V8 platform must be cold when the threads meet.
    program = textwrap.dedent("""
        import asyncio
        import sys
        import threading
        from concurrent.futures import ThreadPoolExecutor
        from pyv8c import pyv8
        from pyv8c.async_api import Browser

        assert not sys._is_gil_enabled()
        gate = threading.Barrier(4)
        def run(_):
            gate.wait()
            for _ in range(12):
                isolate = pyv8.Isolate(thread_bound=True)
                isolate.close()

        with ThreadPoolExecutor(4) as pool:
            list(pool.map(run, range(4)))

        async def visit():
            async with Browser() as browser:
                page = browser.new_profile().new_page()
                await page.set_content('<b>free-threaded</b>')
                assert page.evaluate("document.querySelector('b').textContent") == 'free-threaded'
                assert page.evaluate("document.createElement('canvas').getContext('2d').measureText('office').width") > 0

        asyncio.run(visit())
        assert not sys._is_gil_enabled()
    """)
    subprocess.run([sys.executable, "-E", "-X", "faulthandler", "-c", program],
                   timeout=30, check=True)
