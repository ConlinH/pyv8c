"""Compare disabled, JSONL, Loguru and deep Trace overhead using the current public API."""

import argparse
import concurrent.futures as futures
import json
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

if sys.platform == "win32":
    import ctypes
    from ctypes import wintypes
else:
    import resource

from pyv8c import Browser, LogConfig, TraceConfig

ITERATIONS = 1024
ROUNDS = 12


if sys.platform == "win32":

    class _ProcessMemoryCounters(ctypes.Structure):
        _fields_ = [
            ("cb", ctypes.c_uint32),
            ("page_faults", ctypes.c_uint32),
            *[
                (name, ctypes.c_size_t)
                for name in (
                    "peak_working_set",
                    "working_set",
                    "peak_paged_pool",
                    "paged_pool",
                    "peak_nonpaged_pool",
                    "nonpaged_pool",
                    "pagefile_usage",
                    "peak_pagefile_usage",
                    "private_usage",
                )
            ],
        ]

    def _memory_usage():
        counters = _ProcessMemoryCounters()
        counters.cb = ctypes.sizeof(counters)
        kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
        psapi = ctypes.WinDLL("psapi", use_last_error=True)
        kernel32.GetCurrentProcess.restype = wintypes.HANDLE
        get_info = psapi.GetProcessMemoryInfo
        get_info.argtypes = [
            wintypes.HANDLE,
            ctypes.POINTER(_ProcessMemoryCounters),
            wintypes.DWORD,
        ]
        get_info.restype = wintypes.BOOL
        if not get_info(kernel32.GetCurrentProcess(), ctypes.byref(counters), counters.cb):
            raise ctypes.WinError(ctypes.get_last_error())
        return counters.private_usage, counters.peak_pagefile_usage
else:

    def _memory_usage():
        rss = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
        # macOS reports ru_maxrss in bytes; Linux reports KiB.
        if sys.platform != "darwin":
            rss *= 1024
        return rss, rss


def run(pages, mode, directory):
    output = (
        None
        if mode in ("off", "console")
        else Path(directory) / (f"{pages}-{mode}." + ("jsonl" if mode == "jsonl" else "log"))
    )
    trace = (
        False
        if mode == "off"
        else TraceConfig(
            mode="deep" if mode == "deep" else "bindings",
            interfaces="DOMRect" if mode == "filtered" else (),
        )
    )
    log = (
        None
        if mode == "console"
        else LogConfig(
            output=output,
            format="jsonl" if output and output.suffix == ".jsonl" else "loguru",
            console=False,
        )
        if output
        else (LogConfig(console=True) if trace else None)
    )
    with Browser(trace=trace, log=log) as browser:
        current = [browser.new_page() for _ in range(pages)]
        script = f"(()=>{{let n=0;const r=new DOMRect(1);for(let i=0;i<{ITERATIONS};i++)n+=r.x;return n}})()"

        def once(page):
            start = time.perf_counter_ns()
            assert page.evaluate(script, filename="bench.js") == str(ITERATIONS)
            return (time.perf_counter_ns() - start) / 1e6

        for _ in range(2):
            with futures.ThreadPoolExecutor(pages) as pool:
                list(pool.map(once, current))
        samples = []
        cpu = time.process_time()
        start = time.perf_counter()
        with futures.ThreadPoolExecutor(pages) as pool:
            for _ in range(ROUNDS):
                samples.extend(pool.map(once, current))
        if browser.logs:
            browser.logs.flush()
        private_bytes, peak_private_bytes = _memory_usage()
        wall = time.perf_counter() - start
        cpu_ms = (time.process_time() - cpu) * 1000 / (ROUNDS * pages)
        return {
            "pages": pages,
            "mode": mode,
            "property_reads_per_second": round(ITERATIONS * ROUNDS * pages / wall),
            "median_evaluate_ms": round(statistics.median(samples), 3),
            "p95_evaluate_ms": round(sorted(samples)[int(0.95 * len(samples)) - 1], 3),
            "cpu_ms_per_evaluate": round(cpu_ms, 2),
            "private_bytes": private_bytes,
            "peak_pagefile_bytes": peak_private_bytes,
            "log_stats": None if not browser.logs else browser.logs.stats().published,
        }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--case", nargs=2, metavar=("PAGES", "MODE"))
    parser.add_argument("--directory", type=Path)
    args = parser.parse_args()
    if args.case:
        if args.directory is None:
            parser.error("--case requires --directory")
        print(json.dumps(run(int(args.case[0]), args.case[1], args.directory)))
    else:
        with tempfile.TemporaryDirectory() as directory:
            results = []
            for pages in (1, 4):
                for mode in ("off", "console", "loguru", "jsonl", "filtered", "deep"):
                    result = subprocess.run(
                        [
                            sys.executable,
                            __file__,
                            "--case",
                            str(pages),
                            mode,
                            "--directory",
                            directory,
                        ],
                        check=True,
                        stdout=subprocess.PIPE,
                        encoding="utf-8",
                        stderr=subprocess.DEVNULL,
                    )
                    results.append(json.loads(result.stdout))
            print(json.dumps(results, indent=2))
