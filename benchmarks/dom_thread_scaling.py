"""Run with each target interpreter: SCRIPT native_dir round_number."""
import concurrent.futures
import json
import sys
import time
from threading import Barrier

sys.path.insert(0, sys.argv[1])
before = sys._is_gil_enabled()
from _native import dom


class Node:
    _on_tree_inserted = None

    def __init__(self, name, **kwargs):
        self.localName = name
        self.children = []

    def append_child(self, node):
        self.children.append(node)


def workload(case):
    if case == 'fragment':
        html = '<div data-x="1">text</div>' * 64
        classes = {'div': Node}
        def run():
            root = Node('body')
            assert dom.build_fragment(html, 0, [root], None, classes, set(), {}, Node,
                                      Node.__init__, (None, None, None)) == (-1, False, False)
            assert len(root.children) == 64
        return run
    nodes = tuple(range(4096))
    projection = dom.create_attribute_projection((('alpha',), ('beta',)) * 2048, 1)
    def run():
        result = dom.match_attribute_projection(projection, nodes, (('x', '=', 'alpha'),))
        assert len(result) == 2048 and result[-1] == 4094
    return run


for case, operations in [('fragment', 2048), ('projection', 4096)]:
    for workers in (1, 4):
        gate = Barrier(workers + 1)
        def worker():
            run = workload(case)
            for _ in range(5):
                run()
            gate.wait()
            for _ in range(operations // workers):
                run()
        with concurrent.futures.ThreadPoolExecutor(workers) as pool:
            jobs = [pool.submit(worker) for _ in range(workers)]
            while gate.n_waiting != workers:
                for job in jobs:
                    if job.done():
                        job.result()
                time.sleep(.001)
            cpu, wall = time.process_time(), time.perf_counter()
            gate.wait()
            for job in jobs:
                job.result()
            wall = time.perf_counter() - wall
            cpu = time.process_time() - cpu
        assert before == sys._is_gil_enabled()
        print(json.dumps(dict(case=case, workers=workers, gil=before, round=int(sys.argv[2]),
                              operations=operations, seconds=wall, cpu_seconds=cpu,
                              ops_s=operations / wall, cores=cpu / wall)), flush=True)
