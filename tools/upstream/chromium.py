"""Generate the Blink V8 bindings used by tools.idl.build."""

import re
import subprocess

from tools.idl.extract import (
    DEFAULT_CHROMIUM_VERSION,
    ninja_manifest_digest,
    read_chromium_version,
    read_v8_version,
)

from .depot import generate, run

DEFAULT = DEFAULT_CHROMIUM_VERSION
URL = "https://chromium.googlesource.com/chromium/src.git"
VERSION = re.compile(r"\d+\.\d+\.\d+\.\d+")
GROUP = 1
SOLUTION = "src"
CACHE = "chromium"


def output(src):
    return src / "out/Bindings"


def verify_source(src, version):
    actual = read_chromium_version(src)
    if actual != version:
        raise ValueError(f"{src} contains Chromium {actual}, expected {version}")


def build(src, out, depot, env, jobs, version, *extra_targets):
    if (out / "source-manifest.json").exists() or (out / "web_idl_database.pickle").exists():
        raise ValueError(
            f"Choose a separate Ninja directory, {out} contains a standalone IDL database"
        )
    if (out / "build.ninja").exists():
        ninja_manifest_digest(out / "toolchain.ninja", version)
    # A checkout switched without gclient sync can still contain another release's V8.
    deps = (src / "DEPS").read_text("utf-8")
    pin = re.search(r"""['"]v8_revision['"]\s*:\s*['"]([0-9a-f]{40})['"]""", deps)
    if pin and (src / "v8/.git").exists():
        actual = run("git", "rev-parse", "HEAD", cwd=src / "v8", capture=True).strip()
        if actual != pin[1]:
            raise ValueError(
                f"V8 checkout {actual} differs from DEPS {pin[1]}. Sync a clean workspace first."
            )
    args = [
        "is_debug=false",
        "is_component_build=false",
        "symbol_level=0",
        "blink_symbol_level=0",
        "use_remoteexec=false",
        "use_siso=false",
    ]
    targets = dict.fromkeys(("generate_bindings_all", *extra_targets))
    generate(src, out, depot, env, args, jobs, *targets)


def check(src, out):
    version = read_chromium_version(src)
    bindings = out / "gen/third_party/blink/renderer/bindings"
    if (out / "source-manifest.json").exists() or (out / "web_idl_database.pickle").exists():
        database = out / "web_idl_database.pickle"
        if not (out / "source-manifest.json").is_file():
            raise ValueError(f"Missing source-manifest.json under {out}")
    else:
        database = bindings / "web_idl_database.pickle"
        ninja_manifest_digest(out / "toolchain.ninja", version)
    for path in [
        database,
        bindings / "core/v8/v8_window.cc",
        bindings / "modules/v8/v8_webgl_rendering_context.cc",
    ]:
        if not path.is_file() or not path.stat().st_size:
            raise ValueError(f"Missing Blink output: {path}")
    print(f"Blink bindings: {out}")
    print(
        subprocess.list2cmdline(
            [
                "python",
                "-m",
                "tools.idl.build",
                "--chromium-version",
                version,
                "--v8-version",
                read_v8_version(src / "v8"),
                "--chromium-root",
                str(src),
                "--chromium-out",
                str(out),
            ]
        )
    )
