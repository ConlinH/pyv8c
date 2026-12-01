"""Measure fresh page visits with coroutines or Browser-owning threads."""

import argparse
import asyncio
import json
import math
import os
import subprocess
import sys
import threading
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from time import perf_counter, process_time
from urllib.parse import urlsplit


CARDS = 96
HTML = (
    '<!doctype html><title>Sales dashboard</title><link rel="icon" href="data:,">'
    '<link rel="stylesheet" href="dashboard.css"><script defer src="dashboard.js"></script>'
    '<header>Sales dashboard</header><main>'
    + ''.join(f'<article data-card="{i}"><h2>Store {i}</h2>'
              '<p>Office supplies, café sales and weekly delivery totals.</p>'
              '<div><b>Sales</b><span>Shipments</span></div></article>' for i in range(CARDS))
    + '</main><canvas width="320" height="160"></canvas>'
)
CSS = """
body { margin: 0; font: 16px Arial, sans-serif }
header { padding: 8px }
main { width: 800px; display: grid; grid-template-columns: repeat(4, 1fr); gap: 4px }
main.updated { width: 640px }
article { min-width: 0; padding: 4px; border: 1px solid #aaa }
article[data-ready] { background-color: #eaeaea }
article h2 { margin: 0; font-size: 18px }
article p { margin: 0; line-height: 20px }
article div { display: flex; justify-content: space-between }
"""
SCRIPT = """
fetch('sales.json').then(response => response.json()).then(data => {
    const cards = document.querySelectorAll('[data-card]');
    for (const card of cards) {
        card.setAttribute('data-ready', '');
        card.querySelector('b').textContent = data.sales[Number(card.dataset.card)];
    }
    globalThis.salesReady = cards.length;
}).catch(error => { globalThis.salesError = String(error); });
"""
RENDER = """(() => {
    const main = document.querySelector('main');
    const cards = main.querySelectorAll('[data-card][data-ready]');
    const before = main.getBoundingClientRect().width;
    main.className = 'updated';
    let widths = 0;
    for (const card of cards) widths += card.getBoundingClientRect().width;
    const canvas = document.querySelector('canvas');
    const ctx = canvas.getContext('2d');
    ctx.fillStyle = 'red';
    ctx.fillRect(0, 0, 4, 4);
    ctx.fillStyle = 'black';
    ctx.font = '18px Arial';
    ctx.fillText('Weekly sales and deliveries', 10, 40);
    return [cards.length, before, main.offsetWidth, widths > 0,
            cards.item(95).querySelector('b').textContent,
            ctx.getImageData(0, 0, 1, 1).data[0],
            canvas.toDataURL('image/png').startsWith('data:image/png;base64,iVBORw0KGgo')];
})()"""
EXPECTED = [CARDS, 800, 640, True, '395', 255, True]
RESPONSES = {
    '/': ('text/html; charset=utf-8', HTML.encode()),
    '/dashboard.css': ('text/css', CSS.encode()),
    '/dashboard.js': ('text/javascript', SCRIPT.encode()),
    '/sales.json': ('application/json', json.dumps({'sales': list(range(300, 300 + CARDS))}).encode()),
}


async def serve():
    async def respond(reader, writer):
        try:
            request = await reader.readuntil(b'\r\n\r\n')
            target = urlsplit(request.split(b' ', 2)[1].decode())
            delay, _, path = target.path.lstrip('/').partition('/')
            if not delay.isdecimal():
                return
            status = '200 OK' if '/' + path in RESPONSES else '404 Not Found'
            kind, body = RESPONSES.get('/' + path, ('text/plain', b'not found'))
            if delay != '0':
                await asyncio.sleep(int(delay) / 1000)
            writer.write((f'HTTP/1.1 {status}\r\nContent-Length: {len(body)}\r\n'
                          f'Content-Type: {kind}\r\nCache-Control: no-store\r\n'
                          'Connection: close\r\n\r\n').encode() + body)
            await writer.drain()
        except (asyncio.IncompleteReadError, ConnectionError):
            pass
        finally:
            writer.close()
            try:
                await writer.wait_closed()
            except ConnectionError:
                pass

    listener = await asyncio.start_server(respond, '127.0.0.1', 0)
    async with listener:
        print(listener.sockets[0].getsockname()[1], flush=True)
        await listener.serve_forever()


def percentile(samples, fraction):
    return sorted(samples)[math.ceil(len(samples) * fraction) - 1]


async def visit(profile, origin, index):
    started = perf_counter()
    page = profile.new_page()
    opened = perf_counter()
    try:
        await page.goto(f'{origin}/?visit={index}', wait_until='load', timeout=30)
        await page.wait_for('globalThis.salesReady || globalThis.salesError', timeout=30)
        ready = perf_counter()
        actual = page.evaluate(RENDER)
        rendered = perf_counter()
        if actual != EXPECTED:
            raise AssertionError(f'{actual!r}, fetch error={page.evaluate("globalThis.salesError")}')
    finally:
        await page.close()
    closed = perf_counter()
    return (closed - started, opened - started, ready - opened, rendered - ready, closed - rendered)


def measure(origin, concurrency, count, profile_mode):
    import psutil
    from pyv8c import pyv8
    from pyv8c.async_api import Browser
    from pyv8c.foundation.logging import logger

    logger.remove()
    process = psutil.Process()
    peak = process.memory_info().private
    base = peak
    stop = threading.Event()
    samples = []
    errors = Counter()
    loop_lag = []
    setup_times = []
    jobs = iter(range(concurrency, count))
    job_lock = threading.Lock()
    per_thread = profile_mode == 'per-thread'
    profile_count = 1 if profile_mode == 'shared' else concurrency

    def sample_memory():
        nonlocal peak
        while not stop.wait(.01):
            peak = max(peak, process.memory_info().private)

    async def sample_loop():
        while True:
            due = perf_counter() + .01
            await asyncio.sleep(.01)
            loop_lag.append(max(0, perf_counter() - due))

    async def work(profile, index):
        while index is not None:
            try:
                samples.append(await visit(profile, origin, index))
            except (Exception, pyv8.JSException) as error:
                with job_lock:
                    errors[f'{type(error).__name__}: {error}'] += 1
            with job_lock:
                index = next(jobs, None)

    wall_start = cpu_start = wall = cpu = 0.0
    monitor = threading.Thread(target=sample_memory)

    def begin():
        nonlocal wall_start, cpu_start
        monitor.start()
        wall_start, cpu_start = perf_counter(), process_time()

    def finish():
        nonlocal wall, cpu, peak
        wall, cpu = perf_counter() - wall_start, process_time() - cpu_start
        stop.set()
        monitor.join()
        peak = max(peak, process.memory_info().private)

    async def run_coroutines():
        async with Browser(cache=False) as browser:
            started = perf_counter()
            profiles = [browser.new_profile() for _ in range(profile_count)]
            setup_times.append(perf_counter() - started)
            await visit(profiles[0], origin, -1)
            heartbeat = asyncio.create_task(sample_loop())
            begin()
            try:
                async with asyncio.TaskGroup() as group:
                    for index in range(concurrency):
                        group.create_task(work(profiles[index % profile_count], index))
            finally:
                finish()
                heartbeat.cancel()
                await asyncio.gather(heartbeat, return_exceptions=True)
            assert all(not profile.pages for profile in profiles)

    def run_threads():
        # Time from the last ready Browser to the last completed page close.
        start = threading.Barrier(concurrency, action=begin, timeout=120)
        end = threading.Barrier(concurrency, action=finish, timeout=120)

        async def owned_browser(index):
            async with Browser(cache=False) as browser:
                started = perf_counter()
                profile = browser.new_profile()
                setup_times.append(perf_counter() - started)
                if index == 0:
                    await visit(profile, origin, -1)
                start.wait()
                heartbeat = asyncio.create_task(sample_loop())
                try:
                    await work(profile, index)
                    end.wait()
                finally:
                    heartbeat.cancel()
                    await asyncio.gather(heartbeat, return_exceptions=True)
                assert not profile.pages

        def worker(index):
            try:
                asyncio.run(owned_browser(index))
            except BaseException:
                start.abort()
                end.abort()
                raise

        with ThreadPoolExecutor(max_workers=concurrency) as pool:
            pending = [pool.submit(worker, index) for index in range(concurrency)]
            for future in pending:
                future.result()

    try:
        if per_thread:
            run_threads()
        else:
            asyncio.run(run_coroutines())
    finally:
        stop.set()
        if monitor.ident is not None:
            monitor.join()

    total, opened, navigation, render, close = zip(*samples) if samples else ((),) * 5

    def milliseconds(values, fraction):
        return 1000 * percentile(values, fraction) if values else None

    return dict(
        pid=os.getpid(), concurrency=concurrency, profiles=profile_count, profile_mode=profile_mode,
        browsers=concurrency if per_thread else 1, visits=count, succeeded=len(total),
        profile_setup_ms=1000 * sum(setup_times),
        errors=errors, pages_s=len(total) / wall,
        p50_ms=milliseconds(total, .50), p95_ms=milliseconds(total, .95),
        open_p50_ms=milliseconds(opened, .50), navigation_p50_ms=milliseconds(navigation, .50),
        render_p50_ms=milliseconds(render, .50), close_p50_ms=milliseconds(close, .50),
        loop_lag_p95_ms=milliseconds(loop_lag, .95),
        cpu_cores=cpu / wall, base_private_mib=base / 2**20, peak_private_mib=peak / 2**20,
        closed_private_mib=process.memory_info().private / 2**20,
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--concurrency', type=int, nargs='+', default=[1, 2, 4, 8, 16, 32])
    parser.add_argument('--delay-ms', type=int, nargs='+', default=[0, 40])
    parser.add_argument('--rounds', type=int, default=3)
    parser.add_argument('--visits', type=int, default=48)
    parser.add_argument('--profile-mode', choices=('shared', 'per-worker', 'per-thread'), default='shared',
                        help='share one Profile, or use one Profile per coroutine or Browser-owning thread')
    parser.add_argument('--serve', action='store_true', help=argparse.SUPPRESS)
    parser.add_argument('--origin', help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.serve:
        asyncio.run(serve())
        return
    if min(args.concurrency) < 1 or args.visits < max(args.concurrency) or args.rounds < 1 or min(args.delay_ms) < 0:
        parser.error('require positive rounds and concurrency, enough visits, and nonnegative delay')
    if args.origin:
        print(json.dumps(measure(args.origin, args.concurrency[0], args.visits, args.profile_mode)))
        return
    command = [sys.executable, '-m', 'benchmarks.async_page_visits']
    with subprocess.Popen([*command, '--serve'], stdout=subprocess.PIPE, text=True) as server:
        try:
            port = int(server.stdout.readline())
            for round_index in range(args.rounds):
                levels = args.concurrency if round_index % 2 == 0 else args.concurrency[::-1]
                delays = args.delay_ms if round_index % 2 == 0 else args.delay_ms[::-1]
                for delay in delays:
                    for level in levels:
                        row = json.loads(subprocess.check_output([
                            *command, '--origin', f'http://127.0.0.1:{port}/{delay}',
                            '--concurrency', str(level), '--visits', str(args.visits),
                            '--profile-mode', args.profile_mode,
                        ], text=True, timeout=180))
                        print(json.dumps(dict(round=round_index + 1, delay_ms=delay, **row)), flush=True)
        finally:
            server.terminate()


if __name__ == '__main__':
    main()
