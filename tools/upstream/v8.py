"""Build a monolithic V8 matching the engine's CMake import contract."""

import os
import platform
import re
import subprocess
import sys
import tempfile
from contextlib import ExitStack, contextmanager
from pathlib import Path

from tools.idl.extract import read_v8_version

from .depot import REPO, generate, run

DEFAULT = "15.4.68"
URL = "https://chromium.googlesource.com/v8/v8.git"
VERSION = re.compile(r"\d+\.\d+\.\d+(?:\.\d+)?")
GROUP = 2
SOLUTION = "v8"
CACHE = "v8-sdk"
PATCHES = Path(__file__).with_name("patches")


def cpu():
    machine = platform.machine().lower()
    if machine in ("amd64", "x86_64"):
        return "x64"
    if sys.platform == "darwin" and machine == "arm64":
        return "arm64"
    raise ValueError(f"Unsupported target {machine}")


def output(src):
    return src / "out" / f"pyv8-{cpu()}.release"


def verify_source(src, version):
    actual = read_v8_version(src)
    if actual != (version + ".0" if version.count(".") == 2 else version):
        raise ValueError(f"{src} contains V8 {actual}, expected {version}")


@contextmanager
def temporary_patch(src, patch):
    # An existing developer checkout may already contain this exact patch.
    command = ["git", "apply", "--whitespace=nowarn"]
    check = subprocess.run([*command, "--check", patch], cwd=src, capture_output=True)
    if check.returncode:
        reverse = subprocess.run(
            [*command, "--reverse", "--check", patch], cwd=src, capture_output=True
        )
        if reverse.returncode:
            raise ValueError(
                f"{patch.name} does not match {src}: {check.stderr.decode(errors='replace')}"
            )
        yield
        return
    files = re.findall(r"^\+\+\+ b/([^\n]+)$", patch.read_text("utf-8"), re.M)
    originals = {src / name: (src / name).read_bytes() for name in files}
    try:
        run(*command, patch, cwd=src)
        if not originals or any(p.read_bytes() == data for p, data in originals.items()):
            raise ValueError(f"Incomplete patch: {patch.name}")
        yield
    finally:
        for path, data in originals.items():
            path.write_bytes(data)


def build(src, out, depot, env, jobs, version):
    args = [
        "is_component_build=false",
        "is_debug=false",
        "symbol_level=0",
        f'target_cpu="{cpu()}"',
        "treat_warnings_as_errors=false",
        "use_custom_libcxx=false",
        "v8_enable_i18n_support=true",
        "v8_enable_pointer_compression=false",
        "v8_enable_sandbox=false",
        "v8_enable_temporal_support=true",
        "v8_monolithic=true",
        "v8_use_external_startup_data=false",
    ]
    if sys.platform == "linux":
        args.extend(["v8_monolithic_for_shared_library=true", "use_sysroot=false"])
    with ExitStack() as stack:
        if os.name == "nt" and version in (DEFAULT, DEFAULT + ".0"):
            stack.enter_context(temporary_patch(src, PATCHES / "v8-15.4.68-win.patch"))
        stack.enter_context(temporary_patch(src, PATCHES / "icu-thread-datetime.patch"))
        generate(src, out, depot, env, args, jobs, "v8_monolith")


def check(src, out):
    # Reuse the consumer's checks for flags, cppgc, Rust rlibs, ICU and builtins.
    with tempfile.TemporaryDirectory() as tmp:
        cmake = (REPO / "src/cmake/v8.cmake").as_posix()
        Path(tmp, "CMakeLists.txt").write_text(
            "cmake_minimum_required(VERSION 3.22)\nproject(CheckV8 LANGUAGES NONE)\n"
            f'include("{cmake}")\n',
            encoding="utf-8",
        )
        run(
            "cmake",
            "-G",
            "Ninja",
            "-S",
            tmp,
            "-B",
            Path(tmp) / "out",
            f"-DV8_ROOT={src}",
            f"-DV8_OUT={out}",
        )
    print(f"V8 SDK: {src}\nGN output: {out}")
