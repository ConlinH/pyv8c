"""Run Chrome parity tests serially. See tests/chrome/README.md."""

import argparse
import json
import os
import re
import signal
import subprocess
import sys
import traceback
from contextlib import ExitStack, contextmanager, nullcontext
from pathlib import Path
from time import perf_counter
from zipfile import ZipFile

from . import fixture, integration, prototypes, session

ROOT = Path(__file__).resolve().parents[2]
PLAYWRIGHT = ("prototypes", "integration")
RESTART = ("storage", "storage_restore")
FOREGROUND = {"dom", "events", "observers"}
CASES = (
    *PLAYWRIGHT,
    "navigation",
    "content",
    "modules",
    "observers",
    "network",
    "events",
    "dom",
    "forms",
    "performance",
    "form_data",
    "messaging",
    "rendering",
    "shadow_dom",
    *RESTART,
)


def parse_args():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cases", nargs="*", metavar="CASE", help=", ".join(CASES))
    parser.add_argument("--list", action="store_true", help="List available cases and exit")
    parser.add_argument(
        "--isolated",
        action="store_true",
        help="Start fresh Chrome for every capture or standalone case",
    )
    parser.add_argument("--chrome", type=Path, default=os.getenv("PYV8C_CHROME"))
    parser.add_argument("--idl", type=Path, default=os.getenv("PYV8C_IDL"))
    parser.add_argument("--environment", type=Path, help="Override the packaged environment")
    parser.add_argument(
        "--python", type=Path, default=Path(sys.executable), help="Interpreter containing the wheel"
    )
    parser.add_argument("--output", type=Path, default=ROOT / "build/chrome")
    parser.add_argument(
        "--trace-mode",
        choices=("all", "off", "bindings", "deep"),
        default="all",
        help="Integration modes. Deep includes the separate property fixture.",
    )
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument(
        "--capture-only",
        action="store_true",
        help="Save Chrome reference for integration/prototypes",
    )
    mode.add_argument(
        "--reuse-reference",
        action="store_true",
        help="Use a previously captured reference for integration/prototypes",
    )
    args = parser.parse_args()
    if args.list:
        print("\n".join(CASES))
        parser.exit()
    args.cases = args.cases or list(CASES)
    unknown = set(args.cases) - set(CASES)
    if unknown:
        parser.error(f"unknown case: {sorted(unknown)} (see --list)")
    if (args.capture_only or args.reuse_reference) and not set(args.cases) <= set(PLAYWRIGHT):
        parser.error("reference options require explicit integration or prototypes cases")
    if args.idl is None:
        default = (ROOT / "idls/default.txt").read_text(encoding="utf8").strip()
        args.idl = ROOT / f"idls/{default}.zip"
    args.idl = args.idl.resolve(strict=True)
    with ZipFile(args.idl) as archive:
        exposure = json.loads(archive.read("exposure.json"))
    args.version = exposure["chromium_version"]
    realm = next(r for r in exposure["bindings"]["realms"] if r["name"] == "Window")
    args.names = list(realm["interfaces"])
    args.output = args.output.resolve() / args.version
    if not args.reuse_reference:
        if not args.chrome and sys.platform == "darwin":
            args.chrome = Path("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome")
        if not args.chrome:
            args.chrome = (
                ROOT
                / f"build/verification/chrome{args.version.split('.')[0]}/chrome-win64/chrome.exe"
            )
        if not args.chrome.is_file():
            parser.error("specify the matching local Chrome executable with --chrome")
        args.chrome = args.chrome.resolve(strict=True)
        found = fixture.browser_version(args.chrome)
        if args.version not in re.findall(r"\d+\.\d+\.\d+\.\d+", found):
            parser.error(f"expected Chrome {args.version}, got {found}")
    if args.environment:
        args.environment = args.environment.resolve(strict=True)
    args.python = args.python.absolute()
    return args


def worker(args, case, data="", *, controller=None):
    env = dict(os.environ, PYV8C_IDL=str(args.idl), PYV8C_CHROME_VERSION=args.version)
    env.pop("PYV8C_CHROME_SESSION", None)
    if controller:
        env["PYV8C_CHROME_SESSION"] = controller
    if args.chrome:
        env["PYV8C_CHROME"] = str(args.chrome)
    env.pop("PYV8C_ENVIRONMENT", None)
    if args.environment:
        env["PYV8C_ENVIRONMENT"] = str(args.environment)
    with subprocess.Popen(
        [
            str(args.python),
            "-I",
            "-B",
            "-X",
            "utf8",
            str(Path(__file__).with_name("_worker.py")),
            case,
        ],
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        encoding="utf8",
        start_new_session=os.name != "nt",
    ) as proc:
        try:
            stdout, stderr = proc.communicate(data, timeout=60 if case in PLAYWRIGHT else 120)
        except subprocess.TimeoutExpired, KeyboardInterrupt:
            # Terminate only this worker and its private browser process tree.
            if proc.poll() is None:
                if os.name == "nt":
                    subprocess.run(["taskkill", "/T", "/F", "/PID", str(proc.pid)], check=False)
                else:
                    os.killpg(proc.pid, signal.SIGKILL)
                proc.kill()
            raise
        if proc.returncode:
            raise RuntimeError(f"{case} worker exited with {proc.returncode}\n{stderr}")
        if stderr:
            print(stderr, file=sys.stderr, end="")
        return json.loads(stdout)


def save(path, data):
    path.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf8")


def compare_reference(args, references, browser, case, mode, deep):
    standalone = case == "prototypes"
    source = prototypes.reflection(args.names)
    reference = args.output / (
        "prototypes.chrome.json"
        if standalone
        else "deep.chrome.json"
        if deep
        else "integration.chrome.json"
    )
    # In a full run each trace mode sees exactly the same reference capture.
    with nullcontext() if standalone else integration.local_page() as url:
        if args.reuse_reference:
            expected = json.loads(reference.read_text(encoding="utf8"))
        elif reference in references:
            expected = references[reference]
        else:
            with browser() as instance, instance.new_context() as context:
                page = context.new_page()
                expected = (
                    prototypes.capture(page, source)
                    if standalone
                    else integration.probe(page, url, source, deep)
                )
            references[reference] = expected
            save(reference, expected)
        interfaces = expected if standalone else expected["interfaces"]
        if set(interfaces) != set(args.names):
            raise ValueError("Chrome exposure differs from archive")
        if args.capture_only:
            return {"passed": True, "reference": reference.name}
        payload = (
            source
            if standalone
            else json.dumps(dict(url=url, source=source, trace_mode=mode, deep_fixture=deep))
        )
        actual = worker(args, case, payload)
    before, after = (
        (expected, actual) if standalone else (expected["interfaces"], actual["interfaces"])
    )
    diffs = [
        n
        for n in sorted(set(before) | set(after) | set(args.names))
        if n not in before or n not in after or before[n] != after[n]
    ]
    if not standalone:
        diffs.extend(
            k
            for k in sorted((expected.keys() | actual.keys()) - {"interfaces"})
            if k not in expected or k not in actual or expected[k] != actual[k]
        )
    return {
        "passed": expected == actual and not diffs,
        "reference": reference.name,
        "pyv8c": actual,
        "diffs": diffs,
    }


class Captures:
    """Keep one Chrome process for each contiguous group of compatible scenarios."""

    def __init__(self, args):
        self.args = args
        self.resources = ExitStack()
        self.references = {}
        self.playwright = None
        self.controller = None
        direct = set(args.cases).difference(PLAYWRIGHT, RESTART)
        self.share_tabs = not args.isolated and len(direct) > 1
        self.foreground = bool(direct & FOREGROUND)

    def close(self):
        self.playwright = self.controller = None
        self.resources.close()

    @contextmanager
    def browser(self):
        if self.playwright is not None:
            yield self.playwright
            return
        launch = fixture.playwright_browser(self.args.chrome, self.args.version)
        if self.args.isolated:
            with launch as instance:
                yield instance
        else:
            self.playwright = self.resources.enter_context(launch)
            yield self.playwright

    def run(self, case, mode, deep):
        if case in PLAYWRIGHT:
            if self.controller:
                self.close()
            return compare_reference(self.args, self.references, self.browser, case, mode, deep)
        if self.playwright or case in RESTART:
            self.close()
        if case in FOREGROUND and not self.share_tabs:
            # A newly launched window can still be hidden at the first load event.
            with session.standalone(self.args.chrome, foreground=True) as controller:
                return worker(self.args, case, controller=controller)
        if self.share_tabs and case not in RESTART and self.controller is None:
            self.controller = self.resources.enter_context(
                session.standalone(self.args.chrome, foreground=self.foreground)
            )
        return worker(self.args, case, controller=self.controller)


def main():
    start = perf_counter()
    args = parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    modes = ["off", "bindings", "deep"] if args.trace_mode == "all" else [args.trace_mode]
    jobs = []
    for case in dict.fromkeys(args.cases):
        if case == "integration":
            for mode in modes[:1] if args.capture_only else modes:
                jobs.append((f"integration-{mode}", case, mode, False))
            if "deep" in modes:
                jobs.append(("integration-properties", case, "deep", True))
        else:
            jobs.append((case, case, None, False))
    summary = {
        "version": args.version,
        "idl": str(args.idl),
        "chrome": str(args.chrome) if args.chrome else None,
        "python": str(args.python),
        "environment": str(args.environment) if args.environment else None,
        "interfaces": len(args.names),
        "isolated": args.isolated,
        "results": {},
    }
    print(f"Chrome {args.version} · {args.output}", flush=True)
    captures = Captures(args)
    try:
        for label, case, mode, deep in jobs:
            step = perf_counter()
            try:
                report = captures.run(case, mode, deep)
            except Exception:
                # Discard a failed session before running the next independent case.
                report = {"passed": False, "error": traceback.format_exc()}
                try:
                    captures.close()
                except Exception:
                    report["error"] += traceback.format_exc(chain=False)
            filename = f"{label}.json" if not args.capture_only else f"{label}.capture.json"
            save(args.output / filename, report)
            passed = report["passed"]
            duration = round(perf_counter() - step, 3)
            summary["results"][label] = {"passed": passed, "report": filename, "seconds": duration}
            print(
                f"{'PASS' if passed else 'FAIL'} {label} ({duration:.3f}s, {filename})", flush=True
            )
            if not passed:
                print(report.get("error") or str(report["diffs"][:3])[:500], flush=True)
    finally:
        try:
            captures.close()
        except Exception:
            summary["cleanup_error"] = traceback.format_exc()
            print(summary["cleanup_error"], file=sys.stderr)
    summary["seconds"] = round(perf_counter() - start, 3)
    count = sum(item["passed"] for item in summary["results"].values())
    print(f"{count}/{len(jobs)} passed in {summary['seconds']:.3f}s", flush=True)
    summary["passed"] = count == len(jobs) and "cleanup_error" not in summary
    save(args.output / "summary.json", summary)
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
