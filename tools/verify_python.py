"""用同一个本地 wheel 在独立的常规 CPython 3.11+ venv 中验证公开 API。"""

import argparse
import hashlib
import json
import os
import subprocess
import sys
import sysconfig
import tempfile
import time
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


ENGINE_LIB = (
    "pyv8c_engine.dll"
    if sys.platform == "win32"
    else "libpyv8c_engine.dylib"
    if sys.platform == "darwin"
    else "libpyv8c_engine.so"
)


def _find_extension(package_files):
    if sys.platform == "win32":
        if "_pyv8c.pyd" not in package_files:
            raise ValueError("Missing _pyv8c.pyd in wheel")
        return "_pyv8c.pyd"
    matches = sorted(
        name for name in package_files if name.startswith("_pyv8c") and name.endswith(".so")
    )
    if len(matches) != 1:
        raise ValueError(f"Expected one _pyv8c*.so extension in wheel, got {matches}")
    return matches[0]


def wheel_inputs(path):
    with zipfile.ZipFile(path) as wheel:
        names = [n for n in wheel.namelist() if not n.endswith("/")]
        if len(set(names)) != len(names) or any(
            not n.startswith(("pyv8c/", "pyv8c-")) or ".." in Path(n).parts or "\\" in n
            for n in names
        ):
            raise ValueError("Unexpected package layout")
        binaries = {n for n in names if n.lower().endswith((".pyd", ".dll", ".dylib", ".so"))}
        inputs = {
            n.removeprefix("pyv8c/"): hashlib.sha256(wheel.read(n)).hexdigest()
            for n in names
            if n.startswith("pyv8c/")
        }
        extension = _find_extension(inputs)
        expected = {f"pyv8c/{extension}", f"pyv8c/{ENGINE_LIB}"}
        if binaries != expected:
            raise ValueError(f"Unexpected wheel binaries: {binaries}")
        return inputs


def installed_tests(wheel, sha256, dependencies, report):
    # Load and verify the actual wheel before exposing the visit environment.
    if (
        sys.implementation.name != "cpython"
        or sys.version_info[:2] < (3, 11)
        or digest(wheel) != sha256
    ):
        raise RuntimeError("Unexpected Python version or wheel changed during installation")
    if sysconfig.get_config_var("Py_GIL_DISABLED"):
        raise RuntimeError("abi3 requires standard CPython")
    package = Path(sysconfig.get_path("platlib")).resolve() / "pyv8c"
    if not package.is_relative_to(Path(sys.prefix).resolve()) or sys.prefix == sys.base_prefix:
        raise RuntimeError("Expected an isolated installation")
    inputs = wheel_inputs(wheel)
    for name, expected in inputs.items():
        file = (package / name).resolve(strict=True)
        if not file.is_relative_to(package) or digest(file) != expected:
            raise RuntimeError(f"Installed file differs from wheel: {file}")
    import pyv8c
    from pyv8c import _pyv8c

    extension = Path(_pyv8c.__file__).resolve()
    extension_name = _find_extension(inputs)
    if (
        Path(pyv8c.__file__).resolve() != package / "__init__.py"
        or extension != package / extension_name
    ):
        raise RuntimeError("Unexpected pyv8c import location")
    sys.path.append(str(dependencies))
    import pytest

    if not Path(pytest.__file__).resolve().is_relative_to(dependencies):
        raise RuntimeError("pytest must come from the specified visit environment")
    passed = []

    class Results:
        def pytest_runtest_logreport(self, report):
            if report.when == "call" and report.passed:
                passed.append(report.nodeid)

    code = pytest.main(["-v", "-p", "no:cacheprovider", "tests/python"], plugins=[Results()])
    metadata = dict(
        installed=sys.executable,
        package=str(package),
        version=sys.version,
        python="%d.%d" % sys.version_info[:2],
        extension=str(extension),
        extension_sha256=inputs[extension_name],
        abi=_pyv8c.__name__,
        inputs=inputs,
        sha256=sha256,
        tests=passed,
    )
    report.write_text(json.dumps(metadata), encoding="utf-8")
    if not passed:
        raise RuntimeError("No tests passed")
    return int(code)


def run(interpreter, wheel, sha256, folder, env, entry, use_pip):
    dependencies = Path(
        subprocess.check_output(
            [
                str(interpreter),
                "-I",
                "-c",
                'import sysconfig; print(sysconfig.get_path("purelib"))',
            ],
            env=env,
            text=True,
            timeout=15,
        ).strip()
    ).resolve()
    if not (dependencies / "pytest/__init__.py").is_file():
        raise FileNotFoundError(f"Missing offline pytest: {dependencies}")
    command = [str(interpreter), "-I", "-m", "venv", "--without-pip", str(folder)]
    subprocess.run(command, env=env, check=True, timeout=30)
    installed = folder / ("Scripts/python.exe" if sys.platform == "win32" else "bin/python")
    installer = (
        [str(interpreter), "-I", "-m", "pip", "--python", str(installed), "install"]
        if use_pip
        else ["uv", "pip", "install", "--offline", "--python", str(installed)]
    )
    subprocess.run(
        [*installer, "--no-index", "--no-deps", str(wheel)],
        env=env,
        check=True,
        timeout=45,
    )
    report = folder / "result.json"
    command = [
        str(installed),
        "-I",
        "-B",
        "-X",
        "utf8",
        "-u",
        str(Path(__file__).resolve()),
        "--installed",
        str(wheel),
        sha256,
        str(dependencies),
        str(report),
    ]
    start = time.monotonic()
    process = subprocess.Popen(
        command,
        cwd=ROOT,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    try:
        output, _ = process.communicate(timeout=120)
    except subprocess.TimeoutExpired:
        entry["timeout"] = True
        if sys.platform == "win32":
            cleanup = subprocess.run(
                ["taskkill", "/PID", str(process.pid), "/T", "/F"],
                capture_output=True,
                text=True,
                errors="replace",
                timeout=10,
            )
            entry["cleanup_status"] = cleanup.returncode
            entry["cleanup_output"] = cleanup.stdout + cleanup.stderr
        else:
            process.kill()
            entry["cleanup_status"] = 0
            entry["cleanup_output"] = ""
        entry["output"] = process.communicate(timeout=10)[0]
        raise
    entry.update(returncode=process.returncode, elapsed=time.monotonic() - start, output=output)
    if report.is_file():
        entry.update(json.loads(report.read_text(encoding="utf-8")))
    print(output, flush=True)
    if (
        process.returncode
        or not entry.get("tests")
        or any(
            marker in output
            for marker in (
                "Future exception was never retrieved",
                "Exception ignored",
                "ResourceWarning",
            )
        )
    ):
        raise AssertionError(f"Python API tests failed: {interpreter}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--python", type=Path, action="append", required=True)
    parser.add_argument("--wheel", type=Path, required=True)
    parser.add_argument("--pip", action="store_true", help="Install with pip instead of uv")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    wheel = args.wheel.resolve(strict=True)
    out = args.output.resolve()
    out.parent.mkdir(exist_ok=True, parents=True)
    env = os.environ.copy()
    for key in (
        "PYTHONPATH",
        "PYTHON_GIL",
        "PYV8C_RUNTIME_LIBRARY",
        "PYTEST_PLUGINS",
        "PYTEST_ADDOPTS",
    ):
        env.pop(key, None)
    env.update(PYTEST_DISABLE_PLUGIN_AUTOLOAD="1", UV_CACHE_DIR=str(out.parent / "uv-cache"))
    record = dict(schema=3, passed=False, wheel=str(wheel), sha256=digest(wheel), runs=[])
    try:
        wheel_inputs(wheel)
        paths = ["src/pyv8c", "src/tests/wheel.py", "tests/python"]
        for args_ in (["check", "--no-cache"], ["format", "--check", "--no-cache"]):
            subprocess.run(["ruff", *args_, *paths], cwd=ROOT, env=env, check=True, timeout=30)
        for interpreter in args.python:
            interpreter_path = Path(os.path.abspath(interpreter))
            entry = {"interpreter": str(interpreter_path)}
            record["runs"].append(entry)
            with tempfile.TemporaryDirectory(dir=out.parent, prefix="pytest-") as work:
                run(interpreter_path, wheel, record["sha256"], Path(work), env, entry, args.pip)
        runs = record["runs"]
        if len({r["python"] for r in runs}) != len(runs):
            raise AssertionError("Duplicate CPython minor version")
        if digest(wheel) != record["sha256"] or any(
            r["tests"] != runs[0]["tests"] or r["inputs"] != runs[0]["inputs"] for r in runs
        ):
            raise AssertionError("Tests or wheel files differ between interpreters")
        record["passed"] = True
    except Exception as error:
        record["error"] = str(error)
        raise
    finally:
        out.write_text(json.dumps(record, ensure_ascii=False, indent=2), encoding="utf-8")


if __name__ == "__main__":
    if sys.argv[1:2] == ["--installed"]:
        raise SystemExit(
            installed_tests(Path(sys.argv[2]), sys.argv[3], Path(sys.argv[4]), Path(sys.argv[5]))
        )
    main()
