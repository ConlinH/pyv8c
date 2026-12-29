"""Verify a cached V8 SDK by building and running the production Realm test."""

import argparse
import hashlib
import json
import mmap
import os
import platform
import re
import tempfile
from pathlib import Path

from . import v8
from .depot import run


def digest(path):
    with path.open("rb") as stream:
        with mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as source:
            return hashlib.sha256(source).hexdigest()


def inspect_sdk(root, version):
    v8.verify_source(root, version)
    out = v8.output(root)
    args = (out / "args.gn").read_text("utf-8")
    flags = dict(re.findall(r"^(\w+)\s*=\s*(\S+)", args, re.M))
    if flags.get("target_cpu") != f'"{v8.cpu()}"':
        raise ValueError("V8 target_cpu does not match the current machine")
    manifest = out / "pyv8-build.json"
    stamp = json.loads(manifest.read_bytes()) if manifest.exists() else {}
    if stamp and (stamp["target_cpu"] != v8.cpu() or stamp["version"] != version):
        raise ValueError(f"Inconsistent build stamp: {manifest}")
    library = out / "obj" / ("v8_monolith.lib" if os.name == "nt" else "libv8_monolith.a")
    with (
        library.open("rb") as stream,
        mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as data,
    ):
        marker = data.find(b"pyv8_icu_set_thread_timezone") >= 0
    report = {
        "platform": platform.system(),
        "cpu": v8.cpu(),
        "version": version,
        "gn": flags,
        "monolith_sha256": digest(library),
        "icu_sha256": digest(out / "icudtl.dat"),
        "icu_patch_stamp": stamp.get("icu_datetime_patch_sha256"),
        "icu_timezone_symbol": marker,
    }
    report["cache_key"] = hashlib.sha256(json.dumps(report, sort_keys=True).encode()).hexdigest()
    return report


def verify_realm(root):
    with tempfile.TemporaryDirectory() as tmp:
        run(
            "cmake",
            "-G",
            "Ninja",
            "-S",
            Path(__file__).with_name("probe"),
            "-B",
            tmp,
            "-DCMAKE_BUILD_TYPE=Release",
            f"-DV8_ROOT={root}",
        )
        run("cmake", "--build", tmp, "--parallel", "2")
        run("ctest", "--test-dir", tmp, "--output-on-failure", "--no-tests=error")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("sdk", type=Path)
    parser.add_argument("--version", default=v8.DEFAULT)
    parser.add_argument("--report", type=Path)
    parser.add_argument(
        "--inventory-only", action="store_true", help="Use when the SDK build runs Realm separately"
    )
    args = parser.parse_args()
    root = args.sdk.resolve()
    report = inspect_sdk(root, args.version)
    print(json.dumps(report, indent=2), flush=True)
    if not args.inventory_only:
        verify_realm(root)
        report["realm"] = "passed"
    if args.report:
        args.report.parent.mkdir(parents=True, exist_ok=True)
        args.report.write_text(json.dumps(report, indent=2) + "\n", "utf-8")


if __name__ == "__main__":
    main()
