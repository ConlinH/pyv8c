"""Profile the ready-page RENDER call: python -m benchmarks.profile_render."""
import asyncio
import json
import subprocess
import sys
import threading
from collections import Counter
from time import perf_counter_ns as clock, thread_time_ns as cpu

from benchmarks.async_page_visits import RENDER


def probe(origin, threads, style):
    from benchmarks import profile_execution as bench
    from pyv8c.async_api import Browser
    from pyv8c.foundation.logging import logger
    from pyv8c.platform.page import Page
    from pyv8c.web.dom.layout import DocumentLayout
    layout_module = sys.modules[DocumentLayout.__module__]

    logger.remove()
    assert not sys._is_gil_enabled()
    pending, samples, state = {}, [], threading.local()
    visit, evaluate, execute = bench.visit, Page.evaluate, Page._evaluate_data

    async def measured_visit(profile, origin, index):
        # measure() waits for all eight warmups before starting timed visits.
        if index >= 0:
            enabled.set()
        return await visit(profile, origin, index)

    enabled = threading.Event()
    def outer(page, script, *args, **kwargs):
        if script != RENDER or not enabled.is_set():
            return evaluate(page, script, *args, **kwargs)
        row = pending[page] = Counter()
        row['caller'] = threading.get_ident()
        row['start'] = clock()
        try:
            result = evaluate(page, script, *args, **kwargs)
            row['total'] = clock() - row.pop('start')
            samples.append(dict(row))
            return result
        finally:
            del pending[page]

    def inner(page, script, filename):
        row = pending.get(page) if script == RENDER else None
        if row is None:
            return execute(page, script, filename)
        start, ticks = clock(), cpu()
        row['entry'] = start - row['start']
        row['same_thread'] = int(row.pop('caller') == threading.get_ident())
        state.row = row
        try:
            return execute(page, script, filename)
        finally:
            row['owner_cpu'] = cpu() - ticks
            row['owner'] = clock() - start
            state.row = None

    initialize, capture = DocumentLayout.__init__, DocumentLayout.capture
    class Engine:
        def __init__(self):
            self.engine = engine_type(profile=True)

        def solve(self, *args):
            start = clock()
            result = self.engine.solve(*args)
            row = getattr(state, 'row', None)
            if row is not None:
                phase = 'cold' if args[-1] else 'update'
                row[phase + '_solve'] += clock() - start
                row[phase + '_rows'] += len(args[2])
                for name, value in zip(('convert', 'layout', 'text', 'geometry'), self.engine.last_solve_ns):
                    row[phase + '_' + name] += value
            return result

    engine_type = type(DocumentLayout().engine)
    def init(self):
        initialize(self)
        self.engine = Engine()

    def timed_capture(self, *args, **kwargs):
        row = getattr(state, 'row', None)
        if row is None:
            return capture(self, *args, **kwargs)
        phase = 'update' if self.version else 'cold'
        start = clock()
        result = capture(self, *args, **kwargs)
        row[phase] += clock() - start
        row[phase + '_calls'] += 1
        return result

    if style in (2, 3):
        if style == 3:
            from benchmarks.profile_cascade import install
            from pyv8c.web.css import cascade as cascade_module
            install(cascade_module, state)
        record = DocumentLayout._record
        def timed_record(self, *args):
            row = getattr(state, 'row', None)
            if self.version or row is None:
                return record(self, *args)
            state.record = row
            start = clock()
            try:
                return record(self, *args)
            finally:
                row['record'] += clock() - start
                row['record_calls'] += 1
                state.record = None

        def stage(fn, name):
            def timed(*args):
                row = getattr(state, 'record', None)
                if row is None:
                    return fn(*args)
                key = ('hit' if args[0] in args[2] else 'miss') if name == 'style' else name
                start = clock()
                result = fn(*args)
                row[key] += clock() - start
                row[key + '_calls'] += 1
                return result
            return timed
        DocumentLayout._record = timed_record
        DocumentLayout._fonts = stage(DocumentLayout._fonts, 'fonts')
        layout_module._style_of = stage(layout_module._style_of, 'style')
        layout_module._layout_properties = stage(layout_module._layout_properties, 'properties')
    elif style:
        style_of = layout_module._style_of
        def timed_style(*args):
            row = getattr(state, 'row', None)
            if row is None:
                return style_of(*args)
            start = clock()
            result = style_of(*args)
            row['style'] += clock() - start
            row['style_calls'] += 1
            return result
        layout_module._style_of = timed_style
    bench.visit, Page.evaluate, Page._evaluate_data = measured_visit, outer, inner
    DocumentLayout.__init__, DocumentLayout.capture = init, timed_capture

    async def run():
        async with Browser(cache=False, execution_threads=threads) as browser:
            return await bench.measure(browser, origin, 8, 24, seconds=12)
    summary = asyncio.run(run())
    assert len(samples) == summary['succeeded'] and not pending
    return dict(threads=threads, style=style, visits=len(samples), samples=samples)


if __name__ == '__main__':
    if len(sys.argv) > 1:
        print(json.dumps(probe(sys.argv[1], int(sys.argv[2]), int(sys.argv[3]))))
    else:
        server = subprocess.Popen([sys.executable, '-m', 'benchmarks.async_page_visits', '--serve'],
                                  stdout=subprocess.PIPE, text=True)
        try:
            url = f'http://127.0.0.1:{int(server.stdout.readline())}/0'
            for mode, counts in ((0, (0, 4, 8, 8, 4, 0)), (1, (4, 8))):
                for n in counts:
                    data = subprocess.check_output([sys.executable, '-m', 'benchmarks.profile_render',
                                                    url, str(n), str(mode)], timeout=120, text=True)
                    print(data.strip(), flush=True)
        finally:
            server.terminate()
            server.wait(timeout=10)
