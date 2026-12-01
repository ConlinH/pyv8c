"""One Browser, independent Profile owners, identical timed page visits."""
import asyncio
import itertools
import threading
from concurrent.futures import Future
from time import perf_counter, process_time

from benchmarks.async_page_visits import visit, percentile


async def measure(browser, origin, concurrency, visits, *, seconds=None):
    lock = threading.Lock()
    pending = itertools.count(concurrency) if seconds else iter(range(concurrency, visits))
    start, finish = Future(), Future()
    arrived = itertools.count(1)
    completed = itertools.count(1)

    async def worker(profile, index):
        cold = (await visit(profile, origin, -1-index))[0]
        with lock:
            if next(arrived) == concurrency:
                start.set_result((perf_counter(), process_time()))
        await asyncio.shield(asyncio.wrap_future(start))
        times = []
        while index is not None:
            times.append(await visit(profile, origin, index))
            with lock:
                index = (None if seconds and perf_counter() >= start.result()[0] + seconds
                         else next(pending, None))
        assert not profile.pages
        with lock:
            if next(completed) == concurrency:
                finish.set_result((perf_counter(), process_time()))
        await asyncio.shield(asyncio.wrap_future(finish))
        return cold, times

    async with asyncio.TaskGroup() as group:
        tasks = [group.create_task(browser.run_profile(lambda p, i=i: worker(p, i)))
                 for i in range(concurrency)]
    samples = [sample for task in tasks for sample in task.result()[1]]
    assert seconds or len(samples) == visits
    begin, cpu_begin = start.result()
    end, cpu_end = finish.result()
    stages = dict(zip(('total', 'open', 'navigation', 'render', 'close'), zip(*samples)))
    return dict(pages_s=len(samples)/(end-begin), cpu_cores=(cpu_end-cpu_begin)/(end-begin),
                wall_s=end-begin, cpu_ms_page=1000*(cpu_end-cpu_begin)/len(samples),
                first_visit_ms=[1000*t.result()[0] for t in tasks],
                stage_p50_ms={k:1000*percentile(v,.5) for k,v in stages.items()},
                p95_ms=1000*percentile(stages['total'], .95), succeeded=len(samples))
