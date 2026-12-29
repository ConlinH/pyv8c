"""Compare installed wheels using isolated, alternating subprocesses.

python src/tests/bench.py --python OLD --python NEW --output pair.json
A single --python captures a baseline without claiming a speedup.
"""

import argparse
import hashlib
import json
import math
import statistics
import subprocess
import sys
from pathlib import Path
from time import perf_counter_ns as clock


def measure(page, source, expected, samples):
    def check(value):
        if value != expected:
            raise RuntimeError(f"{source} returned {value!r}, expected {expected!r}")

    for _ in range(50):
        check(page.evaluate(source))
    times = []
    start = clock()
    for _ in range(samples):
        before = clock()
        result = page.evaluate(source)
        times.append(clock() - before)
        check(result)
    elapsed = clock() - start
    times.sort()
    return {
        "median_us": statistics.median(times) / 1000,
        "p99_us": times[math.ceil(samples * 0.99) - 1] / 1000,
        "operations_s": samples * 1e9 / elapsed,
    }


def run(samples):
    from pyv8c import Browser, NativeError, _pyv8c

    binary = Path(_pyv8c.__file__).resolve()
    with binary.open("rb") as fh:
        digest = hashlib.file_digest(fh, "sha256").hexdigest()
    report = {
        "interpreter": sys.executable,
        "version": sys.version,
        "extension": str(binary),
        "sha256": digest,
    }
    # IDL parsing can occur in either constructor. Keep the end-to-end
    # startup budget comparable even if one host defers it to new_page().
    opened = clock()
    browser = Browser()
    report["browser_init_ms"] = (clock() - opened) / 1e6
    try:
        report["idl"] = browser.idl_version
        first = browser.new_profile()
        start = clock()
        page = first.new_page()
        report["first_page_ms"] = (clock() - start) / 1e6
        report["browser_to_page_ms"] = (clock() - opened) / 1e6
        page.evaluate("globalThis.marker = 17")
        report["browser_to_script_ms"] = (clock() - opened) / 1e6
        second = browser.new_profile()
        start = clock()
        peer = second.new_page()
        report["second_page_ms"] = (clock() - start) / 1e6
        if peer.evaluate("typeof marker") != "undefined":
            raise RuntimeError("profile isolation failed")
        report["evaluate"] = measure(page, "1+1", "2", samples)
        report["property"] = measure(page, "window.self === globalThis", "true", samples)
        start = clock()
        first.close()
        report["profile_close_ms"] = (clock() - start) / 1e6
        try:
            page.evaluate("1+1")
        except NativeError:
            pass
        else:
            raise RuntimeError("closed page was still usable")
        if peer.evaluate("1+1") != "2":
            raise RuntimeError("profile close affected sibling")
        report["profile_isolation"] = True
    finally:
        start = clock()
        browser.close()
        report["browser_close_ms"] = (clock() - start) / 1e6
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--python", type=Path, action="append", help="old first, new second")
    parser.add_argument("--samples", type=int, default=2500)
    parser.add_argument("--rounds", type=int, default=5)
    parser.add_argument("--timeout", type=float, default=60, help="seconds per subprocess")
    parser.add_argument("--output", type=Path)
    parser.add_argument("--worker", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if min(args.samples, args.rounds, args.timeout) <= 0:
        parser.error("sample count, rounds and timeout must be positive")
    if args.worker:
        print(json.dumps(run(args.samples)))
        return
    if not args.python or len(args.python) > 2:
        parser.error("provide one or two --python paths")
    if len(set(args.python)) != len(args.python):
        parser.error("choose two different interpreters for a paired comparison")
    rows = []
    for i in range(args.rounds):
        pair = {}
        for python in args.python[:: 1 if i % 2 == 0 else -1]:
            command = [
                python,
                "-I",
                Path(__file__).resolve(),
                "--worker",
                "--samples",
                str(args.samples),
            ]
            result = subprocess.check_output(command, timeout=args.timeout)
            pair[str(python)] = json.loads(result)
        if len(pair) == 2:
            a, b = pair.values()
            if any(a[k] != b[k] for k in ("idl", "version")):
                raise ValueError("IDL and Python versions must match within a pair")
        rows.append(pair)
    report = json.dumps({"samples": args.samples, "rounds": rows}, indent=2)
    if args.output:
        args.output.parent.mkdir(exist_ok=True, parents=True)
        args.output.write_text(report + "\n", encoding="utf-8")
    else:
        print(report)


if __name__ == "__main__":
    main()
