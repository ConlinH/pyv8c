"""Run Chrome parity tests serially. See tests/chrome/README.md."""

import argparse
import json
import os
import re
import signal
import subprocess
import sys
import traceback
from contextlib import ExitStack, nullcontext
from copy import copy
from pathlib import Path
from time import perf_counter
from zipfile import ZipFile

from . import cdp, fixture, integration, prototypes, session
from .references import SCENARIOS, References

ROOT = Path(__file__).resolve().parents[2]
CASES = tuple(SCENARIOS)
CDP = {name for name, scenario in SCENARIOS.items() if scenario.mode == "cdp"}
RESTART = {name for name, scenario in SCENARIOS.items() if scenario.mode == "restart"}
FOREGROUND = {name for name, scenario in SCENARIOS.items() if scenario.mode == "foreground"}


def parse_args():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cases", nargs="*", metavar="CASE", help=", ".join(CASES))
    level = parser.add_mutually_exclusive_group()
    level.add_argument(
        "--dev", action="store_true", help="One interpreter, selected cases (default: dom)"
    )
    level.add_argument("--check", action="store_true", help="Both interpreters, selected cases")
    level.add_argument(
        "--full", action="store_true", help="Live matrix for all cases and both interpreters"
    )
    parser.add_argument("--refresh", action="store_true", help="Ignore stored observations")
    parser.add_argument("--cache-dir", type=Path, default=ROOT / "build/chrome/references")
    parser.add_argument(
        "--chrome-root",
        type=Path,
        default=os.getenv("PYV8C_CHROME_ROOT", ROOT / "build/verification"),
    )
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
        "--python", type=Path, action="append", help="Interpreter containing the wheel (repeatable)"
    )
    parser.add_argument("--output", type=Path, default=ROOT / "build/chrome/results")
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
    if args.full and (
        args.cases or args.trace_mode != "all" or args.capture_only or args.reuse_reference
    ):
        parser.error("--full requires all cases, all trace modes and live Chrome")
    if args.capture_only and args.isolated:
        parser.error("--capture-only requires a shareable capture")
    if args.reuse_reference and (args.isolated or args.refresh):
        parser.error("--reuse-reference cannot request a fresh browser")
    args.cases = list(dict.fromkeys(args.cases or (["dom"] if args.dev else CASES)))
    args.refresh = args.refresh or args.full or args.capture_only or args.isolated
    args.level = "full" if args.full else "check" if args.check else "dev"
    args.cache_dir = args.cache_dir.resolve()
    unknown = set(args.cases) - set(CASES)
    if unknown:
        parser.error(f"unknown case: {sorted(unknown)} (see --list)")
    if (args.capture_only or args.reuse_reference) and not set(args.cases) <= set(CDP):
        parser.error("reference options require explicit integration or prototypes cases")
    if args.capture_only and args.check:
        parser.error("--check needs actual wheel results")
    args.targets = {} if args.capture_only else interpreters(args)
    if args.full and not args.idl:
        if args.chrome or args.environment:
            parser.error(
                "use --idl for a specific Chrome or environment, or --chrome-root for the matrix"
            )
        archives = sorted((ROOT / "idls").glob("*.zip"))
        if not archives:
            parser.error("no IDL archives found")
    else:
        default = (ROOT / "idls/default.txt").read_text(encoding="utf8").strip()
        archives = [args.idl or ROOT / f"idls/{default}.zip"]
    return [configure(copy(args), path) for path in archives]


def interpreters(args):
    dual = args.check or args.full
    scripts = "Scripts/python.exe" if sys.platform == "win32" else "bin/python"
    paths = args.python or [
        ROOT / "build/runtime-ninja" / f"verify-{abi}" / scripts
        for abi in (("315", "311") if dual else ("315",))
    ]
    if not dual and not args.python and not paths[0].is_file():
        paths = [Path(sys.executable)]
    for path in paths:
        if not path.is_file():
            raise FileNotFoundError(f"Missing wheel interpreter: {path}")
    if not dual and len(paths) == 1:
        return {"host": paths[0].absolute()}
    targets = {}
    for path in paths:
        code = (
            "import sys,sysconfig;"
            "print('%d%d'%sys.version_info[:2] if sys.implementation.name=='cpython' "
            "and not sysconfig.get_config_var('Py_GIL_DISABLED') else 'unsupported')"
        )
        label = subprocess.check_output(
            [str(path), "-I", "-c", code], text=True, timeout=10
        ).strip()
        if label == "unsupported" or label in targets:
            raise ValueError(f"unsupported or duplicate Python version {label}")
        targets[label] = path.absolute()
    if dual and set(targets) != {"315", "311"}:
        raise ValueError("matrix requires CPython 3.15 and 3.11")
    return targets


def configure(args, path):
    args.idl = path.resolve(strict=True)
    with ZipFile(args.idl) as archive:
        exposure = json.loads(archive.read("exposure.json"))
    args.version = exposure["chromium_version"]
    realm = next(r for r in exposure["bindings"]["realms"] if r["name"] == "Window")
    args.names = list(realm["interfaces"])
    args.output = args.output.resolve() / args.version
    if not args.chrome and sys.platform == "darwin":
        args.chrome = Path("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome")
    if not args.chrome:
        args.chrome = (
            args.chrome_root / f"chrome{args.version.split('.')[0]}/chrome-win64/chrome.exe"
        )
    args.chrome = args.chrome.resolve(strict=True)
    found = fixture.browser_version(args.chrome)
    if args.version not in re.findall(r"\d+\.\d+\.\d+\.\d+", found):
        raise ValueError(f"expected Chrome {args.version}, got {found}")
    if args.environment:
        args.environment = args.environment.resolve(strict=True)
    return args


def worker(args, python, case, data, *, controller=None):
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
            str(python),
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
            stdout, stderr = proc.communicate(data, timeout=60 if case in CDP else 120)
        except (subprocess.TimeoutExpired, KeyboardInterrupt):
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


def compare_reference(args, expected, actual, standalone):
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
    return {"passed": expected == actual and not diffs, "pyv8c": actual, "diffs": diffs}


class Captures:
    """Keep only Chrome resources across tasks. Each host is a fresh process."""

    def __init__(self, args):
        self.args = args
        self.resources = ExitStack()
        self.store = References(args)
        self.references = {}
        self.cdp = None
        self.controller = None
        self.preflight = False
        self.foreground = bool(set(args.cases) & FOREGROUND)

    def close(self):
        self.cdp = self.controller = None
        self.resources.close()

    def browser(self):
        if self.cdp is None:
            self.cdp = self.resources.enter_context(
                cdp.browser(self.args.chrome, self.args.version)
            )
        return self.cdp

    def direct(self, case):
        if self.cdp or case in RESTART or self.args.isolated:
            self.close()
        shared = case not in RESTART and (not self.args.isolated or case in FOREGROUND)
        if self.controller is None and (shared or not self.preflight):
            self.controller = self.resources.enter_context(
                session.standalone(self.args.chrome, foreground=self.foreground)
            )
            self.preflight = True
            if not shared:
                self.close()
        return self.controller

    def reflection(self, python, case, mode, deep, reference):
        args = self.args
        standalone = case == "prototypes"
        source = prototypes.reflection(args.names)
        trial = fixture.Trial(reference)
        with nullcontext() if standalone else integration.local_page(trial) as url:
            if reference is None:
                if self.controller or args.isolated:
                    self.close()
                with self.browser().page() as page:
                    expected = (
                        prototypes.capture(page, source)
                        if standalone
                        else integration.probe(page, url, source, deep)
                    )
                reference = {"value": expected, "ports": trial.ports}
            expected = reference["value"]
            interfaces = expected if standalone else expected["interfaces"]
            if set(interfaces) != set(args.names):
                raise ValueError(
                    f"Chrome exposure differs from archive: {sorted(set(args.names) ^ set(interfaces))}"
                )
            if args.capture_only:
                return {"passed": True}, reference
            payload = (
                source
                if standalone
                else json.dumps(dict(url=url, source=source, trace_mode=mode, deep_fixture=deep))
            )
            actual = worker(args, python, case, payload)
            return compare_reference(args, expected, actual, standalone), reference

    def run(self, python, case, mode, deep):
        args = self.args
        name = "integration-properties" if deep else case
        # Only identical trace fixtures share an observation across trace modes.
        cacheable = SCENARIOS[case].cache or args.capture_only or args.reuse_reference
        ref = self.references.get(name)
        origin = "shared"
        if ref is None:
            if cacheable and not args.refresh:
                ref = self.store.read(name)
            if ref is None and args.reuse_reference:
                raise ValueError(f"Missing or stale Chrome reference for {name}")
            origin = "cache" if ref is not None else "live"
        if case in CDP:
            report, ref = self.reflection(python, case, mode, deep, ref)
            report["reference"] = f"{name}.chrome.json"
            if name not in self.references:
                save(args.output / report["reference"], ref["value"])
        else:
            controller = self.direct(case) if ref is None else None
            report = worker(args, python, case, json.dumps(ref), controller=controller)
            if "origin_error" in report and origin == "cache":
                # A different program now owns the port. Capture again, never edit URLs.
                origin = "live-rebind"
                report = worker(args, python, case, "null", controller=self.direct(case))
            if "origin_error" in report:
                raise RuntimeError(report["origin_error"])
            ref = {"value": report["chrome"], "ports": report.pop("ports")}
        if name not in self.references and (
            case in CDP or (ref["value"].get("webdriver") is False and "fatal" not in ref["value"])
        ):
            self.references[name] = ref
            if cacheable and origin.startswith("live") and report["passed"] and not args.isolated:
                self.store.write(name, ref)
        return report, origin


def jobs(args):
    modes = ["off", "bindings", "deep"] if args.trace_mode == "all" else [args.trace_mode]
    for case in args.cases:
        if case != "integration":
            yield case, case, None, False
            continue
        for mode in modes[:1] if args.capture_only else modes:
            yield f"integration-{mode}", case, mode, False
        if "deep" in modes:
            yield "integration-properties", case, "deep", True


def run_suite(args):
    start = perf_counter()
    args.output.mkdir(parents=True, exist_ok=True)
    summary = {
        "version": args.version,
        "level": args.level,
        "idl": str(args.idl),
        "chrome": str(args.chrome),
        "python": {k: str(v) for k, v in args.targets.items()},
        "environment": str(args.environment) if args.environment else None,
        "interfaces": len(args.names),
        "isolated": args.isolated,
        "results": {},
    }
    print(f"Chrome {args.version} · {args.output}", flush=True)
    captures = Captures(args)
    targets = args.targets or {"capture": None}
    try:
        for label, case, mode, deep in jobs(args):
            for abi, python in targets.items():
                step = perf_counter()
                origin = "error"
                try:
                    report, origin = captures.run(python, case, mode, deep)
                except session.StartupError:
                    raise
                except Exception:
                    report = {"passed": False, "error": traceback.format_exc()}
                    try:
                        captures.close()
                    except Exception:
                        report["error"] += traceback.format_exc(chain=False)
                key = f"{abi}/{label}" if len(targets) > 1 else label
                path = args.output / (key + (".capture.json" if args.capture_only else ".json"))
                path.parent.mkdir(parents=True, exist_ok=True)
                save(path, report)
                duration = round(perf_counter() - step, 3)
                summary["results"][key] = dict(
                    passed=report["passed"],
                    reference=origin,
                    report=path.relative_to(args.output).as_posix(),
                    seconds=duration,
                )
                print(
                    f"{'PASS' if report['passed'] else 'FAIL'} {key} ({duration:.3f}s, {origin})",
                    flush=True,
                )
                if not report["passed"]:
                    print(report.get("error") or str(report["diffs"][:3])[:500], flush=True)
    except session.StartupError as error:
        summary["startup_error"] = str(error)
        print(error, file=sys.stderr)
    finally:
        try:
            captures.close()
        except Exception:
            summary["cleanup_error"] = traceback.format_exc()
            print(summary["cleanup_error"], file=sys.stderr)
    summary["seconds"] = round(perf_counter() - start, 3)
    count = sum(item["passed"] for item in summary["results"].values())
    total = len(list(jobs(args))) * len(targets)
    print(f"{count}/{total} passed in {summary['seconds']:.3f}s", flush=True)
    summary["passed"] = (
        count == total and "cleanup_error" not in summary and "startup_error" not in summary
    )
    save(args.output / "summary.json", summary)
    return summary["passed"]


if __name__ == "__main__":
    results = [run_suite(args) for args in parse_args()]
    sys.exit(0 if all(results) else 1)
