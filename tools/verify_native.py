"""Cross-platform native SDK build and verification runner (mirrors tools/verify.ps1)."""

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

from boringssl import find_libclang_dir

REPO = Path(__file__).resolve().parents[1]
SRC = REPO / "src"

if sys.platform == "win32":
    RUNTIME_LIB = "pyv8c_runtime.dll"
    RUNTIME_LINK_SRC = "pyv8c_runtime.dll.lib"
    RUNTIME_LINK_DST = "pyv8c_runtime.lib"
elif sys.platform == "darwin":
    RUNTIME_LIB = "libpyv8c_runtime.dylib"
    RUNTIME_LINK_SRC = None
    RUNTIME_LINK_DST = None
else:
    RUNTIME_LIB = "libpyv8c_runtime.so"
    RUNTIME_LINK_SRC = None
    RUNTIME_LINK_DST = None


def digest(path: Path) -> str:
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def source_manifest() -> list[str]:
    files: list[Path] = []
    for folder in ("abi", "cmake", "cpp", "rust", "tests"):
        for path in (SRC / folder).rglob("*"):
            if (
                not path.is_file()
                or path.suffix == ".pyc"
                or "__pycache__" in path.parts
                or path.name == ".DS_Store"
            ):
                continue
            files.append(path)
    for path in (
        SRC / "CMakeLists.txt",
        SRC / "verify.ps1",
        REPO / "Cargo.toml",
        REPO / "Cargo.lock",
        REPO / "rust-toolchain.toml",
        REPO / "CMakeLists.txt",
        REPO / "tools/isolate_std.cmake",
        REPO / "pyproject.toml",
        REPO / "envs/145.0.7632.162.json",
        REPO / "envs/154.0.8030.0.json",
        REPO / "idls/default.txt",
        REPO / "idls/145.0.7632.162.zip",
        REPO / "idls/154.0.8030.0.zip",
    ):
        files.append(path)
    entries = []
    for path in sorted(files, key=lambda p: str(p.resolve())):
        rel = os.path.relpath(path, SRC).replace(os.sep, "/")
        entries.append(f"{digest(path)} {rel}")
    return entries


def run(cmd, *, env=None, cwd=REPO) -> None:
    subprocess.run([str(c) for c in cmd], env=env, cwd=cwd, check=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--build-directory", type=Path, default=Path("build/runtime-ninja"))
    parser.add_argument("--v8-root", type=Path, default=Path("build/v8-sdk/versions/15.4.68/v8"))
    parser.add_argument("--cargo-directory", type=Path)
    parser.add_argument("--repeat", type=int, default=1)
    parser.add_argument("--standalone", dest="navigation", action="store_false")
    parser.add_argument("--wheel", action="store_true")
    parser.add_argument("--python", type=Path, default=Path(sys.executable))
    parser.add_argument("--verify-python", action="append", type=Path, default=[])
    args = parser.parse_args()
    if not 1 <= args.repeat <= 20:
        parser.error("--repeat must be between 1 and 20")

    v8_root = args.v8_root.resolve(strict=True)
    build_dir = args.build_directory.resolve()
    sdk_dir = build_dir / "sdk"
    cargo_dir = (
        args.cargo_directory.resolve() if args.cargo_directory else build_dir / "python-target"
    )

    manifest = source_manifest()
    run(
        [
            "cmake",
            "-S",
            SRC,
            "-B",
            build_dir,
            "-G",
            "Ninja",
            "-DCMAKE_BUILD_TYPE=Release",
            f"-DV8_ROOT={v8_root}",
            f"-DPYV8C_NAVIGATION={'ON' if args.navigation else 'OFF'}",
        ]
    )
    run(
        [
            "cmake",
            "--build",
            build_dir,
            "--target",
            "pyv8c_bindings",
            "realm_test",
            "bindings_test",
            "pyv8c_engine",
        ]
    )
    if manifest != source_manifest():
        raise RuntimeError("Native sources changed during compilation")
    sdk_dir.mkdir(parents=True, exist_ok=True)
    (sdk_dir / "source.sha256").write_text("\n".join(manifest) + "\n", encoding="utf-8")
    (sdk_dir / "feature.txt").write_text(
        ("navigation" if args.navigation else "standalone") + "\n", encoding="ascii"
    )

    env = os.environ.copy()
    previous_bssl = env.get("BORING_BSSL_PATH")
    env["PYV8C_RUNTIME_SDK"] = str(sdk_dir)
    env["CARGO_TARGET_DIR"] = str(cargo_dir)
    env["CMAKE_GENERATOR"] = "Ninja"

    run(["cargo", "fmt", "--all", "--check"], env=env)
    if args.navigation:
        if not env.get("LIBCLANG_PATH"):
            libclang = find_libclang_dir()
            if libclang:
                env["LIBCLANG_PATH"] = libclang
        env["BORING_BSSL_PATH"] = subprocess.check_output(
            [sys.executable, REPO / "tools/boringssl.py", cargo_dir],
            env=env,
            cwd=REPO,
            text=True,
        ).strip()

    selection = [
        "--offline",
        "--locked",
        "--release",
        "--workspace",
        "--exclude",
        "pyv8c-python",
    ]
    run(["cargo", "clippy", *selection, "--all-targets", "--", "-D", "warnings"], env=env)
    test_env = env.copy()
    if sys.platform == "darwin":
        existing = test_env.get("DYLD_FALLBACK_LIBRARY_PATH", "")
        test_env["DYLD_FALLBACK_LIBRARY_PATH"] = (
            f"{sdk_dir}:{existing}" if existing else str(sdk_dir)
        )
    elif sys.platform == "win32":
        test_env["PATH"] = f"{sdk_dir}{os.pathsep}{test_env.get('PATH', '')}"
    run(["cargo", "test", *selection], env=test_env)
    run(["cargo", "build", "--offline", "--locked", "--release", "-p", "pyv8c-sdk"], env=env)

    release = cargo_dir / "release"
    for name in ("host_abi.h", "resource_abi.h"):
        header = SRC / "abi" / name
        if not header.is_file():
            raise FileNotFoundError(f"Missing public SDK header: {header}")
        shutil.copy2(header, sdk_dir / name)
    shutil.copy2(release / RUNTIME_LIB, sdk_dir / RUNTIME_LIB)
    if RUNTIME_LINK_SRC and RUNTIME_LINK_DST:
        shutil.copy2(release / RUNTIME_LINK_SRC, sdk_dir / RUNTIME_LINK_DST)

    consumer = build_dir / "sdk-tests"
    run(
        [
            "cmake",
            "-S",
            REPO / "tests/sdk",
            "-B",
            consumer,
            "-G",
            "Ninja",
            "-DCMAKE_BUILD_TYPE=Release",
            f"-DSDK={sdk_dir.as_posix()}",
        ],
        env=env,
    )
    run(["cmake", "--build", consumer], env=env)
    for test_dir in (build_dir, consumer):
        run(
            [
                "ctest",
                "--test-dir",
                test_dir,
                "--output-on-failure",
                "--no-tests=error",
                "--repeat",
                f"until-fail:{args.repeat}",
            ],
            env=env,
        )

    hashes = [
        {"Path": str(path), "Hash": digest(path).upper()}
        for path in sorted(sdk_dir.iterdir())
        if path.is_file()
    ]
    (build_dir / "verification.json").write_text(
        json.dumps({"passed": True, "repeat": args.repeat, "hashes": hashes}, indent=2) + "\n",
        encoding="utf-8",
    )

    if args.wheel:
        cmd = [
            args.python,
            REPO / "tools/build_python.py",
            "--sdk",
            sdk_dir,
            "--build",
            build_dir,
            "--python",
            args.python,
            "--verify-python",
            args.python,
        ]
        for exe in args.verify_python:
            cmd.extend(["--verify-python", exe])
        if not args.navigation:
            cmd.append("--standalone")
        wheel_env = env.copy()
        if previous_bssl is None:
            wheel_env.pop("BORING_BSSL_PATH", None)
        else:
            wheel_env["BORING_BSSL_PATH"] = previous_bssl
        run(cmd, env=wheel_env)


if __name__ == "__main__":
    main()
